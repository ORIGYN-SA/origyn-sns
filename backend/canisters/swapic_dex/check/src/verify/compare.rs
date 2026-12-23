//! The rebuilt state against every live query: the config, the tokens, the pools listed
//! whole and asked by key, the ticks of every pool, the positions listed per account and
//! asked by number, the balances of every owner, and the open transfers, listed whole, one
//! by one and per owner.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::future::Future;

use candid::Principal;
use serde::Serialize;
use swapic_dex_api_canister::get_balances::{BalanceCursor, GetBalancesArgs};
use swapic_dex_api_canister::get_pools::GetPoolsArgs;
use swapic_dex_api_canister::get_positions::GetPositionsArgs;
use swapic_dex_api_canister::get_ticks::GetTicksArgs;
use swapic_dex_api_canister::get_tokens::GetTokensArgs;
use swapic_dex_api_canister::get_transfers::GetTransfersArgs;
use swapic_dex_api_canister::{Account as WireAccount, PoolKey, TransferOwner};
use swapic_dex_core::journal::Owner;
use swapic_dex_core::store::{MemStore, Store, StoreScan};
use swapic_dex_core::types::{Account, PoolId, PoolState, TokenId};

use super::fields::{self, Fields};
use crate::render;
use crate::source::{Source, SourceError};

/// One field that differs between the rebuilt state and a live answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Difference {
    /// What differs: `config`, `token <ledger>`, `transfer 5`, ...
    pub object: String,
    pub field: String,
    pub rebuilt: String,
    pub live: String,
}

impl fmt::Display for Difference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: {}: rebuilt {}, live {}",
            self.object, self.field, self.rebuilt, self.live
        )
    }
}

/// How much was compared: the rows of the rebuilt state whose fields were compared with the
/// live answers. A row the tool could not ask about or compute is a difference instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Compared {
    pub tokens: usize,
    pub pools: usize,
    pub ticks: usize,
    pub positions: usize,
    pub owners: usize,
    pub transfers: usize,
}

/// Who the live queries are asked about: `owners` are the principals whose balances are
/// listed, and `position_owners` the accounts whose positions are listed.
pub struct Asked<'a> {
    pub owners: &'a BTreeSet<Principal>,
    pub position_owners: &'a BTreeSet<Account>,
}

/// The most rows the DEX's own code lets one page hold: it keeps `max_page_size` within
/// 1..=1000. A log that certifies a page size outside that range comes from other code, and
/// the listing caps do not follow it.
pub const MAX_LISTING_PAGE: u32 = 1_000;

/// Compares the rebuilt state of a log of `event_count` events with every live query. Every
/// listing is capped at the rows the rebuilt state expects plus one page of `max_page_size`
/// rows, kept within 1..=`MAX_LISTING_PAGE`; a certified page size outside that range is a
/// difference.
pub async fn live_state<S: Source>(
    source: &S,
    rebuilt: &MemStore,
    event_count: u64,
    asked: &Asked<'_>,
) -> Result<(Compared, Vec<Difference>), SourceError> {
    let ledgers: BTreeMap<TokenId, Principal> = rebuilt
        .scan_tokens()
        .into_iter()
        .map(|(id, info)| (id, info.ledger))
        .collect();
    let certified = rebuilt.config().limits.max_page_size;
    let page = certified.clamp(1, MAX_LISTING_PAGE);
    let mut out = Vec::new();
    if page != certified {
        out.push(Difference {
            object: "config".to_owned(),
            field: "limits.max_page_size".to_owned(),
            rebuilt: format!(
                "{certified}, outside the range 1..={MAX_LISTING_PAGE} of the DEX's code"
            ),
            live: format!("listings capped with pages of {page}"),
        });
    }
    let keyed = keyed_pools(rebuilt, &ledgers, &mut out);
    config(source, rebuilt, event_count, &mut out).await?;
    tokens(source, rebuilt, page, &mut out).await?;
    pools(source, &keyed, page, &mut out).await?;
    let ticks = ticks(source, rebuilt, &keyed, page, &mut out).await?;
    let positions = positions(
        source,
        rebuilt,
        &keyed,
        asked.position_owners,
        page,
        &mut out,
    )
    .await?;
    for owner in asked.owners {
        balances(source, rebuilt, &ledgers, *owner, page, &mut out).await?;
    }
    transfers(source, rebuilt, &ledgers, page, &mut out).await?;
    let compared = Compared {
        tokens: ledgers.len(),
        pools: keyed.len(),
        ticks,
        positions,
        owners: asked.owners.len(),
        transfers: rebuilt.scan_transfers().len(),
    };
    Ok((compared, out))
}

/// The rebuilt pools with the key the DEX shows each by: its tokens' ledgers and its fee. A
/// pool whose token has no row has no key, so it is named and not asked about.
fn keyed_pools(
    rebuilt: &MemStore,
    ledgers: &BTreeMap<TokenId, Principal>,
    out: &mut Vec<Difference>,
) -> BTreeMap<PoolId, (PoolState, PoolKey)> {
    let mut keyed = BTreeMap::new();
    for (id, pool) in rebuilt.scan_pools() {
        let (Some(token0), Some(token1)) = (ledgers.get(&pool.token0), ledgers.get(&pool.token1))
        else {
            out.push(Difference {
                object: format!("pool {}", id.0),
                field: "tokens".to_owned(),
                rebuilt: format!(
                    "token ids {} and {}, one without a row",
                    pool.token0.0, pool.token1.0
                ),
                live: "not asked".to_owned(),
            });
            continue;
        };
        let key = PoolKey {
            token0: *token0,
            token1: *token1,
            fee: pool.fee.pips(),
        };
        keyed.insert(id, (pool, key));
    }
    keyed
}

async fn config<S: Source>(
    source: &S,
    rebuilt: &MemStore,
    event_count: u64,
    out: &mut Vec<Difference>,
) -> Result<(), SourceError> {
    let expected = fields::config_rebuilt(
        &rebuilt.config(),
        &rebuilt.counters(),
        event_count,
        rebuilt.scan_transfers().len(),
    );
    let live = fields::config_live(&source.config().await?);
    compare_fields("config", &expected, &live, out);
    Ok(())
}

async fn tokens<S: Source>(
    source: &S,
    rebuilt: &MemStore,
    page: u32,
    out: &mut Vec<Difference>,
) -> Result<(), SourceError> {
    let expected: BTreeMap<Principal, Fields> = rebuilt
        .scan_tokens()
        .into_iter()
        .map(|(id, info)| {
            let fees = rebuilt.protocol_fees(id);
            (info.ledger, fields::token_rebuilt(&info, fees))
        })
        .collect();
    let listing = pages(
        |start_after| {
            source.tokens(GetTokensArgs {
                start_after,
                limit: None,
            })
        },
        |view| view.ledger,
        Cap::new(expected.len(), page),
    )
    .await?;
    listing.report("get_tokens", out);
    let live = listing
        .rows
        .iter()
        .map(|view| (view.ledger, fields::token_live(view)))
        .collect();
    compare_rows(|ledger| format!("token {ledger}"), expected, live, out);
    Ok(())
}

/// The pools: `get_pools` listed whole, and `get_pool` asked for the key of every pool the
/// rebuilt state or the live listing holds.
async fn pools<S: Source>(
    source: &S,
    keyed: &BTreeMap<PoolId, (PoolState, PoolKey)>,
    page: u32,
    out: &mut Vec<Difference>,
) -> Result<(), SourceError> {
    let mut by_key: BTreeMap<(Principal, Principal, u32), (PoolKey, Option<Fields>)> =
        BTreeMap::new();
    let mut expected: BTreeMap<u32, Fields> = BTreeMap::new();
    for (id, (pool, key)) in keyed {
        let fields = fields::pool_rebuilt(*id, pool, key);
        expected.insert(id.0, fields.clone());
        by_key.insert((key.token0, key.token1, key.fee), (*key, Some(fields)));
    }
    let listing = pages(
        |start_after| {
            source.pools(GetPoolsArgs {
                start_after,
                limit: None,
            })
        },
        |view| view.pool_id,
        Cap::new(expected.len(), page),
    )
    .await?;
    listing.report("get_pools", out);
    for view in &listing.rows {
        let key = view.pool;
        by_key
            .entry((key.token0, key.token1, key.fee))
            .or_insert((key, None));
    }
    let live = listing
        .rows
        .iter()
        .map(|view| (view.pool_id, fields::pool_live(view)))
        .collect();
    compare_rows(|id| format!("pool {id}"), expected, live, out);
    for (key, expected) in by_key.into_values() {
        let live = source.pool(key).await?.map(|view| fields::pool_live(&view));
        compare_one(
            &format!("get_pool {}", fields::pool_key(&key)),
            expected.as_ref(),
            live.as_ref(),
            out,
        );
    }
    Ok(())
}

/// The ticks of every pool with a key, listed per pool; returns how many rebuilt ticks were
/// compared.
async fn ticks<S: Source>(
    source: &S,
    rebuilt: &MemStore,
    keyed: &BTreeMap<PoolId, (PoolState, PoolKey)>,
    page: u32,
    out: &mut Vec<Difference>,
) -> Result<usize, SourceError> {
    let all_ticks = rebuilt.scan_ticks();
    let mut compared: usize = 0;
    for (id, (_, key)) in keyed {
        let expected: BTreeMap<i32, Fields> = all_ticks
            .iter()
            .filter(|(pool_id, _, _)| pool_id == id)
            .map(|(_, tick, info)| (*tick, fields::tick_rebuilt(info)))
            .collect();
        compared = compared.saturating_add(expected.len());
        let listing = pages(
            |start_after| {
                source.ticks(GetTicksArgs {
                    pool: *key,
                    start_after,
                    limit: None,
                })
            },
            |view| view.tick,
            Cap::new(expected.len(), page),
        )
        .await?;
        listing.report(&format!("get_ticks of pool {}", id.0), out);
        let live = listing
            .rows
            .iter()
            .map(|view| (view.tick, fields::tick_live(view)))
            .collect();
        let label =
            |tick: &i32| format!("tick {tick} of pool {} ({})", id.0, fields::pool_key(key));
        compare_rows(label, expected, live, out);
    }
    Ok(compared)
}

/// The positions: `get_positions` listed for every account in `accounts`, and
/// `get_position` asked for every open position, every number a live listing shows, and the
/// next number, which no position may have yet. A position whose fields cannot be computed
/// is a difference, and the live answers about it are not compared. Returns how many
/// rebuilt positions were compared.
async fn positions<S: Source>(
    source: &S,
    rebuilt: &MemStore,
    keyed: &BTreeMap<PoolId, (PoolState, PoolKey)>,
    accounts: &BTreeSet<Account>,
    page: u32,
    out: &mut Vec<Difference>,
) -> Result<usize, SourceError> {
    let mut expected: BTreeMap<u64, (Account, Fields)> = BTreeMap::new();
    let mut uncomputed: BTreeSet<u64> = BTreeSet::new();
    for (id, position) in rebuilt.scan_positions() {
        let fields = match keyed.get(&position.pool) {
            None => Err(format!(
                "its pool's key: a token of pool {} has no row",
                position.pool.0
            )),
            Some((pool, key)) => {
                let ticks = (
                    rebuilt.tick(position.pool, position.tick_lower),
                    rebuilt.tick(position.pool, position.tick_upper),
                );
                fields::position_rebuilt(
                    id,
                    &position,
                    pool,
                    key,
                    (ticks.0.as_ref(), ticks.1.as_ref()),
                )
            }
        };
        match fields {
            Ok(fields) => {
                expected.insert(id.0, (position.owner, fields));
            }
            Err(reason) => {
                out.push(Difference {
                    object: format!("position {}", id.0),
                    field: "fields".to_owned(),
                    rebuilt: format!("could not compute {reason}"),
                    live: "not compared".to_owned(),
                });
                uncomputed.insert(id.0);
            }
        }
    }
    let mut ids: BTreeSet<u64> = expected.keys().copied().collect();
    ids.insert(rebuilt.counters().next_position_id.0);
    for account in accounts {
        let mine: BTreeMap<u64, Fields> = expected
            .iter()
            .filter(|(_, (owner, _))| owner == account)
            .map(|(id, (_, fields))| (*id, fields.clone()))
            .collect();
        let owner = wire_account(account);
        let listing = pages(
            |start_after| {
                source.positions(GetPositionsArgs {
                    owner: owner.clone(),
                    start_after,
                    limit: None,
                })
            },
            |view| view.position_id,
            Cap::new(mine.len(), page),
        )
        .await?;
        let name = render::core_account(account);
        listing.report(&format!("get_positions of {name}"), out);
        ids.extend(listing.rows.iter().map(|view| view.position_id));
        let live = listing
            .rows
            .iter()
            .filter(|view| !uncomputed.contains(&view.position_id))
            .map(|view| (view.position_id, fields::position_live(view)))
            .collect();
        compare_rows(|id| format!("position {id} of {name}"), mine, live, out);
    }
    for id in ids.difference(&uncomputed).copied() {
        let live = source
            .position(id)
            .await?
            .map(|view| fields::position_live(&view));
        compare_one(
            &format!("get_position {id}"),
            expected.get(&id).map(|(_, fields)| fields),
            live.as_ref(),
            out,
        );
    }
    Ok(expected.len())
}

/// `account` as the DEX's queries take it: no subaccount for the default one.
fn wire_account(account: &Account) -> WireAccount {
    WireAccount {
        owner: account.owner,
        subaccount: account.wire_subaccount().map(|bytes| bytes.to_vec()),
    }
}

async fn balances<S: Source>(
    source: &S,
    rebuilt: &MemStore,
    ledgers: &BTreeMap<TokenId, Principal>,
    owner: Principal,
    page: u32,
    out: &mut Vec<Difference>,
) -> Result<(), SourceError> {
    let expected: BTreeMap<(String, String), Fields> = rebuilt
        .scan_balances()
        .into_iter()
        .filter(|(account, _, _)| account.owner == owner)
        .map(|(account, token, amount)| {
            let ledger = render::option(ledgers.get(&token), Principal::to_text);
            let key = (render::core_account(&account), ledger);
            (key, vec![("amount", amount.to_string())])
        })
        .collect();
    let listing = pages(
        |start_after: Option<(Option<Vec<u8>>, Principal)>| {
            source.balances(GetBalancesArgs {
                owner,
                start_after: start_after
                    .map(|(subaccount, token)| BalanceCursor { subaccount, token }),
                limit: None,
            })
        },
        |view| (view.account.subaccount.clone(), view.token),
        Cap::new(expected.len(), page),
    )
    .await?;
    listing.report("get_balances", out);
    let live = listing
        .rows
        .iter()
        .map(|view| {
            let key = (render::wire_account(&view.account), view.token.to_text());
            (key, vec![("amount", render::nat(&view.amount))])
        })
        .collect();
    let label = |(account, ledger): &(String, String)| format!("balance of {account} in {ledger}");
    compare_rows(label, expected, live, out);
    Ok(())
}

async fn transfers<S: Source>(
    source: &S,
    rebuilt: &MemStore,
    ledgers: &BTreeMap<TokenId, Principal>,
    page: u32,
    out: &mut Vec<Difference>,
) -> Result<(), SourceError> {
    let records = rebuilt.scan_transfers();
    let expected: BTreeMap<u64, Fields> = records
        .iter()
        .map(|(id, record)| {
            let ledger = ledgers.get(&record.token).copied();
            (id.0, fields::transfer_rebuilt(record, ledger))
        })
        .collect();
    let listing = pages(
        |start_after| {
            source.transfers(GetTransfersArgs {
                owner: None,
                start_after,
                limit: None,
            })
        },
        |view| view.id,
        Cap::new(expected.len(), page),
    )
    .await?;
    listing.report("get_transfers", out);
    let live: Vec<(u64, Fields)> = listing
        .rows
        .iter()
        .map(|view| (view.id, fields::transfer_live(view)))
        .collect();
    let ids: BTreeSet<u64> = expected
        .keys()
        .copied()
        .chain(live.iter().map(|(id, _)| *id))
        .collect();
    let mut owners: BTreeSet<Principal> = listing
        .rows
        .iter()
        .filter_map(|view| match &view.owner {
            TransferOwner::Account(account) => Some(account.owner),
            TransferOwner::Protocol => None,
        })
        .collect();
    owners.extend(records.iter().filter_map(|(_, record)| match record.owner {
        Owner::Account(account) => Some(account.owner),
        Owner::Protocol => None,
    }));
    compare_rows(|id| format!("transfer {id}"), expected.clone(), live, out);
    for id in ids {
        let live = source
            .transfer(id)
            .await?
            .map(|view| fields::transfer_live(&view));
        compare_one(
            &format!("get_transfer {id}"),
            expected.get(&id),
            live.as_ref(),
            out,
        );
    }
    for owner in owners {
        let expected: Vec<String> = records
            .iter()
            .filter(|(_, record)| matches!(record.owner, Owner::Account(account) if account.owner == owner))
            .map(|(id, _)| id.0.to_string())
            .collect();
        let listing = pages(
            |start_after| {
                source.transfers(GetTransfersArgs {
                    owner: Some(owner),
                    start_after,
                    limit: None,
                })
            },
            |view| view.id,
            Cap::new(expected.len(), page),
        )
        .await?;
        listing.report(&format!("get_transfers of {owner}"), out);
        let live = listing.rows.iter().map(|view| view.id.to_string());
        let (expected, live) = (render::list(expected), render::list(live));
        if expected != live {
            out.push(Difference {
                object: format!("transfers of {owner}"),
                field: "ids".to_owned(),
                rebuilt: expected,
                live,
            });
        }
    }
    Ok(())
}

/// The most rows a listing may have: the rows the rebuilt state expects plus one page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cap {
    expected: usize,
    page: u32,
}

impl Cap {
    fn new(expected: usize, page: u32) -> Self {
        Self { expected, page }
    }

    fn rows(self) -> usize {
        self.expected
            .saturating_add(usize::try_from(self.page).unwrap_or(usize::MAX))
    }
}

/// Why a listing stopped before an empty page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
    /// A row came twice, so the next pages could repeat forever.
    Repeated,
    /// The listing went past its cap.
    Capped(Cap),
}

/// The rows of a listing, and why it stopped early, if it did.
struct Listing<T> {
    rows: Vec<T>,
    stop: Option<Stop>,
}

impl<T> Listing<T> {
    /// Names why the listing `name` stopped early, if it did.
    fn report(&self, name: &str, out: &mut Vec<Difference>) {
        let (rebuilt, live) = match self.stop {
            None => return,
            Some(Stop::Repeated) => (
                "each row once".to_owned(),
                "a row comes twice, so the listing stopped there".to_owned(),
            ),
            Some(Stop::Capped(cap)) => (
                format!("{} rows", cap.expected),
                format!(
                    "more than {} rows ({} rebuilt rows plus one page of {}), so the listing stopped there",
                    cap.rows(),
                    cap.expected,
                    cap.page
                ),
            ),
        };
        out.push(Difference {
            object: format!("{name} listing"),
            field: "rows".to_owned(),
            rebuilt,
            live,
        });
    }
}

/// Every row of a listing paged by key: asks for the page after the last row's key until a
/// page comes back empty. A row whose key came before ends the listing, as the next pages
/// could repeat forever, and so does a row past `cap`.
async fn pages<T, K, F, Fut>(
    mut fetch: F,
    key: impl Fn(&T) -> K,
    cap: Cap,
) -> Result<Listing<T>, SourceError>
where
    K: Ord + Clone,
    F: FnMut(Option<K>) -> Fut,
    Fut: Future<Output = Result<Vec<T>, SourceError>>,
{
    let mut rows = Vec::new();
    let mut seen = BTreeSet::new();
    let mut cursor = None;
    loop {
        let page = fetch(cursor.take()).await?;
        if page.is_empty() {
            return Ok(Listing { rows, stop: None });
        }
        for row in page {
            let row_key = key(&row);
            if !seen.insert(row_key.clone()) {
                return Ok(Listing {
                    rows,
                    stop: Some(Stop::Repeated),
                });
            }
            if rows.len() >= cap.rows() {
                return Ok(Listing {
                    rows,
                    stop: Some(Stop::Capped(cap)),
                });
            }
            cursor = Some(row_key);
            rows.push(row);
        }
    }
}

/// Compares rows by key: a key the live listing holds more than once, a row on one side
/// only, and every field that differs. Two live rows can share a key though their wire forms
/// differ (`None` and `Some([0; 32])` name the same subaccount), so the repeats are counted
/// before the rows are matched.
fn compare_rows<K: Ord>(
    label: impl Fn(&K) -> String,
    expected: BTreeMap<K, Fields>,
    live: Vec<(K, Fields)>,
    out: &mut Vec<Difference>,
) {
    let mut counts: BTreeMap<&K, usize> = BTreeMap::new();
    for (key, _) in &live {
        let count = counts.entry(key).or_insert(0);
        *count = count.saturating_add(1);
    }
    for (key, count) in counts.into_iter().filter(|(_, count)| *count > 1) {
        out.push(Difference {
            object: label(key),
            field: "rows".to_owned(),
            rebuilt: if expected.contains_key(key) {
                "1 row".to_owned()
            } else {
                "no row".to_owned()
            },
            live: format!("{count} rows"),
        });
    }
    let mut live: BTreeMap<K, Fields> = live.into_iter().collect();
    for (key, fields) in &expected {
        compare_one(&label(key), Some(fields), live.remove(key).as_ref(), out);
    }
    for key in live.keys() {
        out.push(presence(label(key), "absent", "present"));
    }
}

/// Compares one object that each side may lack.
fn compare_one(
    object: &str,
    expected: Option<&Fields>,
    live: Option<&Fields>,
    out: &mut Vec<Difference>,
) {
    match (expected, live) {
        (Some(expected), Some(live)) => compare_fields(object, expected, live, out),
        (Some(_), None) => out.push(presence(object.to_owned(), "present", "absent")),
        (None, Some(_)) => out.push(presence(object.to_owned(), "absent", "present")),
        (None, None) => {}
    }
}

fn presence(object: String, rebuilt: &str, live: &str) -> Difference {
    Difference {
        object,
        field: "row".to_owned(),
        rebuilt: rebuilt.to_owned(),
        live: live.to_owned(),
    }
}

fn compare_fields(object: &str, expected: &Fields, live: &Fields, out: &mut Vec<Difference>) {
    for ((field, rebuilt), (_, live)) in expected.iter().zip(live) {
        if rebuilt != live {
            out.push(Difference {
                object: object.to_owned(),
                field: (*field).to_owned(),
                rebuilt: rebuilt.clone(),
                live: live.clone(),
            });
        }
    }
}

//! Conformance checks every `StoreMut` implementation must pass. `MemStore` runs them in this
//! crate's tests; the canister's stable store runs the same checks through the `store-suite`
//! feature. Each check gets a fresh, empty store and uses values at the edges of every key
//! and row type (empty and 29-byte principals, all-ones subaccounts, the smallest and largest
//! ticks, words and ids, the largest amounts).

use alloy_primitives::U256;
use candid::Principal;

use crate::journal::{
    memo, ErrorText, Owner, Purpose, TransferKind, TransferRecord, TransferState,
};
use crate::types::{
    Account, BuildVersion, Config, EventId, Fee, FeeTier, IdCounters, LedgerKind, Limits,
    PauseState, PoolId, PoolState, PositionId, PositionState, TickInfo, TickSpacing, TokenId,
    TokenInfo, TokenPauseBy, TransferId,
};

use super::{apply, Changes, Snapshot, StoreMut, StoreScan};

/// The check that failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SuiteFailure {
    pub check: &'static str,
}

/// The empty principal (the management canister).
const EMPTY: Principal = Principal::management_canister();
/// The longest principal: 29 bytes.
const LONGEST: Principal = Principal::from_slice(&[0xFF; 29]);
/// A canister-like principal of 10 bytes.
const CANISTER: Principal = Principal::from_slice(&[0, 0, 0, 0, 0, 0xE0, 0, 1, 1, 1]);

/// Runs every check, each on a store from `fresh`.
pub fn run<S: StoreMut + StoreScan>(mut fresh: impl FnMut() -> S) -> Result<(), SuiteFailure> {
    empty_store(&fresh())?;
    config_and_counters(&mut fresh())?;
    tokens_keep_the_ledger_index(&mut fresh())?;
    pools_keep_the_key_index(&mut fresh())?;
    ticks_at_the_edges(&mut fresh())?;
    tick_ranges_match_reads_by_key(&mut fresh())?;
    zero_words_are_absent(&mut fresh())?;
    positions_keep_the_owner_index(&mut fresh())?;
    zero_balances_are_deleted(&mut fresh())?;
    zero_protocol_fees_are_deleted(&mut fresh())?;
    transfers_keep_the_owner_index(&mut fresh())?;
    apply_derives_the_bitmap(&mut fresh())?;
    refused_apply_writes_nothing(&mut fresh())
}

/// A fresh store reads as empty, with the configuration of a store never installed.
pub fn empty_store<S: StoreScan>(store: &S) -> Result<(), SuiteFailure> {
    let account = Account::new(LONGEST, None);
    let key = sample_pool(PoolId(0))?.key();
    ensure(store.config() == Config::default()).named("empty store: default config")?;
    ensure(store.counters() == IdCounters::default()).named("empty store: zero counters")?;
    ensure(store.token(TokenId(0)).is_none()).named("empty store: no token")?;
    ensure(store.token_by_ledger(&LONGEST).is_none()).named("empty store: no token index")?;
    ensure(store.pool(PoolId(0)).is_none()).named("empty store: no pool")?;
    ensure(store.pool_by_key(&key).is_none()).named("empty store: no pool index")?;
    ensure(store.tick(PoolId(0), 0).is_none()).named("empty store: no tick")?;
    ensure(store.bitmap_word(PoolId(0), 0).is_zero()).named("empty store: zero word")?;
    ensure(store.position(PositionId(0)).is_none()).named("empty store: no position")?;
    ensure(store.balance(&account, TokenId(0)) == 0).named("empty store: zero balance")?;
    ensure(store.protocol_fees(TokenId(0)) == 0).named("empty store: zero protocol fees")?;
    ensure(store.transfer(TransferId(0)).is_none()).named("empty store: no transfer")?;
    ensure(Snapshot::of(store) == Snapshot::default()).named("empty store: every scan is empty")
}

/// The configuration and the counters read back exactly as written.
pub fn config_and_counters<S: StoreMut + StoreScan>(store: &mut S) -> Result<(), SuiteFailure> {
    let config = sample_config()?;
    store.write_config(config.clone());
    ensure(store.config() == config).named("config round trip")?;
    let counters = IdCounters {
        next_token_id: TokenId(u32::MAX),
        next_pool_id: PoolId(u32::MAX),
        next_position_id: PositionId(u64::MAX),
        next_transfer_id: TransferId(u64::MAX),
    };
    store.write_counters(counters);
    ensure(store.counters() == counters).named("counters round trip")
}

/// Token rows and the ledger index, at both ends of the id range.
pub fn tokens_keep_the_ledger_index<S: StoreMut + StoreScan>(
    store: &mut S,
) -> Result<(), SuiteFailure> {
    let low = sample_token(EMPTY);
    let high = sample_token(LONGEST);
    store.write_token(TokenId(u32::MAX), high.clone());
    store.write_token(TokenId(0), low.clone());
    ensure(store.token(TokenId(0)) == Some(low.clone())).named("token 0 round trip")?;
    ensure(store.token(TokenId(u32::MAX)) == Some(high.clone())).named("token max round trip")?;
    ensure(store.token_by_ledger(&EMPTY) == Some(TokenId(0)))
        .named("token index of the empty principal")?;
    ensure(store.token_by_ledger(&LONGEST) == Some(TokenId(u32::MAX)))
        .named("token index of a 29-byte principal")?;
    ensure(store.token_by_ledger(&CANISTER).is_none()).named("token index has no other ledger")?;
    let rewritten = TokenInfo {
        paused: false,
        fee: 1,
        ..low
    };
    store.write_token(TokenId(0), rewritten.clone());
    ensure(store.token(TokenId(0)) == Some(rewritten.clone())).named("token rewrite")?;
    ensure(store.scan_tokens() == vec![(TokenId(0), rewritten), (TokenId(u32::MAX), high)])
        .named("token scan in id order")?;
    ensure(store.scan_token_index() == vec![(EMPTY, TokenId(0)), (LONGEST, TokenId(u32::MAX))])
        .named("token index scan in principal order")
}

/// Pool rows and the key index, at both ends of the id range.
pub fn pools_keep_the_key_index<S: StoreMut + StoreScan>(
    store: &mut S,
) -> Result<(), SuiteFailure> {
    let low = sample_pool(PoolId(0))?;
    let high = sample_pool(PoolId(u32::MAX))?;
    store.write_pool(PoolId(u32::MAX), high);
    store.write_pool(PoolId(0), low);
    ensure(store.pool(PoolId(0)) == Some(low)).named("pool 0 round trip")?;
    ensure(store.pool(PoolId(u32::MAX)) == Some(high)).named("pool max round trip")?;
    ensure(store.pool_by_key(&low.key()) == Some(PoolId(0))).named("pool index of pool 0")?;
    ensure(store.pool_by_key(&high.key()) == Some(PoolId(u32::MAX)))
        .named("pool index of pool max")?;
    let moved = PoolState {
        tick: 0,
        liquidity: 1,
        ..low
    };
    store.write_pool(PoolId(0), moved);
    ensure(store.pool(PoolId(0)) == Some(moved)).named("pool rewrite")?;
    ensure(store.pool_by_key(&low.key()) == Some(PoolId(0))).named("pool index after a rewrite")?;
    ensure(store.scan_pools() == vec![(PoolId(0), moved), (PoolId(u32::MAX), high)])
        .named("pool scan in id order")?;
    ensure(store.scan_pool_index() == vec![(low.key(), PoolId(0)), (high.key(), PoolId(u32::MAX))])
        .named("pool index scan in key order")
}

/// Tick rows at the smallest and largest ticks and pool ids, deleted by `None`.
pub fn ticks_at_the_edges<S: StoreMut + StoreScan>(store: &mut S) -> Result<(), SuiteFailure> {
    let info = sample_tick();
    let ticks = [i32::MIN, i32::MIN + 1, -1, 0, 1, i32::MAX - 1, i32::MAX];
    for pool in [PoolId(u32::MAX), PoolId(0)] {
        for tick in ticks.iter().rev() {
            store.write_tick(pool, *tick, Some(info));
        }
    }
    let expected: Vec<_> = [PoolId(0), PoolId(u32::MAX)]
        .into_iter()
        .flat_map(|pool| ticks.iter().map(move |tick| (pool, *tick, info)))
        .collect();
    ensure(store.scan_ticks() == expected).named("tick scan in pool then tick order")?;
    ensure(store.tick(PoolId(0), i32::MIN) == Some(info)).named("tick at the smallest tick")?;
    store.write_tick(PoolId(0), i32::MIN, None);
    ensure(store.tick(PoolId(0), i32::MIN).is_none()).named("tick deleted")?;
    ensure(store.scan_ticks().len() == expected.len().saturating_sub(1))
        .named("tick scan after a delete")
}

/// A range read, when the store has one, gives exactly the rows reads by key give, in walking
/// order: upward and downward, at the edges of i32, next to the rows of the pools on either
/// side, of one tick, and empty where no row lies.
pub fn tick_ranges_match_reads_by_key<S: StoreMut + StoreScan>(
    store: &mut S,
) -> Result<(), SuiteFailure> {
    let info = sample_tick();
    let ticks = [i32::MIN, i32::MIN + 1, -1, 0, 1, i32::MAX - 1, i32::MAX];
    for pool in [PoolId(0), PoolId(1), PoolId(2), PoolId(u32::MAX)] {
        for tick in ticks {
            store.write_tick(pool, tick, Some(info));
        }
    }
    let spans = [
        (i32::MIN, i32::MAX),
        (i32::MAX, i32::MIN),
        (-1, 1),
        (1, -1),
        (2, i32::MAX - 2),
        (i32::MAX - 2, 2),
        (0, 0),
        (5, 5),
        (i32::MIN, i32::MIN),
        (i32::MAX, i32::MAX),
    ];
    for pool in [PoolId(1), PoolId(0), PoolId(u32::MAX), PoolId(7)] {
        for (from, to) in spans {
            let Some(rows) = store.tick_rows(pool, from, to) else {
                return Ok(());
            };
            let rows: Vec<(i32, TickInfo)> = rows.collect();
            let span = from.min(to)..=from.max(to);
            let mut expected: Vec<(i32, TickInfo)> = ticks
                .iter()
                .filter(|tick| span.contains(*tick))
                .filter_map(|tick| store.tick(pool, *tick).map(|row| (*tick, row)))
                .collect();
            if from > to {
                expected.reverse();
            }
            ensure(rows == expected).named("tick range: the rows of reads by key, in order")?;
        }
    }
    Ok(())
}

/// Words at the smallest and largest indexes; a zero word reads as zero and is not stored.
pub fn zero_words_are_absent<S: StoreMut + StoreScan>(store: &mut S) -> Result<(), SuiteFailure> {
    let pool = PoolId(u32::MAX);
    let words = [i16::MIN, i16::MIN + 1, -1, 0, 1, i16::MAX - 1, i16::MAX];
    for word in words.iter().rev() {
        store.write_word(pool, *word, U256::MAX);
    }
    let expected: Vec<_> = words.iter().map(|word| (pool, *word, U256::MAX)).collect();
    ensure(store.scan_words() == expected).named("word scan in word order")?;
    ensure(store.bitmap_word(pool, i16::MIN) == U256::MAX).named("word at the smallest index")?;
    store.write_word(pool, i16::MIN, U256::ZERO);
    ensure(store.bitmap_word(pool, i16::MIN).is_zero()).named("zero word reads as zero")?;
    ensure(store.scan_words().len() == expected.len().saturating_sub(1))
        .named("zero word is not stored")
}

/// Position rows and the owner index, which follows deletes.
pub fn positions_keep_the_owner_index<S: StoreMut + StoreScan>(
    store: &mut S,
) -> Result<(), SuiteFailure> {
    let first = Account::new(EMPTY, None);
    let last = Account::new(LONGEST, Some([0xFF; 32]));
    let low = sample_position(first);
    let high = sample_position(last);
    store.write_position(PositionId(u64::MAX), Some(high));
    store.write_position(PositionId(0), Some(low));
    store.write_position(PositionId(1), Some(low));
    ensure(store.position(PositionId(0)) == Some(low)).named("position 0 round trip")?;
    ensure(store.position(PositionId(u64::MAX)) == Some(high)).named("position max round trip")?;
    ensure(
        store.scan_position_index()
            == vec![
                (first, PositionId(0)),
                (first, PositionId(1)),
                (last, PositionId(u64::MAX)),
            ],
    )
    .named("position index in owner then number order")?;
    store.write_position(PositionId(0), None);
    ensure(store.position(PositionId(0)).is_none()).named("position deleted")?;
    ensure(
        store.scan_position_index() == vec![(first, PositionId(1)), (last, PositionId(u64::MAX))],
    )
    .named("position index after a delete")?;
    ensure(store.scan_positions() == vec![(PositionId(1), low), (PositionId(u64::MAX), high)])
        .named("position scan in number order")
}

/// Balances at the largest amount; zero deletes the row. Accounts sort by principal length,
/// principal bytes, then subaccount.
pub fn zero_balances_are_deleted<S: StoreMut + StoreScan>(
    store: &mut S,
) -> Result<(), SuiteFailure> {
    let first = Account::new(EMPTY, None);
    let accounts = [
        first,
        Account::new(EMPTY, Some([0xFF; 32])),
        Account::new(Principal::anonymous(), None),
        Account::new(CANISTER, Some([1; 32])),
        Account::new(LONGEST, None),
        Account::new(LONGEST, Some([0xFF; 32])),
    ];
    for account in accounts.iter().rev() {
        store.write_balance(*account, TokenId(u32::MAX), u128::MAX);
        store.write_balance(*account, TokenId(0), 1);
    }
    let expected: Vec<_> = accounts
        .iter()
        .flat_map(|account| {
            [
                (*account, TokenId(0), 1),
                (*account, TokenId(u32::MAX), u128::MAX),
            ]
        })
        .collect();
    ensure(store.scan_balances() == expected).named("balance scan in account then token order")?;
    ensure(store.balance(&first, TokenId(u32::MAX)) == u128::MAX).named("largest balance")?;
    for account in &accounts {
        store.write_balance(*account, TokenId(0), 0);
    }
    ensure(store.balance(&first, TokenId(0)) == 0).named("zero balance reads as zero")?;
    ensure(store.scan_balances().len() == accounts.len()).named("zero balances are not stored")
}

/// Protocol fees at the largest amount; zero deletes the row.
pub fn zero_protocol_fees_are_deleted<S: StoreMut + StoreScan>(
    store: &mut S,
) -> Result<(), SuiteFailure> {
    store.write_protocol_fees(TokenId(u32::MAX), u128::MAX);
    store.write_protocol_fees(TokenId(0), 1);
    ensure(store.protocol_fees(TokenId(u32::MAX)) == u128::MAX).named("largest protocol fees")?;
    ensure(store.scan_protocol_fees() == vec![(TokenId(0), 1), (TokenId(u32::MAX), u128::MAX)])
        .named("protocol fee scan in token order")?;
    store.write_protocol_fees(TokenId(0), 0);
    ensure(store.protocol_fees(TokenId(0)) == 0).named("zero protocol fees read as zero")?;
    ensure(store.scan_protocol_fees().len() == 1).named("zero protocol fees are not stored")
}

/// Transfer records and the owner index: account-owned records are indexed, protocol ones
/// are not, and deletes leave the index.
pub fn transfers_keep_the_owner_index<S: StoreMut + StoreScan>(
    store: &mut S,
) -> Result<(), SuiteFailure> {
    let owner = Account::new(LONGEST, Some([0xFF; 32]));
    let last = sample_transfer(TransferId(u64::MAX), Owner::Account(owner));
    let protocol = sample_transfer(TransferId(0), Owner::Protocol);
    let other = sample_transfer(TransferId(1), Owner::Account(owner));
    store.write_transfer(TransferId(u64::MAX), Some(last.clone()));
    store.write_transfer(TransferId(0), Some(protocol.clone()));
    store.write_transfer(TransferId(1), Some(other));
    ensure(store.transfer(TransferId(u64::MAX)) == Some(last.clone()))
        .named("transfer max round trip")?;
    ensure(store.transfer(TransferId(0)) == Some(protocol))
        .named("protocol transfer round trip")?;
    ensure(
        store.scan_transfer_index() == vec![(owner, TransferId(1)), (owner, TransferId(u64::MAX))],
    )
    .named("transfer index holds only account-owned records")?;
    store.write_transfer(TransferId(1), None);
    store.write_transfer(TransferId(0), None);
    ensure(store.transfer(TransferId(1)).is_none()).named("transfer deleted")?;
    ensure(store.scan_transfer_index() == vec![(owner, TransferId(u64::MAX))])
        .named("transfer index after deletes")?;
    ensure(store.scan_transfers() == vec![(TransferId(u64::MAX), last)])
        .named("transfer scan after deletes")
}

/// `apply` on this store sets a bit for each new tick and clears it when the tick goes, and
/// a cleared word disappears.
pub fn apply_derives_the_bitmap<S: StoreMut + StoreScan>(
    store: &mut S,
) -> Result<(), SuiteFailure> {
    let pool = PoolState {
        tick_spacing: tick_spacing(1)?,
        ..sample_pool(PoolId(0))?
    };
    let info = sample_tick();
    // The pool names tokens 0 and 1, so their ids must be handed out.
    let open = Changes {
        counters: Some(IdCounters {
            next_token_id: TokenId(2),
            next_pool_id: PoolId(1),
            ..IdCounters::default()
        }),
        pools: vec![(PoolId(0), pool)],
        ticks: vec![(PoolId(0), -1, Some(info)), (PoolId(0), 256, Some(info))],
        ..Changes::default()
    };
    ensure(apply(store, &open).is_ok()).named("apply of a new pool and two ticks")?;
    ensure(store.bitmap_word(PoolId(0), -1) == bit(255)).named("bit of tick -1")?;
    ensure(store.bitmap_word(PoolId(0), 1) == bit(0)).named("bit of tick 256")?;
    let close = Changes {
        ticks: vec![(PoolId(0), -1, None), (PoolId(0), 256, None)],
        ..Changes::default()
    };
    ensure(apply(store, &close).is_ok()).named("apply of two deleted ticks")?;
    ensure(store.scan_words().is_empty()).named("cleared words are not stored")?;
    ensure(store.scan_ticks().is_empty()).named("deleted ticks are gone")
}

/// A `Changes` that `apply` refuses leaves every row as it was.
pub fn refused_apply_writes_nothing<S: StoreMut + StoreScan>(
    store: &mut S,
) -> Result<(), SuiteFailure> {
    let before = Snapshot::of(store);
    let account = Account::new(CANISTER, None);
    let refused = Changes {
        config: Some(sample_config()?),
        counters: Some(IdCounters {
            next_token_id: TokenId(1),
            ..IdCounters::default()
        }),
        balances: vec![(account, TokenId(0), 5)],
        ticks: vec![(PoolId(7), 0, Some(sample_tick()))],
        ..Changes::default()
    };
    ensure(apply(store, &refused).is_err()).named("a tick without its pool is refused")?;
    ensure(Snapshot::of(store) == before).named("a refused apply writes nothing")
}

/// A condition a store must meet; `named` gives the result of the check it belongs to.
fn ensure(condition: bool) -> Condition {
    Condition(condition)
}

#[must_use]
struct Condition(bool);

impl Condition {
    fn named(self, check: &'static str) -> Result<(), SuiteFailure> {
        if self.0 {
            Ok(())
        } else {
            Err(failed(check))
        }
    }
}

/// The failure of the check named `check`.
fn failed(check: &'static str) -> SuiteFailure {
    SuiteFailure { check }
}

/// A word with one bit set.
fn bit(index: usize) -> U256 {
    let mut word = U256::ZERO;
    word.set_bit(index, true);
    word
}

fn fee(pips: u32) -> Result<Fee, SuiteFailure> {
    Fee::new(pips).map_err(|_| failed("sample fee"))
}

fn tick_spacing(spacing: i32) -> Result<TickSpacing, SuiteFailure> {
    TickSpacing::new(spacing).map_err(|_| failed("sample tick spacing"))
}

fn sample_config() -> Result<Config, SuiteFailure> {
    Ok(Config {
        layout_version: u32::MAX,
        version: BuildVersion {
            major: 1,
            minor: u32::MAX,
            patch: 0,
        },
        commit_hash: "0123456789abcdef".to_owned(),
        test_mode: true,
        sns_governance: CANISTER,
        guardians: vec![EMPTY, LONGEST, Principal::anonymous()],
        paused: PauseState {
            swaps: true,
            add_liquidity: false,
            remove_liquidity: true,
            deposits: false,
            withdrawals: true,
        },
        protocol_fee_divisor: u8::MAX,
        fee_tiers: vec![FeeTier {
            fee: fee(999_999)?,
            tick_spacing: tick_spacing(TickSpacing::MAX)?,
        }],
        limits: Limits {
            max_swap_steps: u32::MAX,
            max_quote_routes: 1,
            max_quote_steps: 2,
            max_page_size: 3,
            max_events_per_page: 4,
            max_in_flight_per_caller: 5,
            max_in_flight_total: 6,
            max_open_transfers_per_token: 7,
            ledger_call_timeout_seconds: 8,
            settle_interval_seconds: 9,
            settle_batch: 10,
        },
    })
}

fn sample_token(ledger: Principal) -> TokenInfo {
    TokenInfo {
        ledger,
        symbol: "TOKEN".to_owned(),
        decimals: u8::MAX,
        fee: u128::MAX,
        minting_account: Some(Account::new(LONGEST, Some([0xFF; 32]))),
        approved_event: EventId(u64::MAX),
        paused: true,
        ledger_kind: LedgerKind::Other,
        ledger_module_hash: Some([0xAB; 32]),
        ledger_controllers: vec![EMPTY, LONGEST],
        paused_by: Some(TokenPauseBy::Dex {
            transfer: TransferId(u64::MAX),
        }),
    }
}

fn sample_pool(id: PoolId) -> Result<PoolState, SuiteFailure> {
    Ok(PoolState {
        token0: TokenId(id.0),
        token1: TokenId(id.0 ^ 1),
        fee: fee(999_999)?,
        tick_spacing: tick_spacing(TickSpacing::MAX)?,
        // 2^160 - 1, the largest price a 160-bit field holds.
        sqrt_price_x96: U256::from_limbs([u64::MAX, u64::MAX, u64::from(u32::MAX), 0]),
        tick: i32::MIN,
        liquidity: u128::MAX,
        fee_growth_global0_x128: U256::MAX,
        fee_growth_global1_x128: U256::ZERO,
        reserve0: u128::MAX,
        reserve1: 0,
        created_event: EventId(u64::MAX),
    })
}

fn sample_tick() -> TickInfo {
    TickInfo {
        liquidity_gross: u128::MAX,
        liquidity_net: i128::MIN,
        fee_growth_outside0_x128: U256::MAX,
        fee_growth_outside1_x128: U256::ONE,
    }
}

fn sample_position(owner: Account) -> PositionState {
    PositionState {
        owner,
        pool: PoolId(u32::MAX),
        tick_lower: i32::MIN,
        tick_upper: i32::MAX,
        liquidity: u128::MAX,
        fee_growth_inside0_last_x128: U256::MAX,
        fee_growth_inside1_last_x128: U256::ZERO,
        tokens_owed0: u128::MAX,
        tokens_owed1: 0,
    }
}

fn sample_transfer(id: TransferId, owner: Owner) -> TransferRecord {
    TransferRecord {
        id,
        token: TokenId(u32::MAX),
        kind: TransferKind::Withdrawal {
            to: Account::new(CANISTER, Some([1; 32])),
        },
        owner,
        amount: 1,
        fee: Some(u128::MAX.saturating_sub(1)),
        memo: memo(id),
        created_at_time: u64::MAX,
        purpose: Purpose::Swap,
        event: EventId(u64::MAX),
        state: TransferState::Unknown { since: u64::MAX },
        attempts: u32::MAX,
        any_unknown: true,
        last_error: Some(ErrorText::new("the reply was lost")),
    }
}

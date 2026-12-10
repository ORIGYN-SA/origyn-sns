//! The burn scraper. A timer per chain reads the token's `bridgeInfo()` and
//! `BurnedToIcp` logs, and saves every burn exactly once, in burn id order, without gaps.
//!
//! One scrape:
//! 1. asks one server for the newest block, the head. One node asks one endpoint, so the head
//!    only chooses the block to read, `head` minus a margin ([margin]) that leaves room for
//!    providers a little behind that endpoint.
//! 2. reads `bridgeInfo()` at that block through Multicall3, whose answer also names the block
//!    the call ran in ([EvmReader::block_and_info]). Both providers must name the block asked
//!    for: it exists, so every block up to `confirmations` below it has its confirmations. With
//!    no new burn the cursor moves there, and the scrape is over: one call.
//! 3. with new burns, reads their logs from the block after the cursor to the block read, and
//!    saves those with their confirmations ([read_burns]). Burns in the newest `confirmations`
//!    blocks are read again by a later scrape.
//!
//! A head reported too high names a block the providers do not have: the call fails, and
//! nothing moves. The cursor only ever moves to a block whose confirmations both providers
//! showed, so no burn appears at or below it short of a reorg deeper than the confirmations.
//!
//! The pure parts decide and check. [run_tick] does the calls through an [EvmReader] and commits
//! each answer in one synchronous step. A failed call changes nothing but the failed tick count
//! and, for a call that may have asked too close to the newest block, the margin ([raise_lag]);
//! the next scrape asks again.

use crate::bridge::alerts::{
    check_stale_cursor, record_tick_failure, record_tick_ok, track_cursor,
};
use crate::bridge::evm::abi::{
    decode_burn_log, BlockAndInfo, BridgeInfo, DecodedBurn, InfoError, RawLog,
};
use crate::bridge::evm::address::format_address;
use crate::bridge::rpc::{EvmReader, RpcError};
use crate::bridge::stable::{with_inbound, with_queue};
use crate::bridge::state::{
    BridgeState, ChainState, Deployment, InboundRecord, Severity, SupplyReading, DAY_NANOS,
};
use crate::state::{mutate_state, read_state};
use alloy_primitives::{hex, U256};
use gldt_swap_common::bridge::{ChainConfig, EvmChain, InboundStatus};
use std::collections::BTreeMap;
use tracing::{error, info};
use utils::env::Environment;

/// A scrape reads at most this many batches of logs (1,000 burns at 50 per batch), so one scrape
/// stays well inside the job lease. More burns go on in the next scrapes.
pub const MAX_BATCHES_PER_TICK: usize = 20;

/// A raised margin halves once this long has passed without a call that raised it.
pub const LAG_EASE_NANOS: u64 = 60 * 60 * 1_000_000_000;

const WAITING_FOR_SIGNERS: &str = "waiting for the signer keys to load";

const WRONG_BLOCK_ALERT: &str = "both providers answered a call at a block they do not have \
     from another block: no burn is read while they do, and the margin grows until they have it";

const NOT_MULTICALL_ALERT: &str = "both providers answered the Multicall3 call with something \
     that is not Multicall3's answer (is Multicall3 deployed on this chain?): nothing is read \
     until they do";

/// What `bridgeInfo()` must show besides the burn id and the supply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expected {
    /// The token, which is also its own LayerZero owner.
    pub token: [u8; 20],
    /// The canister's admin address, the token's `adminSigner`.
    pub admin: [u8; 20],
    /// The canister's claims address, the token's `icpSigner`.
    pub claims: [u8; 20],
}

/// Why a chain stopped. Only an SNS `ChainReset` restarts it.
pub type StopReason = String;

/// Why a batch of logs is not saved. Nothing changes, and the next scrape asks again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BatchError {
    /// Not a valid `BurnedToIcp` log of the token.
    BadLog(String),
    /// A log outside the blocks asked for.
    OutOfRange {
        burn_id: u64,
        block: u64,
    },
    /// A log for an id that was not asked for.
    Unexpected(u64),
    Duplicate(u64),
    Missing(u64),
    /// A burn in an earlier block than the burn before it: ids follow the blocks on one chain.
    OutOfOrder {
        burn_id: u64,
        block: u64,
    },
}

/// How many blocks behind the head endpoint's head the providers may be, as a scrape assumes
/// before any call fails: 2 blocks on Ethereum (24 s), 50 on Base (10 s at 0.2 s a block), and
/// never more than half the confirmations.
pub fn base_margin(cfg: &ChainConfig) -> u64 {
    let blocks = match cfg.chain {
        EvmChain::Ethereum => 2,
        EvmChain::Base => 50,
    };
    blocks.min(cfg.confirmations / 2)
}

/// The most [raise_lag] adds to the base margin: about 2 minutes of blocks.
pub fn lag_cap(cfg: &ChainConfig) -> u64 {
    match cfg.chain {
        EvmChain::Ethereum => 10,
        EvmChain::Base => 600,
    }
}

/// How many blocks behind the head a scrape reads: the base margin plus what failed calls added.
pub fn margin(chain: &ChainState, cfg: &ChainConfig) -> u64 {
    base_margin(cfg).saturating_add(chain.lag_blocks)
}

/// After a call that may have asked too close to the newest block failed: the extra margin
/// doubles, from the base margin (at least 1 block) up to [lag_cap]. A margin at the cap that
/// still fails leaves the failed scrapes to the failed tick alert.
pub fn raise_lag(chain: &mut ChainState, cfg: &ChainConfig, now: u64) {
    chain.lag_blocks = chain
        .lag_blocks
        .saturating_mul(2)
        .max(base_margin(cfg).max(1))
        .min(lag_cap(cfg));
    chain.lag_raised_at = Some(now);
}

/// After a good scrape: an extra margin halves once [LAG_EASE_NANOS] passed since it was raised
/// or halved, so a provider that lags all the time fails a scrape about once an hour, not every
/// few scrapes.
pub fn ease_lag(chain: &mut ChainState, now: u64) {
    if chain.lag_blocks == 0 {
        return;
    }
    let since = chain.lag_raised_at.unwrap_or(0);
    if now.saturating_sub(since) >= LAG_EASE_NANOS {
        chain.lag_blocks /= 2;
        chain.lag_raised_at = Some(now);
    }
}

/// The block an open chain's scrape reads: `head - margin`, if the block `confirmations` below
/// it is past the cursor; `None` while no block past the cursor can have its confirmations.
pub fn scrape_block(chain: &ChainState, cfg: &ChainConfig, head: u64) -> Option<u64> {
    let block = head.checked_sub(margin(chain, cfg))?;
    let confirmed = block.checked_sub(cfg.confirmations)?;
    (confirmed > chain.last_scraped_block).then_some(block)
}

/// The block the first tick reads: `head - margin`, if it is at least the confirmations.
pub fn first_tick_block(chain: &ChainState, cfg: &ChainConfig, head: u64) -> Option<u64> {
    head.checked_sub(margin(chain, cfg))
        .filter(|block| *block >= cfg.confirmations)
}

fn stop(chain: &mut ChainState, reason: String) -> Result<(), StopReason> {
    chain.stopped = Some(reason.clone());
    Err(reason)
}

/// The owner and both signers must be the token and the canister's own addresses.
fn signer_problem(info: &BridgeInfo, expected: &Expected) -> Option<String> {
    let checks = [
        ("owner", info.owner, expected.token),
        ("adminSigner", info.admin_signer, expected.admin),
        ("icpSigner", info.icp_signer, expected.claims),
    ];
    checks
        .into_iter()
        .find(|(_, got, want)| got != want)
        .map(|(field, got, want)| {
            format!(
                "{field} is {}, expected {}",
                format_address(&got),
                format_address(&want)
            )
        })
}

/// The first tick, with `bridgeInfo()` at `block`: if the token shows no burn, no supply, and
/// the expected owner and signers, the chain starts `confirmations` below `block`. Otherwise
/// the chain stops.
pub fn apply_first_tick(
    chain: &mut ChainState,
    cfg: &ChainConfig,
    block: u64,
    info: &BridgeInfo,
    expected: &Expected,
) -> Result<(), StopReason> {
    let problem = if info.next_burn_id != 0 {
        Some(format!("nextBurnId is {}, expected 0", info.next_burn_id))
    } else if info.total_supply != U256::ZERO {
        Some(format!("totalSupply is {}, expected 0", info.total_supply))
    } else {
        signer_problem(info, expected)
    };
    if let Some(problem) = problem {
        return stop(chain, format!("first tick at block {block}: {problem}"));
    }
    let start = block.saturating_sub(cfg.confirmations);
    chain.start_block = Some(start);
    chain.last_scraped_block = start;
    chain.next_burn_id = 0;
    chain.window = None;
    chain.supply = Some(SupplyReading {
        block,
        total_supply: U256::ZERO,
    });
    Ok(())
}

/// `bridgeInfo()` at `block` must not undo saved burns and must show our owner and signers:
/// either problem stops the chain. A lower `nextBurnId` than saved undoes saved burns, a reorg
/// deeper than the confirmations, only at or above `newest_saved`, the block of the newest saved
/// burn. Below it the count is lower anyway, and every burn up to `block` is saved.
pub fn check_info(
    chain: &mut ChainState,
    block: u64,
    info: &BridgeInfo,
    expected: &Expected,
    newest_saved: Option<u64>,
) -> Result<(), StopReason> {
    let undone =
        info.next_burn_id < chain.next_burn_id && newest_saved.is_none_or(|saved| block >= saved);
    let problem = if undone {
        Some(format!(
            "nextBurnId {} at block {block} is below the saved {} (a reorg undid saved burns)",
            info.next_burn_id, chain.next_burn_id
        ))
    } else {
        signer_problem(info, expected)
    };
    match problem {
        Some(problem) => stop(chain, problem),
        None => Ok(()),
    }
}

/// Moves the cursor to `cursor`, a block whose confirmations both providers showed, with every
/// burn up to it saved, and saves the supply reading `total_supply` at `supply_block`.
pub fn move_cursor(chain: &mut ChainState, cursor: u64, supply_block: u64, total_supply: U256) {
    chain.last_scraped_block = cursor;
    chain.supply = Some(SupplyReading {
        block: supply_block,
        total_supply,
    });
}

/// Checks one batch of logs, asked for `ids` (consecutive) from `from_block` to `to_block`:
/// every id exactly once and nothing else, each a valid burn log of `token` in those blocks,
/// and the blocks never going down in id order, starting from `min_block`. Returns the burns
/// in id order.
pub fn check_batch<'a>(
    ids: &[u64],
    logs: &'a [RawLog],
    token: [u8; 20],
    from_block: u64,
    to_block: u64,
    min_block: u64,
) -> Result<Vec<(&'a RawLog, DecodedBurn)>, BatchError> {
    let (Some(first), Some(last)) = (ids.first(), ids.last()) else {
        return Ok(vec![]);
    };
    let mut found: BTreeMap<u64, (&RawLog, DecodedBurn)> = BTreeMap::new();
    for log in logs {
        let burn = decode_burn_log(log, token).map_err(BatchError::BadLog)?;
        let id = burn.burn_id;
        if log.block_number < from_block || log.block_number > to_block {
            return Err(BatchError::OutOfRange {
                burn_id: id,
                block: log.block_number,
            });
        }
        if !(*first..=*last).contains(&id) {
            return Err(BatchError::Unexpected(id));
        }
        if found.insert(id, (log, burn)).is_some() {
            return Err(BatchError::Duplicate(id));
        }
    }
    if let Some(id) = ids.iter().find(|id| !found.contains_key(id)) {
        return Err(BatchError::Missing(*id));
    }
    let mut previous = min_block;
    for (id, (log, _)) in &found {
        if log.block_number < previous {
            return Err(BatchError::OutOfOrder {
                burn_id: *id,
                block: log.block_number,
            });
        }
        previous = log.block_number;
    }
    Ok(found.into_values().collect())
}

/// The inbound record of a checked burn, discovered at `now`.
pub fn to_record(
    chain: EvmChain,
    token: [u8; 20],
    log: &RawLog,
    burn: &DecodedBurn,
    now: u64,
) -> InboundRecord {
    InboundRecord {
        chain,
        token: format_address(&token),
        burn_id: burn.burn_id,
        tx_hash: format!("0x{}", hex::encode(log.tx_hash)),
        log_index: log.log_index,
        block_number: log.block_number,
        evm_from: format_address(&burn.from),
        to: burn.to,
        amount: burn.amount,
        discovered_at: now,
        status: InboundStatus::Queued,
        created_at_time: None,
    }
}

/// Saves new burns of `deployment` in the order given: each record goes into the inbound map
/// and onto the mint queue, and its amount into the unminted total. Every new inbound record is
/// saved here.
pub fn save_burns(state: &mut BridgeState, deployment: Deployment, records: Vec<InboundRecord>) {
    for record in records {
        let key = (deployment, record.burn_id);
        let seq = state.next_queue_seq;
        state.next_queue_seq = seq.checked_add(1).expect("next_queue_seq overflow");
        state.unminted_e8s = state.unminted_e8s.saturating_add(record.amount);
        with_inbound(|m| m.insert(key, record));
        with_queue(|q| q.insert(seq, key));
    }
}

/// After every upgrade: an earlier version's open window is dropped, and the cursor of each open
/// chain moves back `confirmations` blocks, but not below its start block. Up to 2.1.2 the
/// cursor moved with the head of one node and one endpoint, so the blocks just below it may not
/// have had their confirmations; the next scrape searches them again. Saved burns are never
/// asked for again: the logs call asks for the ids from `next_burn_id` on.
pub fn after_upgrade(state: &mut BridgeState) {
    let configs: Vec<ChainConfig> = state
        .config
        .iter()
        .flat_map(|c| c.chains.iter().cloned())
        .collect();
    for cfg in configs {
        let Some(chain) = state.chain_state_mut(cfg.chain) else {
            continue;
        };
        chain.window = None;
        chain.skip_to_head = false;
        if let Some(start) = chain.start_block {
            chain.last_scraped_block = chain
                .last_scraped_block
                .saturating_sub(cfg.confirmations)
                .max(start);
        }
    }
}

/// Why a scrape ended early.
enum Fail {
    /// A call failed: a failed scrape.
    Call(String),
    /// A call that may have asked too close to the newest block failed: a failed scrape, and
    /// the margin grows ([raise_lag]).
    Lag(String),
    /// A signer key is not loaded yet: noted in `last_error`, not counted.
    Waiting,
    /// Nothing to record: the chain is stopped or not configured, another scrape moved it, or no
    /// block past the cursor can have its confirmations yet.
    Skip,
}

/// One scrape of `chain`. Returns how many burns it saved, so the caller can start the mint
/// processor.
pub async fn run_tick<R: EvmReader>(reader: &R, chain: EvmChain) -> u64 {
    let mut saved = 0;
    let result = tick(reader, chain, &mut saved).await;
    mutate_state(|s| {
        let now = s.env.now_nanos();
        let bridge = &mut s.data.bridge;
        let cfg = bridge.chain_config(chain).cloned();
        match result {
            Ok(()) => {
                record_tick_ok(bridge, chain, now);
                if let Some(c) = bridge.chain_state_mut(chain) {
                    ease_lag(c, now);
                }
            }
            Err(Fail::Call(e)) => record_tick_failure(bridge, chain, &e, now),
            Err(Fail::Lag(e)) => {
                record_tick_failure(bridge, chain, &e, now);
                if let (Some(c), Some(cfg)) = (bridge.chain_state_mut(chain), cfg) {
                    let before = c.lag_blocks;
                    raise_lag(c, &cfg, now);
                    if c.lag_blocks != before {
                        info!(?chain, lag_blocks = c.lag_blocks, "the scrape margin grows");
                    }
                }
            }
            Err(Fail::Waiting) => {
                if let Some(c) = bridge.chain_state_mut(chain) {
                    c.last_error = Some(WAITING_FOR_SIGNERS.to_string());
                }
            }
            Err(Fail::Skip) => {}
        }
    });
    saved
}

/// The chain as a scrape sees it before a call.
struct View {
    cfg: ChainConfig,
    deployment: Deployment,
    chain: ChainState,
    /// `None` while a signer key is not loaded.
    expected: Option<Expected>,
}

fn view(chain: EvmChain) -> Result<View, Fail> {
    read_state(|s| {
        let bridge = &s.data.bridge;
        let deployment = bridge.deployment(chain)?;
        let expected = match (&bridge.admin_signer, &bridge.claims_signer) {
            (Some(admin), Some(claims)) => Some(Expected {
                token: deployment.1,
                admin: admin.address,
                claims: claims.address,
            }),
            _ => None,
        };
        Some(View {
            cfg: bridge.chain_config(chain)?.clone(),
            deployment,
            chain: bridge.chains.get(&deployment)?.clone(),
            expected,
        })
    })
    .ok_or(Fail::Skip)
}

async fn tick<R: EvmReader>(reader: &R, chain: EvmChain, saved: &mut u64) -> Result<(), Fail> {
    let v = view(chain)?;
    if v.chain.stopped.is_some() {
        return Err(Fail::Skip);
    }
    let expected = v.expected.clone().ok_or(Fail::Waiting)?;
    let head = reader
        .head_block(&v.cfg)
        .await
        .map_err(|e| Fail::Call(e.message().to_string()))?;
    let cfg = &v.cfg;

    if v.chain.start_block.is_none() {
        let block = first_tick_block(&v.chain, cfg, head).ok_or_else(|| {
            Fail::Call(format!(
                "head {head} is below the {} confirmations and the {} block margin",
                cfg.confirmations,
                margin(&v.chain, cfg)
            ))
        })?;
        let answer = read_block_and_info(reader, cfg, block).await?;
        return match answer.info {
            Ok(info) => commit(chain, &v, |c| {
                apply_first_tick(c, cfg, block, &info, &expected)
            }),
            Err(InfoError::Reverted) => Err(Fail::Call(format!(
                "first tick at block {block}: bridgeInfo() reverted"
            ))),
            Err(InfoError::BadReturn(e)) => commit(chain, &v, |c| {
                stop(
                    c,
                    format!(
                        "first tick at block {block}: bridgeInfo() does not decode ({e}), \
                         check the token address"
                    ),
                )
            }),
        };
    }

    let read_at = head.saturating_sub(margin(&v.chain, cfg));
    note_head(chain, read_at.saturating_sub(cfg.confirmations));
    let Some(block) = scrape_block(&v.chain, cfg, head) else {
        return Err(Fail::Skip);
    };
    let answer = read_block_and_info(reader, cfg, block).await?;
    let info = answer
        .info
        .map_err(|e| Fail::Call(format!("bridgeInfo() at block {block}: {e}")))?;
    let newest_saved = newest_saved_block(&v);
    let confirmed = block - cfg.confirmations;
    // no new burn: every burn up to `block` is saved, so the cursor moves to `confirmed`
    let mut new_burns = false;
    commit(chain, &v, |c| {
        check_info(c, block, &info, &expected, newest_saved)?;
        if info.next_burn_id > c.next_burn_id {
            new_burns = true;
        } else {
            move_cursor(c, confirmed, block, info.total_supply);
        }
        Ok(())
    })?;
    if !new_burns {
        return Ok(());
    }

    let cursor = v.chain.last_scraped_block;
    if block - cursor <= cfg.max_window_blocks {
        let read = BurnRead {
            to_block: block,
            end_burn_id: info.next_burn_id,
            total_supply: info.total_supply,
            save_up_to: confirmed,
        };
        return read_burns(reader, v, read, saved).await;
    }

    // More blocks than one logs call spans since the cursor: the burns are read up to `low`,
    // a block below `confirmed`, so it has its confirmations, with `bridgeInfo()` there, read
    // the same way. The commits use the view from before the calls, so they apply nothing if
    // another scrape moved the chain meanwhile.
    let low = cursor.saturating_add(cfg.max_window_blocks).min(confirmed);
    let low_info = read_block_and_info(reader, cfg, low)
        .await?
        .info
        .map_err(|e| Fail::Call(format!("bridgeInfo() at block {low}: {e}")))?;
    if low_info.next_burn_id > info.next_burn_id {
        return Err(Fail::Lag(format!(
            "nextBurnId {} at block {low} is above {} at block {block}: the reads came from two \
             forks",
            low_info.next_burn_id, info.next_burn_id
        )));
    }
    let mut new_burns = false;
    commit(chain, &v, |c| {
        check_info(c, low, &low_info, &expected, newest_saved)?;
        if low_info.next_burn_id > c.next_burn_id {
            new_burns = true;
        } else {
            move_cursor(c, low, low, low_info.total_supply);
        }
        Ok(())
    })?;
    if !new_burns {
        return Ok(());
    }
    let read = BurnRead {
        to_block: low,
        end_burn_id: low_info.next_burn_id,
        total_supply: low_info.total_supply,
        save_up_to: low,
    };
    read_burns(reader, v, read, saved).await
}

/// The block of the newest saved burn, if the chain saved one.
fn newest_saved_block(v: &View) -> Option<u64> {
    let newest = v.chain.next_burn_id.checked_sub(1)?;
    with_inbound(|m| m.get(&(v.deployment, newest))).map(|r| r.block_number)
}

/// `Failed` may come from a block too close to the newest one; `BadAnswer` does not.
fn lag_or_call(e: RpcError, what: &str) -> Fail {
    match e {
        RpcError::Failed(e) => Fail::Lag(format!("{what}: {e}")),
        RpcError::BadAnswer(e) => Fail::Call(format!("{what}: {e}")),
    }
}

/// `bridgeInfo()` at `block` through Multicall3, which must name `block`. A call the providers
/// cannot answer at `block` fails the scrape and grows the margin. Providers that name another
/// block, or give an answer that is not Multicall3's, fail it too, with a critical alert at most
/// once a day: no burn is read on their word.
async fn read_block_and_info<R: EvmReader>(
    reader: &R,
    cfg: &ChainConfig,
    block: u64,
) -> Result<BlockAndInfo, Fail> {
    let (alert, error, lag) = match reader.block_and_info(cfg, block).await {
        Ok(answer) if answer.block == block => return Ok(answer),
        Ok(answer) => (
            WRONG_BLOCK_ALERT,
            format!("the call at block {block} ran in block {}", answer.block),
            true,
        ),
        Err(RpcError::Failed(e)) => {
            return Err(Fail::Lag(format!("bridgeInfo() at block {block}: {e}")))
        }
        Err(RpcError::BadAnswer(e)) => (NOT_MULTICALL_ALERT, format!("block {block}: {e}"), false),
    };
    let chain = cfg.chain;
    mutate_state(|s| {
        let now = s.env.now_nanos();
        s.data.bridge.push_alert_unless_recent(
            now,
            Severity::Critical,
            format!("{chain:?}: {alert}"),
            DAY_NANOS,
        );
    });
    let error = format!("{error}: {alert}");
    Err(if lag {
        Fail::Lag(error)
    } else {
        Fail::Call(error)
    })
}

/// What [read_burns] reads: the logs up to `to_block` for the ids up to `end_burn_id`, the
/// `nextBurnId` at `to_block`, whose `totalSupply` is `total_supply`. Only burns at or below
/// `save_up_to` have their confirmations.
struct BurnRead {
    to_block: u64,
    end_burn_id: u64,
    total_supply: U256,
    save_up_to: u64,
}

/// Reads the new burns' logs in batches, from the block after the cursor to `to_block`, and saves
/// each batch's burns at or below `save_up_to` in one step. A burn above it ends the saving: the
/// ids after it are in later blocks. The reading goes on, up to [MAX_BATCHES_PER_TICK] batches,
/// for the amounts of the burns not saved. Then:
/// - every burn up to `save_up_to` is saved (a burn above it was seen, or every id was read):
///   the cursor moves to `save_up_to`;
/// - every id was read: the supply reading is `total_supply` at `to_block` plus the amounts of
///   the burns not saved, so it counts exactly the saved burns as burned;
/// - otherwise the supply reading stays ([commit_burns]): the supply guard sees more, never
///   less, until a scrape reads every id. That is with more than [MAX_BATCHES_PER_TICK]
///   batches of new burns, or when a batch read only for its amounts fails: such a failure ends
///   the reading, not the scrape.
///
/// A batch whose logs fail the checks fails the scrape and grows the margin: providers whose
/// logs lag their newest blocks agree on logs that miss burns.
async fn read_burns<R: EvmReader>(
    reader: &R,
    mut v: View,
    read: BurnRead,
    saved: &mut u64,
) -> Result<(), Fail> {
    let chain = v.cfg.chain;
    let from_block = v.chain.last_scraped_block.saturating_add(1);
    let mut min_block = from_block;
    let mut next = v.chain.next_burn_id;
    let mut unsaved = U256::ZERO;
    let mut above = false;
    for _ in 0..MAX_BATCHES_PER_TICK {
        if next >= read.end_burn_id {
            break;
        }
        let end = next
            .saturating_add(u64::from(v.cfg.log_batch_size))
            .min(read.end_burn_id);
        let ids: Vec<u64> = (next..end).collect();
        // past the first burn above `save_up_to`, a batch is read only for its amounts: when it
        // fails, the reading ends and the scrape keeps what it saved, with the old reading
        let logs = match reader
            .burn_logs(&v.cfg, from_block, read.to_block, &ids)
            .await
        {
            Ok(logs) => logs,
            Err(e) if above => {
                info!(
                    ?chain,
                    "eth_getLogs from burn id {next} failed, read ends: {e:?}"
                );
                break;
            }
            Err(e) => return Err(lag_or_call(e, &format!("eth_getLogs from burn id {next}"))),
        };
        let burns = match check_batch(
            &ids,
            &logs,
            v.deployment.1,
            from_block,
            read.to_block,
            min_block,
        ) {
            Ok(burns) => burns,
            Err(e) if above => {
                info!(
                    ?chain,
                    "logs from burn id {next} fail their checks, read ends: {e:?}"
                );
                break;
            }
            Err(e) => return Err(Fail::Lag(format!("logs from burn id {next}: {e:?}"))),
        };
        let now = read_state(|s| s.env.now_nanos());
        let mut records = vec![];
        for (log, burn) in &burns {
            min_block = log.block_number;
            if log.block_number <= read.save_up_to && !above {
                records.push(to_record(v.cfg.chain, v.deployment.1, log, burn, now));
            } else {
                above = true;
                unsaved = unsaved.saturating_add(burn.amount);
            }
        }
        // `v` stays the chain as this scrape left it: a commit applies nothing if another
        // scrape moved the chain
        let count = commit_burns(chain, &v, records)?;
        *saved += count;
        v.chain.next_burn_id += count;
        next = end;
    }
    let all_read = next >= read.end_burn_id;
    commit(chain, &v, |c| {
        if above || all_read {
            c.last_scraped_block = read.save_up_to;
        }
        if all_read {
            c.supply = Some(SupplyReading {
                block: read.to_block,
                total_supply: read.total_supply.saturating_add(unsaved),
            });
        }
        Ok(())
    })
}

fn note_head(chain: EvmChain, confirmed_head: u64) {
    mutate_state(|s| {
        let now = s.env.now_nanos();
        check_stale_cursor(&mut s.data.bridge, chain, confirmed_head, now);
    });
}

/// The chain's state now, if it is where `v` saw it. After the job lease runs out, a second
/// scrape of the same chain can move it while this one waits for an answer.
fn current<'a>(bridge: &'a mut BridgeState, v: &View) -> Result<&'a mut ChainState, Fail> {
    match bridge.chains.get_mut(&v.deployment) {
        Some(c)
            if c.start_block == v.chain.start_block
                && c.last_scraped_block == v.chain.last_scraped_block
                && c.next_burn_id == v.chain.next_burn_id
                && c.window == v.chain.window
                && c.stopped == v.chain.stopped =>
        {
            Ok(c)
        }
        _ => Err(Fail::Skip),
    }
}

fn stop_alert(bridge: &mut BridgeState, chain: EvmChain, reason: &str, now: u64) {
    bridge.push_alert(
        now,
        Severity::Critical,
        format!("{chain:?} stopped: {reason}"),
    );
}

/// Applies one answer in one synchronous step. An `Err` from `apply` stops the chain, with a
/// Critical alert.
fn commit(
    chain: EvmChain,
    v: &View,
    apply: impl FnOnce(&mut ChainState) -> Result<(), StopReason>,
) -> Result<(), Fail> {
    mutate_state(|s| {
        let now = s.env.now_nanos();
        let bridge = &mut s.data.bridge;
        let c = current(bridge, v)?;
        let before = (c.last_scraped_block, c.next_burn_id);
        match apply(c) {
            Ok(()) => {
                track_cursor(c, before, now);
                Ok(())
            }
            Err(reason) => {
                stop_alert(bridge, chain, &reason, now);
                Err(Fail::Skip)
            }
        }
    })
}

/// Saves checked burns, the next ids in order, in one synchronous step: the records, the queue,
/// the next burn id and the supply reading move together or not at all. Returns how many were
/// saved.
///
/// The supply reading counts every burn at or below its block that was not saved when it was
/// taken, as unsaved. Such a burn saved now goes into the unminted total, so it leaves the
/// reading, or the guard counts it twice (audit A5). A burn after the reading's block stays in
/// it: the reading counts it if its GLDT was there at the reading's block, but not if it was
/// claimed after, and taking it off would then make the guard see less than the truth. Only a
/// scrape with more new burns than it reads in one go keeps the reading, until a scrape reads
/// every id.
fn commit_burns(chain: EvmChain, v: &View, records: Vec<InboundRecord>) -> Result<u64, Fail> {
    if records.is_empty() {
        return Ok(0);
    }
    mutate_state(|s| {
        let now = s.env.now_nanos();
        let bridge = &mut s.data.bridge;
        let c = current(bridge, v)?;
        let in_order = records
            .iter()
            .zip(c.next_burn_id..)
            .all(|(r, want)| r.burn_id == want);
        if !in_order {
            return Err(Fail::Call(format!(
                "burns to save are not the next ids from {}",
                c.next_burn_id
            )));
        }
        // a saved burn is never saved again; only a ChainReset that moved the cursor back
        // over saved burns gets here
        let saved_before = records
            .iter()
            .find(|r| with_inbound(|m| m.contains_key(&(v.deployment, r.burn_id))));
        if let Some(r) = saved_before {
            let reason = format!(
                "burn id {} is already saved, the cursor must not move back over saved burns",
                r.burn_id
            );
            c.stopped = Some(reason.clone());
            stop_alert(bridge, chain, &reason, now);
            return Err(Fail::Skip);
        }
        let before = (c.last_scraped_block, c.next_burn_id);
        let count = records.len() as u64;
        c.next_burn_id = c.next_burn_id.saturating_add(count);
        track_cursor(c, before, now);
        if let Some(reading) = c.supply.as_mut() {
            let unsaved = records
                .iter()
                .filter(|r| r.block_number <= reading.block)
                .fold(U256::ZERO, |sum, r| sum.saturating_add(r.amount));
            match reading.total_supply.checked_sub(unsaved) {
                Some(rest) => reading.total_supply = rest,
                // cannot happen: the reading added every burn at or below its block that was not
                // saved. Kept as it is, the guard counts more, never less
                None => error!(
                    ?chain,
                    reading = %reading.total_supply,
                    %unsaved,
                    "the supply reading is below the unsaved burns it counted"
                ),
            }
        }
        save_burns(bridge, v.deployment, records);
        Ok(count)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::alerts::FAILED_TICKS_ALERT;
    use crate::bridge::config::test_fixtures::{chain_config, configured_state};
    use crate::bridge::evm::abi::{BridgeInfo, RawLog, BURNED_TO_ICP_TOPIC};
    use crate::bridge::evm::address::parse_address;
    use crate::bridge::evm::principal::encode_icp_principal;
    use crate::bridge::inbound::{evm_side, guard_holds};
    use crate::bridge::rpc::{EvmReader, RpcError};
    use crate::bridge::stable::{with_inbound, with_queue};
    use crate::bridge::state::{BridgeState, ChainState, EvmSigner, SupplyReading, Window};
    use crate::bridge::test_state::install;
    use crate::state::{mutate_state, read_state, RuntimeState};
    use alloy_primitives::U256;
    use async_trait::async_trait;
    use candid::Principal;
    use futures::executor::block_on;
    use gldt_swap_common::bridge::{ChainConfig, EvmChain, InboundStatus, Severity};
    use icrc_ledger_types::icrc1::account::Account;
    use std::cell::RefCell;

    /// Base in the tests: 12 confirmations, so the base margin is 6 blocks (half of them).
    const CHAIN: EvmChain = EvmChain::Base;
    const MARGIN: u64 = 6;
    const CONF: u64 = 12;
    const ADMIN: [u8; 20] = [0xAD; 20];
    const CLAIMS: [u8; 20] = [0xC1; 20];
    const FROM: [u8; 20] = [0xF0; 20];
    /// The burn id the open chains of the tests expect next.
    const NEXT: u64 = 7;

    fn cfg() -> ChainConfig {
        read_state(|s| s.data.bridge.chain_config(CHAIN).cloned()).unwrap()
    }

    fn token() -> [u8; 20] {
        parse_address(&chain_config(CHAIN).token).unwrap()
    }

    fn deployment() -> Deployment {
        (chain_config(CHAIN).chain_id, token())
    }

    fn info(next_burn_id: u64, total_supply: U256) -> BridgeInfo {
        BridgeInfo {
            next_burn_id,
            total_supply,
            owner: token(),
            admin_signer: ADMIN,
            icp_signer: CLAIMS,
        }
    }

    fn gldt(n: u64) -> U256 {
        U256::from(n) * U256::from(100_000_000u64)
    }

    /// The supply before the fake chain's burns.
    fn supply0() -> U256 {
        gldt(1_000)
    }

    /// A started chain whose cursor is at `block`, expecting burn id [NEXT].
    fn open_chain(block: u64) -> ChainState {
        ChainState {
            start_block: Some(50),
            last_scraped_block: block,
            next_burn_id: NEXT,
            supply: Some(SupplyReading {
                block,
                total_supply: supply0(),
            }),
            cursor_moved_at: Some(0),
            ..Default::default()
        }
    }

    fn recipient() -> Account {
        Account {
            owner: Principal::from_slice(&[7; 29]),
            subaccount: None,
        }
    }

    /// The `BurnedToIcp` log of `burn_id`, in a transaction of its own unless two burns share
    /// a block (they then share the transaction hash).
    fn burn_log(burn_id: u64, block: u64, amount: U256) -> RawLog {
        let mut data = Vec::with_capacity(96);
        data.extend_from_slice(&encode_icp_principal(&recipient().owner));
        data.extend_from_slice(&[0u8; 32]);
        data.extend_from_slice(&amount.to_be_bytes::<32>());
        let mut id_word = [0u8; 32];
        id_word[24..].copy_from_slice(&burn_id.to_be_bytes());
        let mut from_word = [0u8; 32];
        from_word[12..].copy_from_slice(&FROM);
        let mut tx_hash = [0u8; 32];
        tx_hash[24..].copy_from_slice(&block.to_be_bytes());
        RawLog {
            address: token(),
            topics: vec![BURNED_TO_ICP_TOPIC, id_word, from_word],
            data,
            block_number: block,
            tx_hash,
            log_index: burn_id,
            removed: false,
        }
    }

    /// Burns of 1 GLDT from id [NEXT] on, one in each of `blocks`.
    fn burns_at(blocks: &[u64]) -> Vec<RawLog> {
        blocks
            .iter()
            .zip(NEXT..)
            .map(|(block, id)| burn_log(id, *block, gldt(1)))
            .collect()
    }

    fn log_burn_id(log: &RawLog) -> u64 {
        u64::from_be_bytes(log.topics[1][24..].try_into().unwrap())
    }

    fn log_amount(log: &RawLog) -> U256 {
        U256::from_be_slice(&log.data[64..96])
    }

    /// One EVM chain as the head endpoint and both providers show it. The token made the burns
    /// in `logs` from id [NEXT] on, after [supply0] was minted: `bridgeInfo()` at a block counts
    /// the burns up to it. The providers have the blocks up to `chain_head`. They return the logs
    /// of the asked ids newest first, as a provider may.
    struct FakeReader {
        /// What the head endpoint reports.
        head: RefCell<Result<u64, RpcError>>,
        chain_head: RefCell<u64>,
        logs: RefCell<Vec<RawLog>>,
        /// `bridgeInfo()` at every block, instead of the count of `logs`.
        info: RefCell<Option<BridgeInfo>>,
        /// The providers answer a call at a block they do not have from their newest block
        /// instead of refusing it, as no node tested does.
        clamps: RefCell<bool>,
        /// No Multicall3 on the chain: its call returns nothing Multicall3 would.
        no_multicall: RefCell<bool>,
        /// `bridgeInfo()` inside Multicall3 does not decode: no GLDT token at the address.
        not_a_token: RefCell<bool>,
        /// `bridgeInfo()` inside Multicall3 reverts.
        reverts: RefCell<bool>,
        /// The providers' logs miss the burns in blocks after this one, as an index behind its
        /// node's newest blocks does.
        logs_up_to: RefCell<Option<u64>>,
        /// This `burn_logs` call fails, counted from 1.
        fail_logs_call: RefCell<Option<usize>>,
        calls: RefCell<Vec<String>>,
    }

    impl FakeReader {
        fn new(head: u64) -> Self {
            Self {
                head: RefCell::new(Ok(head)),
                chain_head: RefCell::new(head),
                logs: RefCell::new(vec![]),
                info: RefCell::new(None),
                clamps: RefCell::new(false),
                no_multicall: RefCell::new(false),
                not_a_token: RefCell::new(false),
                reverts: RefCell::new(false),
                logs_up_to: RefCell::new(None),
                fail_logs_call: RefCell::new(None),
                calls: RefCell::new(vec![]),
            }
        }

        fn with_logs(self, logs: Vec<RawLog>) -> Self {
            *self.logs.borrow_mut() = logs;
            self
        }

        fn with_info(self, info: BridgeInfo) -> Self {
            *self.info.borrow_mut() = Some(info);
            self
        }

        /// The providers' newest block is `block`, whatever the head endpoint reports.
        fn with_chain_head(self, block: u64) -> Self {
            *self.chain_head.borrow_mut() = block;
            self
        }

        /// The chain and the head endpoint move on to `head`.
        fn move_to(&self, head: u64) {
            *self.head.borrow_mut() = Ok(head);
            *self.chain_head.borrow_mut() = head;
        }

        fn calls(&self) -> Vec<String> {
            self.calls.borrow().clone()
        }

        fn clear_calls(&self) {
            self.calls.borrow_mut().clear();
        }

        /// `bridgeInfo()` at `block` on this chain.
        fn info_at(&self, block: u64) -> BridgeInfo {
            if let Some(info) = self.info.borrow().clone() {
                return info;
            }
            let logs = self.logs.borrow();
            let made: Vec<&RawLog> = logs.iter().filter(|l| l.block_number <= block).collect();
            let burned = made.iter().fold(U256::ZERO, |sum, l| sum + log_amount(l));
            info(NEXT + made.len() as u64, supply0() - burned)
        }

        /// The block a call at `block` runs in, or the error of a node that does not have it.
        fn run_at(&self, block: u64) -> Result<u64, RpcError> {
            let newest = *self.chain_head.borrow();
            match block > newest {
                true if *self.clamps.borrow() => Ok(newest),
                true => Err(RpcError::Failed("eth_call: header not found".into())),
                false => Ok(block),
            }
        }
    }

    #[async_trait(?Send)]
    impl EvmReader for FakeReader {
        async fn head_block(&self, chain: &ChainConfig) -> Result<u64, RpcError> {
            assert_eq!(chain.chain, CHAIN);
            self.calls.borrow_mut().push("head".to_string());
            self.head.borrow().clone()
        }

        async fn block_and_info(
            &self,
            chain: &ChainConfig,
            block: u64,
        ) -> Result<BlockAndInfo, RpcError> {
            assert_eq!(chain.chain, CHAIN);
            self.calls
                .borrow_mut()
                .push(format!("block_and_info {block}"));
            if *self.no_multicall.borrow() {
                return Err(RpcError::BadAnswer(
                    "bad Multicall3 tryBlockAndAggregate() return".into(),
                ));
            }
            let ran_in = self.run_at(block)?;
            let info = if *self.not_a_token.borrow() {
                Err(InfoError::BadReturn("bad bridgeInfo() return".to_string()))
            } else if *self.reverts.borrow() {
                Err(InfoError::Reverted)
            } else {
                Ok(self.info_at(ran_in))
            };
            Ok(BlockAndInfo {
                block: ran_in,
                info,
            })
        }

        async fn burn_logs(
            &self,
            chain: &ChainConfig,
            from_block: u64,
            to_block: u64,
            ids: &[u64],
        ) -> Result<Vec<RawLog>, RpcError> {
            assert_eq!(chain.chain, CHAIN);
            let n = {
                let mut calls = self.calls.borrow_mut();
                calls.push(format!(
                    "burn_logs {from_block}..={to_block} ids {}..={}",
                    ids[0],
                    ids[ids.len() - 1]
                ));
                calls.iter().filter(|c| c.starts_with("burn_logs")).count()
            };
            if *self.fail_logs_call.borrow() == Some(n) {
                return Err(RpcError::Failed(
                    "eth_getLogs: the providers disagree".into(),
                ));
            }
            if to_block > *self.chain_head.borrow() {
                return Err(RpcError::Failed(
                    "eth_getLogs: block range extends beyond current head block".into(),
                ));
            }
            let up_to = self.logs_up_to.borrow().unwrap_or(u64::MAX);
            Ok(self
                .logs
                .borrow()
                .iter()
                .filter(|log| ids.contains(&log_burn_id(log)))
                .filter(|log| (from_block..=to_block).contains(&log.block_number))
                .filter(|log| log.block_number <= up_to)
                .rev()
                .cloned()
                .collect())
        }
    }

    /// The canister state with the test config, both signers loaded, and empty maps.
    fn setup() {
        let mut bridge = configured_state();
        bridge.claims_signer = Some(EvmSigner {
            public_key: vec![],
            address: CLAIMS,
        });
        bridge.admin_signer = Some(EvmSigner {
            public_key: vec![],
            address: ADMIN,
        });
        let mut state = RuntimeState::default();
        state.data.bridge = bridge;
        install(state);
    }

    fn setup_chain(chain: ChainState) {
        setup();
        mutate_state(|s| *s.data.bridge.chain_state_mut(CHAIN).unwrap() = chain);
    }

    /// The test chain with mainnet-like settings.
    fn set_confirmations(confirmations: u64) {
        mutate_state(|s| {
            let config = s.data.bridge.config.as_mut().unwrap();
            let chain = config.chains.iter_mut().find(|c| c.chain == CHAIN).unwrap();
            chain.confirmations = confirmations;
        });
    }

    fn bridge() -> BridgeState {
        read_state(|s| s.data.bridge.clone())
    }

    fn chain_state() -> ChainState {
        bridge().chain_state(CHAIN).cloned().unwrap()
    }

    /// The burn ids in the mint queue, in queue order.
    fn queued_ids() -> Vec<u64> {
        with_queue(|q| {
            q.iter()
                .map(|entry| {
                    let (dep, id) = entry.value();
                    assert_eq!(dep, deployment());
                    id
                })
                .collect()
        })
    }

    fn critical_alerts() -> Vec<String> {
        bridge()
            .alerts
            .into_iter()
            .filter(|a| a.severity == Severity::Critical)
            .map(|a| a.message)
            .collect()
    }

    fn tick(reader: &FakeReader) -> u64 {
        block_on(run_tick(reader, CHAIN))
    }

    // ---- the first tick ----

    #[test]
    fn first_tick_starts_the_confirmations_below_the_block_it_reads() {
        setup();
        let reader = FakeReader::new(1_000).with_info(info(0, U256::ZERO));
        assert_eq!(tick(&reader), 0);
        assert_eq!(reader.calls(), vec!["head", "block_and_info 994"]);
        let chain = chain_state();
        assert_eq!(chain.start_block, Some(982));
        assert_eq!(chain.last_scraped_block, 982);
        assert_eq!(chain.next_burn_id, 0);
        assert_eq!(
            chain.supply,
            Some(SupplyReading {
                block: 994,
                total_supply: U256::ZERO,
            })
        );
        assert_eq!(chain.failed_ticks, 0);
        assert!(chain.last_ok_at.is_some());
    }

    #[test]
    fn first_tick_stops_on_nonzero_burn_id_supply_or_signer_mismatch() {
        let mut other_signer = info(0, U256::ZERO);
        other_signer.icp_signer = [0x99; 20];
        for (bad, why) in [
            (info(3, U256::ZERO), "nextBurnId is 3"),
            (info(0, gldt(1)), "totalSupply is"),
            (other_signer, "icpSigner is"),
        ] {
            setup();
            let reader = FakeReader::new(1_000).with_info(bad);
            tick(&reader);
            let chain = chain_state();
            let reason = chain.stopped.unwrap();
            assert!(reason.contains(why), "{reason}");
            assert!(reason.contains("first tick at block 994"), "{reason}");
            assert_eq!(chain.start_block, None);
            assert_eq!(critical_alerts().len(), 1);
        }
    }

    #[test]
    fn first_tick_with_no_token_at_the_address_stops_the_chain() {
        setup();
        let reader = FakeReader::new(1_000);
        *reader.not_a_token.borrow_mut() = true;
        tick(&reader);
        let reason = chain_state().stopped.unwrap();
        assert!(reason.contains("check the token address"), "{reason}");
    }

    /// A `bridgeInfo()` that reverts, as a token not set up yet may, fails the first tick, which
    /// runs again; the chain does not stop.
    #[test]
    fn first_tick_with_a_reverting_token_fails_and_runs_again() {
        setup();
        let reader = FakeReader::new(1_000).with_info(info(0, U256::ZERO));
        *reader.reverts.borrow_mut() = true;
        tick(&reader);
        let chain = chain_state();
        assert_eq!(chain.stopped, None);
        assert_eq!(chain.start_block, None);
        assert_eq!(chain.failed_ticks, 1);
        assert!(chain.last_error.unwrap().contains("reverted"));

        *reader.reverts.borrow_mut() = false;
        tick(&reader);
        assert_eq!(chain_state().start_block, Some(982));
    }

    /// An answer that is not Multicall3's is no token problem: the tick fails with a critical
    /// alert, and the chain does not stop.
    #[test]
    fn first_tick_without_multicall3_fails_and_alerts_without_stopping() {
        setup();
        let reader = FakeReader::new(1_000);
        *reader.no_multicall.borrow_mut() = true;
        tick(&reader);
        let chain = chain_state();
        assert_eq!(chain.stopped, None);
        assert_eq!(chain.start_block, None);
        assert_eq!(chain.failed_ticks, 1);
        assert_eq!(chain.lag_blocks, 0);
        let alerts = critical_alerts();
        assert_eq!(alerts.len(), 1);
        assert!(
            alerts[0].contains("not Multicall3's answer"),
            "{}",
            alerts[0]
        );
    }

    #[test]
    fn first_tick_waits_for_the_signer_keys_without_calling_out() {
        setup();
        mutate_state(|s| s.data.bridge.admin_signer = None);
        let reader = FakeReader::new(1_000);
        tick(&reader);
        assert!(reader.calls().is_empty());
        let chain = chain_state();
        assert_eq!(chain.last_error.as_deref(), Some(WAITING_FOR_SIGNERS));
        assert_eq!(chain.failed_ticks, 0);
    }

    #[test]
    fn first_tick_fails_while_the_head_is_below_the_confirmations_and_the_margin() {
        setup();
        let reader = FakeReader::new(CONF + MARGIN - 1);
        tick(&reader);
        assert_eq!(reader.calls(), vec!["head"]);
        let chain = chain_state();
        assert_eq!(chain.start_block, None);
        assert_eq!(chain.failed_ticks, 1);
        assert!(chain
            .last_error
            .unwrap()
            .contains("below the 12 confirmations"));
    }

    // ---- scrapes with no new burn ----

    /// One call: `bridgeInfo()` at `head - margin`, which names its block; the cursor moves the
    /// confirmations below it, however far that is.
    #[test]
    fn a_scrape_with_no_new_burn_makes_one_call_and_moves_to_the_confirmed_block() {
        for (cursor, head) in [(900, 1_000), (100, 50_000)] {
            setup_chain(open_chain(cursor));
            let reader = FakeReader::new(head);
            assert_eq!(tick(&reader), 0);
            let read = head - MARGIN;
            assert_eq!(
                reader.calls(),
                vec!["head".to_string(), format!("block_and_info {read}")]
            );
            let chain = chain_state();
            assert_eq!(chain.last_scraped_block, read - CONF);
            assert_eq!(
                chain.supply,
                Some(SupplyReading {
                    block: read,
                    total_supply: supply0(),
                })
            );
            assert_eq!(chain.failed_ticks, 0);
        }
    }

    /// While no block past the cursor can have its confirmations, a scrape asks only the head
    /// and records nothing: no failure, and no success either.
    #[test]
    fn a_scrape_with_nothing_to_confirm_only_asks_the_head() {
        setup_chain(open_chain(982));
        let reader = FakeReader::new(1_000);
        tick(&reader);
        assert_eq!(reader.calls(), vec!["head"]);
        let chain = chain_state();
        assert_eq!(chain, open_chain(982));
    }

    #[test]
    fn a_stopped_chain_makes_no_call() {
        let mut chain = open_chain(900);
        chain.stopped = Some("deep reorg".to_string());
        setup_chain(chain.clone());
        let reader = FakeReader::new(1_000);
        tick(&reader);
        assert!(reader.calls().is_empty());
        assert_eq!(chain_state(), chain);
    }

    // ---- scrapes with burns ----

    /// Two calls: the burn count at the block read, then the logs from the block after the
    /// cursor to it. Burns with their confirmations are saved; a burn in the newest
    /// confirmations blocks waits for the next scrape. The supply reading counts exactly the
    /// saved burns as burned.
    #[test]
    fn a_scrape_with_burns_makes_two_calls_and_saves_the_confirmed_ones() {
        setup_chain(open_chain(900));
        let reader = FakeReader::new(1_000).with_logs(burns_at(&[950, 990]));
        assert_eq!(tick(&reader), 1);
        assert_eq!(
            reader.calls(),
            vec![
                "head",
                "block_and_info 994",
                "burn_logs 901..=994 ids 7..=8"
            ]
        );
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 982);
        assert_eq!(chain.next_burn_id, 8);
        assert_eq!(queued_ids(), vec![7]);
        // at block 994 both burns are made; the second is not saved, so it counts as unburned
        assert_eq!(
            chain.supply,
            Some(SupplyReading {
                block: 994,
                total_supply: supply0() - gldt(1),
            })
        );

        // the next scrape saves the second burn, now confirmed
        reader.clear_calls();
        reader.move_to(1_020);
        assert_eq!(tick(&reader), 1);
        assert_eq!(
            reader.calls(),
            vec![
                "head",
                "block_and_info 1014",
                "burn_logs 983..=1014 ids 8..=8"
            ]
        );
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 1_002);
        assert_eq!(chain.next_burn_id, 9);
        assert_eq!(queued_ids(), vec![7, 8]);
        assert_eq!(
            chain.supply,
            Some(SupplyReading {
                block: 1_014,
                total_supply: supply0() - gldt(2),
            })
        );
    }

    /// The supply guard's EVM side is the supply readings plus the unminted burns. After a scrape
    /// that leaves a burn unsaved it equals the truth, never less.
    #[test]
    fn the_supply_guard_never_sees_less_than_the_truth_after_unsaved_burns() {
        setup_chain(open_chain(900));
        mutate_state(|s| s.data.bridge.unminted_e8s = U256::ZERO);
        let reader = FakeReader::new(1_000).with_logs(burns_at(&[950, 990, 991]));
        tick(&reader);
        // truth: 1000 GLDT minted on the chain; 3 burned there, 1 of them saved for minting
        let side = bridge();
        let ethereum = side
            .chain_state(EvmChain::Ethereum)
            .and_then(|c| c.supply.clone())
            .map_or(U256::ZERO, |r| r.total_supply);
        assert_eq!(evm_side(&side, side.unminted_e8s) - ethereum, supply0());
    }

    /// Audit A5: a scrape whose first batch holds an unconfirmed burn reads the ids after it
    /// too, and takes a new reading. Stopping there kept the old reading, which still held the
    /// saved burns the unminted total now counts too: the guard held every mint.
    #[test]
    fn burns_saved_after_the_supply_reading_count_once() {
        setup_chain(open_chain(900));
        mutate_state(|s| s.data.bridge.unminted_e8s = U256::ZERO);
        // 40 confirmed burns, then 20 in the newest blocks: the first batch, ids 7 to 56, holds
        // an unconfirmed one, and the second, ids 57 to 66, is read for its amounts
        let blocks: Vec<u64> = [vec![950; 40], vec![990; 20]].concat();
        let reader = FakeReader::new(1_000).with_logs(burns_at(&blocks));
        assert_eq!(tick(&reader), 40);
        assert_eq!(chain_state().next_burn_id, NEXT + 40);
        assert_eq!(
            reader
                .calls()
                .iter()
                .filter(|c| c.starts_with("burn_logs"))
                .count(),
            2
        );
        assert_eq!(chain_state().supply.unwrap().block, 994);

        // truth: 1000 GLDT minted on the chain; 60 burned there, 40 of them saved for minting
        let side = bridge();
        let ethereum = side
            .chain_state(EvmChain::Ethereum)
            .and_then(|c| c.supply.clone())
            .map_or(U256::ZERO, |r| r.total_supply);
        assert_eq!(evm_side(&side, side.unminted_e8s) - ethereum, supply0());
        let bridged_out: u128 = (supply0() + ethereum).to();
        mutate_state(|s| s.data.bridge.bridged_out = bridged_out);
        assert!(!guard_holds(&bridge(), bridge().unminted_e8s));

        // the next scrape reads every id and takes a new reading: still the truth
        reader.move_to(1_020);
        assert_eq!(tick(&reader), 20);
        let side = bridge();
        assert_eq!(evm_side(&side, side.unminted_e8s) - ethereum, supply0());
    }

    /// A batch read only for its amounts, past the first burn that is not confirmed, fails: the
    /// reading ends, not the scrape. The burns saved stay, the cursor moves, and the supply
    /// reading stays as it was.
    #[test]
    fn a_failed_batch_past_the_confirmed_burns_ends_the_reading_only() {
        setup_chain(open_chain(900));
        let blocks: Vec<u64> = [vec![950; 40], vec![990; 20]].concat();
        let reader = FakeReader::new(1_000).with_logs(burns_at(&blocks));
        *reader.fail_logs_call.borrow_mut() = Some(2);
        assert_eq!(tick(&reader), 40);
        let chain = chain_state();
        assert_eq!(chain.next_burn_id, NEXT + 40);
        assert_eq!(chain.last_scraped_block, 982);
        assert_eq!(chain.failed_ticks, 0);
        assert_eq!(chain.supply, open_chain(900).supply);
    }

    /// A burn at or below the reading's block, not saved when the reading was taken, counts in
    /// it as unsaved. Once saved it leaves the reading, even when no new reading is taken.
    #[test]
    fn a_burn_unsaved_in_the_reading_leaves_it_once_saved() {
        setup_chain(open_chain(900));
        mutate_state(|s| s.data.bridge.unminted_e8s = U256::ZERO);
        let blocks: Vec<u64> = [vec![950, 990], vec![1_000; 60]].concat();
        let reader = FakeReader::new(1_000).with_logs(burns_at(&blocks));
        assert_eq!(tick(&reader), 1);
        assert_eq!(
            chain_state().supply,
            Some(SupplyReading {
                block: 994,
                total_supply: supply0() - gldt(1),
            })
        );

        // the next scrape saves the burn at block 990 and 49 at block 1000, then its second logs
        // call fails: no new reading
        reader.clear_calls();
        reader.move_to(1_020);
        *reader.fail_logs_call.borrow_mut() = Some(2);
        assert_eq!(tick(&reader), 50);
        assert_eq!(
            chain_state().supply,
            Some(SupplyReading {
                block: 994,
                total_supply: supply0() - gldt(2),
            })
        );
        // truth: 1000 GLDT minted on the chain, 62 burned, 51 saved. The 49 saved after block
        // 994 count twice until a new reading: the guard sees more, never less
        let side = bridge();
        let ethereum = side
            .chain_state(EvmChain::Ethereum)
            .and_then(|c| c.supply.clone())
            .map_or(U256::ZERO, |r| r.total_supply);
        assert_eq!(
            evm_side(&side, side.unminted_e8s) - ethereum,
            supply0() + gldt(49)
        );
    }

    /// A burn after the reading's block may burn GLDT claimed after it, which the reading never
    /// counted. Taking such a burn off the reading would make the guard see less than the truth,
    /// and miss GLDT made on the chain after the reading and burned before the next one.
    #[test]
    fn burns_after_the_supply_reading_stay_in_it() {
        // 1 GLDT is claimed after block 100: the reading there is 1 below the supply after
        let mut chain = open_chain(100);
        chain.supply = Some(SupplyReading {
            block: 100,
            total_supply: supply0() - gldt(1),
        });
        setup_chain(chain);
        mutate_state(|s| s.data.bridge.unminted_e8s = U256::ZERO);
        let blocks: Vec<u64> = (0..120).map(|i| 200 + i).collect();
        let reader = FakeReader::new(400).with_logs(burns_at(&blocks));
        *reader.fail_logs_call.borrow_mut() = Some(2);
        assert_eq!(tick(&reader), 50);
        // truth: 1000 GLDT on the chain after the claim, 120 burned, 50 saved
        let side = bridge();
        let ethereum = side
            .chain_state(EvmChain::Ethereum)
            .and_then(|c| c.supply.clone())
            .map_or(U256::ZERO, |r| r.total_supply);
        assert!(evm_side(&side, side.unminted_e8s) - ethereum >= supply0());
    }

    #[test]
    fn burns_all_in_the_newest_blocks_move_the_cursor_and_save_nothing() {
        setup_chain(open_chain(900));
        let reader = FakeReader::new(1_000).with_logs(burns_at(&[985, 990]));
        assert_eq!(tick(&reader), 0);
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 982);
        assert_eq!(chain.next_burn_id, NEXT);
        assert_eq!(chain.supply.unwrap().total_supply, supply0());
    }

    #[test]
    fn records_carry_the_log_and_the_decoded_burn() {
        setup_chain(open_chain(900));
        let reader = FakeReader::new(1_000).with_logs(vec![burn_log(NEXT, 950, gldt(4))]);
        tick(&reader);
        let record = with_inbound(|m| m.get(&(deployment(), NEXT))).unwrap();
        assert_eq!(record.chain, CHAIN);
        assert_eq!(record.burn_id, NEXT);
        assert_eq!(record.block_number, 950);
        assert_eq!(record.amount, gldt(4));
        assert_eq!(record.to, recipient());
        assert_eq!(record.evm_from, format_address(&FROM));
        assert_eq!(record.log_index, NEXT);
        assert_eq!(record.status, InboundStatus::Queued);
        assert_eq!(bridge().unminted_e8s, gldt(4));
    }

    /// 120 burns in 3 batches of 50, returned newest first: saved in id order.
    #[test]
    fn burns_across_batches_are_saved_in_order() {
        setup_chain(open_chain(100));
        let blocks: Vec<u64> = (0..120).map(|i| 200 + i / 3).collect();
        let reader = FakeReader::new(400).with_logs(burns_at(&blocks));
        assert_eq!(tick(&reader), 120);
        let logs_calls: Vec<String> = reader
            .calls()
            .into_iter()
            .filter(|c| c.starts_with("burn_logs"))
            .collect();
        assert_eq!(
            logs_calls,
            vec![
                "burn_logs 101..=394 ids 7..=56",
                "burn_logs 101..=394 ids 57..=106",
                "burn_logs 101..=394 ids 107..=126",
            ]
        );
        assert_eq!(queued_ids(), (NEXT..NEXT + 120).collect::<Vec<_>>());
        assert_eq!(chain_state().last_scraped_block, 382);
    }

    /// A scrape reads at most [MAX_BATCHES_PER_TICK] batches. With more burns the cursor stays:
    /// later burns may be at or below the confirmed block. The supply reading stays at its block,
    /// with the saved burns after it, which the unminted total now counts too: the guard sees
    /// more than the truth, never less, until a scrape reads every id.
    #[test]
    fn a_scrape_reads_a_bounded_number_of_batches() {
        setup_chain(open_chain(100));
        let total = (MAX_BATCHES_PER_TICK as u64 + 2) * 50;
        let blocks: Vec<u64> = (0..total).map(|i| 200 + i / 10).collect();
        let reader = FakeReader::new(400).with_logs(burns_at(&blocks));
        assert_eq!(tick(&reader), MAX_BATCHES_PER_TICK as u64 * 50);
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 100);
        assert_eq!(chain.next_burn_id, NEXT + MAX_BATCHES_PER_TICK as u64 * 50);
        assert_eq!(
            chain.supply,
            Some(SupplyReading {
                block: 100,
                total_supply: supply0(),
            })
        );

        reader.clear_calls();
        reader.move_to(410);
        assert_eq!(tick(&reader), 100);
        let chain = chain_state();
        assert_eq!(chain.next_burn_id, NEXT + total);
        assert_eq!(chain.last_scraped_block, 392);
        assert_eq!(queued_ids(), (NEXT..NEXT + total).collect::<Vec<_>>());
    }

    /// A logs call fails after a batch was saved: the saved burns stay, the cursor stays, the
    /// supply reading stays as it was, and the next scrape goes on from the next id.
    #[test]
    fn a_failed_logs_call_keeps_the_saved_batches_and_the_next_scrape_goes_on() {
        setup_chain(open_chain(100));
        let blocks: Vec<u64> = (0..120).map(|i| 200 + i).collect();
        let reader = FakeReader::new(400).with_logs(burns_at(&blocks));
        *reader.fail_logs_call.borrow_mut() = Some(2);
        assert_eq!(tick(&reader), 50);
        let chain = chain_state();
        assert_eq!(chain.next_burn_id, NEXT + 50);
        assert_eq!(chain.last_scraped_block, 100);
        assert_eq!(chain.failed_ticks, 1);
        assert_eq!(
            chain.supply,
            Some(SupplyReading {
                block: 100,
                total_supply: supply0(),
            })
        );

        // the failure grew the margin by 6 blocks: the next scrape reads block 388
        *reader.fail_logs_call.borrow_mut() = None;
        reader.clear_calls();
        assert_eq!(tick(&reader), 70);
        assert_eq!(queued_ids(), (NEXT..NEXT + 120).collect::<Vec<_>>());
        assert_eq!(chain_state().last_scraped_block, 376);
    }

    // ---- the head and the providers ----

    /// Audit M.3: a head reported too high names a block the providers do not have. Nothing is
    /// read and nothing moves; the margin grows until the block read exists.
    #[test]
    fn a_head_reported_too_high_reads_nothing_until_the_block_exists() {
        setup_chain(open_chain(900));
        // the chain is at 1,000 with a burn in its newest block; the head says 1,012
        let reader = FakeReader::new(1_012)
            .with_chain_head(1_000)
            .with_logs(burns_at(&[1_000]));
        assert_eq!(tick(&reader), 0);
        assert_eq!(reader.calls(), vec!["head", "block_and_info 1006"]);
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 900);
        assert_eq!(chain.failed_ticks, 1);
        assert_eq!(chain.lag_blocks, MARGIN);

        // a 12 block margin reads block 1,000, which exists: the burn there is not confirmed
        reader.clear_calls();
        assert_eq!(tick(&reader), 0);
        assert_eq!(
            reader.calls(),
            vec![
                "head",
                "block_and_info 1000",
                "burn_logs 901..=1000 ids 7..=7"
            ]
        );
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 988);
        assert_eq!(chain.next_burn_id, NEXT);
        assert!(queued_ids().is_empty());
    }

    /// Providers that run a call at a block they do not have in their newest block instead name
    /// that block: nothing is read on their word, a critical alert is raised once a day, and the
    /// margin grows until they have the block.
    #[test]
    fn providers_answering_blocks_they_do_not_have_read_nothing_and_alert_once() {
        setup_chain(open_chain(900));
        let reader = FakeReader::new(1_030)
            .with_chain_head(1_000)
            .with_logs(burns_at(&[999]));
        *reader.clamps.borrow_mut() = true;
        assert_eq!(tick(&reader), 0);
        assert_eq!(reader.calls(), vec!["head", "block_and_info 1024"]);
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 900);
        assert_eq!(chain.failed_ticks, 1);
        assert!(chain
            .last_error
            .unwrap()
            .contains("the call at block 1024 ran in block 1000"));
        let alerts = critical_alerts();
        assert_eq!(alerts.len(), 1);
        assert!(
            alerts[0].contains("a block they do not have"),
            "{}",
            alerts[0]
        );

        // the head and the chain move on and the providers still lag: the alert is not repeated
        *reader.head.borrow_mut() = Ok(1_045);
        *reader.chain_head.borrow_mut() = 1_010;
        tick(&reader);
        assert_eq!(chain_state().failed_ticks, 2);
        assert_eq!(critical_alerts().len(), 1);

        // the providers catch up: block 1,027, 18 blocks below the head, is read, and the burn,
        // confirmed, is saved
        reader.move_to(1_045);
        assert_eq!(tick(&reader), 1);
        assert_eq!(queued_ids(), vec![NEXT]);
        assert_eq!(chain_state().failed_ticks, 0);
        assert_eq!(critical_alerts().len(), 1);
    }

    /// No Multicall3 on the chain: the scrape fails with a critical alert, and the margin stays.
    #[test]
    fn a_chain_without_multicall3_reads_nothing_and_alerts() {
        setup_chain(open_chain(900));
        let reader = FakeReader::new(1_000).with_logs(burns_at(&[950]));
        *reader.no_multicall.borrow_mut() = true;
        tick(&reader);
        assert_eq!(reader.calls(), vec!["head", "block_and_info 994"]);
        let chain = chain_state();
        assert_eq!(chain.failed_ticks, 1);
        assert_eq!(chain.lag_blocks, 0);
        assert_eq!(chain.last_scraped_block, 900);
        assert_eq!(critical_alerts().len(), 1);
    }

    /// Providers 20 blocks behind the head endpoint: the margin doubles from 6 until it is past
    /// 20, and stays while scrapes succeed. The fast blocks of Base do not stall the chain.
    #[test]
    fn providers_behind_the_head_endpoint_settle_the_margin() {
        setup_chain(open_chain(900));
        let reader = FakeReader::new(1_000).with_chain_head(980);
        let mut lags = vec![];
        for _ in 0..4 {
            tick(&reader);
            lags.push(chain_state().lag_blocks);
        }
        // 6 fails, 6 + 6 fails, 6 + 12 fails, 6 + 24 reads block 970
        assert_eq!(lags, vec![6, 12, 24, 24]);
        let chain = chain_state();
        assert_eq!(chain.failed_ticks, 0);
        assert_eq!(chain.last_scraped_block, 958);

        // the chain moves on with the providers still 20 behind: every scrape succeeds
        for head in [1_100, 1_200, 1_300] {
            reader.move_to(head);
            *reader.chain_head.borrow_mut() = head - 20;
            tick(&reader);
            let chain = chain_state();
            assert_eq!(chain.failed_ticks, 0);
            assert_eq!(chain.last_scraped_block, head - 30 - CONF);
            assert_eq!(chain.lag_blocks, 24);
        }
    }

    /// Logs that lag the providers' newest blocks miss a burn the count has: the logs fail their
    /// checks, nothing is saved, the margin grows, and a later scrape reads them all.
    #[test]
    fn logs_behind_the_newest_blocks_save_nothing_until_they_catch_up() {
        setup_chain(open_chain(900));
        let reader = FakeReader::new(1_000).with_logs(burns_at(&[950, 992]));
        *reader.logs_up_to.borrow_mut() = Some(990);
        assert_eq!(tick(&reader), 0);
        let chain = chain_state();
        assert_eq!(chain.next_burn_id, NEXT);
        assert_eq!(chain.last_scraped_block, 900);
        assert_eq!(chain.failed_ticks, 1);
        assert!(chain.last_error.unwrap().contains("Missing(8)"));
        assert_eq!(chain.lag_blocks, MARGIN);

        // with the larger margin the block read is 988, below the burn the logs miss
        assert_eq!(tick(&reader), 1);
        let chain = chain_state();
        assert_eq!(chain.next_burn_id, NEXT + 1);
        assert_eq!(chain.last_scraped_block, 976);
        assert_eq!(chain.failed_ticks, 0);
    }

    #[test]
    fn the_margin_grows_to_its_cap_and_eases_an_hour_after() {
        let base = chain_config(EvmChain::Base);
        let mut eth = chain_config(EvmChain::Ethereum);
        assert_eq!(base_margin(&base), 6);
        assert_eq!(base_margin(&eth), 2);
        let mut c = ChainState::default();
        let mut lags = vec![];
        for _ in 0..9 {
            raise_lag(&mut c, &base, 0);
            lags.push(c.lag_blocks);
        }
        assert_eq!(lags, vec![6, 12, 24, 48, 96, 192, 384, 600, 600]);
        let mut c = ChainState::default();
        let mut lags = vec![];
        for _ in 0..4 {
            raise_lag(&mut c, &eth, 0);
            lags.push(c.lag_blocks);
        }
        assert_eq!(lags, vec![2, 4, 8, 10]);

        // halves once an hour passed since it was raised or halved
        ease_lag(&mut c, LAG_EASE_NANOS - 1);
        assert_eq!(c.lag_blocks, 10);
        ease_lag(&mut c, LAG_EASE_NANOS);
        assert_eq!(c.lag_blocks, 5);
        ease_lag(&mut c, LAG_EASE_NANOS + 1);
        assert_eq!(c.lag_blocks, 5);
        ease_lag(&mut c, 2 * LAG_EASE_NANOS);
        assert_eq!(c.lag_blocks, 2);

        // a chain with one confirmation still grows by a block at least
        eth.confirmations = 1;
        assert_eq!(base_margin(&eth), 0);
        let mut c = ChainState::default();
        raise_lag(&mut c, &eth, 0);
        assert_eq!(c.lag_blocks, 1);
    }

    /// A good scrape keeps a margin raised less than an hour ago (the unit test clock stands
    /// at 0; [ease_lag] itself is tested above).
    #[test]
    fn a_good_scrape_keeps_a_recent_margin() {
        let mut chain = open_chain(900);
        chain.lag_blocks = 24;
        chain.lag_raised_at = Some(0);
        setup_chain(chain);
        let reader = FakeReader::new(1_000);
        tick(&reader);
        assert_eq!(reader.calls(), vec!["head", "block_and_info 970"]);
        let chain = chain_state();
        assert_eq!(chain.lag_blocks, 24);
        assert_eq!(chain.last_scraped_block, 958);
    }

    #[test]
    fn five_failed_scrapes_raise_one_alert() {
        setup_chain(open_chain(900));
        let reader = FakeReader::new(1_000);
        *reader.head.borrow_mut() = Err(RpcError::Failed("head call: timeout".into()));
        for _ in 0..FAILED_TICKS_ALERT + 2 {
            tick(&reader);
        }
        let b = bridge();
        assert_eq!(b.alerts.len(), 1);
        assert!(b.alerts[0].message.contains("scrape ticks failed"));
        // a head that fails is no reason to read further back
        assert_eq!(chain_state().lag_blocks, 0);
    }

    // ---- far behind ----

    /// More blocks since the cursor than one logs call spans, with burns: the count at a block
    /// one span past the cursor, which the first call showed confirmed, tells which burns are in
    /// it. Three calls, and the cursor moves to that block.
    #[test]
    fn far_behind_with_burns_reads_one_span_at_a_time() {
        setup_chain(open_chain(100));
        let reader = FakeReader::new(10_000).with_logs(burns_at(&[300, 9_000]));
        assert_eq!(tick(&reader), 1);
        assert_eq!(
            reader.calls(),
            vec![
                "head",
                "block_and_info 9994",
                "block_and_info 600",
                "burn_logs 101..=600 ids 7..=7"
            ]
        );
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 600);
        assert_eq!(chain.next_burn_id, NEXT + 1);
        assert_eq!(
            chain.supply,
            Some(SupplyReading {
                block: 600,
                total_supply: supply0() - gldt(1),
            })
        );

        // no burn in the next span: the cursor moves one span with two calls
        reader.clear_calls();
        tick(&reader);
        assert_eq!(
            reader.calls(),
            vec!["head", "block_and_info 9994", "block_and_info 1100"]
        );
        assert_eq!(chain_state().last_scraped_block, 1_100);
    }

    /// A reader whose `bridgeInfo()` below block 9,000 counts 5 more burns than the chain has,
    /// as reads from two forks would.
    struct Forked(FakeReader);

    #[async_trait(?Send)]
    impl EvmReader for Forked {
        async fn head_block(&self, c: &ChainConfig) -> Result<u64, RpcError> {
            self.0.head_block(c).await
        }
        async fn block_and_info(&self, c: &ChainConfig, b: u64) -> Result<BlockAndInfo, RpcError> {
            let mut answer = self.0.block_and_info(c, b).await?;
            if let (true, Ok(info)) = (b < 9_000, answer.info.as_mut()) {
                info.next_burn_id += 5;
            }
            Ok(answer)
        }
        async fn burn_logs(
            &self,
            c: &ChainConfig,
            f: u64,
            t: u64,
            ids: &[u64],
        ) -> Result<Vec<RawLog>, RpcError> {
            self.0.burn_logs(c, f, t, ids).await
        }
    }

    /// The count one span past the cursor is at most the count at the later block read first;
    /// above it, the two reads came from two forks, and nothing is read.
    #[test]
    fn far_behind_with_a_count_above_the_later_one_fails() {
        setup_chain(open_chain(100));
        let forked = Forked(FakeReader::new(10_000).with_logs(burns_at(&[300])));
        assert_eq!(block_on(run_tick(&forked, CHAIN)), 0);
        let chain = chain_state();
        assert_eq!(chain.failed_ticks, 1);
        assert!(chain.last_error.unwrap().contains("two forks"));
        assert_eq!(chain.last_scraped_block, 100);
        assert_eq!(chain.next_burn_id, NEXT);
        assert!(queued_ids().is_empty());
    }

    /// Far behind, with a burn saved more than one span past the cursor (a window 2.1.2 left
    /// open, then the upgrade moved the cursor back): the count one span past the cursor is
    /// below the saved burns, so every burn up to there is saved. The cursor moves on a span a
    /// scrape and never stalls; the unsaved burn after them is saved once reached.
    #[test]
    fn far_behind_with_saved_burns_past_one_span_moves_on() {
        setup_chain(open_chain(300));
        let reader = FakeReader::new(800).with_logs(burns_at(&[700, 9_000]));
        assert_eq!(tick(&reader), 1);
        // the cursor goes back below the saved burn, as the upgrade after 2.1.2 may leave it
        mutate_state(|s| {
            s.data
                .bridge
                .chain_state_mut(CHAIN)
                .unwrap()
                .last_scraped_block = 100
        });
        reader.clear_calls();
        reader.move_to(10_000);
        assert_eq!(tick(&reader), 0);
        assert_eq!(
            reader.calls(),
            vec!["head", "block_and_info 9994", "block_and_info 600"]
        );
        let chain = chain_state();
        assert_eq!(chain.stopped, None);
        assert_eq!(chain.failed_ticks, 0);
        assert_eq!(chain.last_scraped_block, 600);
        let mut scrapes = 0;
        while chain_state().next_burn_id == NEXT + 1 {
            scrapes += 1;
            assert!(scrapes < 30);
            tick(&reader);
            assert_eq!(chain_state().failed_ticks, 0);
        }
        assert_eq!(queued_ids(), vec![NEXT, NEXT + 1]);
        assert_eq!(chain_state().stopped, None);
    }

    /// Another scrape saves burns while this one waits on its read one span past the cursor:
    /// this one commits nothing, and does not take its lower count for a reorg.
    #[test]
    fn far_behind_a_scrape_that_another_overtook_commits_nothing() {
        struct Overtaken(FakeReader);
        #[async_trait(?Send)]
        impl EvmReader for Overtaken {
            async fn head_block(&self, c: &ChainConfig) -> Result<u64, RpcError> {
                self.0.head_block(c).await
            }
            async fn block_and_info(
                &self,
                c: &ChainConfig,
                b: u64,
            ) -> Result<BlockAndInfo, RpcError> {
                if b == 600 {
                    // the other scrape saved burns 7 and 8
                    mutate_state(|s| {
                        let chain = s.data.bridge.chain_state_mut(CHAIN).unwrap();
                        chain.next_burn_id = NEXT + 2;
                        chain.last_scraped_block = 400;
                    });
                }
                self.0.block_and_info(c, b).await
            }
            async fn burn_logs(
                &self,
                c: &ChainConfig,
                f: u64,
                t: u64,
                ids: &[u64],
            ) -> Result<Vec<RawLog>, RpcError> {
                self.0.burn_logs(c, f, t, ids).await
            }
        }
        setup_chain(open_chain(100));
        let reader = Overtaken(FakeReader::new(10_000).with_logs(burns_at(&[300, 350, 9_000])));
        assert_eq!(block_on(run_tick(&reader, CHAIN)), 0);
        let chain = chain_state();
        assert_eq!(chain.stopped, None);
        assert_eq!(chain.next_burn_id, NEXT + 2);
        assert_eq!(chain.last_scraped_block, 400);
        assert!(critical_alerts().is_empty());
    }

    /// One span past the cursor, the providers run the call in another block: nothing is read
    /// on that answer, as at the block read first.
    #[test]
    fn far_behind_the_read_one_span_past_the_cursor_must_name_its_block() {
        struct Clamped(FakeReader);
        #[async_trait(?Send)]
        impl EvmReader for Clamped {
            async fn head_block(&self, c: &ChainConfig) -> Result<u64, RpcError> {
                self.0.head_block(c).await
            }
            async fn block_and_info(
                &self,
                c: &ChainConfig,
                b: u64,
            ) -> Result<BlockAndInfo, RpcError> {
                let mut answer = self.0.block_and_info(c, b).await?;
                if b == 600 {
                    // a node whose newest block is 250 ran it, before the burn at 300
                    answer.block = 250;
                    answer.info = Ok(info(NEXT, supply0()));
                }
                Ok(answer)
            }
            async fn burn_logs(
                &self,
                c: &ChainConfig,
                f: u64,
                t: u64,
                ids: &[u64],
            ) -> Result<Vec<RawLog>, RpcError> {
                self.0.burn_logs(c, f, t, ids).await
            }
        }
        setup_chain(open_chain(100));
        let reader = Clamped(FakeReader::new(10_000).with_logs(burns_at(&[300])));
        assert_eq!(block_on(run_tick(&reader, CHAIN)), 0);
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 100);
        assert_eq!(chain.failed_ticks, 1);
        assert!(chain.last_error.unwrap().contains("ran in block 250"));
        assert_eq!(critical_alerts().len(), 1);
    }

    // ---- mainnet numbers ----

    /// Base: 120 confirmations, a 50 block margin, about 300 blocks a minute. In the steady
    /// state a scrape with no burn makes one call and a scrape with burns two; a scrape more than
    /// about 76 s late spans more than 500 blocks and reads one span with a third call, and
    /// still moves on.
    #[test]
    fn base_with_mainnet_numbers_needs_one_or_two_calls_and_a_third_when_late() {
        setup();
        set_confirmations(120);
        assert_eq!(base_margin(&cfg()), 50);
        let head0 = 1_000_000;
        let mut chain = open_chain(head0 - 170);
        chain.start_block = Some(head0 - 10_000);
        mutate_state(|s| *s.data.bridge.chain_state_mut(CHAIN).unwrap() = chain);
        let reader = FakeReader::new(head0 + 300);
        tick(&reader);
        assert_eq!(reader.calls().len(), 2);
        assert_eq!(chain_state().last_scraped_block, head0 + 300 - 170);

        // a burn in the minute after: the next scrape makes two calls, over 420 blocks
        *reader.logs.borrow_mut() = burns_at(&[head0 + 400]);
        reader.clear_calls();
        reader.move_to(head0 + 600);
        assert_eq!(tick(&reader), 1);
        assert_eq!(
            reader.calls(),
            vec![
                "head".to_string(),
                format!("block_and_info {}", head0 + 550),
                format!("burn_logs {}..={} ids 7..=7", head0 + 131, head0 + 550),
            ]
        );

        // a scrape 100 s late with a burn: 500 blocks plus the confirmations since the cursor
        *reader.logs.borrow_mut() = burns_at(&[head0 + 400, head0 + 700]);
        reader.clear_calls();
        reader.move_to(head0 + 1_100);
        assert_eq!(tick(&reader), 1);
        let cursor = head0 + 430;
        assert_eq!(
            reader.calls(),
            vec![
                "head".to_string(),
                format!("block_and_info {}", head0 + 1_050),
                format!("block_and_info {}", cursor + 500),
                format!("burn_logs {}..={} ids 8..=8", cursor + 1, cursor + 500),
            ]
        );
        assert_eq!(chain_state().last_scraped_block, cursor + 500);
        assert_eq!(queued_ids(), vec![7, 8]);
    }

    /// Ethereum: 12 confirmations, a 2 block margin, about 15 blocks in 3 minutes: a scrape with
    /// burns reads the logs of about 27 blocks, in one call.
    #[test]
    fn ethereum_with_mainnet_numbers_reads_27_blocks_a_scrape() {
        let eth = chain_config(EvmChain::Ethereum);
        assert_eq!(eth.confirmations, 12);
        assert_eq!(base_margin(&eth), 2);
        let mut chain = open_chain(0);
        let head0 = 20_000_000;
        chain.last_scraped_block = head0 - 14;
        let read = scrape_block(&chain, &eth, head0 + 15).unwrap();
        assert_eq!(read, head0 + 13);
        assert_eq!(read - chain.last_scraped_block, 27);
        // the logs call spans from the block after the cursor: well inside one call
        assert!(read - chain.last_scraped_block <= eth.max_window_blocks);
    }

    // ---- checks that stop the chain ----

    #[test]
    fn a_lower_burn_count_than_saved_stops_the_chain_as_a_deep_reorg() {
        setup_chain(open_chain(900));
        let reader = FakeReader::new(1_000).with_info(info(NEXT - 2, supply0()));
        tick(&reader);
        let reason = chain_state().stopped.unwrap();
        assert!(reason.contains("a reorg undid saved burns"), "{reason}");
        assert_eq!(critical_alerts().len(), 1);
    }

    /// Burns saved above the cursor (the scrape's next batch failed), then a head lower than
    /// before: the block read is below a saved burn, so its lower count is no reorg. Every burn
    /// up to that block is saved, so the cursor moves on, and the chain does not stop.
    #[test]
    fn a_block_read_below_saved_burns_moves_on_without_stopping() {
        setup_chain(open_chain(100));
        mutate_state(|s| {
            let config = s.data.bridge.config.as_mut().unwrap();
            let chain = config.chains.iter_mut().find(|c| c.chain == CHAIN).unwrap();
            chain.log_batch_size = 1;
        });
        let reader = FakeReader::new(400).with_logs(burns_at(&[300, 350]));
        *reader.fail_logs_call.borrow_mut() = Some(2);
        assert_eq!(tick(&reader), 1);
        let chain = chain_state();
        assert_eq!(chain.next_burn_id, NEXT + 1);
        assert_eq!(chain.last_scraped_block, 100);

        // the head goes back to 290: block 278 (12 below it, the failure grew the margin) is
        // below the burn saved at block 300
        *reader.fail_logs_call.borrow_mut() = None;
        *reader.head.borrow_mut() = Ok(290);
        assert_eq!(tick(&reader), 0);
        let chain = chain_state();
        assert_eq!(chain.stopped, None);
        assert_eq!(chain.failed_ticks, 0);
        assert_eq!(chain.last_scraped_block, 266);
        assert_eq!(chain.next_burn_id, NEXT + 1);

        // the head is back: the second burn is saved
        *reader.head.borrow_mut() = Ok(400);
        assert_eq!(tick(&reader), 1);
        assert_eq!(queued_ids(), vec![NEXT, NEXT + 1]);
        assert_eq!(chain_state().stopped, None);
    }

    #[test]
    fn a_signer_change_stops_the_chain() {
        setup_chain(open_chain(900));
        let mut changed = info(NEXT, supply0());
        changed.admin_signer = [0x55; 20];
        let reader = FakeReader::new(1_000).with_info(changed);
        tick(&reader);
        let reason = chain_state().stopped.unwrap();
        assert!(reason.contains("adminSigner is"), "{reason}");
    }

    /// Only a ChainReset that moved the cursor back over saved burns gets a saved id asked for
    /// again: the chain stops rather than save it twice.
    #[test]
    fn a_burn_id_saved_before_is_never_saved_again() {
        setup_chain(open_chain(900));
        let reader = FakeReader::new(1_000).with_logs(burns_at(&[950]));
        tick(&reader);
        assert_eq!(queued_ids(), vec![NEXT]);
        mutate_state(|s| {
            let c = s.data.bridge.chain_state_mut(CHAIN).unwrap();
            c.next_burn_id = NEXT;
            c.last_scraped_block = 900;
        });
        reader.move_to(1_010);
        tick(&reader);
        let reason = chain_state().stopped.unwrap();
        assert!(reason.contains("already saved"), "{reason}");
        assert_eq!(queued_ids(), vec![NEXT]);
    }

    // ---- the batch checks ----

    #[test]
    fn a_batch_is_saved_only_if_every_id_comes_back_once_in_its_blocks_and_order() {
        let good = vec![
            burn_log(7, 110, gldt(1)),
            burn_log(8, 110, gldt(1)),
            burn_log(9, 120, gldt(1)),
        ];
        fn check(logs: &[RawLog]) -> Result<Vec<u64>, BatchError> {
            let burns = check_batch(&[7, 8, 9], logs, token(), 101, 200, 105)?;
            Ok(burns.iter().map(|(_, b)| b.burn_id).collect())
        }
        assert_eq!(check(&good).unwrap(), vec![7, 8, 9]);

        let mut missing = good.clone();
        missing.pop();
        assert_eq!(check(&missing).unwrap_err(), BatchError::Missing(9));

        let mut duplicate = good.clone();
        duplicate.push(burn_log(8, 110, gldt(1)));
        assert_eq!(check(&duplicate).unwrap_err(), BatchError::Duplicate(8));

        let mut unexpected = good.clone();
        unexpected.push(burn_log(10, 130, gldt(1)));
        assert_eq!(check(&unexpected).unwrap_err(), BatchError::Unexpected(10));

        let mut outside = good.clone();
        outside[2] = burn_log(9, 201, gldt(1));
        assert_eq!(
            check(&outside).unwrap_err(),
            BatchError::OutOfRange {
                burn_id: 9,
                block: 201
            }
        );
        outside[2] = burn_log(9, 100, gldt(1));
        assert!(matches!(
            check(&outside).unwrap_err(),
            BatchError::OutOfRange { .. }
        ));

        // ids follow the blocks: 9 in an earlier block than 8 is no chain
        let mut swapped = good.clone();
        swapped[2] = burn_log(9, 109, gldt(1));
        assert_eq!(
            check(&swapped).unwrap_err(),
            BatchError::OutOfOrder {
                burn_id: 9,
                block: 109
            }
        );
        // the first burn may not be below the last block of the batch before
        let early = vec![
            burn_log(7, 104, gldt(1)),
            burn_log(8, 110, gldt(1)),
            burn_log(9, 120, gldt(1)),
        ];
        assert!(matches!(
            check(&early).unwrap_err(),
            BatchError::OutOfOrder { burn_id: 7, .. }
        ));

        let mut removed = good.clone();
        removed[0].removed = true;
        assert!(matches!(
            check(&removed).unwrap_err(),
            BatchError::BadLog(_)
        ));
    }

    /// Agreed logs that fail their checks fail the scrape and save nothing.
    #[test]
    fn logs_that_fail_their_checks_save_nothing() {
        setup_chain(open_chain(900));
        let mut logs = burns_at(&[950, 960]);
        logs.push(burn_log(NEXT + 1, 961, gldt(1)));
        let reader = FakeReader::new(1_000).with_logs(logs);
        // the count shows two burns
        *reader.info.borrow_mut() = Some(info(NEXT + 2, supply0()));
        assert_eq!(tick(&reader), 0);
        let chain = chain_state();
        assert_eq!(chain.next_burn_id, NEXT);
        assert_eq!(chain.failed_ticks, 1);
        assert!(chain.last_error.unwrap().contains("Duplicate"));
        assert!(queued_ids().is_empty());
    }

    // ---- upgrades ----

    /// After an upgrade the cursor moves back the confirmations, not below the start block, and
    /// an open window of an earlier version is dropped: a burn a reorg put just below the old
    /// cursor is found, and a burn saved before is not asked for again.
    #[test]
    fn after_an_upgrade_the_next_scrape_searches_the_confirmations_below_the_cursor() {
        let mut chain = open_chain(990);
        chain.window = Some(Window {
            to_block: 1_200,
            end_burn_id: 20,
            total_supply: U256::from(5u8),
        });
        chain.skip_to_head = true;
        setup_chain(chain);
        mutate_state(|s| after_upgrade(&mut s.data.bridge));
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 978);
        assert_eq!(chain.window, None);
        assert!(!chain.skip_to_head);
        assert_eq!(chain.next_burn_id, NEXT);

        let reader = FakeReader::new(1_010).with_logs(burns_at(&[985]));
        assert_eq!(tick(&reader), 1);
        assert_eq!(
            reader.calls(),
            vec![
                "head",
                "block_and_info 1004",
                "burn_logs 979..=1004 ids 7..=7"
            ]
        );

        // not below the start block
        let mut chain = open_chain(55);
        chain.start_block = Some(50);
        setup_chain(chain);
        mutate_state(|s| after_upgrade(&mut s.data.bridge));
        assert_eq!(chain_state().last_scraped_block, 50);

        // a chain not open yet is left alone
        setup();
        mutate_state(|s| after_upgrade(&mut s.data.bridge));
        assert_eq!(chain_state(), ChainState::default());
    }

    /// A second scrape of the same chain that moved it while this one waited for an answer:
    /// this one commits nothing.
    #[test]
    fn a_scrape_commits_nothing_if_another_moved_the_chain() {
        struct Racing(FakeReader);
        #[async_trait(?Send)]
        impl EvmReader for Racing {
            async fn head_block(&self, c: &ChainConfig) -> Result<u64, RpcError> {
                self.0.head_block(c).await
            }
            async fn block_and_info(
                &self,
                c: &ChainConfig,
                b: u64,
            ) -> Result<BlockAndInfo, RpcError> {
                // another scrape moved the cursor meanwhile
                mutate_state(|s| {
                    s.data
                        .bridge
                        .chain_state_mut(CHAIN)
                        .unwrap()
                        .last_scraped_block = 950
                });
                self.0.block_and_info(c, b).await
            }
            async fn burn_logs(
                &self,
                c: &ChainConfig,
                f: u64,
                t: u64,
                ids: &[u64],
            ) -> Result<Vec<RawLog>, RpcError> {
                self.0.burn_logs(c, f, t, ids).await
            }
        }
        setup_chain(open_chain(900));
        let racing = Racing(FakeReader::new(1_000));
        block_on(run_tick(&racing, CHAIN));
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 950);
        assert_eq!(chain.failed_ticks, 0);
    }
}

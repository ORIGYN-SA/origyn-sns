//! The burn scraper. A timer per chain reads the token's `bridgeInfo()` and
//! `BurnedToIcp` logs, and saves every burn exactly once, in burn id order, without gaps.
//!
//! The head comes from one node and one endpoint. A window with new burns ends where both
//! providers show it confirmed ([confirmed_window]), so a head reported too high never reads a
//! burn before its confirmations. It can still move the cursor of a window with no new burn
//! to the newest block; the logs of later windows are searched from `confirmations` blocks
//! below the cursor ([logs_from_block]), so a reorg there cannot hide a burn.
//!
//! The pure transitions decide what a tick does and change a `ChainState` only when an answer
//! is good. [run_tick] does the calls through an [EvmReader] and commits each answer in one
//! synchronous step. A failed call changes nothing but the failed tick count; the next tick
//! repeats it. A window is finished before a new one opens, so after a failure or an upgrade
//! the next tick goes on with the saved window.

use crate::bridge::alerts::{
    check_stale_cursor, record_tick_failure, record_tick_ok, short, track_cursor,
};
use crate::bridge::evm::abi::{decode_burn_log, BridgeInfo, DecodedBurn, RawLog};
use crate::bridge::evm::address::format_address;
use crate::bridge::rpc::{EvmReader, RpcError, MAX_BLOCK_RANGE};
use crate::bridge::stable::{with_inbound, with_queue};
use crate::bridge::state::{
    BridgeState, ChainState, Deployment, InboundRecord, Severity, SupplyReading, Window, DAY_NANOS,
};
use crate::state::{mutate_state, read_state};
use alloy_primitives::{hex, U256};
use gldt_swap_common::bridge::{ChainConfig, EvmChain, InboundStatus};
use std::collections::BTreeMap;
use tracing::info;
use utils::env::Environment;

/// A tick saves at most this many batches (1,000 burns at 50 per batch). A bigger window
/// goes on in the next ticks, so one tick stays well inside the job lease.
pub const MAX_BATCHES_PER_TICK: usize = 20;

const WAITING_FOR_SIGNERS: &str = "waiting for the signer keys to load";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TickAction {
    /// No start block yet.
    FirstTick,
    /// No window is open: read the head, then `bridgeInfo()`.
    OpenWindow,
    /// The next ids of the open window.
    FetchBatch {
        from_block: u64,
        to_block: u64,
        ids: Vec<u64>,
    },
    Stopped,
}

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

/// Why a batch is not saved. Nothing changes, and the next tick asks again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BatchError {
    NoWindow,
    /// The ids are not the next ids of the open window, in order.
    NotNextIds,
    /// Not a valid `BurnedToIcp` log of the token.
    BadLog(String),
    /// A log outside the window's blocks, searched from [logs_from_block].
    OutOfRange {
        burn_id: u64,
        block: u64,
    },
    /// A log for an id that was not asked for.
    Unexpected(u64),
    Duplicate(u64),
    Missing(u64),
}

pub fn next_action(chain: &ChainState, cfg: &ChainConfig) -> TickAction {
    if chain.stopped.is_some() {
        return TickAction::Stopped;
    }
    if chain.start_block.is_none() {
        return TickAction::FirstTick;
    }
    let Some(window) = &chain.window else {
        return TickAction::OpenWindow;
    };
    let first = chain.next_burn_id;
    let end = first
        .saturating_add(u64::from(cfg.log_batch_size))
        .min(window.end_burn_id);
    TickAction::FetchBatch {
        from_block: logs_from_block(chain, cfg, window.to_block),
        to_block: window.to_block,
        ids: (first..end).collect(),
    }
}

/// The first tick reads at `head - confirmations`, with no window cap; `None` while the head
/// is below the confirmations.
pub fn first_tick_target(cfg: &ChainConfig, head: u64) -> Option<u64> {
    head.checked_sub(cfg.confirmations)
}

/// How many blocks short of `head - confirmations` a window with new burns ends, so the block
/// its confirmations are checked at is that many blocks behind the head endpoint's head, which
/// providers a little behind that endpoint already have: 2 blocks on Ethereum (24 s), 50 on
/// Base (10 s at 0.2 s a block), and never more than half the confirmations. A burn waits that
/// long more on average. Providers further behind take the fallback in [confirmed_window].
pub fn tip_margin(cfg: &ChainConfig) -> u64 {
    let blocks = match cfg.chain {
        EvmChain::Ethereum => 2,
        EvmChain::Base => 50,
    };
    blocks.min(cfg.confirmations / 2)
}

/// `min(head - confirmations, last_scraped_block + max_window_blocks)`, or `None` if that is
/// not past the cursor.
pub fn window_target(chain: &ChainState, cfg: &ChainConfig, head: u64) -> Option<u64> {
    let target = head.saturating_sub(cfg.confirmations).min(
        chain
            .last_scraped_block
            .saturating_add(cfg.max_window_blocks),
    );
    (target > chain.last_scraped_block).then_some(target)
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

/// The first tick: `to_block` becomes the start block if the token shows no burn,
/// no supply, and the expected owner and signers. Otherwise the chain stops.
pub fn apply_first_tick(
    chain: &mut ChainState,
    to_block: u64,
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
        return stop(chain, format!("first tick at block {to_block}: {problem}"));
    }
    chain.start_block = Some(to_block);
    chain.last_scraped_block = to_block;
    chain.next_burn_id = 0;
    chain.window = None;
    chain.supply = Some(SupplyReading {
        block: to_block,
        total_supply: U256::ZERO,
    });
    Ok(())
}

/// `bridgeInfo()` at `to_block` with no window open. A lower `nextBurnId` than saved means a
/// reorg undid saved burns, and a changed owner or signer is not ours: both stop the chain.
/// No new id moves the cursor and saves the supply; new ids open a window.
pub fn apply_window_open(
    chain: &mut ChainState,
    to_block: u64,
    info: &BridgeInfo,
    expected: &Expected,
) -> Result<(), StopReason> {
    let problem = if info.next_burn_id < chain.next_burn_id {
        Some(format!(
            "nextBurnId {} at block {to_block} is below the saved {} (a reorg undid saved burns)",
            info.next_burn_id, chain.next_burn_id
        ))
    } else {
        signer_problem(info, expected)
    };
    if let Some(problem) = problem {
        return stop(chain, problem);
    }
    if info.next_burn_id == chain.next_burn_id {
        chain.last_scraped_block = to_block;
        chain.supply = Some(SupplyReading {
            block: to_block,
            total_supply: info.total_supply,
        });
    } else {
        chain.window = Some(Window {
            to_block,
            end_burn_id: info.next_burn_id,
            total_supply: info.total_supply,
        });
    }
    Ok(())
}

/// The first block of an open window's logs call and of its batch check: `confirmations` blocks
/// below the block after the cursor, but no more than [MAX_BLOCK_RANGE] blocks below the
/// window's end, the most one call spans: a window opened by an earlier version, which searched
/// from the block after the cursor, can be that wide.
///
/// A window with no new burn moves the cursor to `head - confirmations`, and the head comes
/// from one node and one endpoint: reported too high, the cursor can land on the newest block,
/// where a reorg can still add a burn. A node refuses `eth_call` at a block it does not have
/// (geth answers "header not found", the OP Stack nodes of Base "block not found"), so
/// `bridgeInfo()` at `head - confirmations` answers only if that block exists, and the cursor
/// is at most on the newest block. A reorg up to `confirmations` deep then adds burns only
/// above `cursor - confirmations`: searching from there, the window still finds them. The logs
/// call asks for the window's burn ids only, so the burns saved before do not come back.
///
/// Only the chain's progress rests on that refusal, never a mint: a window with burns checks
/// its confirmations with `getBlockNumber()` ([confirmed_window]), whatever the providers do.
/// Providers that answered calls at blocks they do not have from their newest block would let
/// a head reported too high move this cursor past the chain: a burn mined below it later is
/// then outside the blocks searched, the chain's ticks fail until an SNS `ChainReset`, and the
/// failed tick alert tells.
pub fn logs_from_block(chain: &ChainState, cfg: &ChainConfig, to_block: u64) -> u64 {
    let next = chain.last_scraped_block.saturating_add(1);
    next.saturating_sub(cfg.confirmations)
        .max(
            to_block
                .saturating_add(1)
                .saturating_sub(u64::from(MAX_BLOCK_RANGE)),
        )
        .min(next)
}

/// An upgrade's `skip_to_head`, applied with `bridgeInfo()` at `to_block`, the confirmed head.
/// With no burn since the cursor there are no logs to read, so the window opens and closes at
/// `to_block`, past `max_window_blocks`, as `apply_window_open` does. With burns in between,
/// nothing moves and the next window opens as usual, so every burn is read. The flag is
/// cleared either way. Returns whether the cursor moved.
pub fn apply_skip_to_head(
    chain: &mut ChainState,
    to_block: u64,
    info: &BridgeInfo,
    expected: &Expected,
) -> Result<bool, StopReason> {
    chain.skip_to_head = false;
    if to_block <= chain.last_scraped_block || info.next_burn_id != chain.next_burn_id {
        return Ok(false);
    }
    apply_window_open(chain, to_block, info, expected)?;
    Ok(true)
}

/// Checks one batch of logs against the open window and, only if every id in `ids` came back
/// exactly once and nothing else did, returns their records in id order and moves the cursor
/// past them. The last batch also closes the window: the cursor moves to its `to_block` and its
/// supply reading is saved. On an error the chain is unchanged.
pub fn apply_batch(
    chain: &mut ChainState,
    cfg: &ChainConfig,
    ids: &[u64],
    logs: &[RawLog],
    token: [u8; 20],
    now: u64,
) -> Result<Vec<InboundRecord>, BatchError> {
    let window = chain.window.clone().ok_or(BatchError::NoWindow)?;
    let first = chain.next_burn_id;
    let next = first.saturating_add(ids.len() as u64);
    let in_order = ids.iter().zip(first..).all(|(id, want)| *id == want);
    if !in_order || (!ids.is_empty() && next > window.end_burn_id) {
        return Err(BatchError::NotNextIds);
    }

    let from_block = logs_from_block(chain, cfg, window.to_block);
    let mut found: BTreeMap<u64, (&RawLog, DecodedBurn)> = BTreeMap::new();
    for log in logs {
        let burn = decode_burn_log(log, token).map_err(BatchError::BadLog)?;
        let id = burn.burn_id;
        if log.block_number < from_block || log.block_number > window.to_block {
            return Err(BatchError::OutOfRange {
                burn_id: id,
                block: log.block_number,
            });
        }
        if !(first..next).contains(&id) {
            return Err(BatchError::Unexpected(id));
        }
        if found.insert(id, (log, burn)).is_some() {
            return Err(BatchError::Duplicate(id));
        }
    }
    if let Some(id) = ids.iter().find(|id| !found.contains_key(id)) {
        return Err(BatchError::Missing(*id));
    }

    let token_text = format_address(&token);
    let records = found
        .into_values()
        .map(|(log, burn)| InboundRecord {
            chain: cfg.chain,
            token: token_text.clone(),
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
        })
        .collect();

    chain.next_burn_id = next;
    if next >= window.end_burn_id {
        chain.last_scraped_block = window.to_block;
        chain.supply = Some(SupplyReading {
            block: window.to_block,
            total_supply: window.total_supply,
        });
        chain.window = None;
    }
    Ok(records)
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

/// Why a tick ended early.
enum Fail {
    /// A call failed: a failed tick.
    Call(String),
    /// A signer key is not loaded yet: noted in `last_error`, not counted.
    Waiting,
    /// A window's end is not confirmed yet and the head must move on: noted in `last_error`,
    /// not counted.
    Wait(String),
    /// Nothing to record: the chain is stopped or not configured, or another tick moved it.
    Skip,
}

impl From<RpcError> for Fail {
    fn from(e: RpcError) -> Self {
        Fail::Call(e.message().to_string())
    }
}

/// One tick of `chain`. Returns how many burns it saved, so the caller can start
/// the mint processor.
pub async fn run_tick<R: EvmReader>(reader: &R, chain: EvmChain) -> u64 {
    let mut saved = 0;
    let result = tick(reader, chain, &mut saved).await;
    mutate_state(|s| {
        let now = s.env.now_nanos();
        let bridge = &mut s.data.bridge;
        match result {
            Ok(()) => record_tick_ok(bridge, chain, now),
            Err(Fail::Call(e)) => record_tick_failure(bridge, chain, &e, now),
            Err(Fail::Waiting) => {
                if let Some(c) = bridge.chain_state_mut(chain) {
                    c.last_error = Some(WAITING_FOR_SIGNERS.to_string());
                }
            }
            Err(Fail::Wait(why)) => {
                if let Some(c) = bridge.chain_state_mut(chain) {
                    c.last_error = Some(short(&format!("waiting: {why}")));
                }
            }
            Err(Fail::Skip) => {}
        }
    });
    saved
}

/// The chain as a tick sees it before a call.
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
    match next_action(&v.chain, &v.cfg) {
        TickAction::Stopped => Err(Fail::Skip),
        TickAction::FirstTick => {
            let expected = v.expected.clone().ok_or(Fail::Waiting)?;
            let head = reader.head_block(&v.cfg).await?;
            let to_block = first_tick_target(&v.cfg, head).ok_or_else(|| {
                Fail::Call(format!(
                    "head {head} is below {} confirmations",
                    v.cfg.confirmations
                ))
            })?;
            let info = match reader.bridge_info(&v.cfg, to_block).await {
                Ok(info) => Ok(info),
                // both providers agree that the address does not answer like a GLDT token
                Err(RpcError::BadAnswer(e)) => Err(format!(
                    "first tick at block {to_block}: bridgeInfo() does not decode ({e}), check the token address"
                )),
                Err(e) => return Err(e.into()),
            };
            commit(chain, &v, |c| match info {
                Ok(info) => apply_first_tick(c, to_block, &info, &expected),
                Err(reason) => stop(c, reason),
            })
        }
        TickAction::OpenWindow => {
            let expected = v.expected.clone().ok_or(Fail::Waiting)?;
            let head = reader.head_block(&v.cfg).await?;
            note_head(chain, head.saturating_sub(v.cfg.confirmations));
            if v.chain.skip_to_head {
                let to_block = head.saturating_sub(v.cfg.confirmations);
                let mut moved = false;
                if to_block > v.chain.last_scraped_block {
                    let info = reader.bridge_info(&v.cfg, to_block).await?;
                    commit(chain, &v, |c| {
                        moved = apply_skip_to_head(c, to_block, &info, &expected)?;
                        Ok(())
                    })?;
                } else {
                    // nothing to skip
                    commit(chain, &v, |c| {
                        c.skip_to_head = false;
                        Ok(())
                    })?;
                }
                if moved {
                    return Ok(());
                }
            }
            let Some(to_block) = window_target(&v.chain, &v.cfg, head) else {
                return Ok(());
            };
            let info = reader.bridge_info(&v.cfg, to_block).await?;
            let (to_block, info) = if info.next_burn_id > v.chain.next_burn_id {
                match confirmed_window(reader, &v, head, to_block, &info).await? {
                    Some(window) => window,
                    None => return Ok(()),
                }
            } else {
                (to_block, info)
            };
            commit(chain, &v, |c| {
                apply_window_open(c, to_block, &info, &expected)
            })?;
            fetch_batches(reader, chain, saved).await
        }
        TickAction::FetchBatch { to_block, .. } => {
            // the open window's end is a block the chain confirmed
            note_head(chain, to_block);
            fetch_batches(reader, chain, saved).await
        }
    }
}

/// Where a window with new burns ends: `to_block`, but [tip_margin] blocks short of
/// `head - confirmations`, and `max_window_blocks - confirmations` blocks past the cursor at
/// most, so its logs call, which starts `confirmations` below the cursor
/// ([logs_from_block]), spans `max_window_blocks` blocks at most. `None` if that is not past
/// the cursor.
pub fn burn_window_end(
    chain: &ChainState,
    cfg: &ChainConfig,
    head: u64,
    to_block: u64,
) -> Option<u64> {
    let widest = cfg
        .max_window_blocks
        .saturating_sub(cfg.confirmations)
        .max(1);
    let end = to_block
        .min(
            head.saturating_sub(cfg.confirmations)
                .saturating_sub(tip_margin(cfg)),
        )
        .min(chain.last_scraped_block.saturating_add(widest));
    (end > chain.last_scraped_block).then_some(end)
}

/// The end of a window with new burns ([burn_window_end]) and `bridgeInfo()` at it, read once
/// both providers show block `end + confirmations`; `None` if the window would not pass the
/// cursor yet. `first` is `bridgeInfo()` at `to_block`, read before.
///
/// The head comes from one node and one endpoint, so a head reported too high would put a
/// window's end closer to the newest block than its confirmations allow, where a reorg can
/// still undo a burn. Burns are therefore only read from a window whose end both providers show
/// under its confirmations, through the EVM RPC canister ([confirm_block]).
///
/// The providers can be a few blocks behind the head endpoint. If they do not have
/// `end + confirmations`, `to_block` is checked instead, a block they had for `first`, and the
/// window ends `confirmations` blocks below it. If that end is not past the cursor, the tick
/// waits for the head to move on, with the reason in `last_error`; if the providers do not show
/// `to_block` either, it fails. A window as wide as the cap needs `to_block` itself, and fails.
///
/// `bridgeInfo()` at the end is read after the check, so the burns the window opens with come
/// from a block already confirmed. The burn count only grows along one chain: higher at the end
/// than at `to_block`, the two reads came from different forks, and the tick fails too.
async fn confirmed_window<R: EvmReader>(
    reader: &R,
    v: &View,
    head: u64,
    to_block: u64,
    first: &BridgeInfo,
) -> Result<Option<(u64, BridgeInfo)>, Fail> {
    let cfg = &v.cfg;
    let Some(end) = burn_window_end(&v.chain, cfg, head, to_block) else {
        return Ok(None);
    };
    let confirming = end.saturating_add(cfg.confirmations);
    let end = match confirm_block(reader, cfg, confirming).await? {
        Ok(()) => end,
        Err(e) => {
            let missing = format!(
                "getBlockNumber() at block {confirming}, {} confirmations past the window end \
                 {end}, failed: {e}",
                cfg.confirmations
            );
            if confirming <= to_block {
                // a window as wide as the cap: its confirmations end at `to_block` already
                return Err(Fail::Call(missing));
            }
            let lower = to_block.saturating_sub(cfg.confirmations).min(end);
            if lower <= v.chain.last_scraped_block {
                info!(chain = ?cfg.chain, %missing, "waiting for the window end's confirmations");
                return Err(Fail::Wait(missing));
            }
            if let Err(e) = confirm_block(reader, cfg, to_block).await? {
                return Err(Fail::Call(format!(
                    "{missing}; getBlockNumber() at block {to_block}, {} confirmations past \
                     the lower end {lower}, failed: {e}",
                    cfg.confirmations
                )));
            }
            lower
        }
    };
    let info = reader.bridge_info(cfg, end).await?;
    if info.next_burn_id > first.next_burn_id {
        return Err(Fail::Call(format!(
            "nextBurnId {} at block {end} is above {} at block {to_block}: the chain changed \
             between the reads",
            info.next_burn_id, first.next_burn_id
        )));
    }
    Ok(Some((end, info)))
}

/// Whether both providers have `block`: Multicall3's `getBlockNumber()` called there answers
/// `block`. `Ok(Err(why))` if the call fails, as it does while a provider does not have the
/// block. The check does not trust that a node refuses a call at a block it does not have: one
/// that ran it in its newest block instead answers a lower number. Both providers agreeing on
/// such a number, or on an answer that is no block number (no Multicall3 on the chain), fails
/// the tick, with a critical alert at most once a day.
async fn confirm_block<R: EvmReader>(
    reader: &R,
    cfg: &ChainConfig,
    block: u64,
) -> Result<Result<(), String>, Fail> {
    let (alert, error) = match reader.block_number_at(cfg, block).await {
        Ok(number) if number == block => return Ok(Ok(())),
        Ok(number) => (
            "both providers answer getBlockNumber() at a block they do not have with another \
             block: no burn is read while they do",
            format!("getBlockNumber() at block {block} answered block {number}"),
        ),
        Err(RpcError::BadAnswer(e)) => (
            "both providers answer Multicall3's getBlockNumber() with no block number: no burn \
             is read until they do",
            format!("getBlockNumber() at block {block}: {e}"),
        ),
        Err(RpcError::Failed(e)) => return Ok(Err(e)),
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
    Err(Fail::Call(format!("{error}: {alert}")))
}

fn note_head(chain: EvmChain, confirmed_head: u64) {
    mutate_state(|s| {
        let now = s.env.now_nanos();
        check_stale_cursor(&mut s.data.bridge, chain, confirmed_head, now);
    });
}

/// Saves the open window's batches until it closes, a call fails, or
/// [MAX_BATCHES_PER_TICK] batches are saved.
async fn fetch_batches<R: EvmReader>(
    reader: &R,
    chain: EvmChain,
    saved: &mut u64,
) -> Result<(), Fail> {
    for _ in 0..MAX_BATCHES_PER_TICK {
        let v = view(chain)?;
        let TickAction::FetchBatch {
            from_block,
            to_block,
            ids,
        } = next_action(&v.chain, &v.cfg)
        else {
            return Ok(());
        };
        let logs = if ids.is_empty() {
            vec![]
        } else {
            reader.burn_logs(&v.cfg, from_block, to_block, &ids).await?
        };
        match commit_batch(chain, &v, &ids, &logs) {
            Ok(count) => *saved += count,
            // both providers agreed on logs that fail the batch checks
            Err(Fail::Call(e)) => return check_window_reorg(reader, chain, &v, to_block, e).await,
            Err(other) => return Err(other),
        }
    }
    Ok(())
}

/// After agreed logs failed the batch checks, reads `bridgeInfo()` at the window's end block
/// again. A `nextBurnId` other than the window's end means a reorg deeper than the
/// confirmations changed the window: the chain stops, and an SNS `ChainReset`
/// restarts it. Otherwise the tick fails with `error` and is retried; lagging providers can
/// agree on missing logs.
async fn check_window_reorg<R: EvmReader>(
    reader: &R,
    chain: EvmChain,
    v: &View,
    to_block: u64,
    error: String,
) -> Result<(), Fail> {
    let info = reader.bridge_info(&v.cfg, to_block).await?;
    let end = v.chain.window.as_ref().map_or(0, |w| w.end_burn_id);
    if info.next_burn_id == end {
        return Err(Fail::Call(error));
    }
    commit(chain, v, |c| {
        stop(
            c,
            format!(
                "nextBurnId at block {to_block} is now {}, the open window ends at {end} \
                 (a reorg changed the window): {error}",
                info.next_burn_id
            ),
        )
    })
}

/// The chain's state now, if it is where `v` saw it. After the job lease runs out, a second
/// tick of the same chain can move it while this one waits for an answer.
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

/// Checks and saves one batch in one synchronous step: the records, the queue and the cursor
/// move together or not at all. Returns how many burns were saved.
fn commit_batch(chain: EvmChain, v: &View, ids: &[u64], logs: &[RawLog]) -> Result<u64, Fail> {
    mutate_state(|s| {
        let now = s.env.now_nanos();
        let bridge = &mut s.data.bridge;
        let c = current(bridge, v)?;
        // a saved burn is never saved again; only a ChainReset that moved the cursor back
        // over saved burns gets here
        let saved_before = ids
            .iter()
            .find(|id| with_inbound(|m| m.contains_key(&(v.deployment, **id))));
        if let Some(id) = saved_before {
            let reason = format!(
                "burn id {id} is already saved, the cursor must not move back over saved burns"
            );
            c.stopped = Some(reason.clone());
            stop_alert(bridge, chain, &reason, now);
            return Err(Fail::Skip);
        }
        let before = (c.last_scraped_block, c.next_burn_id);
        let records = apply_batch(c, &v.cfg, ids, logs, v.deployment.1, now)
            .map_err(|e| Fail::Call(format!("batch from burn id {}: {e:?}", before.1)))?;
        track_cursor(c, before, now);
        let count = records.len() as u64;
        save_burns(bridge, v.deployment, records);
        Ok(count)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::config::test_fixtures::{chain_config, configured_state};
    use crate::bridge::evm::abi::{BridgeInfo, RawLog, BURNED_TO_ICP_TOPIC};
    use crate::bridge::evm::address::parse_address;
    use crate::bridge::evm::principal::encode_icp_principal;
    use crate::bridge::rpc::{EvmReader, RpcError, MAX_BLOCK_RANGE};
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

    const CHAIN: EvmChain = EvmChain::Base;
    const ADMIN: [u8; 20] = [0xAD; 20];
    const CLAIMS: [u8; 20] = [0xC1; 20];
    const FROM: [u8; 20] = [0xF0; 20];

    fn cfg() -> ChainConfig {
        chain_config(CHAIN)
    }

    fn token() -> [u8; 20] {
        parse_address(&cfg().token).unwrap()
    }

    fn deployment() -> Deployment {
        (cfg().chain_id, token())
    }

    fn expected() -> Expected {
        Expected {
            token: token(),
            admin: ADMIN,
            claims: CLAIMS,
        }
    }

    fn info(next_burn_id: u64, total_supply: u64) -> BridgeInfo {
        BridgeInfo {
            next_burn_id,
            total_supply: U256::from(total_supply),
            owner: token(),
            admin_signer: ADMIN,
            icp_signer: CLAIMS,
        }
    }

    fn one() -> U256 {
        U256::from(100_000_000u64)
    }

    /// A started chain whose cursor is at `block` and `next_burn_id`, with no window open.
    fn open_chain(block: u64, next_burn_id: u64) -> ChainState {
        ChainState {
            start_block: Some(50),
            last_scraped_block: block,
            next_burn_id,
            supply: Some(SupplyReading {
                block,
                total_supply: U256::from(5u64),
            }),
            cursor_moved_at: Some(0),
            ..Default::default()
        }
    }

    fn with_window(
        mut chain: ChainState,
        to_block: u64,
        end_burn_id: u64,
        supply: u64,
    ) -> ChainState {
        chain.window = Some(Window {
            to_block,
            end_burn_id,
            total_supply: U256::from(supply),
        });
        chain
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

    fn log_burn_id(log: &RawLog) -> u64 {
        u64::from_be_bytes(log.topics[1][24..].try_into().unwrap())
    }

    /// An EVM node seen through the reader: the head, `bridgeInfo()`, and every burn log.
    /// It returns the logs of the asked ids newest first, as a provider may.
    struct FakeReader {
        /// What the head endpoint reports.
        head: RefCell<Result<u64, RpcError>>,
        /// The newest block the providers have: `bridgeInfo()` at a later block fails, as on a
        /// node. The head unless a test reports a head too high.
        chain_head: RefCell<u64>,
        info: RefCell<Result<BridgeInfo, RpcError>>,
        /// `bridgeInfo()` at these blocks, instead of `info`.
        info_at: RefCell<BTreeMap<u64, BridgeInfo>>,
        /// `getBlockNumber()` at these blocks fails, as when the providers disagree.
        block_number_fails_at: RefCell<Vec<u64>>,
        /// The providers answer a call at a block they do not have from their newest block
        /// instead of refusing it, as no node tested does.
        clamps: RefCell<bool>,
        /// No Multicall3 on the chain: `getBlockNumber()` returns no number.
        no_multicall: RefCell<bool>,
        logs: RefCell<Vec<RawLog>>,
        /// This `burn_logs` call fails, counted from 1.
        fail_logs_call: RefCell<Option<usize>>,
        calls: RefCell<Vec<String>>,
    }

    impl FakeReader {
        fn new(head: u64, info: BridgeInfo) -> Self {
            Self {
                head: RefCell::new(Ok(head)),
                chain_head: RefCell::new(head),
                info: RefCell::new(Ok(info)),
                info_at: RefCell::new(BTreeMap::new()),
                block_number_fails_at: RefCell::new(vec![]),
                clamps: RefCell::new(false),
                no_multicall: RefCell::new(false),
                logs: RefCell::new(vec![]),
                fail_logs_call: RefCell::new(None),
                calls: RefCell::new(vec![]),
            }
        }

        fn with_logs(self, logs: Vec<RawLog>) -> Self {
            *self.logs.borrow_mut() = logs;
            self
        }

        /// The providers' newest block is `block`, whatever the head endpoint reports.
        fn with_chain_head(self, block: u64) -> Self {
            *self.chain_head.borrow_mut() = block;
            self
        }

        /// `bridgeInfo()` at `block` is `info`.
        fn with_info_at(self, block: u64, info: BridgeInfo) -> Self {
            self.info_at.borrow_mut().insert(block, info);
            self
        }

        /// `getBlockNumber()` at `block` fails.
        fn with_block_number_failing_at(self, block: u64) -> Self {
            self.block_number_fails_at.borrow_mut().push(block);
            self
        }

        /// Calls at blocks the providers do not have run in their newest block.
        fn clamping_future_blocks(self) -> Self {
            *self.clamps.borrow_mut() = true;
            self
        }

        fn without_multicall(self) -> Self {
            *self.no_multicall.borrow_mut() = true;
            self
        }

        fn calls(&self) -> Vec<String> {
            self.calls.borrow().clone()
        }

        fn clear_calls(&self) {
            self.calls.borrow_mut().clear();
        }
    }

    #[async_trait(?Send)]
    impl EvmReader for FakeReader {
        async fn head_block(&self, chain: &ChainConfig) -> Result<u64, RpcError> {
            assert_eq!(chain.chain, CHAIN);
            self.calls.borrow_mut().push("head".to_string());
            self.head.borrow().clone()
        }

        async fn bridge_info(
            &self,
            chain: &ChainConfig,
            block: u64,
        ) -> Result<BridgeInfo, RpcError> {
            assert_eq!(chain.chain, CHAIN);
            self.calls.borrow_mut().push(format!("bridge_info {block}"));
            let newest = *self.chain_head.borrow();
            let block = match block > newest {
                true if *self.clamps.borrow() => newest,
                true => return Err(RpcError::Failed("eth_call: header not found".into())),
                false => block,
            };
            match self.info_at.borrow().get(&block) {
                Some(info) => Ok(info.clone()),
                None => self.info.borrow().clone(),
            }
        }

        async fn block_number_at(&self, chain: &ChainConfig, block: u64) -> Result<u64, RpcError> {
            assert_eq!(chain.chain, CHAIN);
            self.calls
                .borrow_mut()
                .push(format!("block_number {block}"));
            if *self.no_multicall.borrow() {
                return Err(RpcError::BadAnswer(
                    "getBlockNumber() returned 0 bytes, expected 32".into(),
                ));
            }
            if self.block_number_fails_at.borrow().contains(&block) {
                return Err(RpcError::Failed("eth_call: the providers disagree".into()));
            }
            let newest = *self.chain_head.borrow();
            match block > newest {
                true if *self.clamps.borrow() => Ok(newest),
                true => Err(RpcError::Failed("eth_call: header not found".into())),
                false => Ok(block),
            }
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
            Ok(self
                .logs
                .borrow()
                .iter()
                .filter(|log| ids.contains(&log_burn_id(log)))
                .filter(|log| (from_block..=to_block).contains(&log.block_number))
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

    fn saved_count() -> u64 {
        with_inbound(|m| m.len())
    }

    fn tick(reader: &FakeReader) -> u64 {
        block_on(run_tick(reader, CHAIN))
    }

    #[test]
    fn first_tick_sets_start_block_when_all_zero_and_signers_match() {
        let mut chain = ChainState::default();
        assert_eq!(next_action(&chain, &cfg()), TickAction::FirstTick);
        // Base waits 12 confirmations
        assert_eq!(first_tick_target(&cfg(), 1_000), Some(988));
        assert_eq!(first_tick_target(&cfg(), 11), None);

        apply_first_tick(&mut chain, 988, &info(0, 0), &expected()).unwrap();
        assert_eq!(chain.start_block, Some(988));
        assert_eq!(chain.last_scraped_block, 988);
        assert_eq!(chain.next_burn_id, 0);
        assert_eq!(chain.window, None);
        assert_eq!(
            chain.supply,
            Some(SupplyReading {
                block: 988,
                total_supply: U256::ZERO
            })
        );
        assert_eq!(chain.stopped, None);
        assert_eq!(next_action(&chain, &cfg()), TickAction::OpenWindow);

        // the same through the reader: head, then bridgeInfo() at head minus confirmations
        setup();
        let reader = FakeReader::new(1_000, info(0, 0));
        assert_eq!(tick(&reader), 0);
        assert_eq!(reader.calls(), vec!["head", "bridge_info 988"]);
        let chain = chain_state();
        assert_eq!(chain.start_block, Some(988));
        assert_eq!(chain.last_scraped_block, 988);
        assert_eq!(chain.next_burn_id, 0);
        assert_eq!(chain.stopped, None);
        assert_eq!(chain.failed_ticks, 0);
        assert!(chain.last_ok_at.is_some());
        assert!(chain.cursor_moved_at.is_some());
        assert!(bridge().alerts.is_empty());
        // the other chain is still waiting for its own first tick
        assert_eq!(
            bridge()
                .chain_state(EvmChain::Ethereum)
                .unwrap()
                .start_block,
            None
        );
    }

    #[test]
    fn first_tick_stops_on_nonzero_burn_id_supply_or_signer_mismatch() {
        let cases = [
            (
                BridgeInfo {
                    next_burn_id: 1,
                    ..info(0, 0)
                },
                "nextBurnId",
            ),
            (info(0, 1), "totalSupply"),
            (
                BridgeInfo {
                    owner: [0x01; 20],
                    ..info(0, 0)
                },
                "owner",
            ),
            (
                BridgeInfo {
                    admin_signer: [0x02; 20],
                    ..info(0, 0)
                },
                "adminSigner",
            ),
            (
                BridgeInfo {
                    icp_signer: [0x03; 20],
                    ..info(0, 0)
                },
                "icpSigner",
            ),
        ];
        for (bad, needle) in cases {
            let mut chain = ChainState::default();
            let reason = apply_first_tick(&mut chain, 988, &bad, &expected()).unwrap_err();
            assert!(reason.contains(needle), "{reason}");
            assert_eq!(chain.stopped, Some(reason));
            assert_eq!(chain.start_block, None);
            assert_eq!(next_action(&chain, &cfg()), TickAction::Stopped);

            setup();
            let reader = FakeReader::new(1_000, bad);
            assert_eq!(tick(&reader), 0);
            let chain = chain_state();
            assert!(chain.stopped.as_deref().unwrap().contains(needle));
            assert_eq!(chain.start_block, None);
            let alerts = bridge().alerts;
            assert_eq!(alerts.len(), 1, "{alerts:?}");
            assert_eq!(alerts[0].severity, Severity::Critical);
            assert!(alerts[0].message.contains("Base"), "{}", alerts[0].message);
            assert!(alerts[0].message.contains(needle), "{}", alerts[0].message);

            // a stopped chain is skipped: no call at all
            reader.clear_calls();
            assert_eq!(tick(&reader), 0);
            assert!(reader.calls().is_empty());
            assert_eq!(bridge().alerts.len(), 1);
        }
    }

    #[test]
    fn first_tick_with_an_undecodable_bridge_info_stops_the_chain() {
        // both providers agree, but the address answers nothing a GLDT token would: a typo
        setup();
        let reader = FakeReader::new(1_000, info(0, 0));
        *reader.info.borrow_mut() = Err(RpcError::BadAnswer("bad bridgeInfo() return".into()));
        tick(&reader);
        let chain = chain_state();
        assert!(chain.stopped.as_deref().unwrap().contains("bridgeInfo"));
        assert_eq!(chain.start_block, None);
        assert_eq!(bridge().alerts.len(), 1);
        assert_eq!(bridge().alerts[0].severity, Severity::Critical);
    }

    #[test]
    fn first_tick_waits_for_the_signer_keys_without_calling_out() {
        setup();
        mutate_state(|s| s.data.bridge.admin_signer = None);
        let reader = FakeReader::new(1_000, info(0, 0));
        assert_eq!(tick(&reader), 0);
        assert!(reader.calls().is_empty());
        let chain = chain_state();
        assert_eq!(chain.stopped, None);
        assert_eq!(chain.start_block, None);
        assert_eq!(chain.failed_ticks, 0);
        assert!(chain.last_error.as_deref().unwrap().contains("signer"));

        // once the keys are in, the next tick opens the chain
        mutate_state(|s| {
            s.data.bridge.admin_signer = Some(EvmSigner {
                public_key: vec![],
                address: ADMIN,
            })
        });
        tick(&reader);
        assert_eq!(chain_state().start_block, Some(988));
    }

    #[test]
    fn first_tick_retries_when_the_head_is_below_confirmations() {
        setup();
        let reader = FakeReader::new(11, info(0, 0));
        tick(&reader);
        assert_eq!(reader.calls(), vec!["head"]);
        let chain = chain_state();
        assert_eq!(chain.stopped, None);
        assert_eq!(chain.start_block, None);
        assert_eq!(chain.failed_ticks, 1);
    }

    #[test]
    fn window_target_respects_confirmations_and_500_cap() {
        let chain = open_chain(100, 0);
        // 1_000 - 12 = 988, capped at 100 + 500
        assert_eq!(window_target(&chain, &cfg(), 1_000), Some(600));
        assert_eq!(window_target(&chain, &cfg(), 300), Some(288));
        assert_eq!(window_target(&chain, &cfg(), 113), Some(101));
        // Ethereum waits 12 confirmations too
        assert_eq!(
            window_target(&chain, &chain_config(EvmChain::Ethereum), 300),
            Some(288)
        );
    }

    #[test]
    fn window_target_none_when_nothing_new() {
        let chain = open_chain(100, 0);
        // 112 - 12 = 100 is not past the cursor
        assert_eq!(window_target(&chain, &cfg(), 112), None);
        assert_eq!(window_target(&chain, &cfg(), 50), None);
        assert_eq!(window_target(&chain, &cfg(), 0), None);
        let at_end = open_chain(u64::MAX, 0);
        assert_eq!(window_target(&at_end, &cfg(), u64::MAX), None);

        // nothing new: the tick reads the head only, and is a good tick
        setup_chain(open_chain(100, 0));
        let reader = FakeReader::new(112, info(0, 0));
        tick(&reader);
        assert_eq!(reader.calls(), vec!["head"]);
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 100);
        assert_eq!(chain.failed_ticks, 0);
        assert!(chain.last_ok_at.is_some());
    }

    #[test]
    fn no_new_burns_moves_cursor_and_saves_supply_without_window() {
        let mut chain = open_chain(100, 7);
        apply_window_open(&mut chain, 600, &info(7, 42), &expected()).unwrap();
        assert_eq!(chain.last_scraped_block, 600);
        assert_eq!(chain.next_burn_id, 7);
        assert_eq!(chain.window, None);
        assert_eq!(
            chain.supply,
            Some(SupplyReading {
                block: 600,
                total_supply: U256::from(42u64)
            })
        );

        // through the reader: head and one eth_call, no eth_getLogs
        setup_chain(open_chain(100, 7));
        let reader = FakeReader::new(1_000, info(7, 42));
        assert_eq!(tick(&reader), 0);
        assert_eq!(reader.calls(), vec!["head", "bridge_info 600"]);
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 600);
        assert_eq!(chain.window, None);
        assert_eq!(
            chain.supply,
            Some(SupplyReading {
                block: 600,
                total_supply: U256::from(42u64)
            })
        );
        assert_eq!(saved_count(), 0);
    }

    /// Base in the tests: 12 confirmations, and a window with burns ends 6 blocks, half the
    /// confirmations, short of `head - 12`.
    const MARGIN: u64 = 6;

    #[test]
    fn a_window_with_burns_ends_short_of_the_head_and_is_read_once_confirmed() {
        assert_eq!(tip_margin(&cfg()), MARGIN);
        // head 400: burns up to block 388; the window ends at 382, and block 394 must exist
        setup_chain(open_chain(100, 7));
        let reader = FakeReader::new(400, info(9, 42))
            .with_logs(vec![burn_log(7, 200, one()), burn_log(8, 382, one())]);
        assert_eq!(tick(&reader), 2);
        assert_eq!(
            reader.calls(),
            vec![
                "head",
                "bridge_info 388",
                "block_number 394",
                "bridge_info 382",
                "burn_logs 89..=382 ids 7..=8"
            ]
        );
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 382);
        assert_eq!(chain.next_burn_id, 9);
        assert_eq!(chain.window, None);
        assert_eq!(chain.failed_ticks, 0);
    }

    #[test]
    fn the_margin_is_2_blocks_on_ethereum_50_on_base_and_at_most_half_the_confirmations() {
        let mut ethereum = chain_config(EvmChain::Ethereum);
        let mut base = chain_config(EvmChain::Base);
        ethereum.confirmations = 12;
        base.confirmations = 120;
        assert_eq!(tip_margin(&ethereum), 2);
        assert_eq!(tip_margin(&base), 50);
        base.confirmations = 12;
        assert_eq!(tip_margin(&base), 6);
        ethereum.confirmations = 1;
        assert_eq!(tip_margin(&ethereum), 0);
    }

    /// Audit M.3: a head reported the confirmations too high puts `head - confirmations` at the
    /// newest block. No burn is read from there: the block the window's confirmations need
    /// does not exist on the providers. A window `confirmations` below the first read is
    /// confirmed instead, and shows no burn: the cursor moves to it. Once the chain has the
    /// confirmations, the burns are read.
    #[test]
    fn a_head_reported_too_high_reads_no_burn_before_its_confirmations() {
        setup_chain(open_chain(100, 7));
        // the newest block is 388: burn 7 is in block 380, burn 8 in 388
        let logs = vec![burn_log(7, 380, one()), burn_log(8, 388, one())];
        let reader = || {
            FakeReader::new(400, info(9, 42))
                .with_info_at(376, info(7, 40))
                .with_info_at(382, info(8, 41))
                .with_logs(logs.clone())
        };

        // reported more than the confirmations too high: the first read fails
        let liar = reader().with_chain_head(380);
        assert_eq!(tick(&liar), 0);
        assert_eq!(liar.calls(), vec!["head", "bridge_info 388"]);
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 100);
        assert_eq!(chain.failed_ticks, 1);

        // reported the confirmations too high: no burn is read
        let liar = reader().with_chain_head(388);
        assert_eq!(tick(&liar), 0);
        assert_eq!(
            liar.calls(),
            vec![
                "head",
                "bridge_info 388",
                "block_number 394",
                "block_number 388",
                "bridge_info 376"
            ]
        );
        let chain = chain_state();
        assert_eq!(chain.window, None);
        assert_eq!(chain.next_burn_id, 7);
        assert_eq!(chain.last_scraped_block, 376);
        assert_eq!(chain.supply.as_ref().map(|s| s.block), Some(376));
        assert_eq!(chain.failed_ticks, 0);
        assert_eq!(saved_count(), 0);

        // the chain reaches the reported head: block 382 has its 12 confirmations and holds
        // burn 7; burn 8, in block 388, waits for the next tick
        let honest = reader();
        assert_eq!(tick(&honest), 1);
        assert_eq!(
            honest.calls(),
            vec![
                "head",
                "bridge_info 388",
                "block_number 394",
                "bridge_info 382",
                "burn_logs 365..=382 ids 7..=7"
            ]
        );
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 382);
        assert_eq!(chain.next_burn_id, 8);
        assert_eq!(chain.window, None);
        assert_eq!(chain.failed_ticks, 0);
    }

    /// Providers that run a call at a block they do not have in their newest block, instead of
    /// refusing it: `getBlockNumber()` answers a lower number, no window opens, the tick fails,
    /// and a critical alert is raised once a day.
    #[test]
    fn providers_answering_blocks_they_do_not_have_read_no_burn_and_alert() {
        setup_chain(open_chain(100, 7));
        let reader = FakeReader::new(500, info(9, 42))
            .with_chain_head(388)
            .clamping_future_blocks()
            .with_logs(vec![burn_log(7, 380, one())]);
        assert_eq!(tick(&reader), 0);
        assert_eq!(
            reader.calls(),
            vec!["head", "bridge_info 488", "block_number 494"]
        );
        let chain = chain_state();
        assert_eq!(chain.window, None);
        assert_eq!(chain.last_scraped_block, 100);
        assert_eq!(chain.failed_ticks, 1);
        assert_eq!(saved_count(), 0);
        let critical: Vec<_> = bridge()
            .alerts
            .into_iter()
            .filter(|a| a.severity == Severity::Critical)
            .collect();
        assert_eq!(critical.len(), 1);
        assert!(
            critical[0]
                .message
                .contains("answer getBlockNumber() at a block they do not have"),
            "{}",
            critical[0].message
        );
        assert!(chain_state()
            .last_error
            .unwrap()
            .contains("getBlockNumber() at block 494 answered block 388"));

        // the head and the chain move on: the alert is not raised again the same day
        let reader = FakeReader::new(530, info(9, 42))
            .with_chain_head(418)
            .clamping_future_blocks();
        assert_eq!(tick(&reader), 0);
        assert_eq!(chain_state().failed_ticks, 2);
        assert_eq!(bridge().alerts.len(), 1);
    }

    /// No Multicall3 on the chain: `getBlockNumber()` returns no number. The tick fails without
    /// the fallback, and a critical alert says why.
    #[test]
    fn a_chain_without_multicall3_reads_no_burn_and_alerts() {
        setup_chain(open_chain(100, 7));
        let reader = FakeReader::new(400, info(9, 42)).without_multicall();
        assert_eq!(tick(&reader), 0);
        assert_eq!(
            reader.calls(),
            vec!["head", "bridge_info 388", "block_number 394"]
        );
        let chain = chain_state();
        assert_eq!(chain.failed_ticks, 1);
        assert_eq!(chain.window, None);
        let alerts = bridge().alerts;
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].severity, Severity::Critical);
        assert!(
            alerts[0].message.contains("no block number"),
            "{}",
            alerts[0].message
        );
    }

    /// A window as wide as the cap needs `to_block` itself for its confirmations: if that check
    /// fails there is no lower block to try, and the tick fails after one call.
    #[test]
    fn a_window_as_wide_as_the_cap_does_not_check_the_same_block_twice() {
        setup_chain(open_chain(100, 7));
        let reader = FakeReader::new(10_000, info(9, 42)).with_block_number_failing_at(600);
        assert_eq!(tick(&reader), 0);
        assert_eq!(
            reader.calls(),
            vec!["head", "bridge_info 600", "block_number 600"]
        );
        assert_eq!(chain_state().failed_ticks, 1);
    }

    /// The providers behind the head endpoint by more than the margin: `to_block`, which they
    /// had for the first read, is checked instead, the window ends `confirmations` below it,
    /// and the tick goes on.
    #[test]
    fn providers_behind_the_head_endpoint_confirm_a_lower_end() {
        setup_chain(open_chain(100, 7));
        let reader = FakeReader::new(400, info(8, 42))
            .with_chain_head(392)
            .with_info_at(376, info(8, 41))
            .with_logs(vec![burn_log(7, 200, one())]);
        assert_eq!(tick(&reader), 1);
        assert_eq!(
            reader.calls(),
            vec![
                "head",
                "bridge_info 388",
                "block_number 394",
                "block_number 388",
                "bridge_info 376",
                "burn_logs 89..=376 ids 7..=7"
            ]
        );
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 376);
        assert_eq!(chain.next_burn_id, 8);
        assert_eq!(chain.failed_ticks, 0);
    }

    /// The same, with the cursor already past the lower end: the tick waits for the head to
    /// move on, and does not count as failed.
    #[test]
    fn providers_behind_with_the_cursor_near_the_head_wait() {
        setup_chain(open_chain(380, 7));
        let reader = FakeReader::new(400, info(8, 42)).with_chain_head(392);
        assert_eq!(tick(&reader), 0);
        assert_eq!(
            reader.calls(),
            vec!["head", "bridge_info 388", "block_number 394"]
        );
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 380);
        assert_eq!(chain.window, None);
        assert_eq!(chain.failed_ticks, 0);
        let error = chain.last_error.unwrap();
        assert!(
            error.starts_with("waiting: getBlockNumber() at block 394"),
            "{error}"
        );
    }

    /// Both checks fail: the tick fails, and the error names both blocks.
    #[test]
    fn a_window_whose_end_cannot_be_confirmed_fails_the_tick() {
        setup_chain(open_chain(100, 7));
        let reader = FakeReader::new(400, info(9, 42))
            .with_block_number_failing_at(394)
            .with_block_number_failing_at(388);
        assert_eq!(tick(&reader), 0);
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 100);
        assert_eq!(chain.window, None);
        assert_eq!(chain.failed_ticks, 1);
        let error = chain.last_error.unwrap();
        assert!(
            error.contains(
                "getBlockNumber() at block 394, 12 confirmations past the window end 382"
            ) && error
                .contains("getBlockNumber() at block 388, 12 confirmations past the lower end 376")
                && error.contains("the providers disagree"),
            "{error}"
        );
    }

    /// A head reported too high moves the cursor of a window with no new burn to the newest
    /// block. A reorg then puts a burn into that block; the head is far ahead when the scraper
    /// next reads. The window searches `confirmations` blocks below the cursor, ends
    /// `confirmations` short of the 500 block cap so the call spans at most 500 blocks, and
    /// saves the burn.
    #[test]
    fn a_burn_a_reorg_put_below_the_cursor_is_found() {
        setup_chain(open_chain(100, 7));
        let liar = FakeReader::new(400, info(7, 42)).with_chain_head(388);
        assert_eq!(tick(&liar), 0);
        assert_eq!(liar.calls(), vec!["head", "bridge_info 388"]);
        assert_eq!(chain_state().last_scraped_block, 388);

        let reader = FakeReader::new(10_000, info(8, 41)).with_logs(vec![burn_log(7, 388, one())]);
        assert_eq!(tick(&reader), 1);
        assert_eq!(
            reader.calls(),
            vec![
                "head",
                "bridge_info 888",
                "block_number 888",
                "bridge_info 876",
                "burn_logs 377..=876 ids 7..=7"
            ]
        );
        assert_eq!(876 - 377 + 1, u64::from(MAX_BLOCK_RANGE));
        let chain = chain_state();
        assert_eq!(chain.next_burn_id, 8);
        assert_eq!(chain.last_scraped_block, 876);
        assert_eq!(chain.failed_ticks, 0);
    }

    /// The logs call and the batch check start at the same block: `confirmations` below the
    /// block after the cursor, and no more than [MAX_BLOCK_RANGE] blocks below the window's end,
    /// for a window as wide as the cap opened before the search existed.
    #[test]
    fn the_logs_call_and_the_batch_check_search_the_same_blocks() {
        for (to_block, from_block) in [(400, 89), (588, 89), (600, 101)] {
            let chain = with_window(open_chain(100, 10), to_block, 11, 9);
            assert_eq!(
                next_action(&chain, &cfg()),
                TickAction::FetchBatch {
                    from_block,
                    to_block,
                    ids: vec![10]
                }
            );
            let below = apply_batch(
                &mut chain.clone(),
                &cfg(),
                &[10],
                &[burn_log(10, from_block - 1, one())],
                token(),
                5,
            );
            assert_eq!(
                below.unwrap_err(),
                BatchError::OutOfRange {
                    burn_id: 10,
                    block: from_block - 1
                }
            );
            let mut lowest = chain.clone();
            let records = apply_batch(
                &mut lowest,
                &cfg(),
                &[10],
                &[burn_log(10, from_block, one())],
                token(),
                5,
            )
            .unwrap();
            assert_eq!(records.len(), 1);
            assert_eq!(lowest.last_scraped_block, to_block);
        }
    }

    /// The burn count only grows along one chain: higher at the window's end than at the first
    /// read, a later block, the reads came from two forks, and nothing opens.
    #[test]
    fn a_burn_count_higher_at_the_end_than_at_the_first_read_fails_the_tick() {
        setup_chain(open_chain(100, 7));
        let reader = FakeReader::new(400, info(8, 42)).with_info_at(382, info(9, 42));
        assert_eq!(tick(&reader), 0);
        let chain = chain_state();
        assert_eq!(chain.window, None);
        assert_eq!(chain.last_scraped_block, 100);
        assert_eq!(chain.failed_ticks, 1);
        let error = chain.last_error.unwrap();
        assert!(error.contains("changed between the reads"), "{error}");
    }

    /// Burns only in the margin's blocks are read at the next tick: the window's end, read
    /// again, shows none, and the cursor moves to it.
    #[test]
    fn burns_in_the_margin_wait_for_the_next_tick() {
        setup_chain(open_chain(100, 7));
        let reader = FakeReader::new(400, info(9, 42))
            .with_info_at(382, info(7, 40))
            .with_logs(vec![burn_log(7, 385, one()), burn_log(8, 388, one())]);
        assert_eq!(tick(&reader), 0);
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 382);
        assert_eq!(chain.next_burn_id, 7);
        assert_eq!(chain.window, None);
        assert_eq!(chain.failed_ticks, 0);

        // 30 blocks later both are confirmed and read
        let reader = FakeReader::new(430, info(9, 42))
            .with_logs(vec![burn_log(7, 385, one()), burn_log(8, 388, one())]);
        assert_eq!(tick(&reader), 2);
        assert_eq!(chain_state().next_burn_id, 9);
    }

    /// A window with burns far below the head ends `confirmations` short of the 500 block cap,
    /// so its logs call, which starts `confirmations` below the cursor, spans 500 blocks.
    #[test]
    fn a_catch_up_window_with_burns_ends_confirmations_short_of_the_cap() {
        setup_chain(open_chain(100, 7));
        let reader = FakeReader::new(10_000, info(9, 42))
            .with_logs(vec![burn_log(7, 200, one()), burn_log(8, 588, one())]);
        assert_eq!(tick(&reader), 2);
        assert_eq!(
            reader.calls(),
            vec![
                "head",
                "bridge_info 600",
                "block_number 600",
                "bridge_info 588",
                "burn_logs 89..=588 ids 7..=8"
            ]
        );
        assert_eq!(chain_state().last_scraped_block, 588);
    }

    /// Burns past the cursor but within the margin of `head - confirmations`, with the cursor
    /// that close to it: the tick waits, and does not count as failed.
    #[test]
    fn burns_too_close_to_the_head_wait_without_a_failure() {
        setup_chain(open_chain(100, 7));
        let reader = FakeReader::new(115, info(9, 42));
        assert_eq!(tick(&reader), 0);
        assert_eq!(reader.calls(), vec!["head", "bridge_info 103"]);
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 100);
        assert_eq!(chain.window, None);
        assert_eq!(chain.failed_ticks, 0);
    }

    #[test]
    fn lower_next_burn_id_stops_chain_as_reorg() {
        let mut chain = open_chain(100, 7);
        let reason = apply_window_open(&mut chain, 600, &info(6, 0), &expected()).unwrap_err();
        assert!(reason.contains("reorg"), "{reason}");
        assert_eq!(chain.stopped, Some(reason));
        assert_eq!(chain.last_scraped_block, 100);
        assert_eq!(chain.next_burn_id, 7);
        assert_eq!(chain.window, None);

        setup_chain(open_chain(100, 7));
        let reader = FakeReader::new(1_000, info(6, 0));
        tick(&reader);
        let chain = chain_state();
        assert!(chain.stopped.as_deref().unwrap().contains("reorg"));
        assert_eq!(chain.last_scraped_block, 100);
        assert_eq!(bridge().alerts.len(), 1);
        assert_eq!(bridge().alerts[0].severity, Severity::Critical);

        reader.clear_calls();
        tick(&reader);
        assert!(reader.calls().is_empty());
    }

    #[test]
    fn signer_change_after_the_start_stops_the_chain() {
        let mut chain = open_chain(100, 7);
        let changed = BridgeInfo {
            icp_signer: [0x99; 20],
            ..info(9, 0)
        };
        let reason = apply_window_open(&mut chain, 600, &changed, &expected()).unwrap_err();
        assert!(reason.contains("icpSigner"), "{reason}");
        assert_eq!(chain.stopped, Some(reason));
        assert_eq!(chain.window, None);
    }

    type ErrorCheck = fn(&BatchError) -> bool;

    #[test]
    fn batch_saved_only_if_every_id_exactly_once() {
        let window_chain = || with_window(open_chain(100, 10), 600, 13, 9);
        let ids = [10, 11, 12];
        let good = vec![
            burn_log(10, 101, one()),
            burn_log(11, 300, one()),
            burn_log(12, 600, one()),
        ];
        let mut removed = good[2].clone();
        removed.removed = true;
        let mut elsewhere = good[2].clone();
        elsewhere.address = [0x0E; 20];

        let cases: Vec<(Vec<RawLog>, ErrorCheck)> = vec![
            // missing
            (vec![good[0].clone(), good[2].clone()], |e| {
                *e == BatchError::Missing(11)
            }),
            (vec![], |e| *e == BatchError::Missing(10)),
            // duplicate
            (
                vec![
                    good[0].clone(),
                    good[1].clone(),
                    good[1].clone(),
                    good[2].clone(),
                ],
                |e| *e == BatchError::Duplicate(11),
            ),
            // extra, inside and outside the window
            (
                vec![
                    good[0].clone(),
                    good[1].clone(),
                    good[2].clone(),
                    burn_log(13, 400, one()),
                ],
                |e| *e == BatchError::Unexpected(13),
            ),
            (
                vec![
                    burn_log(9, 400, one()),
                    good[0].clone(),
                    good[1].clone(),
                    good[2].clone(),
                ],
                |e| *e == BatchError::Unexpected(9),
            ),
            // outside the window's blocks
            (
                vec![good[0].clone(), good[1].clone(), burn_log(12, 601, one())],
                |e| {
                    *e == BatchError::OutOfRange {
                        burn_id: 12,
                        block: 601,
                    }
                },
            ),
            (
                vec![burn_log(10, 100, one()), good[1].clone(), good[2].clone()],
                |e| {
                    *e == BatchError::OutOfRange {
                        burn_id: 10,
                        block: 100,
                    }
                },
            ),
            // not a valid log of the token
            (vec![good[0].clone(), good[1].clone(), removed], |e| {
                matches!(e, BatchError::BadLog(_))
            }),
            (vec![good[0].clone(), good[1].clone(), elsewhere], |e| {
                matches!(e, BatchError::BadLog(_))
            }),
        ];
        for (logs, is_expected_error) in cases {
            let mut chain = window_chain();
            let before = chain.clone();
            let err = apply_batch(&mut chain, &cfg(), &ids, &logs, token(), 5).unwrap_err();
            assert!(is_expected_error(&err), "{err:?}");
            assert_eq!(chain, before);
        }

        // ids that don't continue from the cursor, or pass the window's end
        let mut chain = window_chain();
        assert_eq!(
            apply_batch(&mut chain, &cfg(), &[11, 12], &good[1..], token(), 5),
            Err(BatchError::NotNextIds)
        );
        assert_eq!(
            apply_batch(
                &mut chain,
                &cfg(),
                &[10, 12],
                &[good[0].clone(), good[2].clone()],
                token(),
                5
            ),
            Err(BatchError::NotNextIds)
        );
        let mut more = good.clone();
        more.push(burn_log(13, 600, one()));
        assert_eq!(
            apply_batch(&mut chain, &cfg(), &[10, 11, 12, 13], &more, token(), 5),
            Err(BatchError::NotNextIds)
        );
        assert_eq!(
            apply_batch(&mut open_chain(100, 10), &cfg(), &ids, &good, token(), 5),
            Err(BatchError::NoWindow)
        );
        assert_eq!(chain, window_chain());

        // every id once: saved in id order
        let records = apply_batch(&mut chain, &cfg(), &ids, &good, token(), 5).unwrap();
        assert_eq!(
            records.iter().map(|r| r.burn_id).collect::<Vec<_>>(),
            vec![10, 11, 12]
        );
        assert_eq!(chain.next_burn_id, 13);

        // through the reader, a dropped log saves nothing and fails the tick
        setup_chain(window_chain());
        let reader =
            FakeReader::new(1_000, info(13, 9)).with_logs(vec![good[0].clone(), good[2].clone()]);
        assert_eq!(tick(&reader), 0);
        assert_eq!(saved_count(), 0);
        assert!(queued_ids().is_empty());
        let chain = chain_state();
        assert_eq!(chain.next_burn_id, 10);
        assert_eq!(chain.failed_ticks, 1);
        assert!(chain.last_error.as_deref().unwrap().contains("Missing(11)"));
    }

    #[test]
    fn records_carry_the_log_and_the_decoded_burn() {
        let mut chain = with_window(open_chain(100, 0), 600, 1, 1);
        let log = burn_log(0, 321, one());
        let records = apply_batch(
            &mut chain,
            &cfg(),
            &[0],
            std::slice::from_ref(&log),
            token(),
            77,
        )
        .unwrap();
        let record = &records[0];
        assert_eq!(record.chain, CHAIN);
        assert_eq!(record.token.to_lowercase(), cfg().token.to_lowercase());
        assert_eq!(record.burn_id, 0);
        assert_eq!(
            record.tx_hash,
            format!("0x{}", alloy_primitives::hex::encode(log.tx_hash))
        );
        assert_eq!(record.log_index, 0);
        assert_eq!(record.block_number, 321);
        assert_eq!(
            record.evm_from.to_lowercase(),
            format!("0x{}", "f0".repeat(20))
        );
        assert_eq!(record.to, recipient());
        assert_eq!(record.amount, one());
        assert_eq!(record.discovered_at, 77);
        assert_eq!(record.status, InboundStatus::Queued);
    }

    #[test]
    fn unsorted_logs_across_batch_boundary_are_saved_in_order() {
        // 60 burns; 49 and 50 are in one transaction at block 300, across the batch boundary
        let logs: Vec<RawLog> = (0..60u64)
            .map(|id| {
                let block = match id {
                    49 | 50 => 300,
                    id if id < 49 => 101 + id,
                    id => 400 + id,
                };
                burn_log(id, block, one())
            })
            .collect();
        setup_chain(open_chain(100, 0));
        let reader = FakeReader::new(1_000, info(60, 77)).with_logs(logs);

        assert_eq!(tick(&reader), 60);
        assert_eq!(
            reader.calls(),
            vec![
                "head",
                "bridge_info 600",
                "block_number 600",
                "bridge_info 588",
                "burn_logs 89..=588 ids 0..=49",
                "burn_logs 89..=588 ids 50..=59",
            ]
        );
        assert_eq!(queued_ids(), (0..60).collect::<Vec<_>>());
        assert_eq!(saved_count(), 60);
        let r49 = with_inbound(|m| m.get(&(deployment(), 49)).unwrap());
        let r50 = with_inbound(|m| m.get(&(deployment(), 50)).unwrap());
        assert_eq!(r49.tx_hash, r50.tx_hash);
        assert_eq!(r49.block_number, 300);

        let chain = chain_state();
        assert_eq!(chain.next_burn_id, 60);
        assert_eq!(chain.last_scraped_block, 588);
        assert_eq!(chain.window, None);
        assert_eq!(
            chain.supply,
            Some(SupplyReading {
                block: 588,
                total_supply: U256::from(77u64)
            })
        );
        assert_eq!(bridge().next_queue_seq, 60);
    }

    #[test]
    fn last_batch_closes_window_and_commits_supply_reading() {
        let mut chain = with_window(open_chain(100, 0), 600, 3, 77);
        let logs = [
            burn_log(0, 200, one()),
            burn_log(1, 300, one()),
            burn_log(2, 500, one()),
        ];

        // not the last batch: the window stays open, the cursor block and supply stay
        let records = apply_batch(&mut chain, &cfg(), &[0, 1], &logs[..2], token(), 5).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(chain.next_burn_id, 2);
        assert!(chain.window.is_some());
        assert_eq!(chain.last_scraped_block, 100);
        assert_eq!(
            chain.supply,
            Some(SupplyReading {
                block: 100,
                total_supply: U256::from(5u64)
            })
        );
        assert_eq!(
            next_action(&chain, &cfg()),
            TickAction::FetchBatch {
                from_block: 101,
                to_block: 600,
                ids: vec![2],
            }
        );

        // the last batch closes it
        apply_batch(&mut chain, &cfg(), &[2], &logs[2..], token(), 5).unwrap();
        assert_eq!(chain.next_burn_id, 3);
        assert_eq!(chain.window, None);
        assert_eq!(chain.last_scraped_block, 600);
        assert_eq!(
            chain.supply,
            Some(SupplyReading {
                block: 600,
                total_supply: U256::from(77u64)
            })
        );
        assert_eq!(next_action(&chain, &cfg()), TickAction::OpenWindow);
    }

    #[test]
    fn batch_with_amount_above_u128_is_saved() {
        let huge = U256::MAX;
        let mut chain = with_window(open_chain(100, 0), 600, 2, 0);
        let logs = [
            burn_log(0, 200, huge),
            burn_log(1, 201, U256::from(1u64) << 200),
        ];
        let records = apply_batch(&mut chain, &cfg(), &[0, 1], &logs, token(), 5).unwrap();
        assert_eq!(records[0].amount, U256::MAX);
        assert_eq!(records[1].amount, U256::from(1u64) << 200);

        // through the reader, with a supply reading of U256::MAX too
        setup_chain(open_chain(100, 0));
        let mut info = info(2, 0);
        info.total_supply = U256::MAX;
        let reader = FakeReader::new(1_000, info).with_logs(logs.to_vec());
        assert_eq!(tick(&reader), 2);
        let saved = with_inbound(|m| m.get(&(deployment(), 0)).unwrap());
        assert_eq!(saved.amount, U256::MAX);
        let chain = chain_state();
        assert_eq!(chain.next_burn_id, 2);
        assert_eq!(chain.supply.unwrap().total_supply, U256::MAX);
    }

    #[test]
    fn rpc_error_changes_nothing_and_counts_failed_tick() {
        let logs: Vec<RawLog> = (0..3).map(|id| burn_log(id, 200 + id, one())).collect();
        // a failed head call, a failed eth_call (both with no window open), and a failed
        // eth_getLogs (window already open)
        for failing in ["head", "bridge_info", "burn_logs"] {
            let start = if failing == "burn_logs" {
                with_window(open_chain(100, 0), 600, 3, 9)
            } else {
                open_chain(100, 0)
            };
            setup_chain(start);
            let reader = FakeReader::new(1_000, info(3, 9)).with_logs(logs.clone());
            let error = RpcError::Failed(format!("{failing} failed: the providers disagree"));
            match failing {
                "head" => *reader.head.borrow_mut() = Err(error),
                "bridge_info" => *reader.info.borrow_mut() = Err(error),
                _ => *reader.fail_logs_call.borrow_mut() = Some(1),
            }
            let before = bridge();

            assert_eq!(tick(&reader), 0);

            let after = bridge();
            let mut expected = before.clone();
            let chain = expected.chain_state_mut(CHAIN).unwrap();
            chain.failed_ticks = 1;
            chain.last_error = after.chain_state(CHAIN).unwrap().last_error.clone();
            assert!(chain.last_error.is_some());
            assert_eq!(after, expected, "{failing}");
            assert_eq!(saved_count(), 0);
            assert!(queued_ids().is_empty());
        }

        // a bridgeInfo() that both providers return but that does not decode is retried
        // after the start (only the first tick stops on it)
        setup_chain(open_chain(100, 0));
        let reader = FakeReader::new(1_000, info(3, 9));
        *reader.info.borrow_mut() = Err(RpcError::BadAnswer("bad bridgeInfo() return".into()));
        tick(&reader);
        let chain = chain_state();
        assert_eq!(chain.stopped, None);
        assert_eq!(chain.failed_ticks, 1);
        assert_eq!(chain.window, None);
    }

    #[test]
    fn open_window_resumes_after_failure_mid_batches() {
        let logs: Vec<RawLog> = (0..120).map(|id| burn_log(id, 101 + id, one())).collect();
        setup_chain(open_chain(100, 0));
        let reader = FakeReader::new(1_000, info(120, 7)).with_logs(logs);
        *reader.fail_logs_call.borrow_mut() = Some(2);

        // batch 1 is saved, batch 2 fails: the window stays open at id 50
        assert_eq!(tick(&reader), 50);
        let chain = chain_state();
        assert_eq!(chain.next_burn_id, 50);
        assert_eq!(chain.last_scraped_block, 100);
        assert_eq!(
            chain.window,
            Some(Window {
                to_block: 588,
                end_burn_id: 120,
                total_supply: U256::from(7u64)
            })
        );
        assert_eq!(chain.failed_ticks, 1);
        assert_eq!(queued_ids(), (0..50).collect::<Vec<_>>());

        // the next tick goes on with id 50, without reading the head or bridgeInfo() again
        reader.clear_calls();
        *reader.fail_logs_call.borrow_mut() = None;
        assert_eq!(tick(&reader), 70);
        assert_eq!(
            reader.calls(),
            vec![
                "burn_logs 89..=588 ids 50..=99",
                "burn_logs 89..=588 ids 100..=119",
            ]
        );
        let chain = chain_state();
        assert_eq!(chain.next_burn_id, 120);
        assert_eq!(chain.last_scraped_block, 588);
        assert_eq!(chain.window, None);
        assert_eq!(chain.failed_ticks, 0);
        assert_eq!(queued_ids(), (0..120).collect::<Vec<_>>());
    }

    /// Agreed logs that miss an id, while the window's end block still holds the window's
    /// `nextBurnId`: lagging providers, so the tick fails and is retried; the chain runs on.
    #[test]
    fn failed_batch_checks_without_reorg_fail_the_tick_only() {
        // burn 1 is missing from both providers' logs
        let logs = vec![burn_log(0, 101, one()), burn_log(2, 103, one())];
        setup_chain(with_window(open_chain(100, 0), 600, 3, 7));
        let reader = FakeReader::new(1_000, info(3, 7)).with_logs(logs);

        assert_eq!(tick(&reader), 0);
        assert_eq!(
            reader.calls(),
            vec!["burn_logs 101..=600 ids 0..=2", "bridge_info 600"]
        );
        let chain = chain_state();
        assert_eq!(chain.stopped, None);
        assert_eq!(chain.failed_ticks, 1);
        assert_eq!(chain.next_burn_id, 0);
        assert!(chain.window.is_some());
        assert!(chain.last_error.unwrap().contains("Missing(1)"));
        assert!(queued_ids().is_empty());
    }

    /// Agreed logs that fail the checks, and the window's end block now holds another
    /// `nextBurnId`: a reorg deeper than the confirmations changed the window, so the chain
    /// stops and an SNS ChainReset restarts it.
    #[test]
    fn failed_batch_checks_after_reorg_stop_the_chain() {
        // after the reorg only burns 0 and 1 exist at block 600
        let logs = vec![burn_log(0, 101, one()), burn_log(1, 102, one())];
        setup_chain(with_window(open_chain(100, 0), 600, 3, 7));
        let reader = FakeReader::new(1_000, info(2, 7)).with_logs(logs);

        assert_eq!(tick(&reader), 0);
        assert_eq!(
            reader.calls(),
            vec!["burn_logs 101..=600 ids 0..=2", "bridge_info 600"]
        );
        let chain = chain_state();
        let reason = chain.stopped.clone().expect("the chain stops");
        assert!(
            reason.contains("nextBurnId at block 600 is now 2, the open window ends at 3"),
            "{reason}"
        );
        assert_eq!(chain.next_burn_id, 0);
        assert!(queued_ids().is_empty());
        let critical = bridge()
            .alerts
            .iter()
            .filter(|a| a.severity == Severity::Critical && a.message.contains("stopped"))
            .count();
        assert_eq!(critical, 1);

        // a stopped chain does nothing more
        reader.clear_calls();
        assert_eq!(tick(&reader), 0);
        assert!(reader.calls().is_empty());
    }

    #[test]
    fn open_window_resumes_after_an_upgrade() {
        let logs: Vec<RawLog> = (0..120).map(|id| burn_log(id, 101 + id, one())).collect();
        setup_chain(open_chain(100, 0));
        let reader = FakeReader::new(1_000, info(120, 7)).with_logs(logs);
        *reader.fail_logs_call.borrow_mut() = Some(2);
        assert_eq!(tick(&reader), 50);

        // an upgrade serializes the heap state; the maps stay in stable memory
        let mut bytes = Vec::new();
        bity_ic_serializer::serialize(&bridge(), &mut bytes).unwrap();
        let restored: BridgeState = bity_ic_serializer::deserialize(bytes.as_slice()).unwrap();
        assert_eq!(restored, bridge());
        mutate_state(|s| s.data.bridge = restored);

        reader.clear_calls();
        *reader.fail_logs_call.borrow_mut() = None;
        assert_eq!(tick(&reader), 70);
        assert_eq!(reader.calls()[0], "burn_logs 89..=588 ids 50..=99");
        assert_eq!(chain_state().next_burn_id, 120);
        assert_eq!(queued_ids(), (0..120).collect::<Vec<_>>());
    }

    #[test]
    fn a_tick_fetches_a_bounded_number_of_batches() {
        let total = (MAX_BATCHES_PER_TICK as u64 + 2) * 50;
        let logs: Vec<RawLog> = (0..total)
            .map(|id| burn_log(id, 101 + id % 400, one()))
            .collect();
        setup_chain(open_chain(100, 0));
        let reader = FakeReader::new(1_000, info(total, 7)).with_logs(logs);

        assert_eq!(tick(&reader), MAX_BATCHES_PER_TICK as u64 * 50);
        let chain = chain_state();
        assert_eq!(chain.next_burn_id, MAX_BATCHES_PER_TICK as u64 * 50);
        assert!(chain.window.is_some());
        assert_eq!(chain.failed_ticks, 0);

        assert_eq!(tick(&reader), 100);
        assert_eq!(chain_state().next_burn_id, total);
        assert_eq!(chain_state().window, None);
    }

    #[test]
    fn a_burn_id_saved_before_is_never_saved_again() {
        // a ChainReset that moves next_burn_id back must not queue a burn twice
        setup_chain(with_window(open_chain(100, 0), 600, 2, 1));
        let reader = FakeReader::new(1_000, info(2, 1))
            .with_logs(vec![burn_log(0, 200, one()), burn_log(1, 201, one())]);
        assert_eq!(tick(&reader), 2);
        mutate_state(|s| {
            *s.data.bridge.chain_state_mut(CHAIN).unwrap() =
                with_window(open_chain(100, 0), 600, 2, 1)
        });

        assert_eq!(tick(&reader), 0);
        assert_eq!(queued_ids(), vec![0, 1]);
        let chain = chain_state();
        assert!(chain.stopped.as_deref().unwrap().contains("already saved"));
        assert_eq!(chain.next_burn_id, 0);
        assert_eq!(bridge().alerts.back().unwrap().severity, Severity::Critical);
    }

    #[test]
    fn five_failed_ticks_raise_alert() {
        setup_chain(open_chain(100, 0));
        let reader = FakeReader::new(1_000, info(0, 0));
        *reader.head.borrow_mut() = Err(RpcError::Failed("head call: timeout".into()));
        for n in 1..=4 {
            tick(&reader);
            assert_eq!(chain_state().failed_ticks, n);
            assert!(bridge().alerts.is_empty());
        }
        tick(&reader);
        assert_eq!(chain_state().failed_ticks, 5);
        let alerts = bridge().alerts;
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].severity, Severity::Warning);
        assert!(
            alerts[0].message.contains("timeout"),
            "{}",
            alerts[0].message
        );

        tick(&reader);
        assert_eq!(bridge().alerts.len(), 1);

        // a good tick starts the count again
        *reader.head.borrow_mut() = Ok(1_000);
        tick(&reader);
        assert_eq!(chain_state().failed_ticks, 0);
    }

    fn skipping(chain: ChainState) -> ChainState {
        ChainState {
            skip_to_head: true,
            ..chain
        }
    }

    #[test]
    fn skip_to_head_with_no_burn_moves_the_cursor_past_the_window_cap() {
        setup_chain(skipping(open_chain(100, 3)));
        let reader = FakeReader::new(10_000, info(3, 7));
        assert_eq!(tick(&reader), 0);
        // one bridgeInfo() at the confirmed head, 9_888 blocks past the cursor, and no logs
        assert_eq!(reader.calls(), vec!["head", "bridge_info 9988"]);
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 9_988);
        assert_eq!(chain.next_burn_id, 3);
        assert_eq!(chain.window, None);
        assert_eq!(
            chain.supply,
            Some(SupplyReading {
                block: 9_988,
                total_supply: U256::from(7u64)
            })
        );
        assert!(!chain.skip_to_head);
        assert_eq!(chain.failed_ticks, 0);

        // once only: the next tick reads a capped window again
        reader.clear_calls();
        *reader.head.borrow_mut() = Ok(20_000);
        tick(&reader);
        assert_eq!(reader.calls(), vec!["head", "bridge_info 10488"]);
    }

    #[test]
    fn skip_to_head_with_burns_in_between_reads_them_as_usual() {
        setup_chain(skipping(open_chain(100, 0)));
        let reader = FakeReader::new(10_000, info(2, 2))
            .with_logs(vec![burn_log(0, 150, one()), burn_log(1, 400, one())]);
        assert_eq!(tick(&reader), 2);
        assert_eq!(
            reader.calls(),
            vec![
                "head",
                "bridge_info 9988",
                "bridge_info 600",
                "block_number 600",
                "bridge_info 588",
                "burn_logs 89..=588 ids 0..=1",
            ]
        );
        assert_eq!(queued_ids(), vec![0, 1]);
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 588);
        assert_eq!(chain.next_burn_id, 2);
        assert!(!chain.skip_to_head);
    }

    #[test]
    fn skip_to_head_waits_for_the_open_window_to_close() {
        setup_chain(skipping(with_window(open_chain(100, 0), 600, 2, 2)));
        let reader = FakeReader::new(10_000, info(2, 2))
            .with_logs(vec![burn_log(0, 150, one()), burn_log(1, 400, one())]);
        assert_eq!(tick(&reader), 2);
        assert_eq!(reader.calls(), vec!["burn_logs 101..=600 ids 0..=1"]);
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 600);
        assert!(chain.skip_to_head);

        reader.clear_calls();
        tick(&reader);
        assert_eq!(reader.calls(), vec!["head", "bridge_info 9988"]);
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 9_988);
        assert_eq!(chain.next_burn_id, 2);
        assert!(!chain.skip_to_head);
    }

    #[test]
    fn skip_to_head_at_the_head_only_clears_the_flag() {
        setup_chain(skipping(open_chain(995, 0)));
        let reader = FakeReader::new(1_000, info(0, 5));
        tick(&reader);
        assert_eq!(reader.calls(), vec!["head"]);
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 995);
        assert!(!chain.skip_to_head);
        assert_eq!(chain.failed_ticks, 0);
    }

    #[test]
    fn skip_to_head_flag_stays_when_the_call_fails() {
        setup_chain(skipping(open_chain(100, 0)));
        let reader = FakeReader::new(10_000, info(0, 5));
        *reader.info.borrow_mut() = Err(RpcError::Failed("eth_call: timeout".into()));
        tick(&reader);
        let chain = chain_state();
        assert_eq!(chain.last_scraped_block, 100);
        assert!(chain.skip_to_head);
        assert_eq!(chain.failed_ticks, 1);
    }
}

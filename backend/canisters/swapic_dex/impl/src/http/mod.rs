//! The HTTP routes: `/metrics` (JSON) and `/logs` and `/trace` (the repo's bounded logger),
//! as gldt_swap serves them.

use http_request::{build_json_response, encode_logs, extract_route, Route};
use ic_stable_structures::Memory;
use serde::Serialize;
use swapic_dex_core::store::Store;
use types::HttpResponse;

use crate::state::State;

/// What only the IC knows, read by the endpoint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Runtime {
    /// Nanoseconds since the Unix epoch.
    pub now: u64,
    pub cycles: u128,
    pub stable_memory_bytes: u64,
    pub heap_memory_bytes: u64,
}

/// The `/metrics` body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Metrics {
    pub version: String,
    pub commit_hash: String,
    pub now: u64,
    pub cycles: u128,
    pub stable_memory_bytes: u64,
    /// The bytes of the event log, index and stored events: the log only grows, and a full
    /// one refuses every commit outside an upgrade, so alert on this well before it nears
    /// the memory manager's limit.
    pub event_log_bytes: u64,
    /// The bytes of stable memory the memory manager can still hand out, to the log or any
    /// stable map. Below `EXIT_ROOM_BYTES` (4 GiB) the log keeps its last room for exits.
    pub event_log_free_bytes: u64,
    /// The log keeps its last room for exits: new swaps, liquidity adds, positions, pools,
    /// deposits and partial removes are refused with `EventLogNearlyFull` until an upgrade
    /// makes room.
    pub event_log_nearly_full: bool,
    pub heap_memory_bytes: u64,
    pub event_count: u64,
    pub token_count: u32,
    pub pool_count: u32,
    pub positions_opened: u64,
    pub open_transfers: u64,
    /// Waiting deposit calls whose stored bytes do not decode. Each may be a deposit the
    /// ledger executed: they stay until an upgrade with code that reads them settles them.
    /// Only memory written before an upgrade holds them, so the upgrade counts them, and this
    /// reads that count without reading the waiting list.
    pub damaged_waiting_deposits: u64,
    pub guardians: usize,
    pub paused_swaps: bool,
    pub paused_add_liquidity: bool,
    pub paused_remove_liquidity: bool,
    pub paused_deposits: bool,
    pub paused_withdrawals: bool,
}

/// The `/metrics` body: `state`, `runtime`, and the damaged entries of custody's waiting list,
/// counted at the last upgrade.
pub fn metrics<M: Memory>(state: &State<M>, runtime: &Runtime) -> Metrics {
    let config = state.store.config();
    let counters = state.store.counters();
    let version = config.version;
    Metrics {
        version: format!("{}.{}.{}", version.major, version.minor, version.patch),
        commit_hash: config.commit_hash,
        now: runtime.now,
        cycles: runtime.cycles,
        stable_memory_bytes: runtime.stable_memory_bytes,
        event_log_bytes: state.log.bytes(),
        event_log_free_bytes: state.log.free_bytes(),
        event_log_nearly_full: !state.has_entry_room(),
        heap_memory_bytes: runtime.heap_memory_bytes,
        event_count: state.log.len(),
        token_count: counters.next_token_id.0,
        pool_count: counters.next_pool_id.0,
        positions_opened: counters.next_position_id.0,
        open_transfers: state.store.transfer_count(),
        damaged_waiting_deposits: crate::custody::damaged_waiting_deposits(),
        guardians: config.guardians.len(),
        paused_swaps: config.paused.swaps,
        paused_add_liquidity: config.paused.add_liquidity,
        paused_remove_liquidity: config.paused.remove_liquidity,
        paused_deposits: config.paused.deposits,
        paused_withdrawals: config.paused.withdrawals,
    }
}

/// The response to a request for `url`.
pub fn respond<M: Memory>(url: &str, state: &State<M>, runtime: &Runtime) -> HttpResponse {
    match extract_route(url) {
        Route::Logs(since) => {
            encode_logs(bity_ic_canister_logger::export_logs(), since.unwrap_or(0))
        }
        Route::Traces(since) => {
            encode_logs(bity_ic_canister_logger::export_traces(), since.unwrap_or(0))
        }
        Route::Metrics => build_json_response(&metrics(state, runtime)),
        Route::OverallStats | Route::Other(..) => HttpResponse::not_found(),
    }
}

#[cfg(test)]
mod tests;

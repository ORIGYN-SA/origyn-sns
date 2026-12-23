use ic_cdk::query;
pub use swapic_dex_api_canister::debug_state_dump::Response as DebugStateDumpResponse;
use swapic_dex_core::store::Snapshot;

use crate::state::read_state;

/// The whole stored state as `swapic_dex_core::store::Snapshot` bytes, for the tests that
/// compare it with the state the event log rebuilds.
#[query(hidden = true, guard = "crate::guards::caller_is_sns_governance")]
fn debug_state_dump() -> DebugStateDumpResponse {
    read_state(|state| Snapshot::of(&state.store).encode())
}

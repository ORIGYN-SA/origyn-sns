use ic_cdk::update;
pub use swapic_dex_api_canister::debug_replace_config_bytes::{
    Args as DebugReplaceConfigBytesArgs, Response as DebugReplaceConfigBytesResponse,
};

use crate::state::mutate_state;

/// Stores `bytes` as the config's bytes and returns the old ones, for the tests of an upgrade
/// over a layout this code does not know. It bypasses `commit`, so a test puts the old bytes
/// back before it ends.
#[update(hidden = true, guard = "super::caller_is_controller")]
fn debug_replace_config_bytes(
    bytes: DebugReplaceConfigBytesArgs,
) -> DebugReplaceConfigBytesResponse {
    mutate_state(|state| state.store.replace_config_bytes(bytes))
}

pub use gldt_swap_api_canister::get_active_stuck_swaps::{
    Args as GetActiveStuckSwapsArgs, Response as GetActiveStuckSwapsResponse,
};
use ic_cdk::query;

use crate::state::read_state;

#[query(guard = "crate::guards::small_arg", hidden = true)]
async fn get_active_stuck_swaps(_: GetActiveStuckSwapsArgs) -> GetActiveStuckSwapsResponse {
    read_state(|s| s.data.swap_system.get_stuck_swaps())
}

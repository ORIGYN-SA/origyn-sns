use ic_cdk::query;
pub use swapic_dex_api_canister::get_position::{
    Args as GetPositionArgs, Response as GetPositionResponse,
};

use crate::state::read_state;
use crate::views;

/// One position by its number, with its unclaimed fees and value computed now.
#[query(guard = "crate::limits::quota::<GetPositionArgs>")]
fn get_position(args: GetPositionArgs) -> GetPositionResponse {
    read_state(|state| views::position(state, args))
}

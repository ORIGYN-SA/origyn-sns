use ic_cdk::query;
pub use swapic_dex_api_canister::get_positions::{
    Args as GetPositionsArgs, Response as GetPositionsResponse,
};

use crate::state::read_state;
use crate::views;

/// The positions of one account, in opening order.
#[query(guard = "crate::limits::quota::<GetPositionsArgs>")]
fn get_positions(args: GetPositionsArgs) -> GetPositionsResponse {
    read_state(|state| views::positions_page(state, &args))
}

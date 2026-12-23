use ic_cdk::query;
pub use swapic_dex_api_canister::get_pools::{Args as GetPoolsArgs, Response as GetPoolsResponse};

use crate::state::read_state;
use crate::views;

/// Pools in id order.
#[query(guard = "crate::limits::quota::<GetPoolsArgs>")]
fn get_pools(args: GetPoolsArgs) -> GetPoolsResponse {
    read_state(|state| views::pools_page(state, &args))
}

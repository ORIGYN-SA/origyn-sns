use ic_cdk::query;
pub use swapic_dex_api_canister::get_pool::{Args as GetPoolArgs, Response as GetPoolResponse};

use crate::state::read_state;
use crate::views;

/// The pool with this key.
#[query(guard = "crate::limits::quota::<GetPoolArgs>")]
fn get_pool(args: GetPoolArgs) -> GetPoolResponse {
    read_state(|state| views::pool_by_key(state, &args))
}

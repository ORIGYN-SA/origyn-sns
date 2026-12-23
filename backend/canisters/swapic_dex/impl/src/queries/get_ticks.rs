use ic_cdk::query;
pub use swapic_dex_api_canister::get_ticks::{Args as GetTicksArgs, Response as GetTicksResponse};

use crate::state::read_state;
use crate::views;

#[query(guard = "crate::limits::quota::<GetTicksArgs>")]
fn get_ticks(args: GetTicksArgs) -> GetTicksResponse {
    read_state(|state| views::ticks_page(state, &args))
}

use ic_cdk::query;
pub use swapic_dex_api_canister::get_transfers::{
    Args as GetTransfersArgs, Response as GetTransfersResponse,
};

use crate::state::read_state;
use crate::views;

#[query(guard = "crate::limits::quota::<GetTransfersArgs>")]
fn get_transfers(args: GetTransfersArgs) -> GetTransfersResponse {
    read_state(|state| views::transfers_page(state, &args))
}

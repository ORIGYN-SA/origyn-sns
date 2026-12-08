use ic_cdk::query;
pub use swapic_dex_api_canister::get_transfer::Response as GetTransferResponse;

use crate::state::read_state;
use crate::views;

#[query]
fn get_transfer(id: u64) -> GetTransferResponse {
    read_state(|state| views::transfer(state, id))
}

use ic_cdk::query;
pub use swapic_dex_api_canister::get_balances::{
    Args as GetBalancesArgs, Response as GetBalancesResponse,
};

use crate::state::read_state;
use crate::views;

#[query]
fn get_balances(args: GetBalancesArgs) -> GetBalancesResponse {
    read_state(|state| views::balances_page(state, &args))
}

use ic_cdk::query;
pub use swapic_dex_api_canister::get_tokens::{
    Args as GetTokensArgs, Response as GetTokensResponse,
};

use crate::state::read_state;
use crate::views;

#[query(guard = "crate::limits::quota::<GetTokensArgs>")]
fn get_tokens(args: GetTokensArgs) -> GetTokensResponse {
    read_state(|state| views::tokens_page(state, &args))
}

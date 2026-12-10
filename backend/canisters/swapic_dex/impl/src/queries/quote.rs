use ic_cdk::query;
pub use swapic_dex_api_canister::quote::{Args as QuoteArgs, Response as QuoteResponse};

use crate::flows;
use crate::state::read_state;

/// What a swap of one route would take and give, without ledger fees.
#[query]
fn quote(args: QuoteArgs) -> QuoteResponse {
    read_state(|state| flows::quote(&state.store, &args))
}

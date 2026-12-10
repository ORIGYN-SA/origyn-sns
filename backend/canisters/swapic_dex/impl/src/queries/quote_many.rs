use ic_cdk::query;
pub use swapic_dex_api_canister::quote_many::{
    Args as QuoteManyArgs, Response as QuoteManyResponse,
};

use crate::flows;
use crate::state::read_state;

/// `quote` for several routes at once, one answer per route.
#[query(guard = "crate::limits::quota::<QuoteManyArgs>")]
fn quote_many(args: QuoteManyArgs) -> QuoteManyResponse {
    read_state(|state| flows::quote_many(&state.store, &args))
}

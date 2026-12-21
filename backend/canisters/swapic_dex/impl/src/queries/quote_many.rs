use ic_cdk::query;
pub use swapic_dex_api_canister::quote_many::{
    Args as QuoteManyArgs, Response as QuoteManyResponse,
};

use crate::flows;
use crate::state::read_state;

/// The `quote_many` endpoint. Its guard keeps the argument it decoded, and its reply's candid
/// header is pinned (`limits::kept`, `reply::quote_many`). With those attributes the cdk would
/// list it in can.did as taking and giving bytes, so it is hidden there, and
/// `quote_many_interface` gives can.did its signature and its text.
#[query(
    hidden = true,
    guard = "crate::limits::quota_kept::<QuoteManyArgs>",
    decode_with = "crate::limits::kept",
    encode_with = "crate::reply::quote_many"
)]
fn quote_many(args: QuoteManyArgs) -> QuoteManyResponse {
    read_state(|state| flows::quote_many(&state.store, &args))
}

/// `quote` for several routes at once, one answer per route.
// Only the interface reads this function: the IC calls `quote_many`.
#[allow(dead_code)]
#[candid::candid_method(query, rename = "quote_many")]
fn quote_many_interface(args: QuoteManyArgs) -> QuoteManyResponse {
    quote_many(args)
}

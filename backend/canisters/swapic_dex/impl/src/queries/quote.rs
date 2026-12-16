use ic_cdk::query;
pub use swapic_dex_api_canister::quote::{Args as QuoteArgs, Response as QuoteResponse};

use crate::flows;
use crate::state::read_state;

/// The `quote` endpoint. Its guard keeps the argument it decoded, and its reply's candid
/// header is pinned (`limits::kept`, `reply::quote`). With those attributes the cdk would
/// list it in can.did as taking and giving bytes, so it is hidden there, and
/// `quote_interface` gives can.did its signature and its text.
#[query(
    hidden = true,
    guard = "crate::limits::quota_kept::<QuoteArgs>",
    decode_with = "crate::limits::kept",
    encode_with = "crate::reply::quote"
)]
fn quote(args: QuoteArgs) -> QuoteResponse {
    read_state(|state| flows::quote(&state.store, &args))
}

/// What a swap of one route would take and give, without ledger fees.
// Only the interface reads this function: the IC calls `quote`.
#[allow(dead_code)]
#[candid::candid_method(query, rename = "quote")]
fn quote_interface(args: QuoteArgs) -> QuoteResponse {
    quote(args)
}

use ic_cdk::update;
pub use swapic_dex_api_canister::swap::{Args as SwapArgs, Response as SwapResponse};

use crate::{custody, flows};

/// The `swap` endpoint. Its reply's candid header is pinned (`reply::swap`). With that
/// attribute the cdk would list it in can.did as giving bytes, so it is hidden there, and
/// `swap_interface` gives can.did its signature and its text.
#[update(
    hidden = true,
    guard = "crate::limits::quota::<SwapArgs>",
    encode_with = "crate::reply::swap"
)]
async fn swap(args: SwapArgs) -> SwapResponse {
    flows::swap(&custody::ic(), &args).await
}

/// Swaps along a route of one to four pools. What you set is what lands: a wallet receives
/// at least the minimum after the ledger fee.
// Only the interface reads this function: the IC calls `swap`.
#[allow(dead_code)]
#[candid::candid_method(update, rename = "swap")]
async fn swap_interface(args: SwapArgs) -> SwapResponse {
    swap(args).await
}

use ic_cdk::update;
pub use swapic_dex_api_canister::swap::{Args as SwapArgs, Response as SwapResponse};

use crate::{custody, flows};

/// Swaps along a route of one to four pools. What you set is what lands: a wallet receives
/// at least the minimum after the ledger fee.
#[update(guard = "crate::limits::quota::<SwapArgs>")]
async fn swap(args: SwapArgs) -> SwapResponse {
    flows::swap(&custody::ic(), &args).await
}

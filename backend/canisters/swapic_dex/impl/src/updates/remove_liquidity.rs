use ic_cdk::update;
pub use swapic_dex_api_canister::remove_liquidity::{
    Args as RemoveLiquidityArgs, Response as RemoveLiquidityResponse,
};

use crate::{custody, flows};

/// Removes liquidity from a position and delivers each token with its earned fees.
#[update(guard = "crate::limits::quota::<RemoveLiquidityArgs>")]
async fn remove_liquidity(args: RemoveLiquidityArgs) -> RemoveLiquidityResponse {
    flows::remove_liquidity(&custody::ic(), &args).await
}

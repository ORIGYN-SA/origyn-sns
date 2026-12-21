use ic_cdk::update;
pub use swapic_dex_api_canister::add_liquidity::{
    Args as AddLiquidityArgs, Response as AddLiquidityResponse,
};

use crate::{custody, flows};

/// Adds liquidity to a position of the caller's principal; its earned fees stay on it.
#[update(guard = "crate::limits::quota::<AddLiquidityArgs>")]
async fn add_liquidity(args: AddLiquidityArgs) -> AddLiquidityResponse {
    flows::add_liquidity(&custody::ic(), &args).await
}

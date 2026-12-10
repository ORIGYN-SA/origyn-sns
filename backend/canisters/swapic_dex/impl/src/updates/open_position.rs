use ic_cdk::update;
pub use swapic_dex_api_canister::open_position::{
    Args as OpenPositionArgs, Response as OpenPositionResponse,
};

use crate::{custody, flows};

/// Opens a new position; it gets the next number, never used before.
#[update(guard = "crate::limits::quota::<OpenPositionArgs>")]
async fn open_position(args: OpenPositionArgs) -> OpenPositionResponse {
    flows::open_position(&custody::ic(), &args).await
}

use ic_cdk::update;
pub use swapic_dex_api_canister::collect_fees::{
    Args as CollectFeesArgs, Response as CollectFeesResponse,
};

use crate::{custody, flows};

/// Delivers every fee a position earned.
#[update(guard = "crate::limits::quota::<CollectFeesArgs>")]
async fn collect_fees(args: CollectFeesArgs) -> CollectFeesResponse {
    flows::collect_fees(&custody::ic(), &args).await
}

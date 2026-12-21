use ic_cdk::update;
pub use swapic_dex_api_canister::create_pool::{
    Args as CreatePoolArgs, Response as CreatePoolResponse,
};

use crate::{custody, flows};

/// Creates a pool between two approved tokens at a starting price.
#[update(guard = "crate::limits::quota::<CreatePoolArgs>")]
fn create_pool(args: CreatePoolArgs) -> CreatePoolResponse {
    flows::create_pool(&custody::ic(), &args)
}

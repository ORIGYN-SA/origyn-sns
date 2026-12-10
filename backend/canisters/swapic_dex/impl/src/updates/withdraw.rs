use ic_cdk::update;
pub use swapic_dex_api_canister::withdraw::{Args as WithdrawArgs, Response as WithdrawResponse};

use crate::custody;

/// The recipient receives exactly `amount`; your DEX balance pays `amount` plus the ledger fee.
#[update(guard = "crate::limits::quota::<WithdrawArgs>")]
async fn withdraw(args: WithdrawArgs) -> WithdrawResponse {
    custody::ic().withdraw(args).await
}

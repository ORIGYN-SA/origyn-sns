use ic_cdk::update;
pub use swapic_dex_api_canister::safety_actions::Args as SafetyActionsArgs;

use crate::governance;
use crate::guards::caller_is_sns_governance;

/// SNS governance only: runs an adopted safety proposal. A refused check rejects the call
/// before anything is written, so the proposal shows as failed.
#[update(
    guard = "caller_is_sns_governance",
    guard = "crate::limits::quota::<SafetyActionsArgs>",
    manual_reply = true
)]
async fn safety_actions(args: SafetyActionsArgs) {
    governance::reply(governance::ic().execute_safety(args).await);
}

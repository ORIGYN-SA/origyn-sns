use ic_cdk::update;
pub use swapic_dex_api_canister::validate_safety_actions::{
    Args as ValidateSafetyActionsArgs, Response as ValidateSafetyActionsResponse,
};

use crate::governance;
use crate::guards::caller_is_sns_governance;

/// SNS governance only: checks a safety proposal and returns the text voters read.
#[update(
    guard = "caller_is_sns_governance",
    guard = "crate::limits::quota::<ValidateSafetyActionsArgs>"
)]
async fn validate_safety_actions(args: ValidateSafetyActionsArgs) -> ValidateSafetyActionsResponse {
    governance::ic().validate_safety(args).await
}

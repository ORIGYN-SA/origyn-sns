use ic_cdk::update;
pub use swapic_dex_api_canister::validate_treasury_actions::{
    Args as ValidateTreasuryActionsArgs, Response as ValidateTreasuryActionsResponse,
};

use crate::governance;
use crate::guards::caller_is_sns_governance;

/// SNS governance only: checks a treasury proposal and returns the text voters read.
#[update(
    guard = "caller_is_sns_governance",
    guard = "crate::limits::quota::<ValidateTreasuryActionsArgs>"
)]
async fn validate_treasury_actions(
    args: ValidateTreasuryActionsArgs,
) -> ValidateTreasuryActionsResponse {
    governance::ic().validate_treasury(args).await
}

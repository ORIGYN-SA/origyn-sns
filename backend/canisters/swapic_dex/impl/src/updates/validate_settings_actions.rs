use ic_cdk::update;
pub use swapic_dex_api_canister::validate_settings_actions::{
    Args as ValidateSettingsActionsArgs, Response as ValidateSettingsActionsResponse,
};

use crate::governance;
use crate::guards::caller_is_sns_governance;

/// SNS governance only: checks a settings proposal and returns the text voters read.
#[update(
    guard = "caller_is_sns_governance",
    guard = "crate::limits::quota::<ValidateSettingsActionsArgs>"
)]
async fn validate_settings_actions(
    args: ValidateSettingsActionsArgs,
) -> ValidateSettingsActionsResponse {
    governance::ic().validate_settings(args).await
}

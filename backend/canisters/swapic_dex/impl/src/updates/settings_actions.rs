use ic_cdk::update;
pub use swapic_dex_api_canister::settings_actions::Args as SettingsActionsArgs;

use crate::governance;
use crate::guards::caller_is_sns_governance;

/// SNS governance only: runs an adopted settings proposal. A refused check rejects the call
/// before anything is written, so the proposal shows as failed.
#[update(
    guard = "caller_is_sns_governance",
    guard = "crate::limits::quota::<SettingsActionsArgs>",
    manual_reply = true
)]
async fn settings_actions(args: SettingsActionsArgs) {
    governance::reply(governance::ic().execute_settings(args).await);
}

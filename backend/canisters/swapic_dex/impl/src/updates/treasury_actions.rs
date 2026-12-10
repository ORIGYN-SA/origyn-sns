use ic_cdk::update;
pub use swapic_dex_api_canister::treasury_actions::Args as TreasuryActionsArgs;

use crate::governance;
use crate::guards::caller_is_sns_governance;

/// SNS governance only: runs an adopted treasury proposal. A refused check rejects the call
/// before anything is written, so the proposal shows as failed. Once committed, the
/// withdrawals are sent; one the ledger refuses goes back into the protocol fees.
#[update(
    guard = "caller_is_sns_governance",
    guard = "crate::limits::quota::<TreasuryActionsArgs>",
    manual_reply = true
)]
async fn treasury_actions(args: TreasuryActionsArgs) {
    governance::reply(governance::ic().execute_treasury(args).await);
}

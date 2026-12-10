use ic_cdk::update;
pub use swapic_dex_api_canister::guardian_pause::{
    Args as GuardianPauseArgs, Response as GuardianPauseResponse,
};

use crate::governance;

/// A guardian key pauses switches or tokens. It can never unpause or do anything else.
#[update(guard = "crate::limits::quota::<GuardianPauseArgs>")]
fn guardian_pause(args: GuardianPauseArgs) -> GuardianPauseResponse {
    governance::ic().guardian_pause(args)
}

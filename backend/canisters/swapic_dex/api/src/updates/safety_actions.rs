//! SNS governance only: runs an adopted safety proposal. A refused check rejects the call
//! before anything is written, so the proposal shows as failed. A token pause or unpause of a
//! token already in that state is skipped, with no event and no ledger read.

use crate::SafetyAction;

pub type Args = Vec<SafetyAction>;
pub type Response = ();

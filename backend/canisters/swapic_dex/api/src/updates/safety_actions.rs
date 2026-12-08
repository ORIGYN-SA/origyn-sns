//! SNS governance only: runs an adopted safety proposal. Any failure traps before anything is
//! written, so the proposal shows as failed.

use crate::SafetyAction;

pub type Args = Vec<SafetyAction>;
pub type Response = ();

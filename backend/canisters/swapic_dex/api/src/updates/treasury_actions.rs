//! SNS governance only: runs an adopted treasury proposal. Any failure traps before anything is
//! written, so the proposal shows as failed.

use crate::TreasuryAction;

pub type Args = Vec<TreasuryAction>;
pub type Response = ();

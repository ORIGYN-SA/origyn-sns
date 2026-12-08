//! SNS governance only: runs an adopted settings proposal. Any failure traps before anything is
//! written, so the proposal shows as failed.

use crate::SettingsAction;

pub type Args = Vec<SettingsAction>;
pub type Response = ();

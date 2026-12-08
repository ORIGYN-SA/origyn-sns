//! SNS governance only: checks a settings proposal and returns the text voters read.

use crate::SettingsAction;

pub type Args = Vec<SettingsAction>;
pub type Response = Result<String, String>;

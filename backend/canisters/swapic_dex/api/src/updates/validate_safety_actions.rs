//! SNS governance only: checks a safety proposal and returns the text voters read.

use crate::SafetyAction;

pub type Args = Vec<SafetyAction>;
pub type Response = Result<String, String>;

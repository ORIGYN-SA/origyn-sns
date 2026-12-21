//! SNS governance only: checks a safety proposal and returns the text voters read. An action
//! that would change nothing, because the DEX already has its target state, is refused.

use crate::SafetyAction;

pub type Args = Vec<SafetyAction>;
pub type Response = Result<String, String>;

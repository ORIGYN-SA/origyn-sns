//! SNS governance only: checks a settings proposal and returns the text voters read. An
//! action that would change nothing, because the DEX already has its target state, is
//! refused; a fee refresh is not, since it always stores the fee it reads.

use crate::SettingsAction;

pub type Args = Vec<SettingsAction>;
pub type Response = Result<String, String>;

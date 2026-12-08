//! SNS governance only: checks a treasury proposal and returns the text voters read.

use crate::TreasuryAction;

pub type Args = Vec<TreasuryAction>;
pub type Response = Result<String, String>;

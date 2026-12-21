//! A guardian key pauses switches or tokens. It can never unpause or do anything else.

use crate::{GuardianError, PauseState, PauseTarget};

pub type Args = Vec<PauseTarget>;
pub type Response = Result<PauseState, GuardianError>;

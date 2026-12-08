//! Prices several routes; they share one step budget.

use crate::quote::{QuoteError, QuoteOk};
use crate::QuoteArgs;

pub type Args = Vec<QuoteArgs>;
pub type Response = Vec<Result<QuoteOk, QuoteError>>;

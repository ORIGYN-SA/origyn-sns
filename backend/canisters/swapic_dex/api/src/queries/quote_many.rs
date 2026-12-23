//! Prices several routes; they share one step budget.

use crate::quote::QuoteOk;
use crate::{QuoteArgs, SwapFailure};

pub type Args = Vec<QuoteArgs>;
pub type Response = Vec<Result<QuoteOk, SwapFailure>>;

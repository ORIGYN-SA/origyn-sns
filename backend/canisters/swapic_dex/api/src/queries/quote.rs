//! Prices a route with the same engine as `swap`, without ledger fees.

use candid::{CandidType, Nat};
use serde::Deserialize;

use crate::{HopResult, QuoteArgs, SwapFailure};

pub type Args = QuoteArgs;
pub type Response = Result<QuoteOk, SwapFailure>;

/// Path amounts, without ledger fees.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct QuoteOk {
    pub amount_in: Nat,
    pub amount_out: Nat,
    pub hops: Vec<HopResult>,
}

//! Prices a route with the same engine as `swap`, without wallet fees.

use candid::{CandidType, Nat};
use serde::Deserialize;

use crate::{CommonError, HopResult, QuoteArgs, RouteError, SwapFailure};

pub type Args = QuoteArgs;
pub type Response = Result<QuoteOk, QuoteError>;

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct QuoteOk {
    pub amount_in: Nat,
    pub amount_out: Nat,
    pub hops: Vec<HopResult>,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum QuoteError {
    Common(CommonError),
    Route(RouteError),
    Failed(SwapFailure),
}

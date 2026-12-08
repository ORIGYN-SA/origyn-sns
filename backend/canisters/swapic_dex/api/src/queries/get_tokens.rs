//! Approved tokens in ledger principal order.

use candid::{CandidType, Principal};
use serde::Deserialize;

use crate::TokenView;

pub type Args = GetTokensArgs;
pub type Response = Vec<TokenView>;

#[derive(CandidType, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct GetTokensArgs {
    pub start_after: Option<Principal>,
    pub limit: Option<u32>,
}

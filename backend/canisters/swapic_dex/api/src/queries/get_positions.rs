//! Positions of one account, in opening order.

use candid::CandidType;
use serde::Deserialize;

use crate::{Account, PositionView};

pub type Args = GetPositionsArgs;
pub type Response = Vec<PositionView>;

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GetPositionsArgs {
    pub owner: Account,
    pub start_after: Option<u64>,
    pub limit: Option<u32>,
}

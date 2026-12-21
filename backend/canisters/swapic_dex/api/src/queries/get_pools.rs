//! Pools in id order.

use candid::CandidType;
use serde::Deserialize;

use crate::PoolView;

pub type Args = GetPoolsArgs;
pub type Response = Vec<PoolView>;

#[derive(CandidType, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct GetPoolsArgs {
    pub start_after: Option<u32>,
    pub limit: Option<u32>,
}

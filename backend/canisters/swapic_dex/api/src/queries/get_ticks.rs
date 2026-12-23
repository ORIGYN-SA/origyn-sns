//! Initialized ticks of one pool, lowest first.

use candid::CandidType;
use serde::Deserialize;

use crate::{PoolKey, TickView};

pub type Args = GetTicksArgs;
pub type Response = Vec<TickView>;

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GetTicksArgs {
    pub pool: PoolKey,
    pub start_after: Option<i32>,
    pub limit: Option<u32>,
}

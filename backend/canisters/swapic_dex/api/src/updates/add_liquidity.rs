//! Adds liquidity to a position the caller's principal owns. Earned fees stay on it.

use candid::CandidType;
use serde::Deserialize;

use crate::{LiquidityAmounts, Source};

pub use crate::open_position::{AddLiquidityError, AddLiquidityOk};

pub type Args = AddLiquidityArgs;
pub type Response = Result<AddLiquidityOk, AddLiquidityError>;

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AddLiquidityArgs {
    pub position_id: u64,
    pub amounts: LiquidityAmounts,
    /// Any subaccount of the caller, DEX balance or wallet.
    pub from: Source,
    /// Nanoseconds since the Unix epoch.
    pub deadline: Option<u64>,
}

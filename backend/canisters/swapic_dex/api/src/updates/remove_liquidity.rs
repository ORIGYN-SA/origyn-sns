//! Removes liquidity from a position the caller's principal owns and delivers it with every
//! unclaimed fee. A position at zero liquidity closes. It fails only before anything moves.

use candid::{CandidType, Nat};
use serde::Deserialize;

use crate::{Delivery, Destination, LiquidityFailure};

pub type Args = RemoveLiquidityArgs;
pub type Response = Result<RemoveLiquidityOk, LiquidityFailure>;

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RemoveLiquidityArgs {
    pub position_id: u64,
    /// `None` removes all of it; the position then closes.
    pub liquidity: Option<Nat>,
    /// What lands per token, earned fees included; a wallet withdrawal counts after the ledger
    /// fee, an amount kept in a DEX balance counts in full.
    pub amount0_min: Nat,
    pub amount1_min: Nat,
    /// A missing account means the position's owner account.
    pub to: Destination,
    /// Nanoseconds since the Unix epoch.
    pub deadline: Option<u64>,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RemoveLiquidityOk {
    pub position_id: u64,
    pub liquidity_removed: Nat,
    pub liquidity: Nat,
    pub closed: bool,
    pub amount0: Nat,
    pub amount1: Nat,
    pub fees0: Nat,
    pub fees1: Nat,
    pub deliveries: Vec<Delivery>,
    pub event_id: u64,
}

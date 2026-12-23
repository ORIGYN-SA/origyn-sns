//! Delivers every unclaimed fee of a position the caller's principal owns. It fails only
//! before anything moves.

use candid::{CandidType, Nat};
use serde::Deserialize;

use crate::{Delivery, Destination, LiquidityFailure};

pub type Args = CollectFeesArgs;
pub type Response = Result<CollectFeesOk, LiquidityFailure>;

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CollectFeesArgs {
    pub position_id: u64,
    /// A missing account means the position's owner account.
    pub to: Destination,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CollectFeesOk {
    pub position_id: u64,
    pub fees0: Nat,
    pub fees1: Nat,
    pub deliveries: Vec<Delivery>,
    pub event_id: u64,
}

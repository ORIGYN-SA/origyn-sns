//! One call that swaps along a route of 1 to 4 hops, all or nothing.

use candid::{CandidType, Nat};
use serde::Deserialize;

use crate::{
    CommonError, Delivery, Destination, HopResult, PullError, RouteError, Source, SwapFailure,
    SwapRoute,
};

pub type Args = SwapArgs;
pub type Response = Result<SwapOk, SwapError>;

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SwapArgs {
    pub route: SwapRoute,
    pub from: Source,
    pub to: Destination,
    /// Nanoseconds since the Unix epoch.
    pub deadline: Option<u64>,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SwapOk {
    /// What entered the route.
    pub amount_in: Nat,
    /// What the recipient receives.
    pub amount_out: Nat,
    pub hops: Vec<HopResult>,
    pub delivery: Delivery,
    /// Wallet-funded exact output: the unused input.
    pub leftover: Option<Delivery>,
    pub event_id: u64,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum SwapError {
    Common(CommonError),
    Route(RouteError),
    /// Nothing moved.
    Rejected(SwapFailure),
    /// Nothing moved.
    Pull(PullError),
    /// No swap. When the pull settles, its tokens go back to your wallet.
    PullPending {
        transfer_id: u64,
    },
    /// The pulled tokens went back to your wallet (dust at or below the fee stays in your DEX
    /// balance).
    FailedAfterPull {
        reason: SwapFailure,
        refund: Box<Delivery>,
    },
}

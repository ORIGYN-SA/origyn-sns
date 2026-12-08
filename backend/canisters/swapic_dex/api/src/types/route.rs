use candid::{CandidType, Nat, Principal};
use serde::Deserialize;

use crate::{PauseSwitch, PoolKey};

/// One hop of a route. In an exact input route the token is the hop's output; in an exact
/// output route it is the hop's input. Both paths are in swap order.
#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct PathKey {
    pub intermediary_token: Principal,
    /// Pips.
    pub fee: u32,
}

/// Exactly `amount_in` enters the route; the recipient must get at least
/// `amount_out_minimum` where it was asked to go.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ExactInputParams {
    pub token_in: Principal,
    pub path: Vec<PathKey>,
    pub amount_in: Nat,
    pub amount_out_minimum: Nat,
}

/// The recipient gets exactly `amount_out`; the route may take at most `amount_in_maximum`.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ExactOutputParams {
    pub token_out: Principal,
    pub path: Vec<PathKey>,
    pub amount_out: Nat,
    pub amount_in_maximum: Nat,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum SwapRoute {
    ExactInput(ExactInputParams),
    ExactOutput(ExactOutputParams),
}

/// A route to price, without wallet fees.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum QuoteArgs {
    ExactInput {
        token_in: Principal,
        path: Vec<PathKey>,
        amount_in: Nat,
    },
    ExactOutput {
        token_out: Principal,
        path: Vec<PathKey>,
        amount_out: Nat,
    },
}

/// What one hop did.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct HopResult {
    pub pool: PoolKey,
    pub token_in: Principal,
    pub token_out: Principal,
    /// Including the fees.
    pub amount_in: Nat,
    pub amount_out: Nat,
    pub lp_fee: Nat,
    pub protocol_fee: Nat,
    pub sqrt_price_x96_after: Nat,
    pub tick_after: i32,
    pub liquidity_after: Nat,
    /// Swap loop passes.
    pub steps: u32,
}

/// Why a route is not valid.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum RouteError {
    EmptyPath,
    PathTooLong { max: u32, len: u64 },
    RepeatedToken(Principal),
    TokenNotApproved(Principal),
    FeeTierNotFound(u32),
    PoolNotFound(PoolKey),
}

/// Why a swap could not run.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum SwapFailure {
    SlippageExceeded {
        amount_out: Nat,
        amount_out_minimum: Nat,
    },
    InputAboveMaximum {
        amount_in: Nat,
        amount_in_maximum: Nat,
    },
    NotEnoughLiquidity {
        pool: PoolKey,
    },
    ZeroOutput {
        pool: PoolKey,
    },
    TooManySteps {
        limit: u32,
    },
    InsufficientBalance {
        token: Principal,
        balance: Nat,
        required: Nat,
    },
    PayoutBelowFee {
        amount: Nat,
        fee: Nat,
    },
    ReserveShortfall {
        pool: PoolKey,
    },
    Paused(PauseSwitch),
    DeadlinePassed,
}

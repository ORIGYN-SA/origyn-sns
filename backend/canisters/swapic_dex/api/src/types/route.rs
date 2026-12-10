use candid::{CandidType, Nat, Principal};
use serde::Deserialize;

use crate::{with_common_errors, PoolKey};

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
    /// The initialized ticks the hop crossed, as Uniswap's QuoterV2 counts them
    /// (`initializedTicksCrossedList`).
    pub initialized_ticks_crossed: u32,
    /// Swap loop passes.
    pub steps: u32,
}

with_common_errors! {
    /// Why a swap or a quote cannot run: every `CommonError` case, then the route's and the
    /// engine's own. Nothing moved.
    pub enum SwapFailure {
        EmptyPath,
        PathTooLong {
            max: u32,
            len: u64,
        },
        RepeatedToken {
            token: Principal,
        },
        FeeTierNotFound {
            fee: u32,
        },
        PoolNotInitialized {
            pool: PoolKey,
        },
        /// The recipient would get less than `amount_out_minimum`.
        TooLittleReceived {
            amount_out: Nat,
            amount_out_minimum: Nat,
        },
        /// The route would take more than `amount_in_maximum`.
        TooMuchRequested {
            amount_in: Nat,
            amount_in_maximum: Nat,
        },
        /// Also the reply of the reserve check, which should never fire.
        NotEnoughLiquidity {
            pool: PoolKey,
        },
        ZeroOutput {
            pool: PoolKey,
        },
        /// The trade crosses too many ticks; try a smaller amount.
        TooManySteps {
            limit: u32,
        },
        InsufficientDexBalance {
            token: Principal,
            balance: Nat,
            required: Nat,
        },
        /// To a wallet: nothing would land after the ledger fee.
        AmountOutBelowFee {
            amount_out: Nat,
            fee: Nat,
        },
        /// `quote_many` only: the route is past the most routes one call prices.
        TooManyRoutes {
            max: u32,
            len: u64,
        },
        /// `quote_many` only: the routes before this one used up the steps one call prices
        /// (`limit`, the `max_quote_steps` limit). A swap of this route may still run; quote it
        /// alone.
        QuoteStepsUsedUp {
            limit: u32,
        },
    }
}

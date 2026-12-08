//! Opens a new numbered position owned by `(caller, the source subaccount)`.

use candid::{CandidType, Nat, Principal};
use serde::Deserialize;

use crate::{
    CommonError, Delivery, LiquidityAmounts, LiquidityFailure, PoolKey, PullError, Source,
};

pub type Args = OpenPositionArgs;
pub type Response = Result<AddLiquidityOk, AddLiquidityError>;

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct OpenPositionArgs {
    pub pool: PoolKey,
    pub tick_lower: i32,
    pub tick_upper: i32,
    pub amounts: LiquidityAmounts,
    pub from: Source,
    /// Nanoseconds since the Unix epoch.
    pub deadline: Option<u64>,
}

/// The reply of `open_position` and `add_liquidity`.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AddLiquidityOk {
    /// The new number, for `open_position`.
    pub position_id: u64,
    pub liquidity_added: Nat,
    pub liquidity: Nat,
    /// Paid into the pool.
    pub amount0: Nat,
    pub amount1: Nat,
    /// Unclaimed fees now on the position; `collect_fees` or `remove_liquidity` pays them.
    pub fees_owed0: Nat,
    pub fees_owed1: Nat,
    /// The unused amounts, back to the source.
    pub returned: Vec<Delivery>,
    pub event_id: u64,
}

/// The errors of `open_position` and `add_liquidity`.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum AddLiquidityError {
    Common(CommonError),
    /// Nothing moved.
    Rejected(LiquidityFailure),
    /// A pull was refused; the other token, if pulled, went back.
    Pull {
        token: Principal,
        error: PullError,
        refunds: Vec<Delivery>,
    },
    /// A pull's answer was lost; it goes back to the wallet when it settles.
    PullPending {
        transfer_ids: Vec<u64>,
        refunds: Vec<Delivery>,
    },
    /// The pulled tokens went back to the wallet.
    FailedAfterPull {
        reason: LiquidityFailure,
        refunds: Vec<Delivery>,
    },
}

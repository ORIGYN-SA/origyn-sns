use candid::{CandidType, Nat, Principal};
use serde::Deserialize;

use crate::{Account, PauseSwitch, PoolKey};

/// The amounts an add may use, and the least it must put in (price protection).
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct LiquidityAmounts {
    pub amount0_desired: Nat,
    pub amount1_desired: Nat,
    pub amount0_min: Nat,
    pub amount1_min: Nat,
}

/// One position as it is now.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PositionView {
    pub position_id: u64,
    pub owner: Account,
    pub pool: PoolKey,
    pub tick_lower: i32,
    pub tick_upper: i32,
    pub liquidity: Nat,
    pub fee_growth_inside0_last_x128: Nat,
    pub fee_growth_inside1_last_x128: Nat,
    /// Unclaimed fees, computed now.
    pub fees_owed0: Nat,
    pub fees_owed1: Nat,
    /// What the liquidity is worth at the current price.
    pub amount0: Nat,
    pub amount1: Nat,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum InvalidTicks {
    NotOrdered,
    OutOfRange,
    NotAligned { tick_spacing: i32 },
}

/// Why a liquidity call could not run.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum LiquidityFailure {
    PoolNotFound,
    InvalidTicks(InvalidTicks),
    ZeroLiquidity,
    SlippageExceeded {
        amount0: Nat,
        amount1: Nat,
        amount0_min: Nat,
        amount1_min: Nat,
    },
    TickLiquidityOverflow {
        tick: i32,
    },
    InsufficientBalance {
        token: Principal,
        balance: Nat,
        required: Nat,
    },
    PositionNotFound {
        position_id: u64,
    },
    NotOwner {
        position_id: u64,
        owner: Account,
    },
    LiquidityAboveOwned {
        owned: Nat,
    },
    PayoutBelowFee {
        amount: Nat,
        fee: Nat,
    },
    ReserveShortfall,
    Paused(PauseSwitch),
    DeadlinePassed,
}

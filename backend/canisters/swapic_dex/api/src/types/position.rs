use candid::{CandidType, Nat, Principal};
use serde::Deserialize;

use crate::{with_common_errors, Account, PoolKey};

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
    pub tokens_owed0: Nat,
    pub tokens_owed1: Nat,
    /// What the liquidity is worth at the current price.
    pub amount0: Nat,
    pub amount1: Nat,
}

with_common_errors! {
    /// Why a liquidity call cannot run: every `CommonError` case, then its own. Nothing moved.
    pub enum LiquidityFailure {
        PoolNotInitialized {
            pool: PoolKey,
        },
        TicksMisordered {
            tick_lower: i32,
            tick_upper: i32,
        },
        TickLowerOutOfBounds {
            tick_lower: i32,
        },
        TickUpperOutOfBounds {
            tick_upper: i32,
        },
        TickMisaligned {
            tick: i32,
            tick_spacing: i32,
        },
        /// These amounts add no liquidity at this price and range.
        ZeroLiquidity,
        /// The amounts paid fall below the minimums.
        PriceSlippageCheck {
            amount0: Nat,
            amount1: Nat,
            amount0_min: Nat,
            amount1_min: Nat,
        },
        TickLiquidityOverflow {
            tick: i32,
        },
        InsufficientDexBalance {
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
            liquidity: Nat,
            owned: Nat,
        },
        /// collect_fees: the position owes no fee, so the call moves nothing and is refused.
        NothingToCollect {
            position_id: u64,
        },
        /// The reserve check, which should never fire.
        NotEnoughLiquidity {
            pool: PoolKey,
        },
    }
}

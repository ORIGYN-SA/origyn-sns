use candid::{CandidType, Int, Nat, Principal};
use serde::Deserialize;

/// The identity of a pool. `token0` must sort before `token1` (principal order); the canister
/// refuses unsorted keys instead of sorting them, because amount0 and amount1 would swap
/// meaning.
#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolKey {
    pub token0: Principal,
    pub token1: Principal,
    /// Pips: millionths of the amount (3000 is 0.3%).
    pub fee: u32,
}

/// A fee tier pools can be created on.
#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeeTier {
    /// Pips: millionths of the amount.
    pub fee: u32,
    pub tick_spacing: i32,
}

/// One pool as it is now.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PoolView {
    pub pool_id: u32,
    pub pool: PoolKey,
    pub tick_spacing: i32,
    /// Square root of the price (token1 per token0), Q64.96.
    pub sqrt_price_x96: Nat,
    pub tick: i32,
    /// Active liquidity.
    pub liquidity: Nat,
    pub fee_growth_global0_x128: Nat,
    pub fee_growth_global1_x128: Nat,
    /// Tokens the pool holds for its liquidity providers.
    pub reserve0: Nat,
    pub reserve1: Nat,
    pub max_liquidity_per_tick: Nat,
    /// The event that created the pool.
    pub created_event: u64,
}

/// One initialized tick of a pool.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TickView {
    pub tick: i32,
    pub liquidity_gross: Nat,
    pub liquidity_net: Int,
    pub fee_growth_outside0_x128: Nat,
    pub fee_growth_outside1_x128: Nat,
}

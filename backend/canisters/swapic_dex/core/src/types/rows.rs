use alloy_primitives::U256;
use minicbor::{Decode, Encode};

use super::{
    cbor, Account, EventId, Fee, PoolId, PoolKey, PositionId, TickSpacing, TokenId, TransferId,
};

/// One pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub struct PoolState {
    #[n(0)]
    pub token0: TokenId,
    #[n(1)]
    pub token1: TokenId,
    #[n(2)]
    pub fee: Fee,
    #[n(3)]
    pub tick_spacing: TickSpacing,
    /// Q64.96 square root price. The engine keeps it below 2^160.
    #[cbor(n(4), with = "cbor::uint256")]
    pub sqrt_price_x96: U256,
    #[n(5)]
    pub tick: i32,
    /// Active liquidity.
    #[cbor(n(6), with = "cbor::uint128")]
    pub liquidity: u128,
    /// Wraps on purpose, as in Uniswap.
    #[cbor(n(7), with = "cbor::uint256")]
    pub fee_growth_global0_x128: U256,
    /// Wraps on purpose, as in Uniswap.
    #[cbor(n(8), with = "cbor::uint256")]
    pub fee_growth_global1_x128: U256,
    /// Tokens this pool holds for its liquidity providers.
    #[cbor(n(9), with = "cbor::uint128")]
    pub reserve0: u128,
    #[cbor(n(10), with = "cbor::uint128")]
    pub reserve1: u128,
    /// The event that created the pool.
    #[n(11)]
    pub created_event: EventId,
}

impl PoolState {
    /// The key this pool is found by.
    pub fn key(&self) -> PoolKey {
        PoolKey {
            token0: self.token0,
            token1: self.token1,
            fee: self.fee,
        }
    }
}

/// One initialized tick of a pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub struct TickInfo {
    #[cbor(n(0), with = "cbor::uint128")]
    pub liquidity_gross: u128,
    #[cbor(n(1), with = "cbor::int128")]
    pub liquidity_net: i128,
    #[cbor(n(2), with = "cbor::uint256")]
    pub fee_growth_outside0_x128: U256,
    #[cbor(n(3), with = "cbor::uint256")]
    pub fee_growth_outside1_x128: U256,
}

/// One liquidity position. Owner, pool and range never change after it opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub struct PositionState {
    #[n(0)]
    pub owner: Account,
    #[n(1)]
    pub pool: PoolId,
    #[n(2)]
    pub tick_lower: i32,
    #[n(3)]
    pub tick_upper: i32,
    #[cbor(n(4), with = "cbor::uint128")]
    pub liquidity: u128,
    #[cbor(n(5), with = "cbor::uint256")]
    pub fee_growth_inside0_last_x128: U256,
    #[cbor(n(6), with = "cbor::uint256")]
    pub fee_growth_inside1_last_x128: U256,
    /// Unclaimed fees; they stay here until collected or removed.
    #[cbor(n(7), with = "cbor::uint128")]
    pub tokens_owed0: u128,
    #[cbor(n(8), with = "cbor::uint128")]
    pub tokens_owed1: u128,
}

/// The next id of each counter. Every stored id is below its counter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
pub struct IdCounters {
    #[n(0)]
    pub next_token_id: TokenId,
    #[n(1)]
    pub next_pool_id: PoolId,
    #[n(2)]
    pub next_position_id: PositionId,
    #[n(3)]
    pub next_transfer_id: TransferId,
}

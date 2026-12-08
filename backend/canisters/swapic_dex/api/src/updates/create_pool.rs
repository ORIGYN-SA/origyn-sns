//! Anyone (not anonymous) creates a pool between two approved tokens on an existing tier.

use candid::{CandidType, Nat, Principal};
use serde::Deserialize;

use crate::{with_common_errors, PoolKey, PoolView};

pub type Args = CreatePoolArgs;
pub type Response = Result<PoolView, CreatePoolError>;

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CreatePoolArgs {
    pub pool: PoolKey,
    /// Square root of the starting price (token1 per token0), Q64.96.
    pub sqrt_price_x96: Nat,
}

with_common_errors! {
    /// Why a pool was not created: every `CommonError` case, then its own. It fails only
    /// before anything moves.
    pub enum CreatePoolError {
        /// The key must be sorted. The DEX never sorts it, because amount0 and amount1 would
        /// swap meaning.
        TokensOutOfOrderOrEqual {
            token0: Principal,
            token1: Principal,
        },
        FeeTierNotFound {
            fee: u32,
        },
        PoolAlreadyInitialized {
            pool_id: u32,
        },
        InvalidSqrtPrice {
            sqrt_price_x96: Nat,
        },
    }
}

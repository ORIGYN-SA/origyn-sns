//! Fixed-point constants, after Uniswap v4 `FixedPoint96` and `FixedPoint128` (MIT).

use alloy_primitives::{uint, U256};

/// Number of fraction bits in a Q64.96 sqrt price.
pub const RESOLUTION: usize = 96;

/// 2^96: one in Q64.96.
pub const Q96: U256 = uint!(0x1000000000000000000000000_U256);

/// 2^128: one in Q128.128, the unit of fee growth.
pub const Q128: U256 = uint!(0x100000000000000000000000000000000_U256);

#[cfg(test)]
mod tests;

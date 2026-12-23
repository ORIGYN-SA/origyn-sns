//! Helpers shared by the pool tests: Uniswap's number formats, a pool driven the way
//! Uniswap's v3 tests drive theirs, and a DEX whose every call is an event of a log that
//! rebuilds the state and re-runs the same.
#![allow(dead_code)]

pub mod dex;
pub mod engine;
pub mod format;

use alloy_primitives::{U256, U512};
use candid::Principal;
use swapic_dex_core::types::{Account, EventId, LedgerKind, TokenInfo};

/// The time of the first event, in nanoseconds.
pub const START: u64 = 1_700_000_000_000_000_000;

pub const E18: u128 = 1_000_000_000_000_000_000;

/// v3's `expandTo18Decimals`.
pub fn expand(n: u128) -> u128 {
    n * E18
}

/// Ledger `index` (from 1); a larger index sorts after a smaller one.
pub fn ledger(index: u8) -> Principal {
    Principal::from_slice(&[index; 10])
}

pub fn token_info(ledger: Principal, fee: u128) -> TokenInfo {
    TokenInfo {
        ledger,
        symbol: "TKN".to_owned(),
        decimals: 18,
        fee,
        minting_account: None,
        approved_event: EventId(0),
        paused: false,
        ledger_kind: LedgerKind::Dfinity,
        ledger_module_hash: None,
        ledger_controllers: Vec::new(),
        paused_by: None,
    }
}

/// The accounts of v3's tests.
pub fn wallet() -> Account {
    Account::new(Principal::from_slice(&[0xA1; 29]), None)
}

pub fn other() -> Account {
    Account::new(Principal::from_slice(&[0xB2; 29]), None)
}

/// Account `index` of its own principal.
pub fn account(index: u8) -> Account {
    Account::new(Principal::from_slice(&[0x10, index]), None)
}

/// v3's `encodePriceSqrt(reserve1, reserve0)`, as its tests compute it with bignumber.js at
/// 40 decimal places: the quotient and its square root are each rounded half up to 40 places,
/// then multiplied by 2^96 and rounded down. Far from 1 the rounding shows: (1, 2^127) gives
/// 6085630636 where `sqrt(1 / 2^127) * 2^96` is 6074000999.
pub fn encode_price_sqrt(reserve1: u128, reserve0: u128) -> U256 {
    encode_price_sqrt_wide(U256::from(reserve1), U256::from(reserve0))
}

pub fn encode_price_sqrt_wide(reserve1: U256, reserve0: U256) -> U256 {
    let scale = U512::from(10).pow(U512::from(40));
    let (reserve1, reserve0) = (U512::from(reserve1), U512::from(reserve0));
    let two = U512::from(2);
    let quotient = (reserve1 * scale * two + reserve0) / (reserve0 * two);
    let square = quotient * scale;
    let floor = isqrt(square);
    let root = if square - floor * floor > floor {
        floor + U512::ONE
    } else {
        floor
    };
    let price: U512 = (root << 96) / scale;
    price.to::<U256>()
}

/// `floor(sqrt(value))`, by Newton's method from above.
pub fn isqrt(value: U512) -> U512 {
    if value < U512::from(2) {
        return value;
    }
    let mut x = U512::ONE << (value.bit_len() / 2 + 1);
    loop {
        let next = (x + value / x) >> 1;
        if next >= x {
            return x;
        }
        x = next;
    }
}

/// v3's `getMinTick` and `getMaxTick`.
pub fn min_tick(spacing: i32) -> i32 {
    (-887_272 / spacing) * spacing
}

pub fn max_tick(spacing: i32) -> i32 {
    (887_272 / spacing) * spacing
}

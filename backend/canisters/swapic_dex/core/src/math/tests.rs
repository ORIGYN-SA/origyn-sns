//! Helpers shared by the math tests, and properties that cross several math modules.

use alloy_primitives::{ruint::UintTryFrom, U160, U256, U512};
use proptest::prelude::*;

use super::tick_math::{
    get_sqrt_price_at_tick, get_tick_at_sqrt_price, MAX_SQRT_PRICE, MAX_TICK, MIN_SQRT_PRICE,
    MIN_TICK,
};

/// Cases for every math property test (debug and release).
pub(crate) const CASES: u32 = 1_000;

pub(crate) fn config() -> ProptestConfig {
    ProptestConfig::with_cases(CASES)
}

pub(crate) fn u256(value: &str) -> U256 {
    value.parse().expect("a decimal or 0x number")
}

pub(crate) fn u160(value: &str) -> U160 {
    value.parse().expect("a decimal or 0x number below 2^160")
}

pub(crate) fn to_u160(value: U256) -> U160 {
    U160::uint_try_from(value).expect("fits in 160 bits")
}

/// `10^18 * n`, the v3 tests' `expandTo18Decimals`.
pub(crate) fn e18(n: u64) -> U256 {
    U256::from(n) * U256::from(10u64).pow(U256::from(18))
}

/// Floor of the square root.
pub(crate) fn isqrt(n: U512) -> U512 {
    if n.is_zero() {
        return n;
    }
    // Newton's method from a power of two above the root.
    let mut x = U512::ONE << n.bit_len().div_ceil(2);
    loop {
        let y = (x + n / x) >> 1;
        if y >= x {
            return x;
        }
        x = y;
    }
}

/// The v3 tests' `encodePriceSqrt(reserve1, reserve0)`: `floor(sqrt(reserve1 / reserve0) * 2^96)`.
pub(crate) fn encode_price_sqrt(reserve1: U256, reserve0: U256) -> U160 {
    let scaled = (U512::from(reserve1) << 192) / U512::from(reserve0);
    U160::uint_try_from(isqrt(scaled)).expect("a sqrt price fits in 160 bits")
}

pub(crate) fn encode(reserve1: u128, reserve0: u128) -> U160 {
    encode_price_sqrt(U256::from(reserve1), U256::from(reserve0))
}

/// Random `Uint` of a random bit length, so small and large values are both common.
fn sized(max_bits: usize) -> impl Strategy<Value = U256> {
    (0..=max_bits, any::<[u64; 4]>())
        .prop_map(|(bits, limbs)| U256::from_limbs(limbs) >> (256 - bits))
}

/// Any `U256`: edge values and values of every bit length.
pub(crate) fn any_u256() -> impl Strategy<Value = U256> {
    prop_oneof![
        1 => prop::sample::select(vec![
            U256::ZERO,
            U256::ONE,
            U256::from(2),
            U256::MAX,
            U256::MAX - U256::ONE,
            U256::ONE << 255,
            U256::from(u128::MAX),
            U256::from(U160::MAX),
        ]),
        6 => sized(256),
    ]
}

/// Any `U160`: edge values and values of every bit length.
pub(crate) fn any_u160() -> impl Strategy<Value = U160> {
    prop_oneof![
        1 => prop::sample::select(vec![
            U160::ZERO,
            U160::ONE,
            U160::MAX,
            U160::MAX - U160::ONE,
            MIN_SQRT_PRICE,
            MIN_SQRT_PRICE - U160::ONE,
            MIN_SQRT_PRICE + U160::ONE,
            MAX_SQRT_PRICE,
            MAX_SQRT_PRICE - U160::ONE,
            MAX_SQRT_PRICE + U160::ONE,
        ]),
        6 => sized(160).prop_map(to_u160),
    ]
}

/// A sqrt price a pool can hold: `[MIN_SQRT_PRICE, MAX_SQRT_PRICE]`, often a tick's price.
pub(crate) fn pool_sqrt_price() -> impl Strategy<Value = U160> {
    prop_oneof![
        1 => prop::sample::select(vec![
            MIN_SQRT_PRICE,
            MIN_SQRT_PRICE + U160::ONE,
            MAX_SQRT_PRICE,
            MAX_SQRT_PRICE - U160::ONE,
        ]),
        3 => (MIN_TICK..=MAX_TICK).prop_map(|tick| get_sqrt_price_at_tick(tick).expect("valid tick")),
        3 => any_u160().prop_map(|price| price.clamp(MIN_SQRT_PRICE, MAX_SQRT_PRICE)),
    ]
}

/// Any `u128`: edge values and values of every bit length.
pub(crate) fn any_u128() -> impl Strategy<Value = u128> {
    prop_oneof![
        1 => prop::sample::select(vec![0, 1, 2, u128::MAX, u128::MAX - 1, 1 << 127]),
        6 => (0u32..=128, any::<u128>()).prop_map(|(bits, x)| x.checked_shr(128 - bits).unwrap_or(0)),
    ]
}

/// Any `i128`: edge values and values of every bit length, both signs.
pub(crate) fn any_i128() -> impl Strategy<Value = i128> {
    prop_oneof![
        1 => prop::sample::select(vec![0, 1, -1, i128::MAX, i128::MIN, i128::MIN + 1, i128::MAX - 1]),
        6 => (any_u128(), any::<bool>()).prop_map(|(x, negative)| {
            let x = (x >> 1) as i128;
            if negative { -x } else { x }
        }),
    ]
}

/// A tick in `[MIN_TICK, MAX_TICK]`.
pub(crate) fn pool_tick() -> impl Strategy<Value = i32> {
    prop_oneof![
        1 => prop::sample::select(vec![MIN_TICK, MIN_TICK + 1, -1, 0, 1, MAX_TICK - 1, MAX_TICK]),
        6 => MIN_TICK..=MAX_TICK,
    ]
}

#[test]
fn isqrt_is_the_floor_of_the_root() {
    for n in [0u64, 1, 2, 3, 4, 15, 16, 17, 99, 100, 101, u64::MAX] {
        let root = isqrt(U512::from(n));
        assert!(root * root <= U512::from(n));
        assert!((root + U512::ONE) * (root + U512::ONE) > U512::from(n));
    }
}

#[test]
fn encode_price_sqrt_matches_the_v4_constants() {
    // Values from v4-core test/utils/Constants.sol, made with the same JavaScript helper.
    assert_eq!(encode(1, 1), u160("79228162514264337593543950336"));
    assert_eq!(encode(1, 2), u160("56022770974786139918731938227"));
    assert_eq!(encode(1, 4), u160("39614081257132168796771975168"));
    assert_eq!(encode(2, 1), u160("112045541949572279837463876454"));
    assert_eq!(encode(4, 1), u160("158456325028528675187087900672"));
    assert_eq!(encode(121, 100), u160("87150978765690771352898345369"));
    assert_eq!(encode(99, 100), u160("78831026366734652303669917531"));
    assert_eq!(encode(99, 1000), u160("24928559360766947368818086097"));
    assert_eq!(encode(101, 100), u160("79623317895830914510639640423"));
    assert_eq!(encode(1000, 100), u160("250541448375047931186413801569"));
    assert_eq!(encode(1010, 100), u160("251791039410471229173201122529"));
    assert_eq!(encode(10000, 100), u160("792281625142643375935439503360"));
}

proptest! {
    #![proptest_config(config())]

    /// Every tick's price maps back to the tick, and so does every price up to the next tick's.
    #[test]
    fn tick_to_price_to_tick_round_trips(tick in pool_tick()) {
        let price = get_sqrt_price_at_tick(tick).unwrap();
        prop_assert_eq!(get_tick_at_sqrt_price(price).ok(), (tick < MAX_TICK).then_some(tick));
        if tick < MAX_TICK {
            let next = get_sqrt_price_at_tick(tick + 1).unwrap();
            prop_assert_eq!(get_tick_at_sqrt_price(next - U160::ONE).unwrap(), tick);
        }
    }

    /// The tick of a price is the greatest tick whose price is at or below it.
    #[test]
    fn price_to_tick_to_price_brackets(price in pool_sqrt_price()) {
        prop_assume!(price < MAX_SQRT_PRICE);
        let tick = get_tick_at_sqrt_price(price).unwrap();
        prop_assert!(get_sqrt_price_at_tick(tick).unwrap() <= price);
        prop_assert!(tick == MAX_TICK || get_sqrt_price_at_tick(tick + 1).unwrap() > price);
    }
}

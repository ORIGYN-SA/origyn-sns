//! Regression tests for math defects found in the old appic DEX.
//!
//! Each test is named after the defect's number in that audit's list of hardening notes and
//! checks that this port does what Uniswap v4 does instead. Every test also runs with
//! `--release`, so both builds must give the same exact values.

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};

use alloy_primitives::{I256, U160, U256, U512};
use proptest::prelude::*;
use swapic_dex_core::math::liquidity_amounts::{
    get_liquidity_for_amount0, get_liquidity_for_amounts,
};
use swapic_dex_core::math::sqrt_price_math::{
    get_amount0_delta, get_amount0_delta_signed, get_amount1_delta, get_amount1_delta_signed,
    get_next_sqrt_price_from_amount1_rounding_down, get_next_sqrt_price_from_input,
    get_next_sqrt_price_from_output,
};
use swapic_dex_core::math::tick_math::{
    get_sqrt_price_at_tick, MAX_SQRT_PRICE, MAX_TICK, MAX_TICK_SPACING, MIN_SQRT_PRICE, MIN_TICK,
};
use swapic_dex_core::math::MathError;
use swapic_dex_core::tick_bitmap::{next_initialized_tick_within_one_word, TickBitmapError};

const CASES: u32 = 1_000;

fn q96() -> U160 {
    U160::ONE << 96
}

fn wide<T>(value: T) -> U512
where
    U512: alloy_primitives::ruint::UintTryFrom<T>,
{
    U512::from(value)
}

/// `numerator / denominator`, rounded down and up.
fn floor_and_ceil(numerator: U512, denominator: U512) -> (U512, U512) {
    let (floor, remainder) = numerator.div_rem(denominator);
    let ceil = if remainder.is_zero() {
        floor
    } else {
        floor + U512::ONE
    };
    (floor, ceil)
}

/// A value below `2^bits` for a random bit length up to `max_bits`: small and large alike.
fn sized(max_bits: usize) -> impl Strategy<Value = U256> {
    (1..=max_bits, any::<[u64; 4]>())
        .prop_map(|(bits, limbs)| U256::from_limbs(limbs) >> (256 - bits))
}

fn any_price() -> impl Strategy<Value = U160> {
    prop_oneof![
        1 => prop::sample::select(vec![
            U160::ZERO,
            U160::ONE,
            MIN_SQRT_PRICE,
            q96(),
            MAX_SQRT_PRICE,
            U160::MAX,
        ]),
        4 => sized(160).prop_map(|value| U160::from(value)),
    ]
}

fn any_liquidity() -> impl Strategy<Value = u128> {
    prop_oneof![
        1 => prop::sample::select(vec![0, 1, 1 << 96, u128::MAX - 1, u128::MAX]),
        2 => sized(128).prop_map(|value| u128::try_from(value).unwrap()),
        2 => any::<u128>(),
    ]
}

// ---------------------------------------------------------------------------------------------
// 78: next price from a token1 amount above 2^160.

/// The next price after adding or removing `amount` of token1, as v4 rounds it: the price
/// rises by `amount * 2^96 / liquidity` rounded down and falls by it rounded up. Only for
/// `liquidity >= 2^96`, where that quotient always fits in 256 bits.
fn token1_next_prices(
    price: U160,
    liquidity: u128,
    amount: U256,
) -> (Result<U160, MathError>, Result<U160, MathError>) {
    let (floor, ceil) = floor_and_ceil(wide(amount) << 96, wide(liquidity));
    let raised = wide(price) + floor;
    let up = if raised > wide(U256::MAX) {
        Err(MathError::Overflow)
    } else if raised > wide(U160::MAX) {
        Err(MathError::CastOverflow)
    } else {
        Ok(U160::from(raised))
    };
    let down = if wide(price) > ceil {
        Ok(U160::from(wide(price) - ceil))
    } else {
        Err(MathError::NotEnoughLiquidity)
    };
    (up, down)
}

/// The old DEX rounded the price rise up, one unit above v4, once a single step added more
/// than 2^160 units of token1. v4 rounds the rise down at every size, and the fall up.
#[test]
fn hardening_78_token1_steps_above_2_160_round_like_v4() {
    let above = U256::from(U160::MAX) + U256::ONE;
    let cases = [
        // The last amount that takes the shift path, then the first one past it.
        (q96(), u128::MAX, U256::from(U160::MAX)),
        (q96(), u128::MAX, above),
        (MAX_SQRT_PRICE, u128::MAX, U256::ONE << 170),
        (MIN_SQRT_PRICE, (1 << 127) + 1, above + U256::from(7)),
    ];
    for (price, liquidity, amount) in cases {
        let (floor, ceil) = floor_and_ceil(wide(amount) << 96, wide(liquidity));
        assert_ne!(floor, ceil, "the rounding must matter for {amount}");
        let (up, down) = token1_next_prices(price, liquidity, amount);
        assert!(up.is_ok(), "{price} {liquidity} {amount}");
        assert_eq!(
            get_next_sqrt_price_from_amount1_rounding_down(price, liquidity, amount, true),
            up
        );
        assert_eq!(
            get_next_sqrt_price_from_input(price, liquidity, amount, false),
            up
        );
        assert_eq!(
            get_next_sqrt_price_from_amount1_rounding_down(price, liquidity, amount, false),
            down
        );
        assert_eq!(
            get_next_sqrt_price_from_output(price, liquidity, amount, true),
            down
        );
    }
    // 2^256 = (2^128 - 1) * (2^128 + 1) + 1: the rise is 2^128 + 1, not 2^128 + 2.
    assert_eq!(
        get_next_sqrt_price_from_input(q96(), u128::MAX, above, false),
        Ok(q96() + (U160::ONE << 128) + U160::ONE)
    );
    assert_eq!(
        get_next_sqrt_price_from_output(MAX_SQRT_PRICE, u128::MAX, above, true),
        Ok(MAX_SQRT_PRICE - (U160::ONE << 128) - U160::from(2))
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(CASES))]

    /// Any token1 amount above 2^160, any price, liquidity from 2^96 up.
    #[test]
    fn hardening_78_token1_steps_above_2_160_round_like_v4_everywhere(
        price in any_price(),
        liquidity in (1u128 << 96)..=u128::MAX,
        (bits, limbs) in (161usize..=256, any::<[u64; 4]>()),
    ) {
        let amount = (U256::from_limbs(limbs) >> (256 - bits)) | (U256::ONE << (bits - 1));
        let (up, down) = token1_next_prices(price, liquidity, amount);
        prop_assert_eq!(
            get_next_sqrt_price_from_amount1_rounding_down(price, liquidity, amount, true),
            up
        );
        prop_assert_eq!(
            get_next_sqrt_price_from_amount1_rounding_down(price, liquidity, amount, false),
            down
        );
    }
}

// ---------------------------------------------------------------------------------------------
// 79 (and 26, the same defect listed twice): amount deltas near their limits.

/// v4's token0 amount between two prices, computed in 512 bits: `L * 2^96 * (b - a) / (a * b)`,
/// rounded as asked. v4 divides in two steps; rounding both steps the same way gives the same
/// result as one division.
fn token0_amount(a: U160, b: U160, liquidity: u128, round_up: bool) -> Result<U256, MathError> {
    let (lower, upper) = if a < b { (a, b) } else { (b, a) };
    if lower.is_zero() {
        return Err(MathError::InvalidPrice);
    }
    let numerator = (wide(liquidity) << 96) * wide(upper - lower);
    let (floor, ceil) = floor_and_ceil(numerator, wide(upper) * wide(lower));
    Ok(U256::from(if round_up { ceil } else { floor }))
}

/// v4's token1 amount between two prices, computed in 512 bits: `L * |b - a| / 2^96`.
fn token1_amount(a: U160, b: U160, liquidity: u128, round_up: bool) -> U256 {
    let gap = if a < b { b - a } else { a - b };
    let (floor, ceil) = floor_and_ceil(wide(liquidity) * wide(gap), U512::ONE << 96);
    U256::from(if round_up { ceil } else { floor })
}

/// v4's signs: removing liquidity pays out a positive amount rounded down, adding takes a
/// negative amount rounded up.
fn signed(
    amount: impl Fn(u128, bool) -> Result<U256, MathError>,
    liquidity: i128,
) -> Result<I256, MathError> {
    let removing = liquidity < 0;
    let magnitude = I256::try_from(amount(liquidity.unsigned_abs(), !removing)?).unwrap();
    Ok(if removing { magnitude } else { -magnitude })
}

fn check_amount_deltas(a: U160, b: U160, liquidity: u128, round_up: bool) {
    assert_eq!(
        get_amount0_delta(a, b, liquidity, round_up),
        token0_amount(a, b, liquidity, round_up),
        "token0 {a} {b} {liquidity} {round_up}"
    );
    assert_eq!(
        get_amount1_delta(a, b, liquidity, round_up),
        Ok(token1_amount(a, b, liquidity, round_up)),
        "token1 {a} {b} {liquidity} {round_up}"
    );
}

fn check_signed_amount_deltas(a: U160, b: U160, liquidity: i128) {
    assert_eq!(
        get_amount0_delta_signed(a, b, liquidity),
        signed(|l, up| token0_amount(a, b, l, up), liquidity),
        "token0 {a} {b} {liquidity}"
    );
    assert_eq!(
        get_amount1_delta_signed(a, b, liquidity),
        signed(|l, up| Ok(token1_amount(a, b, l, up)), liquidity),
        "token1 {a} {b} {liquidity}"
    );
}

/// The old DEX found the rounded up token1 amount's remainder from a 256-bit product of the
/// liquidity and the price gap. Past 2^256 a debug build panicked while release wrapped, so
/// tests and the deployed build disagreed. The `U256` operators used here wrap in every build
/// (the crate's lints refuse them in library code), so the danger is a silently wrapped
/// product. Every product here is exact: each result matches a 512-bit reference, with no
/// panic, in debug and with `--release`, including cases where the product passes 2^256.
#[test]
fn hardening_79_amount_deltas_at_their_limits_match_v4_in_every_build() {
    let prices = [
        U160::ONE,
        MIN_SQRT_PRICE,
        q96(),
        MAX_SQRT_PRICE,
        U160::MAX - U160::ONE,
        U160::MAX,
    ];
    let liquidities = [1, 1 << 64, 1 << 96, 1 << 127, u128::MAX - 1, u128::MAX];
    let mut products_past_2_256 = 0;
    for a in prices {
        for b in prices {
            for liquidity in liquidities {
                let gap = if a < b { b - a } else { a - b };
                if wide(liquidity) * wide(gap) > wide(U256::MAX) {
                    products_past_2_256 += 1;
                }
                for round_up in [false, true] {
                    check_amount_deltas(a, b, liquidity, round_up);
                }
            }
            for liquidity in [i128::MIN, i128::MIN + 1, -1, 0, 1, i128::MAX - 1, i128::MAX] {
                check_signed_amount_deltas(a, b, liquidity);
            }
        }
    }
    assert!(
        products_past_2_256 > 10,
        "the table must reach the old overflow"
    );
    // The widest case: all liquidity across every U160 price.
    assert_eq!(
        get_amount1_delta(U160::ONE, U160::MAX, u128::MAX, true),
        Ok(token1_amount(U160::ONE, U160::MAX, u128::MAX, true))
    );
    assert_eq!(
        get_amount0_delta(U160::ZERO, q96(), 1, true),
        Err(MathError::InvalidPrice)
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(CASES))]

    /// Any prices (zero included), any liquidity, both roundings and both signs.
    #[test]
    fn hardening_79_amount_deltas_match_v4_everywhere(
        a in any_price(),
        b in any_price(),
        liquidity in any_liquidity(),
        round_up in any::<bool>(),
        delta in any::<i128>(),
    ) {
        check_amount_deltas(a, b, liquidity, round_up);
        check_signed_amount_deltas(a, b, delta);
    }
}

// ---------------------------------------------------------------------------------------------
// 83: liquidity for token0 at the lowest prices.

/// Near the lowest tick `sqrt(a) * sqrt(b) / 2^96` rounds to zero, so any amount of token0
/// buys zero liquidity there, as with Uniswap's helper. The old DEX trapped on that zero after
/// taking the deposit. Here it is a plain `Ok(0)`, never an error or a panic, for the caller to
/// refuse before it takes any tokens.
#[test]
fn hardening_83_token0_buys_zero_liquidity_near_the_lowest_tick() {
    let lower = get_sqrt_price_at_tick(MIN_TICK).unwrap();
    let upper = get_sqrt_price_at_tick(MIN_TICK + 60).unwrap();
    assert!(wide(lower) * wide(upper) < U512::ONE << 96);
    let amounts = [
        U256::ONE,
        U256::from(10).pow(U256::from(18)),
        U256::from(10).pow(U256::from(30)),
        U256::MAX,
    ];
    for amount0 in amounts {
        assert_eq!(get_liquidity_for_amount0(lower, upper, amount0), Ok(0));
        assert_eq!(get_liquidity_for_amount0(upper, lower, amount0), Ok(0));
        // With the pool price at or below the range only token0 counts.
        for price in [MIN_SQRT_PRICE, lower] {
            assert_eq!(
                get_liquidity_for_amounts(price, lower, upper, amount0, U256::MAX),
                Ok(0)
            );
        }
    }
    // The zero is rounding: the exact formula gives 10^30 token0 real liquidity there.
    let amount0 = wide(U256::from(10).pow(U256::from(30)));
    let exact = amount0 * wide(lower) * wide(upper) / ((U512::ONE << 96) * wide(upper - lower));
    assert!(exact > U512::from(1_000_000_000_000u64));
}

// ---------------------------------------------------------------------------------------------
// 41: the bitmap search reads its word once.

/// The old search read the same bitmap word twice when searching down. Here it reads exactly
/// one word, the one holding the first tick it looks at, in both directions, and none when
/// the spacing is invalid.
#[test]
fn hardening_41_next_initialized_tick_reads_one_word_once() {
    let word = (U256::ONE << 200) | U256::from(0b1001u8);
    for tick_spacing in [1, 60, MAX_TICK_SPACING] {
        let ticks = [
            MIN_TICK,
            -256 * tick_spacing - 1,
            -256 * tick_spacing,
            -1,
            0,
            1,
            255 * tick_spacing,
            256 * tick_spacing,
            MAX_TICK,
        ];
        for tick in ticks {
            for lte in [true, false] {
                let reads = Cell::new(Vec::new());
                let word_at = |word_pos: i16| {
                    let mut seen = reads.take();
                    seen.push(word_pos);
                    reads.set(seen);
                    word
                };
                next_initialized_tick_within_one_word(tick, tick_spacing, lte, word_at).unwrap();
                let first = tick.div_euclid(tick_spacing) + i32::from(!lte);
                let expected = i16::try_from(first >> 8).unwrap();
                assert_eq!(reads.take(), vec![expected], "{tick} {tick_spacing} {lte}");
            }
        }
    }
    let reads = Cell::new(0);
    let word_at = |_: i16| {
        reads.set(reads.get() + 1);
        U256::ZERO
    };
    assert_eq!(
        next_initialized_tick_within_one_word(0, 0, true, word_at),
        Err(TickBitmapError::InvalidTickSpacing(0))
    );
    assert_eq!(reads.get(), 0);
}

// ---------------------------------------------------------------------------------------------
// 84 (and the printing part of 41): no printing in the math.

fn library_files(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            library_files(&path, files);
        } else if path.extension().is_some_and(|ext| ext == "rs")
            && path.file_name().is_some_and(|name| name != "tests.rs")
        {
            files.push(path);
        }
    }
}

/// The old swap step and bitmap search printed their values on every step, which costs
/// instructions in the deployed canister. No library file of the math or the bitmap prints.
#[test]
fn hardening_84_math_and_bitmap_code_never_print() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    library_files(&src.join("math"), &mut files);
    library_files(&src.join("tick_bitmap"), &mut files);
    assert!(files.len() >= 12, "found only {files:?}");
    for file in files {
        let text = fs::read_to_string(&file).unwrap();
        for printing in ["print!", "println!", "dbg!", "debug_print"] {
            assert!(
                !text.contains(printing),
                "{} uses {printing}",
                file.display()
            );
        }
    }
}

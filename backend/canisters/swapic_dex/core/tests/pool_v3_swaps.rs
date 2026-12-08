//! Uniswap v3-core `UniswapV3Pool.swaps.spec.ts`: 15 pools, 16 swaps each, against the
//! values of its snapshot file (`tests/fixtures/pool/v3_swaps.json`, made from the snapshot by
//! the oracle repository's `tools/v3_snapshots.py`).
//!
//! Each swap runs on a fresh pool built as the spec builds it. The snapshot's pool balance
//! changes are our reserve changes: the protocol fee is off, so the pool keeps all it takes.
//! A swap whose price limit v3 refuses with `SPL` must fail here with
//! `PriceLimitAlreadyExceeded` or `PriceLimitOutOfBounds`, before any write. After each swap
//! every position is burned and its fees collected, as the spec's `afterEach` does, and every
//! invariant is checked.
//!
//! Differences from v3:
//! - The swaps "to price" spend at most `u128::MAX` instead of `type(int256).max`; none of
//!   them needs more than a small part of that.
//! - The swap step follows v4: when an exact input runs out inside a step, v4 counts the input
//!   less the fee as the curve's amount and the rest as the fee, where v3 recomputes the curve's
//!   amount from the new price and counts all the rest as fee. What the trader pays and gets is
//!   the same; only the fee growth differs, in the 8 swaps of `V4_FEE_SPLIT` (extreme pools
//!   where the price barely moves). Every swap's fee growth is checked against v4's Pool library
//!   on the same pool (`tests/fixtures/pool/v4_pool.json`, from the oracle repository's
//!   `tools/pool_oracle.py`), and the v3 snapshot's against v4's everywhere else.
//! - v4 cannot hold the "max full range liquidity" pool: v3's maximum liquidity per tick, which
//!   we keep, is above v4's. Its two split swaps are checked against v4's rule written out: one
//!   step, whose fee is `amount - amount * (1e6 - fee) / 1e6`.

mod pool_support;

use alloy_primitives::{aliases::U160, I256, U256};
use pool_support::engine::Engine;
use pool_support::format::{self, execution_price, format_price, format_token_amount};
use pool_support::{encode_price_sqrt, encode_price_sqrt_wide, expand, max_tick, min_tick, wallet};
use serde_json::Value;
use swapic_dex_core::math::tick_math::{MAX_SQRT_PRICE, MIN_SQRT_PRICE};
use swapic_dex_core::pool::{PoolError, SwapAmount};

const SNAPSHOT: &str = include_str!("fixtures/pool/v3_swaps.json");
const V4: &str = include_str!("fixtures/pool/v4_pool.json");

/// The swaps whose fee growth differs between v3 and v4 (see the file comment).
const V4_FEE_SPLIT: [&str; 8] = [
    "close to min price swap exactly 1.0000 token0 for token1",
    "close to min price swap exactly 0.0000000000000010000 token0 for token1",
    "max full range liquidity at 1:1 price with default fee swap exactly 1.0000 token0 for token1",
    "max full range liquidity at 1:1 price with default fee swap exactly 1.0000 token1 for token0",
    "max full range liquidity at 1:1 price with default fee swap exactly 1.0000 token0 for token1 to price 0.50000",
    "max full range liquidity at 1:1 price with default fee swap exactly 1.0000 token1 for token0 to price 2.0000",
    "max full range liquidity at 1:1 price with default fee swap exactly 0.0000000000000010000 token0 for token1",
    "max full range liquidity at 1:1 price with default fee swap exactly 0.0000000000000010000 token1 for token0",
];

/// The pool v4 cannot build, and so has no v4 values.
const V4_CANNOT_BUILD: usize = 12;

/// v4's result for swap `case` of pool `pool`: its amounts or error, and the fee growth after.
fn v4_swap(v4: &Value, pool: usize, case: usize) -> Option<(String, U256, U256)> {
    if pool == V4_CANNOT_BUILD {
        return None;
    }
    let index = if pool > V4_CANNOT_BUILD {
        pool - 1
    } else {
        pool
    };
    let line = v4["v3_swaps"][index * 16 + case].as_str().unwrap();
    let mut parts = line.split('|');
    assert_eq!(parts.next(), Some(format!("{pool} {case}").as_str()));
    let result = parts.next().unwrap().to_owned();
    let growth: Vec<U256> = parts
        .next()
        .unwrap()
        .split(',')
        .map(|value| U256::from_str_radix(value, 16).unwrap())
        .collect();
    Some((result, growth[0], growth[1]))
}

/// v4's fee growth for an exact input of `amount` that ends inside its first step: the fee is
/// what the input less the fee leaves, spread over `liquidity`.
fn one_step_fee_growth(amount: u128, fee: u32, liquidity: u128) -> U256 {
    let amount = U256::from(amount);
    let less_fee = amount * U256::from(1_000_000 - fee) / U256::from(1_000_000);
    ((amount - less_fee) << 128) / U256::from(liquidity)
}

/// A v4 amount: hex with a leading '-' when negative.
fn v4_amount(text: &str) -> I256 {
    let (negative, digits) = text
        .strip_prefix('-')
        .map_or((false, text), |rest| (true, rest));
    let magnitude = I256::try_from(U256::from_str_radix(digits, 16).unwrap()).unwrap();
    if negative {
        -magnitude
    } else {
        magnitude
    }
}

struct PoolCase {
    description: &'static str,
    fee: u32,
    spacing: i32,
    price: U256,
    /// Positions as (lower, upper, liquidity); `None` liquidity is the most a tick takes.
    positions: Vec<(i32, i32, Option<u128>)>,
}

#[derive(Clone, Copy)]
enum SwapCase {
    ExactIn {
        zero_for_one: bool,
        amount: u128,
        limit: Option<U256>,
    },
    ExactOut {
        zero_for_one: bool,
        amount: u128,
        limit: Option<U256>,
    },
    ToPrice {
        zero_for_one: bool,
        limit: U256,
    },
}

/// v3's `swapCaseToDescription`.
fn description(case: SwapCase) -> String {
    let clause = |limit: Option<U256>| {
        limit.map_or(String::new(), |limit| {
            format!(" to price {}", format_price(limit))
        })
    };
    let amount = |amount: u128| format_token_amount(I256::try_from(amount).unwrap());
    match case {
        SwapCase::ExactIn {
            zero_for_one: true,
            amount: value,
            limit,
        } => format!(
            "swap exactly {} token0 for token1{}",
            amount(value),
            clause(limit)
        ),
        SwapCase::ExactIn {
            zero_for_one: false,
            amount: value,
            limit,
        } => format!(
            "swap exactly {} token1 for token0{}",
            amount(value),
            clause(limit)
        ),
        SwapCase::ExactOut {
            zero_for_one: true,
            amount: value,
            limit,
        } => format!(
            "swap token0 for exactly {} token1{}",
            amount(value),
            clause(limit)
        ),
        SwapCase::ExactOut {
            zero_for_one: false,
            amount: value,
            limit,
        } => format!(
            "swap token1 for exactly {} token0{}",
            amount(value),
            clause(limit)
        ),
        SwapCase::ToPrice {
            zero_for_one: true,
            limit,
        } => format!("swap token0 for token1{}", clause(Some(limit))),
        SwapCase::ToPrice {
            zero_for_one: false,
            limit,
        } => format!("swap token1 for token0{}", clause(Some(limit))),
    }
}

/// v3's `DEFAULT_POOL_SWAP_TESTS`.
fn swap_cases() -> Vec<SwapCase> {
    let e18 = expand(1);
    let low = Some(encode_price_sqrt(50, 100));
    let high = Some(encode_price_sqrt(200, 100));
    let exact_in = |zero_for_one, amount, limit| SwapCase::ExactIn {
        zero_for_one,
        amount,
        limit,
    };
    let exact_out = |zero_for_one, amount, limit| SwapCase::ExactOut {
        zero_for_one,
        amount,
        limit,
    };
    let to_price = |zero_for_one, limit| SwapCase::ToPrice {
        zero_for_one,
        limit,
    };
    vec![
        exact_in(true, e18, None),
        exact_in(false, e18, None),
        exact_out(true, e18, None),
        exact_out(false, e18, None),
        exact_in(true, e18, low),
        exact_in(false, e18, high),
        exact_out(true, e18, low),
        exact_out(false, e18, high),
        exact_in(true, 1000, None),
        exact_in(false, 1000, None),
        exact_out(true, 1000, None),
        exact_out(false, 1000, None),
        to_price(false, encode_price_sqrt(5, 2)),
        to_price(true, encode_price_sqrt(2, 5)),
        to_price(true, encode_price_sqrt(5, 2)),
        to_price(false, encode_price_sqrt(2, 5)),
    ]
}

fn full_range(spacing: i32, liquidity: Option<u128>) -> (i32, i32, Option<u128>) {
    (min_tick(spacing), max_tick(spacing), liquidity)
}

/// v3's `TEST_POOLS`.
fn pool_case(index: usize) -> PoolCase {
    let two = Some(expand(2));
    let one_to_one = encode_price_sqrt(1, 1);
    let (low, medium, high) = ((500, 10), (3_000, 60), (10_000, 200));
    let case = |description, (fee, spacing): (u32, i32), price, positions| PoolCase {
        description,
        fee,
        spacing,
        price,
        positions,
    };
    let two_power_127 = U256::ONE << 127;
    match index {
        0 => case(
            "low fee, 1:1 price, 2e18 max range liquidity",
            low,
            one_to_one,
            vec![full_range(10, two)],
        ),
        1 => case(
            "medium fee, 1:1 price, 2e18 max range liquidity",
            medium,
            one_to_one,
            vec![full_range(60, two)],
        ),
        2 => case(
            "high fee, 1:1 price, 2e18 max range liquidity",
            high,
            one_to_one,
            vec![full_range(200, two)],
        ),
        3 => case(
            "medium fee, 10:1 price, 2e18 max range liquidity",
            medium,
            encode_price_sqrt(10, 1),
            vec![full_range(60, two)],
        ),
        4 => case(
            "medium fee, 1:10 price, 2e18 max range liquidity",
            medium,
            encode_price_sqrt(1, 10),
            vec![full_range(60, two)],
        ),
        5 => case(
            "medium fee, 1:1 price, 0 liquidity, all liquidity around current price",
            medium,
            one_to_one,
            vec![(min_tick(60), -60, two), (60, max_tick(60), two)],
        ),
        6 => case(
            "medium fee, 1:1 price, additional liquidity around current price",
            medium,
            one_to_one,
            vec![
                full_range(60, two),
                (min_tick(60), -60, two),
                (60, max_tick(60), two),
            ],
        ),
        7 => case(
            "low fee, large liquidity around current price (stable swap)",
            low,
            one_to_one,
            vec![(-10, 10, two)],
        ),
        8 => case(
            "medium fee, token0 liquidity only",
            medium,
            one_to_one,
            vec![(0, 2000 * 60, two)],
        ),
        9 => case(
            "medium fee, token1 liquidity only",
            medium,
            one_to_one,
            vec![(-2000 * 60, 0, two)],
        ),
        10 => case(
            "close to max price",
            medium,
            encode_price_sqrt_wide(two_power_127, U256::ONE),
            vec![full_range(60, two)],
        ),
        11 => case(
            "close to min price",
            medium,
            encode_price_sqrt_wide(U256::ONE, two_power_127),
            vec![full_range(60, two)],
        ),
        12 => case(
            "max full range liquidity at 1:1 price with default fee",
            medium,
            one_to_one,
            vec![full_range(60, None)],
        ),
        13 => case(
            "initialized at the max ratio",
            medium,
            U256::from(MAX_SQRT_PRICE) - U256::ONE,
            vec![full_range(60, two)],
        ),
        14 => case(
            "initialized at the min ratio",
            medium,
            U256::from(MIN_SQRT_PRICE),
            vec![full_range(60, two)],
        ),
        _ => unreachable!("15 pools"),
    }
}

fn build(case: &PoolCase) -> Engine {
    let mut pool = Engine::new(case.fee, case.spacing, case.price);
    let max = pool.max_liquidity_per_tick();
    for &(lower, upper, liquidity) in &case.positions {
        pool.mint(wallet(), lower, upper, liquidity.unwrap_or(max))
            .unwrap();
    }
    pool
}

fn signed(after: u128, before: u128) -> I256 {
    I256::try_from(after).unwrap() - I256::try_from(before).unwrap()
}

fn text(entry: &Value, field: &str) -> String {
    match &entry[field] {
        Value::String(value) => value.clone(),
        Value::Number(value) => value.to_string(),
        other => panic!("{field}: {other}"),
    }
}

/// Runs one swap on a fresh pool and checks it against the snapshot entry and v4.
fn check_swap(case: &PoolCase, swap: SwapCase, snapshot: &Value, v4: Option<(String, U256, U256)>) {
    let name = format!("{} {}", case.description, description(swap));
    let entry = &snapshot["entries"][&name];
    assert!(entry.is_object(), "no snapshot entry {name}");
    let mut pool = build(case);
    let before = pool.state();
    let (zero_for_one, amount, limit) = match swap {
        SwapCase::ExactIn {
            zero_for_one,
            amount,
            limit,
        } => (zero_for_one, SwapAmount::ExactIn(amount), limit),
        SwapCase::ExactOut {
            zero_for_one,
            amount,
            limit,
        } => (zero_for_one, SwapAmount::ExactOut(amount), limit),
        SwapCase::ToPrice {
            zero_for_one,
            limit,
        } => (zero_for_one, SwapAmount::ExactIn(u128::MAX), Some(limit)),
    };
    let store_before = pool.store.clone();
    match pool.swap(zero_for_one, amount, limit.map(U160::from)) {
        Err(error) => {
            assert!(
                matches!(
                    error,
                    PoolError::PriceLimitAlreadyExceeded { .. }
                        | PoolError::PriceLimitOutOfBounds { .. }
                ),
                "{name}: {error:?}"
            );
            assert!(text(entry, "swapError").ends_with("revert SPL"), "{name}");
            if let Some((v4_result, ..)) = &v4 {
                assert_eq!(v4_result, "!PriceLimitAlreadyExceeded", "{name}");
            }
            assert_eq!(
                text(entry, "poolBalance0"),
                before.reserve0.to_string(),
                "{name}"
            );
            assert_eq!(
                text(entry, "poolBalance1"),
                before.reserve1.to_string(),
                "{name}"
            );
            assert!(swapic_dex_core::replay::diff(&store_before, &pool.store).is_empty());
        }
        Ok(outcome) => {
            let after = pool.state();
            let delta0 = signed(after.reserve0, before.reserve0);
            let delta1 = signed(after.reserve1, before.reserve1);
            let (paid, got) = if zero_for_one {
                (delta0, -delta1)
            } else {
                (delta1, -delta0)
            };
            assert_eq!(paid, I256::try_from(outcome.amount_in).unwrap(), "{name}");
            assert_eq!(got, I256::try_from(outcome.amount_out).unwrap(), "{name}");
            let splits = V4_FEE_SPLIT.contains(&name.as_str());
            let (v4_growth0, v4_growth1) = match &v4 {
                Some((v4_result, growth0, growth1)) => {
                    let v4_amounts: Vec<I256> = v4_result.split(',').map(v4_amount).collect();
                    assert_eq!(v4_amounts, vec![-delta0, -delta1], "{name}: v4 amounts");
                    (*growth0, *growth1)
                }
                None if splits => {
                    let SwapCase::ExactIn { amount, .. } = swap else {
                        panic!("{name}: only exact inputs split");
                    };
                    let growth = one_step_fee_growth(amount, case.fee, after.liquidity);
                    if zero_for_one {
                        (growth, U256::ZERO)
                    } else {
                        (U256::ZERO, growth)
                    }
                }
                None => (after.fee_growth_global0_x128, after.fee_growth_global1_x128),
            };
            assert_eq!(
                after.fee_growth_global0_x128, v4_growth0,
                "{name}: v4 fee growth 0"
            );
            assert_eq!(
                after.fee_growth_global1_x128, v4_growth1,
                "{name}: v4 fee growth 1"
            );
            let v3_growth = [
                text(entry, "feeGrowthGlobal0X128Delta"),
                text(entry, "feeGrowthGlobal1X128Delta"),
            ];
            let same = v3_growth == [v4_growth0.to_string(), v4_growth1.to_string()];
            assert_eq!(same, !splits, "{name}: v3 and v4 fee growth");
            let actual = [
                ("amount0Before", before.reserve0.to_string()),
                ("amount1Before", before.reserve1.to_string()),
                ("amount0Delta", delta0.to_string()),
                ("amount1Delta", delta1.to_string()),
                ("tickBefore", before.tick.to_string()),
                ("poolPriceBefore", format_price(before.sqrt_price_x96)),
                ("tickAfter", after.tick.to_string()),
                ("poolPriceAfter", format_price(after.sqrt_price_x96)),
                ("executionPrice", execution_price(delta0, delta1)),
            ];
            for (field, value) in actual {
                assert_eq!(value, text(entry, field), "{name}: {field}");
            }
        }
    }
    pool.check();
    for &(lower, upper, liquidity) in &case.positions {
        let liquidity = liquidity.unwrap_or(pool.max_liquidity_per_tick());
        pool.burn(wallet(), lower, upper, liquidity).unwrap();
        pool.collect(wallet(), lower, upper).unwrap();
    }
    pool.check();
}

fn check_pool(index: usize) {
    let snapshot: Value = serde_json::from_str(SNAPSHOT).unwrap();
    let v4: Value = serde_json::from_str(V4).unwrap();
    let case = pool_case(index);
    for (number, swap) in swap_cases().into_iter().enumerate() {
        check_swap(&case, swap, &snapshot, v4_swap(&v4, index, number));
    }
}

#[test]
fn every_snapshot_entry_is_a_ported_swap() {
    let snapshot: Value = serde_json::from_str(SNAPSHOT).unwrap();
    let entries = snapshot["entries"].as_object().unwrap();
    let mut names: Vec<String> = Vec::new();
    for index in 0..15 {
        let case = pool_case(index);
        for swap in swap_cases() {
            names.push(format!("{} {}", case.description, description(swap)));
        }
    }
    names.sort();
    let mut expected: Vec<String> = entries.keys().cloned().collect();
    expected.sort();
    assert_eq!(names, expected);
}

#[test]
fn formats_match_decimal_js() {
    format::check_formats();
}

#[test]
fn low_fee_1_1_price_2e18_max_range_liquidity() {
    check_pool(0);
}

#[test]
fn medium_fee_1_1_price_2e18_max_range_liquidity() {
    check_pool(1);
}

#[test]
fn high_fee_1_1_price_2e18_max_range_liquidity() {
    check_pool(2);
}

#[test]
fn medium_fee_10_1_price_2e18_max_range_liquidity() {
    check_pool(3);
}

#[test]
fn medium_fee_1_10_price_2e18_max_range_liquidity() {
    check_pool(4);
}

#[test]
fn medium_fee_1_1_price_0_liquidity_all_liquidity_around_current_price() {
    check_pool(5);
}

#[test]
fn medium_fee_1_1_price_additional_liquidity_around_current_price() {
    check_pool(6);
}

#[test]
fn low_fee_large_liquidity_around_current_price_stable_swap() {
    check_pool(7);
}

#[test]
fn medium_fee_token0_liquidity_only() {
    check_pool(8);
}

#[test]
fn medium_fee_token1_liquidity_only() {
    check_pool(9);
}

#[test]
fn close_to_max_price() {
    check_pool(10);
}

#[test]
fn close_to_min_price() {
    check_pool(11);
}

#[test]
fn max_full_range_liquidity_at_1_1_price_with_default_fee() {
    check_pool(12);
}

#[test]
fn initialized_at_the_max_ratio() {
    check_pool(13);
}

#[test]
fn initialized_at_the_min_ratio() {
    check_pool(14);
}

//! Uniswap v3-core `UniswapV3Pool.arbitrage.spec.ts` against its snapshot
//! (`tests/fixtures/pool/v3_arbitrage.json`, made by the oracle repository's
//! `tools/v3_snapshots.py`): a large swap, then a sandwich around it or a backrun after it, for
//! the protocol fee off and at 1/6, four passive liquidities and two true prices.
//!
//! The spec's own number handling is kept: `encodePriceSqrt` as bignumber.js computes it, the
//! square root of `applySqrtRatioBipsHundredthsDelta` rounded to decimal.js's 20 significant
//! digits, BigNumber divisions that cut toward zero, and the snapshot's 5 digit formats.
//!
//! Differences from v3: `burn` pays the principal at once, so the spec's "collect" amounts
//! (v3's collect total less the burn) are our collect, which pays only the fees. The swaps of
//! `MaxUint256 / 2` spend at most `u128::MAX`; none of them needs that much.

mod pool_support;

use alloy_primitives::{aliases::U160, I256, U256, U512};
use pool_support::engine::Engine;
use pool_support::format::{format_price, format_token_amount};
use pool_support::{
    encode_price_sqrt, encode_price_sqrt_wide, expand, isqrt, max_tick, min_tick, wallet, E18,
};
use serde_json::{json, Value};
use swapic_dex_core::math::tick_math::{get_sqrt_price_at_tick, get_tick_at_sqrt_price};
use swapic_dex_core::pool::SwapAmount;

const SNAPSHOT: &str = include_str!("fixtures/pool/v3_arbitrage.json");
const FEE: u32 = 3_000;
const SPACING: i32 = 60;

struct Case {
    divisor: u8,
    passive: u128,
    true_price: U256,
    description: &'static str,
}

fn cases() -> Vec<Case> {
    let mut cases = Vec::new();
    for divisor in [0, 6] {
        for passive in [E18 / 100, E18, expand(10), expand(100)] {
            for (true_price, description) in [
                (
                    encode_price_sqrt(98, 100),
                    "exact input of 10e18 token0 with starting price of 1.0 and true price of 0.98",
                ),
                (
                    encode_price_sqrt(101, 100),
                    "exact input of 10e18 token0 with starting price of 1.0 and true price of 1.01",
                ),
            ] {
                cases.push(Case {
                    divisor,
                    passive,
                    true_price,
                    description,
                });
            }
        }
    }
    cases
}

fn name(case: &Case, test: &str) -> String {
    format!(
        "protocol fee = {}; passive liquidity of {} {} {}",
        case.divisor,
        amount(I256::try_from(case.passive).unwrap()),
        case.description,
        test
    )
}

fn amount(value: I256) -> String {
    format_token_amount(value)
}

fn signed(value: u128) -> I256 {
    I256::try_from(value).unwrap()
}

/// The spec's fixture: the medium pool at 1:1 with the passive liquidity over the full range.
fn pool(case: &Case) -> Engine {
    let mut pool = Engine::new(FEE, SPACING, encode_price_sqrt(1, 1));
    pool.divisor = case.divisor;
    pool.mint(wallet(), min_tick(SPACING), max_tick(SPACING), case.passive)
        .unwrap();
    assert_eq!(pool.state().tick, 0);
    pool
}

/// `floor(sqrt(sqrtRatio^2 * (1e6 + delta) / 1e6))`, with the square root rounded half up to
/// 20 significant digits first, as decimal.js does.
fn apply_sqrt_ratio_bips_hundredths_delta(sqrt_ratio: U256, delta: i64) -> U256 {
    let ratio = U512::from(sqrt_ratio);
    let factor = U512::from(u64::try_from(1_000_000 + delta).unwrap());
    let value = ratio * ratio * factor / U512::from(1_000_000);
    let root = isqrt(value);
    let digits = root.to_string().len();
    if digits <= 20 {
        return root.to::<U256>();
    }
    let scale = U512::from(10).pow(U512::from(digits - 20));
    let mut kept = root / scale;
    let half = (kept * U512::from(2) + U512::ONE) * scale;
    if U512::from(4) * value >= half * half {
        kept += U512::ONE;
    }
    (kept * scale).to::<U256>()
}

/// The spec's `simulateSwap`: the pool deltas (positive: paid in), the execution price and the
/// price after, without changing the pool.
struct Simulated {
    delta0: I256,
    delta1: I256,
    execution_price: U256,
}

fn simulate(
    pool: &Engine,
    zero_for_one: bool,
    amount: SwapAmount,
    limit: Option<U256>,
) -> Simulated {
    let outcome = pool
        .simulate(zero_for_one, amount, limit.map(U160::from))
        .unwrap();
    let (paid, got) = (
        U256::from(outcome.amount_in),
        U256::from(outcome.amount_out),
    );
    if zero_for_one {
        Simulated {
            delta0: signed(outcome.amount_in),
            delta1: -signed(outcome.amount_out),
            execution_price: encode_price_sqrt_wide(got, paid),
        }
    } else {
        Simulated {
            delta0: -signed(outcome.amount_out),
            delta1: signed(outcome.amount_in),
            execution_price: encode_price_sqrt_wide(paid, got),
        }
    }
}

/// The spec's `valueToken1`: the balances in token1 at the true price, the division cut
/// toward zero.
fn value_token1(case: &Case, balance0: I256, balance1: I256) -> I256 {
    let price = U512::from(case.true_price);
    let magnitude: U512 = (price * price * U512::from(balance0.unsigned_abs())) >> 192;
    let value = I256::try_from(magnitude.to::<U256>()).unwrap();
    let value = if balance0.is_negative() {
        -value
    } else {
        value
    };
    value + balance1
}

fn check(case: &Case, test: &str, actual: Value) {
    let snapshot: Value = serde_json::from_str(SNAPSHOT).unwrap();
    let name = name(case, test);
    assert_eq!(actual, snapshot["entries"][&name], "{name}");
}

const INPUT: u128 = 10 * E18;

#[test]
fn not_sandwiched() {
    for case in cases() {
        let mut pool = pool(&case);
        let simulated = simulate(&pool, true, SwapAmount::ExactIn(INPUT), None);
        pool.swap_exact0_for1(INPUT);
        check(
            &case,
            "not sandwiched",
            json!({
                "executionPrice": format_price(simulated.execution_price),
                "amount0Delta": amount(simulated.delta0),
                "amount1Delta": amount(simulated.delta1),
                "priceAfter": format_price(pool.state().sqrt_price_x96),
            }),
        );
        pool.check();
    }
}

#[test]
fn sandwiched_with_swap_to_execution_price_then_mint_max_liquidity_target_burn_max_liquidity() {
    for case in cases() {
        let mut pool = pool(&case);
        let execution_price =
            simulate(&pool, true, SwapAmount::ExactIn(INPUT), None).execution_price;
        let marginal = apply_sqrt_ratio_bips_hundredths_delta(execution_price, i64::from(FEE));
        let marginal_tick = get_tick_at_sqrt_price(U160::from(marginal)).unwrap();
        let first_tick_above = marginal_tick.div_euclid(SPACING) * SPACING
            + if marginal_tick.rem_euclid(SPACING) == 0 {
                0
            } else {
                SPACING
            };
        let tick_after = first_tick_above - SPACING;
        let price_swap_start = U256::from(get_sqrt_price_at_tick(first_tick_above).unwrap());

        let frontrun = simulate(
            &pool,
            true,
            SwapAmount::ExactIn(u128::MAX),
            Some(price_swap_start),
        );
        let mut balance0 = -frontrun.delta0;
        let mut balance1 = -frontrun.delta1;
        pool.swap_to_lower_price(U160::from(price_swap_start));
        let after_frontrun = value_token1(&case, balance0, balance1);

        let (lower, upper) = (tick_after, first_tick_above);
        let most = pool.max_liquidity_per_tick();
        let (mint0, mint1) = pool.mint(wallet(), lower, upper, most).unwrap();
        balance0 -= signed(mint0);
        balance1 -= signed(mint1);

        let sandwiched = simulate(&pool, true, SwapAmount::ExactIn(INPUT), None).execution_price;
        pool.swap_exact0_for1(INPUT);

        let (burn0, burn1) = pool.burn(wallet(), lower, upper, most).unwrap();
        balance0 += signed(burn0);
        balance1 += signed(burn1);
        let (collect0, collect1) = pool.collect(wallet(), lower, upper).unwrap();
        balance0 += signed(collect0);
        balance1 += signed(collect1);
        let after_sandwich = value_token1(&case, balance0, balance1);

        let target = apply_sqrt_ratio_bips_hundredths_delta(case.true_price, -i64::from(FEE));
        let backrun = simulate(&pool, false, SwapAmount::ExactIn(u128::MAX), Some(target));
        pool.swap_to_higher_price(U160::from(target));
        balance0 -= backrun.delta0;
        balance1 -= backrun.delta1;

        check(
            &case,
            "sandwiched with swap to execution price then mint max liquidity/target/burn max liquidity",
            json!({
                "sandwichedPrice": format_price(sandwiched),
                "arbBalanceDelta0": amount(balance0),
                "arbBalanceDelta1": amount(balance1),
                "profit": {
                    "final": amount(value_token1(&case, balance0, balance1)),
                    "afterFrontrun": amount(after_frontrun),
                    "afterSandwich": amount(after_sandwich),
                },
                "backrun": {
                    "executionPrice": format_price(backrun.execution_price),
                    "delta0": amount(backrun.delta0),
                    "delta1": amount(backrun.delta1),
                },
                "frontrun": {
                    "executionPrice": format_price(frontrun.execution_price),
                    "delta0": amount(frontrun.delta0),
                    "delta1": amount(frontrun.delta1),
                },
                "collect": {"amount0": amount(signed(collect0)), "amount1": amount(signed(collect1))},
                "burn": {"amount0": amount(signed(burn0)), "amount1": amount(signed(burn1))},
                "mint": {"amount0": amount(signed(mint0)), "amount1": amount(signed(mint1))},
                "finalPrice": format_price(pool.state().sqrt_price_x96),
            }),
        );
        pool.check();
    }
}

#[test]
fn backrun_to_true_price_after_swap_only() {
    for case in cases() {
        let mut pool = pool(&case);
        pool.swap_exact0_for1(INPUT);
        let target = apply_sqrt_ratio_bips_hundredths_delta(case.true_price, -i64::from(FEE));
        let backrun = simulate(&pool, false, SwapAmount::ExactIn(u128::MAX), Some(target));
        pool.swap_to_higher_price(U160::from(target));
        let balance0 = -backrun.delta0;
        let balance1 = -backrun.delta1;
        check(
            &case,
            "backrun to true price after swap only",
            json!({
                "arbBalanceDelta0": amount(balance0),
                "arbBalanceDelta1": amount(balance1),
                "profit": {"final": amount(value_token1(&case, balance0, balance1))},
                "backrun": {
                    "executionPrice": format_price(backrun.execution_price),
                    "delta0": amount(backrun.delta0),
                    "delta1": amount(backrun.delta1),
                },
                "finalPrice": format_price(pool.state().sqrt_price_x96),
            }),
        );
        pool.check();
    }
}

#[test]
fn every_snapshot_entry_is_a_ported_case() {
    let snapshot: Value = serde_json::from_str(SNAPSHOT).unwrap();
    let mut expected: Vec<String> = snapshot["entries"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    expected.sort();
    let mut names: Vec<String> = Vec::new();
    for case in cases() {
        for test in [
            "not sandwiched",
            "sandwiched with swap to execution price then mint max liquidity/target/burn max liquidity",
            "backrun to true price after swap only",
        ] {
            names.push(name(&case, test));
        }
    }
    names.sort();
    assert_eq!(names, expected);
}

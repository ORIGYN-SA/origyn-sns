//! Ports of v4 `TickMath.t.sol`, v3 `TickMath.spec.ts` (with its snapshot results) and
//! `TickMathEchidnaTest.sol`, plus our own checks. The two v4 tests that compare with a
//! JavaScript implementation, and the gas tests (their calls checked against the oracle's
//! results), read vectors in `tests/math_fixtures.rs`.

use alloy_primitives::{U160, U256};
use proptest::prelude::*;

use super::*;
use crate::math::tests::{any_u160, config, encode, encode_price_sqrt, pool_sqrt_price, u160};

const INT24_MIN: i32 = -(1 << 23);
const INT24_MAX: i32 = (1 << 23) - 1;

fn price(tick: i32) -> U160 {
    get_sqrt_price_at_tick(tick).unwrap()
}

fn tick_at(price: U160) -> i32 {
    get_tick_at_sqrt_price(price).unwrap()
}

fn to_f64(value: U160) -> f64 {
    f64::from(value)
}

#[test]
fn test_min_tick_equals_negative_max_tick() {
    assert_eq!(MIN_TICK, -MAX_TICK);
    assert_eq!(MIN_TICK, -887272);
}

#[test]
fn test_max_tick_equals_negative_min_tick() {
    assert_eq!(MAX_TICK, -MIN_TICK);
    assert_eq!(MAX_TICK, 887272);
}

#[test]
fn test_get_sqrt_price_at_tick_throws_for_int24_min() {
    assert_eq!(
        get_sqrt_price_at_tick(INT24_MIN),
        Err(MathError::InvalidTick(INT24_MIN))
    );
}

#[test]
fn test_get_sqrt_price_at_tick_throws_for_too_low() {
    let tick = MIN_TICK - 1;
    assert_eq!(
        get_sqrt_price_at_tick(tick),
        Err(MathError::InvalidTick(tick))
    );
}

#[test]
fn test_get_sqrt_price_at_tick_throws_for_too_high() {
    let tick = MAX_TICK + 1;
    assert_eq!(
        get_sqrt_price_at_tick(tick),
        Err(MathError::InvalidTick(tick))
    );
}

#[test]
fn test_get_sqrt_price_at_tick_is_valid_min_tick() {
    assert_eq!(price(MIN_TICK), MIN_SQRT_PRICE);
    assert_eq!(price(MIN_TICK), u160("4295128739"));
}

#[test]
fn test_get_sqrt_price_at_tick_is_valid_min_tick_add_one() {
    assert_eq!(price(MIN_TICK + 1), u160("4295343490"));
}

#[test]
fn test_get_sqrt_price_at_tick_is_valid_max_tick() {
    assert_eq!(price(MAX_TICK), MAX_SQRT_PRICE);
    assert_eq!(
        price(MAX_TICK),
        u160("1461446703485210103287273052203988822378723970342")
    );
}

#[test]
fn test_get_sqrt_price_at_tick_is_valid_max_tick_sub_one() {
    assert_eq!(
        price(MAX_TICK - 1),
        u160("1461373636630004318706518188784493106690254656249")
    );
}

#[test]
fn test_get_sqrt_price_at_tick_is_less_than_js_impl_min_tick() {
    // sqrt(1 / 2^127) * 2^96
    assert!(price(MIN_TICK) < u160("6085630636"));
}

#[test]
fn test_get_sqrt_price_at_tick_is_greater_than_js_impl_max_tick() {
    // sqrt(2^127) * 2^96
    assert!(price(MAX_TICK) > u160("1033437718471923706666374484006904511252097097914"));
}

#[test]
fn test_get_tick_at_sqrt_price_throws_for_too_low() {
    let p = MIN_SQRT_PRICE - U160::ONE;
    assert_eq!(
        get_tick_at_sqrt_price(p),
        Err(MathError::InvalidSqrtPrice(p))
    );
}

#[test]
fn test_get_tick_at_sqrt_price_throws_for_too_high() {
    assert_eq!(
        get_tick_at_sqrt_price(MAX_SQRT_PRICE),
        Err(MathError::InvalidSqrtPrice(MAX_SQRT_PRICE))
    );
}

#[test]
fn test_get_tick_at_sqrt_price_is_valid_min_sqrt_price() {
    assert_eq!(tick_at(MIN_SQRT_PRICE), MIN_TICK);
}

#[test]
fn test_get_tick_at_sqrt_price_is_valid_min_sqrt_price_plus_one() {
    assert_eq!(tick_at(u160("4295343490")), MIN_TICK + 1);
}

#[test]
fn test_get_tick_at_sqrt_price_is_valid_price_closest_to_max_tick() {
    assert_eq!(tick_at(MAX_SQRT_PRICE - U160::ONE), MAX_TICK - 1);
}

#[test]
fn test_get_tick_at_sqrt_price_is_valid_max_sqrt_price_minus_one() {
    assert_eq!(
        tick_at(u160("1461373636630004318706518188784493106690254656249")),
        MAX_TICK - 1
    );
}

// v3 TickMath.spec.ts, `#getSqrtRatioAtTick`.

#[test]
fn v3_get_sqrt_ratio_at_tick_throws_for_too_low() {
    assert_eq!(
        get_sqrt_price_at_tick(MIN_TICK - 1),
        Err(MathError::InvalidTick(MIN_TICK - 1))
    );
}

/// v3 names this test "throws for too low" as well; it checks the upper bound.
#[test]
fn v3_get_sqrt_ratio_at_tick_throws_for_too_high() {
    assert_eq!(
        get_sqrt_price_at_tick(MAX_TICK + 1),
        Err(MathError::InvalidTick(MAX_TICK + 1))
    );
}

#[test]
fn v3_get_sqrt_ratio_at_tick_min_tick() {
    assert_eq!(price(MIN_TICK), u160("4295128739"));
}

#[test]
fn v3_get_sqrt_ratio_at_tick_min_tick_plus_1() {
    assert_eq!(price(MIN_TICK + 1), u160("4295343490"));
}

#[test]
fn v3_get_sqrt_ratio_at_tick_max_tick_minus_1() {
    assert_eq!(
        price(MAX_TICK - 1),
        u160("1461373636630004318706518188784493106690254656249")
    );
}

#[test]
fn v3_get_sqrt_ratio_at_tick_min_tick_ratio_is_less_than_js_implementation() {
    assert!(price(MIN_TICK) < encode_price_sqrt(U256::ONE, U256::ONE << 127));
}

#[test]
fn v3_get_sqrt_ratio_at_tick_max_tick_ratio_is_greater_than_js_implementation() {
    assert!(price(MAX_TICK) > encode_price_sqrt(U256::ONE << 127, U256::ONE));
}

#[test]
fn v3_get_sqrt_ratio_at_tick_max_tick() {
    assert_eq!(
        price(MAX_TICK),
        u160("1461446703485210103287273052203988822378723970342")
    );
}

/// The ticks of the v3 `tick ${tick}` tests and their snapshot results.
const V3_TICK_RESULTS: [(i32, &str); 28] = [
    (-50, "79030349367926598376800521322"),
    (-100, "78833030112140176575862854579"),
    (-250, "78244023372248365697264290337"),
    (-500, "77272108795590369356373805297"),
    (-1000, "75364347830767020784054125655"),
    (-2500, "69919044979842180277688105136"),
    (-3000, "68192822843687888778582228483"),
    (-4000, "64867181785621769311890333195"),
    (-5000, "61703726247759831737814779831"),
    (-50000, "6504256538020985011912221507"),
    (-150000, "43836292794701720435367485"),
    (-250000, "295440463448801648376846"),
    (-500000, "1101692437043807371"),
    (-738203, "7409801140451"),
    (50, "79426470787362580746886972461"),
    (100, "79625275426524748796330556128"),
    (250, "80224679980005306637834519095"),
    (500, "81233731461783161732293370115"),
    (1000, "83290069058676223003182343270"),
    (2500, "89776708723587163891445672585"),
    (3000, "92049301871182272007977902845"),
    (4000, "96768528593268422080558758223"),
    (5000, "101729702841318637793976746270"),
    (50000, "965075977353221155028623082916"),
    (150000, "143194173941309278083010301478497"),
    (250000, "21246587762933397357449903968194344"),
    (500000, "5697689776495288729098254600827762987878"),
    (738203, "847134979253254120489401328389043031315994541"),
];

/// v3 `tick ${tick}` / "is at most off by 1/100th of a bips": relative error below 1e-6
/// against `sqrt(1.0001^tick) * 2^96` in floating point.
#[test]
fn v3_tick_is_at_most_off_by_1_100th_of_a_bips() {
    for (tick, _) in V3_TICK_RESULTS {
        let expected = 1.0001f64.powf(f64::from(tick) / 2.0) * 2f64.powi(96);
        let relative = (to_f64(price(tick)) - expected).abs() / expected;
        assert!(relative < 0.000001, "tick {tick}: {relative}");
    }
}

/// v3 `tick ${tick}` / "result", checked against the v3 snapshot values.
#[test]
fn v3_tick_result() {
    for (tick, expected) in V3_TICK_RESULTS {
        assert_eq!(price(tick), u160(expected), "tick {tick}");
    }
}

#[test]
fn v3_min_sqrt_ratio_equals_get_sqrt_ratio_at_tick_min_tick() {
    assert_eq!(price(MIN_TICK), MIN_SQRT_PRICE);
}

#[test]
fn v3_max_sqrt_ratio_equals_get_sqrt_ratio_at_tick_max_tick() {
    assert_eq!(price(MAX_TICK), MAX_SQRT_PRICE);
}

// v3 TickMath.spec.ts, `#getTickAtSqrtRatio`.

#[test]
fn v3_get_tick_at_sqrt_ratio_throws_for_too_low() {
    assert!(matches!(
        get_tick_at_sqrt_price(MIN_SQRT_PRICE - U160::ONE),
        Err(MathError::InvalidSqrtPrice(_))
    ));
}

#[test]
fn v3_get_tick_at_sqrt_ratio_throws_for_too_high() {
    assert!(matches!(
        get_tick_at_sqrt_price(MAX_SQRT_PRICE),
        Err(MathError::InvalidSqrtPrice(_))
    ));
}

#[test]
fn v3_get_tick_at_sqrt_ratio_ratio_of_min_tick() {
    assert_eq!(tick_at(MIN_SQRT_PRICE), MIN_TICK);
}

#[test]
fn v3_get_tick_at_sqrt_ratio_ratio_of_min_tick_plus_1() {
    assert_eq!(tick_at(u160("4295343490")), MIN_TICK + 1);
}

#[test]
fn v3_get_tick_at_sqrt_ratio_ratio_of_max_tick_minus_1() {
    assert_eq!(
        tick_at(u160("1461373636630004318706518188784493106690254656249")),
        MAX_TICK - 1
    );
}

#[test]
fn v3_get_tick_at_sqrt_ratio_ratio_closest_to_max_tick() {
    assert_eq!(tick_at(MAX_SQRT_PRICE - U160::ONE), MAX_TICK - 1);
}

/// The ratios of the v3 `ratio ${ratio}` tests and their snapshot results.
fn v3_ratio_results() -> Vec<(U160, i32)> {
    let ten = U256::from(10);
    vec![
        (MIN_SQRT_PRICE, -887272),
        (
            encode_price_sqrt(ten.pow(U256::from(12)), U256::ONE),
            276324,
        ),
        (encode_price_sqrt(ten.pow(U256::from(6)), U256::ONE), 138162),
        (encode(1, 64), -41591),
        (encode(1, 8), -20796),
        (encode(1, 2), -6932),
        (encode(1, 1), 0),
        (encode(2, 1), 6931),
        (encode(8, 1), 20795),
        (encode(64, 1), 41590),
        (
            encode_price_sqrt(U256::ONE, ten.pow(U256::from(6))),
            -138163,
        ),
        (
            encode_price_sqrt(U256::ONE, ten.pow(U256::from(12))),
            -276325,
        ),
        (MAX_SQRT_PRICE - U160::ONE, 887271),
    ]
}

/// v3 `ratio ${ratio}` / "is at most off by 1": against `floor(log_1.0001((ratio / 2^96)^2))`.
#[test]
fn v3_ratio_is_at_most_off_by_1() {
    for (ratio, _) in v3_ratio_results() {
        let expected = ((to_f64(ratio) / 2f64.powi(96)).powi(2).ln() / 1.0001f64.ln()).floor();
        let diff = (f64::from(tick_at(ratio)) - expected).abs();
        assert!(diff <= 1.0, "ratio {ratio}: {diff}");
    }
}

/// v3 `ratio ${ratio}` / "ratio is between the tick and tick+1".
#[test]
fn v3_ratio_is_between_the_tick_and_tick_plus_1() {
    for (ratio, _) in v3_ratio_results() {
        let tick = tick_at(ratio);
        assert!(ratio >= price(tick));
        assert!(ratio < price(tick + 1));
    }
}

/// v3 `ratio ${ratio}` / "result", checked against the v3 snapshot values.
#[test]
fn v3_ratio_result() {
    let snapshot_ratios = [
        "4295128739",
        "79228162514264337593543950336000000",
        "79228162514264337593543950336000",
        "9903520314283042199192993792",
        "28011385487393069959365969113",
        "56022770974786139918731938227",
        "79228162514264337593543950336",
        "112045541949572279837463876454",
        "224091083899144559674927752909",
        "633825300114114700748351602688",
        "79228162514264337593543950",
        "79228162514264337593543",
        "1461446703485210103287273052203988822378723970341",
    ];
    for ((ratio, expected), snapshot_ratio) in v3_ratio_results().into_iter().zip(snapshot_ratios) {
        assert_eq!(ratio, u160(snapshot_ratio));
        assert_eq!(tick_at(ratio), expected, "ratio {ratio}");
    }
}

// Our own edge cases.

#[test]
fn constants() {
    assert_eq!(MIN_TICK_SPACING, 1);
    assert_eq!(MAX_TICK_SPACING, i32::from(i16::MAX));
    assert_eq!(
        MAX_SQRT_PRICE_MINUS_MIN_SQRT_PRICE_MINUS_ONE,
        MAX_SQRT_PRICE - MIN_SQRT_PRICE - U160::ONE
    );
}

#[test]
fn usable_ticks() {
    assert_eq!(max_usable_tick(1), Ok(MAX_TICK));
    assert_eq!(min_usable_tick(1), Ok(MIN_TICK));
    assert_eq!(max_usable_tick(60), Ok(887220));
    assert_eq!(min_usable_tick(60), Ok(-887220));
    assert_eq!(max_usable_tick(200), Ok(887200));
    assert_eq!(min_usable_tick(200), Ok(-887200));
    assert_eq!(max_usable_tick(MAX_TICK_SPACING), Ok(884709));
    assert_eq!(min_usable_tick(MAX_TICK_SPACING), Ok(-884709));
    assert_eq!(max_usable_tick(MAX_TICK), Ok(MAX_TICK));
    assert_eq!(max_usable_tick(MAX_TICK + 1), Ok(0));
    // A negative spacing gives the same tick, as in Solidity.
    assert_eq!(max_usable_tick(-60), Ok(887220));
    assert_eq!(min_usable_tick(-60), Ok(-887220));
    assert_eq!(max_usable_tick(i32::MIN), Ok(0));
    assert_eq!(max_usable_tick(0), Err(MathError::DivisionByZero));
    assert_eq!(min_usable_tick(0), Err(MathError::DivisionByZero));
}

#[test]
fn ticks_outside_int24_are_rejected() {
    for tick in [i32::MIN, i32::MAX, INT24_MAX, INT24_MIN - 1] {
        assert_eq!(
            get_sqrt_price_at_tick(tick),
            Err(MathError::InvalidTick(tick))
        );
    }
}

#[test]
fn prices_at_the_ends() {
    assert_eq!(
        get_sqrt_price_at_tick(0),
        Ok(u160("79228162514264337593543950336"))
    );
    assert_eq!(tick_at(MIN_SQRT_PRICE + U160::ONE), MIN_TICK);
    assert_eq!(
        get_tick_at_sqrt_price(U160::ZERO),
        Err(MathError::InvalidSqrtPrice(U160::ZERO))
    );
    assert_eq!(
        get_tick_at_sqrt_price(U160::MAX),
        Err(MathError::InvalidSqrtPrice(U160::MAX))
    );
    assert_eq!(
        get_tick_at_sqrt_price(MAX_SQRT_PRICE + U160::ONE),
        Err(MathError::InvalidSqrtPrice(MAX_SQRT_PRICE + U160::ONE))
    );
}

/// Every tick next to a power of two of |tick|, where the factor table changes.
#[test]
fn prices_increase_around_every_factor_boundary() {
    for bit in 0..20 {
        let tick = 1 << bit;
        for t in [tick - 1, tick, tick + 1] {
            for signed in [t, -t] {
                if (MIN_TICK..MAX_TICK).contains(&signed) {
                    assert!(price(signed) < price(signed + 1), "tick {signed}");
                    assert_eq!(tick_at(price(signed)), signed);
                }
            }
        }
    }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn test_fuzz_get_sqrt_price_at_tick_throws_for_too_large(tick in INT24_MIN..=INT24_MAX) {
        let tick = if tick > 0 {
            MAX_TICK + 1 + tick % (INT24_MAX - MAX_TICK)
        } else {
            INT24_MIN + (tick - INT24_MIN) % (MIN_TICK - INT24_MIN)
        };
        prop_assert_eq!(get_sqrt_price_at_tick(tick), Err(MathError::InvalidTick(tick)));
    }

    #[test]
    fn test_fuzz_get_tick_at_sqrt_price_throws_for_invalid(raw in any_u160(), gte in any::<bool>()) {
        let p = if gte {
            raw.max(MAX_SQRT_PRICE)
        } else {
            raw % MIN_SQRT_PRICE
        };
        prop_assert_eq!(get_tick_at_sqrt_price(p), Err(MathError::InvalidSqrtPrice(p)));
    }

    #[test]
    fn test_fuzz_get_tick_at_sqrt_price_get_sqrt_price_at_tick_relation(tick in MIN_TICK..MAX_TICK) {
        let next_tick = tick + 1;
        let price_at_tick = price(tick);
        let price_at_next_tick = price(next_tick);
        let mid = (U256::from(price_at_tick) + U256::from(price_at_next_tick)) / U256::from(2);
        prop_assert_eq!(tick_at(price_at_tick), tick, "lower price");
        prop_assert_eq!(tick_at(crate::math::tests::to_u160(mid)), tick, "mid price");
        prop_assert_eq!(tick_at(price_at_next_tick - U160::ONE), tick, "upper price");
        prop_assert_eq!(tick_at(price_at_next_tick), next_tick, "lower price next tick");
    }

    /// Echidna `checkGetSqrtRatioAtTickInvariants`: there the neighbours revert at the ends.
    #[test]
    fn echidna_check_get_sqrt_ratio_at_tick_invariants(
        tick in prop_oneof![MIN_TICK..=MAX_TICK, INT24_MIN..=INT24_MAX],
    ) {
        let neighbours = (get_sqrt_price_at_tick(tick - 1), get_sqrt_price_at_tick(tick + 1));
        match (get_sqrt_price_at_tick(tick), neighbours) {
            (Ok(ratio), (Ok(below), Ok(above))) => {
                prop_assert!(below < ratio && ratio < above);
                prop_assert!(ratio >= MIN_SQRT_PRICE);
                prop_assert!(ratio <= MAX_SQRT_PRICE);
            }
            _ => prop_assert!(!(MIN_TICK + 1..MAX_TICK).contains(&tick)),
        }
    }

    /// Echidna `checkGetTickAtSqrtRatioInvariants`: invalid prices revert there and error here.
    #[test]
    fn echidna_check_get_tick_at_sqrt_ratio_invariants(ratio in any_u160()) {
        match get_tick_at_sqrt_price(ratio) {
            Ok(tick) => {
                prop_assert!(ratio >= price(tick) && ratio < price(tick + 1));
                prop_assert!(tick >= MIN_TICK);
                prop_assert!(tick < MAX_TICK);
            }
            Err(error) => {
                prop_assert!(ratio < MIN_SQRT_PRICE || ratio >= MAX_SQRT_PRICE);
                prop_assert_eq!(error, MathError::InvalidSqrtPrice(ratio));
            }
        }
    }

    #[test]
    fn prices_increase_with_ticks(a in MIN_TICK..=MAX_TICK, b in MIN_TICK..=MAX_TICK) {
        prop_assert_eq!(a.cmp(&b), price(a).cmp(&price(b)));
    }

    #[test]
    fn ticks_never_decrease_with_prices(a in pool_sqrt_price(), b in pool_sqrt_price()) {
        prop_assume!(a < MAX_SQRT_PRICE && b < MAX_SQRT_PRICE);
        if a <= b {
            prop_assert!(tick_at(a) <= tick_at(b));
        }
    }

    /// `get_sqrt_price_at_tick(-t)` is the reciprocal of `get_sqrt_price_at_tick(t)`, to within
    /// the rounding of both: each is less than one away from its exact value.
    #[test]
    fn negative_ticks_mirror_positive_ticks(tick in 0..=MAX_TICK) {
        let (up, down) = (U256::from(price(tick)), U256::from(price(-tick)));
        let product = up * down;
        let one = U256::ONE << 192;
        let diff = if product > one { product - one } else { one - product };
        prop_assert!(diff <= up + down + (U256::ONE << 100), "tick {}: {}", tick, diff);
    }

    #[test]
    fn usable_ticks_are_multiples_inside_the_range(spacing in MIN_TICK_SPACING..=MAX_TICK_SPACING) {
        let max = max_usable_tick(spacing).unwrap();
        let min = min_usable_tick(spacing).unwrap();
        prop_assert_eq!(max % spacing, 0);
        prop_assert_eq!(min, -max);
        prop_assert!(max <= MAX_TICK && max + spacing > MAX_TICK);
    }
}

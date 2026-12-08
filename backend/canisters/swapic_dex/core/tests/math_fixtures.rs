//! Checks the math port against vectors that the Uniswap libraries computed.
//!
//! The vectors come from a local oracle: a Foundry project that runs the v4-core 1.0.2
//! libraries (and the v3-periphery `LiquidityAmounts` formulas) compiled with solc 0.8.28, on
//! edge cases and 2,000 random rows per group, reverting inputs included. Each file in
//! `tests/fixtures/math` holds one group of functions that share a row of inputs; its `meta`
//! names the generator commit, the sources, the compiler and the seed, and explains the format.
//! `tick_math_decimal.json` holds the reference values of v4's two TickMath ffi tests,
//! computed with Python's decimal module at 100 digits.
//!
//! `deep_math_fixtures` runs the same checks on a larger set from the same oracle. It is ignored
//! by default and fails without its folder, so a green run never stands for a deep run:
//!
//! ```text
//! SWAPIC_DEX_DEEP_FIXTURES=<folder> cargo test -p swapic_dex_core --release \
//!     --test math_fixtures deep_math_fixtures -- --ignored
//! ```

use std::cell::Cell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use alloy_primitives::{ruint::Uint, I256, U160, U256};
use serde::Deserialize;
use swapic_dex_core::math::{
    bit_math, full_math, liquidity_amounts, liquidity_math, safe_cast, sqrt_price_math,
    swap_math::{self, AmountRemaining},
    tick_math, unsafe_math, MathError,
};
use swapic_dex_core::tick_bitmap::{self, TickBitmapError};

const SOURCE: &str = "v4-core 1.0.2 (vendored)";
const MAX_FIXTURE_BYTES: u64 = 3_000_000;
const GROUPS: [&str; 12] = [
    "mul_div",
    "uint256_unary",
    "signed_casts",
    "add_delta",
    "tick",
    "sqrt_price",
    "next_sqrt_price",
    "amount_deltas",
    "swap_step",
    "compress",
    "flip_next",
    "liquidity_amounts",
];

#[derive(Deserialize)]
struct Meta {
    generator: String,
    source: String,
    solc: String,
    seed: u64,
    #[serde(default)]
    group: String,
}

#[derive(Deserialize)]
struct Group {
    meta: Meta,
    inputs: Vec<String>,
    outputs: Vec<String>,
    rows: Vec<String>,
}

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/math")
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> T {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

// Parsing the vectors: hex numbers, '-' for negatives, 1 or 0 for booleans.

fn uint<const BITS: usize, const LIMBS: usize>(text: &str) -> Uint<BITS, LIMBS> {
    Uint::from_str_radix(text, 16).unwrap_or_else(|e| panic!("bad number {text}: {e}"))
}

fn int(text: &str) -> i128 {
    i128::from_str_radix(text, 16).unwrap_or_else(|e| panic!("bad number {text}: {e}"))
}

fn unsigned128(text: &str) -> u128 {
    u128::from_str_radix(text, 16).unwrap_or_else(|e| panic!("bad number {text}: {e}"))
}

fn small(text: &str) -> i32 {
    i32::try_from(int(text)).expect("a 32-bit number")
}

fn i256(text: &str) -> I256 {
    let magnitude = I256::from_raw(uint(text.trim_start_matches('-')));
    if text.starts_with('-') {
        magnitude.wrapping_neg()
    } else {
        magnitude
    }
}

fn flag(text: &str) -> bool {
    match text {
        "1" => true,
        "0" => false,
        _ => panic!("bad boolean {text}"),
    }
}

// Writing our results the same way.

fn hex<T: std::fmt::LowerHex>(value: T) -> String {
    format!("{value:x}")
}

fn signed(value: i128) -> String {
    if value < 0 {
        format!("-{:x}", value.unsigned_abs())
    } else {
        format!("{value:x}")
    }
}

fn signed256(value: I256) -> String {
    if value.is_negative() {
        format!("-{:x}", value.unsigned_abs())
    } else {
        format!("{:x}", value.into_raw())
    }
}

fn bit(value: bool) -> String {
    if value { "1" } else { "0" }.to_string()
}

/// The vectors' text for a Uniswap revert: the error code of the Solidity error we stand for.
fn math_error(error: MathError) -> String {
    match error {
        MathError::MulDivByZero
        | MathError::MulDivOverflow
        | MathError::ZeroHasNoBits
        | MathError::LiquidityTooLarge => "!".to_string(),
        MathError::CastOverflow | MathError::LiquidityOverflow | MathError::LiquidityUnderflow => {
            "!SCO".to_string()
        }
        MathError::Overflow => "!P(11)".to_string(),
        MathError::DivisionByZero => "!P(12)".to_string(),
        MathError::InvalidTick(tick) => format!("!IT({})", signed(tick.into())),
        MathError::InvalidSqrtPrice(price) => format!("!ISP({price:x})"),
        MathError::InvalidPriceOrLiquidity => "!IPOL".to_string(),
        MathError::InvalidPrice => "!IP".to_string(),
        MathError::NotEnoughLiquidity => "!NEL".to_string(),
        MathError::PriceOverflow => "!PO".to_string(),
        MathError::FeeTooLarge(fee) => format!("FeeTooLarge({fee}) has no Uniswap equivalent"),
    }
}

fn bitmap_error(error: TickBitmapError) -> String {
    match error {
        TickBitmapError::TickMisaligned { tick, tick_spacing } => {
            format!(
                "!TM({},{})",
                signed(tick.into()),
                signed(tick_spacing.into())
            )
        }
        other => format!("{other:?} is outside the vectors' domain"),
    }
}

fn out<T>(result: Result<T, MathError>, show: impl FnOnce(T) -> String) -> String {
    result.map_or_else(math_error, show)
}

/// A cast's result: `=` when it equals the argument, as the vectors write it.
fn echo<T>(result: Result<T, MathError>, show: impl FnOnce(T) -> String, argument: &str) -> String {
    match result.map(show) {
        Ok(value) if value == argument => "=".to_string(),
        other => other.unwrap_or_else(math_error),
    }
}

// One function per group: our results for one row of inputs, in the vectors' order.

fn mul_div(input: &[&str]) -> Vec<String> {
    let (a, b, d) = (uint(input[0]), uint(input[1]), uint(input[2]));
    vec![
        out(full_math::mul_div(a, b, d), hex),
        out(full_math::mul_div_rounding_up(a, b, d), hex),
        hex(unsafe_math::simple_mul_div(a, b, d)),
        hex(unsafe_math::div_rounding_up(a, d)),
    ]
}

fn uint256_unary(input: &[&str]) -> Vec<String> {
    let x: U256 = uint(input[0]);
    vec![
        out(bit_math::most_significant_bit(x), hex),
        out(bit_math::least_significant_bit(x), hex),
        echo(safe_cast::to_u160(x), hex, input[0]),
        echo(safe_cast::to_u128(x), hex, input[0]),
        echo(safe_cast::to_i256(x), signed256, input[0]),
        echo(safe_cast::to_i128_from_u256(x), signed, input[0]),
    ]
}

fn signed_casts(input: &[&str]) -> Vec<String> {
    vec![
        echo(safe_cast::to_i128(i256(input[0])), signed, input[0]),
        echo(safe_cast::to_u128_from_i128(int(input[1])), hex, input[1]),
    ]
}

fn add_delta(input: &[&str]) -> Vec<String> {
    let x = unsigned128(input[0]);
    vec![out(liquidity_math::add_delta(x, int(input[1])), hex)]
}

fn tick(input: &[&str]) -> Vec<String> {
    let tick = small(input[0]);
    let usable = |value: i32| signed(value.into());
    vec![
        out(tick_math::get_sqrt_price_at_tick(tick), hex),
        out(tick_math::max_usable_tick(tick), usable),
        out(tick_math::min_usable_tick(tick), usable),
    ]
}

fn sqrt_price(input: &[&str]) -> Vec<String> {
    vec![out(
        tick_math::get_tick_at_sqrt_price(uint(input[0])),
        |tick| signed(tick.into()),
    )]
}

fn next_sqrt_price(input: &[&str]) -> Vec<String> {
    let (price, amount, flag) = (uint(input[0]), uint(input[2]), flag(input[3]));
    let liquidity = unsigned128(input[1]);
    vec![
        out(
            sqrt_price_math::get_next_sqrt_price_from_amount0_rounding_up(
                price, liquidity, amount, flag,
            ),
            hex,
        ),
        out(
            sqrt_price_math::get_next_sqrt_price_from_amount1_rounding_down(
                price, liquidity, amount, flag,
            ),
            hex,
        ),
        out(
            sqrt_price_math::get_next_sqrt_price_from_input(price, liquidity, amount, flag),
            hex,
        ),
        out(
            sqrt_price_math::get_next_sqrt_price_from_output(price, liquidity, amount, flag),
            hex,
        ),
    ]
}

fn amount_deltas(input: &[&str]) -> Vec<String> {
    let (a, b, round_up) = (uint(input[0]), uint(input[1]), flag(input[3]));
    let liquidity = unsigned128(input[2]);
    let delta = int(input[4]);
    vec![
        out(
            sqrt_price_math::get_amount0_delta(a, b, liquidity, round_up),
            hex,
        ),
        out(
            sqrt_price_math::get_amount1_delta(a, b, liquidity, round_up),
            hex,
        ),
        out(
            sqrt_price_math::get_amount0_delta_signed(a, b, delta),
            signed256,
        ),
        out(
            sqrt_price_math::get_amount1_delta_signed(a, b, delta),
            signed256,
        ),
        hex(sqrt_price_math::abs_diff(a, b)),
    ]
}

fn swap_step(input: &[&str]) -> Vec<String> {
    let (current, target): (U160, U160) = (uint(input[0]), uint(input[1]));
    let liquidity = unsigned128(input[2]);
    let remaining = i256(input[3]);
    // Uniswap marks exact input with a negative amount.
    let amount = if remaining.is_negative() {
        AmountRemaining::ExactIn(remaining.unsigned_abs())
    } else {
        AmountRemaining::ExactOut(remaining.into_raw())
    };
    let fee = u32::try_from(int(input[4])).expect("a uint24");
    let step = swap_math::compute_swap_step(current, target, liquidity, amount, fee);
    vec![
        out(step, |s| {
            format!(
                "{:x},{:x},{:x},{:x}",
                s.sqrt_price_next_x96, s.amount_in, s.amount_out, s.fee_amount
            )
        }),
        hex(swap_math::get_sqrt_price_target(
            flag(input[5]),
            current,
            target,
        )),
    ]
}

fn compress(input: &[&str]) -> Vec<String> {
    let (tick, spacing) = (small(input[0]), small(input[1]));
    let position = tick_bitmap::position(tick).expect("an int24 tick has a position");
    vec![
        tick_bitmap::compress(tick, spacing).map_or("None".to_string(), |c| signed(c.into())),
        format!("{},{:x}", signed(position.0.into()), position.1),
    ]
}

fn flip_next(input: &[&str]) -> Vec<String> {
    let (tick, spacing, word): (i32, i32, U256) =
        (small(input[0]), small(input[1]), uint(input[2]));
    let flipped = tick_bitmap::tick_position(tick, spacing).map(|(word_pos, bit_pos)| {
        format!(
            "{},{:x}",
            signed(word_pos.into()),
            tick_bitmap::flip_tick(word, bit_pos)
        )
    });
    let next = |lte: bool| {
        // The bitmap holds `word` at the one position the search reads; the oracle stored it
        // where v4 reads, and the third value checks that we read the same word.
        let read = Cell::new(None);
        let found = tick_bitmap::next_initialized_tick_within_one_word(tick, spacing, lte, |pos| {
            read.set(Some(pos));
            word
        });
        let read = read
            .get()
            .map_or("none".to_string(), |pos| signed(pos.into()));
        found.map_or_else(bitmap_error, |n| {
            format!("{},{},{}", signed(n.tick.into()), bit(n.initialized), read)
        })
    };
    vec![
        flipped.unwrap_or_else(bitmap_error),
        next(true),
        next(false),
    ]
}

fn liquidity_amounts(input: &[&str]) -> Vec<String> {
    let (price, a, b): (U160, U160, U160) = (uint(input[0]), uint(input[1]), uint(input[2]));
    let (amount0, amount1): (U256, U256) = (uint(input[3]), uint(input[4]));
    let liquidity = unsigned128(input[5]);
    vec![
        out(
            liquidity_amounts::get_liquidity_for_amount0(a, b, amount0),
            hex,
        ),
        out(
            liquidity_amounts::get_liquidity_for_amount1(a, b, amount1),
            hex,
        ),
        out(
            liquidity_amounts::get_liquidity_for_amounts(price, a, b, amount0, amount1),
            hex,
        ),
        out(
            liquidity_amounts::get_amount0_for_liquidity(a, b, liquidity),
            hex,
        ),
        out(
            liquidity_amounts::get_amount1_for_liquidity(a, b, liquidity),
            hex,
        ),
        out(
            liquidity_amounts::get_amounts_for_liquidity(price, a, b, liquidity),
            |(x, y)| format!("{x:x},{y:x}"),
        ),
    ]
}

fn compute(group: &str) -> fn(&[&str]) -> Vec<String> {
    match group {
        "mul_div" => mul_div,
        "uint256_unary" => uint256_unary,
        "signed_casts" => signed_casts,
        "add_delta" => add_delta,
        "tick" => tick,
        "sqrt_price" => sqrt_price,
        "next_sqrt_price" => next_sqrt_price,
        "amount_deltas" => amount_deltas,
        "swap_step" => swap_step,
        "compress" => compress,
        "flip_next" => flip_next,
        "liquidity_amounts" => liquidity_amounts,
        _ => panic!("unknown group {group}"),
    }
}

/// Checks every row of one group file; returns the number of rows and of results compared.
fn check_group(dir: &Path, name: &str) -> (usize, usize) {
    let group: Group = read_json(&dir.join(format!("{name}.json")));
    assert_eq!(group.meta.group, name);
    assert_eq!(group.meta.source, SOURCE);
    assert!(
        group.meta.solc.starts_with("0.8.28+"),
        "{}",
        group.meta.solc
    );
    let ours = compute(name);
    let mut cases = 0;
    let mut failures = Vec::new();
    for (index, row) in group.rows.iter().enumerate() {
        let (inputs, outputs) = row.split_once('|').expect("a row is inputs|outputs");
        let inputs: Vec<&str> = inputs.split(' ').collect();
        let expected: Vec<&str> = outputs.split(' ').collect();
        assert_eq!(
            inputs.len(),
            group.inputs.len(),
            "{name} row {index}: inputs"
        );
        assert_eq!(
            expected.len(),
            group.outputs.len(),
            "{name} row {index}: Uniswap's results"
        );
        let got = ours(&inputs);
        // One result per function on both sides, checked before `zip` could stop at the shorter.
        assert_eq!(got.len(), expected.len(), "{name} row {index}: our results");
        for (column, (want, got)) in expected.iter().zip(&got).enumerate() {
            cases += 1;
            if want != got {
                failures.push(format!(
                    "{name} row {index} `{row}`: {}: Uniswap {want}, ours {got}",
                    group.outputs[column]
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    (group.rows.len(), cases)
}

/// One test per group file, with its exact size: the rows the oracle wrote and the functions
/// each row checks. A row or a function missing on either side fails the count.
macro_rules! fixture_tests {
    ($($test:ident => $group:literal: $rows:literal rows of $columns:literal),* $(,)?) => {
        $(
            #[test]
            fn $test() {
                assert_eq!(
                    check_group(&fixtures_dir(), $group),
                    ($rows, $rows * $columns)
                );
            }
        )*
    };
}

fixture_tests! {
    fixtures_mul_div => "mul_div": 2125 rows of 4,
    fixtures_uint256_unary => "uint256_unary": 2519 rows of 6,
    fixtures_signed_casts => "signed_casts": 2045 rows of 2,
    fixtures_add_delta => "add_delta": 2056 rows of 1,
    fixtures_tick => "tick": 2174 rows of 3,
    fixtures_sqrt_price => "sqrt_price": 2143 rows of 1,
    fixtures_next_sqrt_price => "next_sqrt_price": 2182 rows of 4,
    fixtures_amount_deltas => "amount_deltas": 2040 rows of 5,
    fixtures_swap_step => "swap_step": 2053 rows of 2,
    fixtures_compress => "compress": 2065 rows of 2,
    fixtures_flip_next => "flip_next": 2101 rows of 3,
    fixtures_liquidity_amounts => "liquidity_amounts": 2220 rows of 6,
}

#[test]
fn fixtures_are_complete_and_small() {
    let mut total = 0;
    for entry in fs::read_dir(fixtures_dir()).expect("the fixtures folder") {
        let path = entry.expect("a fixture file").path();
        total += fs::metadata(&path).expect("file size").len();
        let document: serde_json::Value = read_json(&path);
        let meta: Meta = serde_json::from_value(document["meta"].clone()).expect("a meta object");
        assert_eq!(
            meta.generator.len(),
            40,
            "{}: generator commit",
            path.display()
        );
        assert_eq!(meta.source, SOURCE);
        assert!(meta.seed > 0 && !meta.solc.is_empty());
    }
    for name in GROUPS {
        assert!(
            fixtures_dir().join(format!("{name}.json")).exists(),
            "{name}.json"
        );
    }
    assert!(total <= MAX_FIXTURE_BYTES, "fixtures take {total} bytes");
}

/// The larger oracle set in the folder named by `SWAPIC_DEX_DEEP_FIXTURES`; see the module doc.
#[test]
#[ignore = "needs the deep oracle set: set SWAPIC_DEX_DEEP_FIXTURES to its folder and run with --ignored"]
fn deep_math_fixtures() {
    let dir = std::env::var("SWAPIC_DEX_DEEP_FIXTURES")
        .expect("set SWAPIC_DEX_DEEP_FIXTURES to the folder of the deep oracle set");
    let dir = PathBuf::from(dir);
    let mut cases = 0;
    for name in GROUPS {
        let (rows, group_cases) = check_group(&dir, name);
        // The oracle's deep mode writes 5,000 random rows per group unless told otherwise.
        assert!(rows > 5_000, "{name}: only {rows} rows, not a deep set");
        cases += group_cases;
    }
    println!("deep_math_fixtures: {cases} cases from {}", dir.display());
}

// v4 TickMath.t.sol's two ffi tests, with the 100-digit references instead of decimal.js.

#[derive(Deserialize)]
struct Decimal {
    meta: Meta,
    sqrt_price_at_tick: Sets,
    tick_at_sqrt_price: Sets,
}

#[derive(Deserialize)]
struct Sets {
    v4: Vec<String>,
    random: Vec<String>,
}

fn decimal() -> Decimal {
    let decimal: Decimal = read_json(&fixtures_dir().join("tick_math_decimal.json"));
    assert_eq!(decimal.meta.source, SOURCE);
    decimal
}

fn pairs(rows: &[String]) -> impl Iterator<Item = (&str, &str)> {
    rows.iter()
        .map(|row| row.split_once('|').expect("input|value"))
}

/// `|ours - reference| * 1e6 / reference == 0`, v4's one pip check.
fn within_one_pip(ours: U160, reference: U160) -> bool {
    let diff = U256::from(ours.abs_diff(reference));
    diff * U256::from(1_000_000) / U256::from(reference) == U256::ZERO
}

#[test]
fn test_get_sqrt_price_at_tick_matches_java_script_impl_by_one_hundreth_of_a_bip() {
    let decimal = decimal();
    assert_eq!(decimal.sqrt_price_at_tick.v4.len(), 30);
    for (tick, reference) in pairs(&decimal.sqrt_price_at_tick.v4) {
        let ours = tick_math::get_sqrt_price_at_tick(small(tick)).unwrap();
        assert!(within_one_pip(ours, uint(reference)), "tick {tick}");
    }
}

#[test]
fn test_get_tick_at_sqrt_price_matches_javascript_impl_within1() {
    let decimal = decimal();
    assert_eq!(decimal.tick_at_sqrt_price.v4.len(), 31);
    for (price, reference) in pairs(&decimal.tick_at_sqrt_price.v4) {
        let ours = tick_math::get_tick_at_sqrt_price(uint(price)).unwrap();
        assert!(ours.abs_diff(small(reference)) < 2, "price {price}");
    }
}

/// Our own, tighter check: every tick's price is within two units plus 2^-64 of the exact
/// value (rounded), for the v4 ticks and random ones. v4 allows one pip, about 2^-20.
#[test]
fn sqrt_price_at_tick_is_close_to_the_exact_price() {
    let decimal = decimal();
    let rows = decimal
        .sqrt_price_at_tick
        .v4
        .iter()
        .chain(&decimal.sqrt_price_at_tick.random);
    for (tick, reference) in rows.map(|row| row.split_once('|').expect("tick|price")) {
        let ours = tick_math::get_sqrt_price_at_tick(small(tick)).unwrap();
        let reference: U160 = uint(reference);
        let bound = U160::from(2) + (reference >> 64);
        assert!(
            ours.abs_diff(reference) <= bound,
            "tick {tick}: {ours} vs {reference}"
        );
    }
}

/// Our own, tighter check: the tick of a price is exactly the floor of the real logarithm.
#[test]
fn tick_at_sqrt_price_is_the_exact_tick() {
    let decimal = decimal();
    let rows = decimal
        .tick_at_sqrt_price
        .v4
        .iter()
        .chain(&decimal.tick_at_sqrt_price.random);
    for (price, reference) in rows.map(|row| row.split_once('|').expect("price|tick")) {
        let ours = tick_math::get_tick_at_sqrt_price(uint(price)).unwrap();
        assert_eq!(ours, small(reference), "price {price}");
    }
}

// TickMath's gas tests: gas does not apply, so these run the measured calls and expect the
// oracle's results for those very inputs, which the oracle adds to the tick and sqrt_price
// groups.

const V3_TICKS: [i32; 14] = [
    50, 100, 250, 500, 1_000, 2_500, 3_000, 4_000, 5_000, 50_000, 150_000, 250_000, 500_000,
    738_203,
];

/// The oracle's first result for each input of a one-input group, by the input's text.
fn first_results(name: &str) -> HashMap<String, String> {
    let group: Group = read_json(&fixtures_dir().join(format!("{name}.json")));
    group
        .rows
        .iter()
        .map(|row| {
            let (input, outputs) = row.split_once('|').expect("a row is inputs|outputs");
            let first = outputs.split(' ').next().expect("a result");
            (input.to_string(), first.to_string())
        })
        .collect()
}

/// Each tick's price succeeds and equals the oracle's.
fn check_prices_at_ticks(ticks: impl IntoIterator<Item = i32>) {
    let oracle = first_results("tick");
    for tick in ticks {
        let ours = tick_math::get_sqrt_price_at_tick(tick).expect("a tick in range");
        assert_eq!(
            Some(&hex(ours)),
            oracle.get(&signed(tick.into())),
            "tick {tick}"
        );
    }
}

/// Each price's tick succeeds and equals the oracle's.
fn check_ticks_at_prices(prices: impl IntoIterator<Item = U160>) {
    let oracle = first_results("sqrt_price");
    for price in prices {
        let ours = tick_math::get_tick_at_sqrt_price(price).expect("a price in range");
        assert_eq!(
            Some(&signed(ours.into())),
            oracle.get(&hex(price)),
            "price {price}"
        );
    }
}

/// v4 `test_getSqrtPriceAtTick_gasCost`: ticks -50 to 49.
#[test]
fn test_get_sqrt_price_at_tick_gas_cost() {
    check_prices_at_ticks(-50..50);
}

/// v4 `test_getTickAtSqrtPrice_gasCost`: the prices 2^33 to 2^132.
#[test]
fn test_get_tick_at_sqrt_price_gas_cost() {
    check_ticks_at_prices((33..133usize).map(|bits| U160::ONE << bits));
}

/// v3 "tick ${tick}" "gas" with its 28 snapshot entries: each tick of v3's list, both signs.
#[test]
fn v3_get_sqrt_ratio_at_tick_gas() {
    check_prices_at_ticks(V3_TICKS.iter().flat_map(|&tick| [-tick, tick]));
}

/// v3 "ratio ${ratio}" "gas" with its 13 snapshot entries, which name these ratios.
#[test]
fn v3_get_tick_at_sqrt_ratio_gas() {
    let ratios = [
        "4295128739",
        "79228162514264337593543",
        "79228162514264337593543950",
        "9903520314283042199192993792",
        "28011385487393069959365969113",
        "56022770974786139918731938227",
        "79228162514264337593543950336",
        "112045541949572279837463876454",
        "224091083899144559674927752909",
        "633825300114114700748351602688",
        "79228162514264337593543950336000",
        "79228162514264337593543950336000000",
        "1461446703485210103287273052203988822378723970341",
    ];
    check_ticks_at_prices(ratios.map(|ratio| ratio.parse().expect("a decimal ratio")));
}

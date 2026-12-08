//! The number formats of Uniswap's v3 tests: decimal.js `toPrecision(5)` of prices, token
//! amounts and execution prices, so ported snapshot strings compare as they are.

use alloy_primitives::{I256, U256, U512};

/// decimal.js `toPrecision(5)` of `num / den`, rounding half up, with a minus sign when
/// `negative`. Large values use the exponent form ("1.7014e+38"); zero is "0.0000".
pub fn to_precision5(num: U512, den: U512, negative: bool) -> String {
    if num.is_zero() {
        return "0.0000".to_owned();
    }
    let mut exponent = decimal_digits(num) - decimal_digits(den);
    while !at_least_power(num, den, exponent) {
        exponent -= 1;
    }
    while at_least_power(num, den, exponent + 1) {
        exponent += 1;
    }
    let (n, d) = scaled(num, den, 4 - exponent);
    let mut digits = (n * U512::from(2) + d) / (d * U512::from(2));
    if digits == U512::from(100_000) {
        digits = U512::from(10_000);
        exponent += 1;
    }
    let digits = digits.to_string();
    let body = if exponent >= 5 {
        format!("{}.{}e+{}", &digits[..1], &digits[1..], exponent)
    } else if exponent >= 0 {
        let point = usize::try_from(exponent + 1).unwrap();
        if point >= digits.len() {
            digits
        } else {
            format!("{}.{}", &digits[..point], &digits[point..])
        }
    } else {
        let zeros = usize::try_from(-exponent - 1).unwrap();
        format!("0.{}{}", "0".repeat(zeros), digits)
    };
    if negative {
        format!("-{body}")
    } else {
        body
    }
}

fn decimal_digits(value: U512) -> i32 {
    i32::try_from(value.to_string().len()).unwrap()
}

fn pow10(exponent: i32) -> U512 {
    U512::from(10).pow(U512::from(exponent.unsigned_abs()))
}

/// `num / den >= 10^exponent`.
fn at_least_power(num: U512, den: U512, exponent: i32) -> bool {
    if exponent >= 0 {
        num >= den * pow10(exponent)
    } else {
        num * pow10(exponent) >= den
    }
}

/// `num / den` times `10^exponent`, as a new fraction.
fn scaled(num: U512, den: U512, exponent: i32) -> (U512, U512) {
    if exponent >= 0 {
        (num * pow10(exponent), den)
    } else {
        (num, den * pow10(exponent))
    }
}

/// v3's `formatPrice`: `(sqrtPriceX96 / 2^96)^2`.
pub fn format_price(sqrt_price_x96: U256) -> String {
    let price = U512::from(sqrt_price_x96);
    to_precision5(price * price, U512::ONE << 192, false)
}

/// v3's `formatTokenAmount`: the amount in units of 1e18.
pub fn format_token_amount(amount: I256) -> String {
    let magnitude = U512::from(amount.unsigned_abs());
    to_precision5(
        magnitude,
        U512::from(10).pow(U512::from(18)),
        amount.is_negative(),
    )
}

/// The swaps snapshot's execution price: `-(amount1Delta / amount0Delta)`.
pub fn execution_price(amount0_delta: I256, amount1_delta: I256) -> String {
    if amount0_delta.is_zero() {
        return match amount1_delta.sign() {
            alloy_primitives::Sign::Positive if amount1_delta.is_zero() => "NaN".to_owned(),
            alloy_primitives::Sign::Positive => "-Infinity".to_owned(),
            alloy_primitives::Sign::Negative => "Infinity".to_owned(),
        };
    }
    let num = U512::from(amount1_delta.unsigned_abs());
    let den = U512::from(amount0_delta.unsigned_abs());
    let negative = amount0_delta.is_negative() == amount1_delta.is_negative();
    to_precision5(num, den, negative && !num.is_zero())
}

/// Checks the formats against strings decimal.js printed; a test of each binary calls it.
pub fn check_formats() {
    let one = U256::ONE << 96;
    assert_eq!(format_price(one), "1.0000");
    assert_eq!(format_price(U256::ZERO), "0.0000");
    assert_eq!(
        to_precision5(U512::from(170_141_183u64) * pow10(30), U512::ONE, false),
        "1.7014e+38"
    );
    assert_eq!(
        to_precision5(U512::from(98), U512::from(1000), false),
        "0.098000"
    );
    assert_eq!(
        to_precision5(U512::from(123_456), U512::from(10), false),
        "12346"
    );
    assert_eq!(
        to_precision5(U512::from(999_995), U512::from(10), false),
        "1.0000e+5"
    );
    assert_eq!(
        to_precision5(U512::from(27_180), pow10(39), false),
        "0.000000000000000000000000000000000027180"
    );
    assert_eq!(
        format_token_amount(I256::try_from(-1_000_000_000_000_000i128).unwrap()),
        "-0.0010000"
    );
    let delta = |value: i128| I256::try_from(value).unwrap();
    assert_eq!(execution_price(delta(0), delta(5)), "-Infinity");
    assert_eq!(execution_price(delta(0), delta(0)), "NaN");
    assert_eq!(execution_price(delta(1000), delta(-997)), "0.99700");
    assert_eq!(execution_price(delta(1000), delta(0)), "0.0000");
}

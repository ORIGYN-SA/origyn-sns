use alloy_primitives::U256;
use swapic_dex_core::math::tick_math::{MAX_SQRT_PRICE, MIN_SQRT_PRICE};

use super::*;

const NANOS: u64 = 1_000_000_000;

#[test]
fn hardening_56_amounts_are_exact_decimals_in_the_token_units_with_the_symbol() {
    assert_eq!(amount(1_250_000_000, 8, "ICP"), "12.5 ICP");
    assert_eq!(amount(100_000_000, 8, "ICP"), "1 ICP");
    assert_eq!(amount(1, 8, "ICP"), "0.00000001 ICP");
    assert_eq!(amount(0, 8, "ICP"), "0 ICP");
    assert_eq!(amount(10_000, 6, "ckUSDC"), "0.01 ckUSDC");
    assert_eq!(amount(100, 0, "TKN"), "100 TKN");
    assert_eq!(amount(0, 0, "TKN"), "0 TKN");
    assert_eq!(amount(1_000_000_000_000_000_000, 18, "ckETH"), "1 ckETH");
    assert_eq!(
        amount(u128::MAX, 18, "ckETH"),
        "340282366920938463463.374607431768211455 ckETH"
    );
    assert_eq!(
        amount(u128::MAX, 0, "TKN"),
        "340282366920938463463374607431768211455 TKN"
    );
}

#[test]
fn an_amount_with_more_decimals_than_digits_starts_with_zero() {
    let text = amount(5, u8::MAX, "TKN");
    let expected = format!("0.{}5 TKN", "0".repeat(254));
    assert_eq!(text, expected);
}

#[test]
fn fees_in_pips_read_as_percent() {
    assert_eq!(percent(3_000), "0.3%");
    assert_eq!(percent(500), "0.05%");
    assert_eq!(percent(100), "0.01%");
    assert_eq!(percent(10_000), "1%");
    assert_eq!(percent(1), "0.0001%");
    assert_eq!(percent(12_345), "1.2345%");
    assert_eq!(percent(100_000), "10%");
    assert_eq!(percent(0), "0%");
    assert_eq!(percent(u32::MAX), "429496.7295%");
}

#[test]
fn bytes_read_as_lowercase_hex() {
    assert_eq!(hex(&[0x01, 0xab, 0xff, 0x00]), "01abff00");
    assert_eq!(hex(&[]), "");
}

#[test]
fn times_read_as_utc_dates() {
    assert_eq!(utc(0), "1970-01-01 00:00:00 UTC");
    assert_eq!(utc(1_700_000_000 * NANOS), "2023-11-14 22:13:20 UTC");
    assert_eq!(utc(1_796_724_000 * NANOS), "2026-12-08 10:00:00 UTC");
    assert_eq!(utc(1_709_164_800 * NANOS), "2024-02-29 00:00:00 UTC");
    assert_eq!(utc(1_709_164_799 * NANOS), "2024-02-28 23:59:59 UTC");
    assert_eq!(utc(951_782_400 * NANOS), "2000-02-29 00:00:00 UTC");
    assert_eq!(utc(4_107_542_400 * NANOS), "2100-03-01 00:00:00 UTC");
}

#[test]
fn a_time_shows_its_fraction_of_a_second() {
    assert_eq!(utc(1_500_000_000), "1970-01-01 00:00:01.5 UTC");
    assert_eq!(utc(1), "1970-01-01 00:00:00.000000001 UTC");
    assert_eq!(utc(u64::MAX), "2554-07-21 23:34:33.709551615 UTC");
}

#[test]
fn prices_have_six_significant_digits() {
    let one = U256::from(1u128 << 96);
    assert_eq!(price(one, 8, 8), "1");
    assert_eq!(price(one, 8, 6), "100");
    assert_eq!(price(one, 6, 18), "1e-12");
    let about_7_12 = U256::from(211_407_105_736_664_317_634_538_592_771u128);
    assert_eq!(price(about_7_12, 8, 8), "7.11999");
    assert_eq!(price(U256::from(MIN_SQRT_PRICE), 0, 0), "2.93895e-39");
    assert_eq!(price(U256::from(MAX_SQRT_PRICE), 0, 0), "3.40256e38");
    assert_eq!(price(U256::ZERO, 8, 8), "0");
}

#[test]
fn prices_between_a_millionth_and_a_hundred_trillion_are_plain() {
    let one = U256::from(1u128 << 96);
    // 10^-6 and 10^14: the plain edges.
    assert_eq!(price(one, 0, 6), "0.000001");
    assert_eq!(price(one, 14, 0), "100000000000000");
    assert_eq!(price(one, 0, 7), "1e-7");
    assert_eq!(price(one, 15, 0), "1e15");
}

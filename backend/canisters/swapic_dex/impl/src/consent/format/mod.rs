//! How approval texts write values: amounts, fees, times, prices and bytes. Every function
//! here is exact except `price`, which is for display only and says "about".

use alloy_primitives::U256;
use candid::Nat;

use crate::wire::nat_from_u256;

/// Pips in one percent.
const PIPS_PER_PERCENT: u32 = 10_000;

/// Nanoseconds in one second.
const NANOS_PER_SECOND: u64 = 1_000_000_000;

/// Seconds in one day.
const SECONDS_PER_DAY: u64 = 86_400;

/// The significant digits of a price.
const PRICE_DIGITS: usize = 6;

/// The one place an amount gets its text: exact, in the token's units, with its symbol. 1250000000
/// smallest units of a token with 8 decimals is "12.5 ICP".
pub fn amount(raw: u128, decimals: u8, symbol: &str) -> String {
    format!(
        "{} {symbol}",
        decimal(&raw.to_string(), usize::from(decimals))
    )
}

/// The digits of a whole number with `decimals` of them after the point, exactly: no
/// trailing zero after the point, and no point for a whole number. "1250000000" with 8 is
/// "12.5".
fn decimal(digits: &str, decimals: usize) -> String {
    let padded = format!("{digits:0>width$}", width = decimals.saturating_add(1));
    let split = padded.len().saturating_sub(decimals);
    let (whole, fraction) = padded.split_at_checked(split).unwrap_or((&padded, ""));
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        whole.to_string()
    } else {
        format!("{whole}.{fraction}")
    }
}

/// A fee in pips as percent: 3000 pips is "0.3%", 100 pips "0.01%".
pub fn percent(pips: u32) -> String {
    let fraction = format!("{:04}", pips % PIPS_PER_PERCENT);
    let fraction = fraction.trim_end_matches('0');
    let whole = pips / PIPS_PER_PERCENT;
    if fraction.is_empty() {
        format!("{whole}%")
    } else {
        format!("{whole}.{fraction}%")
    }
}

/// Bytes as lowercase hex.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A time in nanoseconds since the Unix epoch as a UTC date and time: "2023-11-14 22:13:20
/// UTC", with the fraction of the second when there is one.
pub fn utc(nanos: u64) -> String {
    let seconds = nanos / NANOS_PER_SECOND;
    let fraction = nanos % NANOS_PER_SECOND;
    let (year, month, day) = civil_date(seconds / SECONDS_PER_DAY);
    let time = seconds % SECONDS_PER_DAY;
    let fraction = if fraction == 0 {
        String::new()
    } else {
        format!(".{}", format!("{fraction:09}").trim_end_matches('0'))
    };
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}{fraction} UTC",
        time / 3_600,
        time % 3_600 / 60,
        time % 60
    )
}

/// The date `days` days after 1970-01-01, in the Gregorian calendar (Howard Hinnant's
/// `civil_from_days`). Any `u64` time in nanoseconds is a few hundred thousand days, so
/// nothing here comes near overflow.
fn civil_date(days: u64) -> (u64, u64, u64) {
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let day_of_era = shifted % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

/// About how many whole token1 one whole token0 is worth at `sqrt_price_x96`, the Q64.96
/// square root of the price in smallest units, to six significant digits, rounded down.
/// Very large and very small prices use an exponent: "3.40282e38".
pub fn price(sqrt_price_x96: U256, decimals0: u8, decimals1: u8) -> String {
    let sqrt = nat_from_u256(sqrt_price_x96);
    let q96 = Nat::from(1u128 << 96);
    let numerator = sqrt.clone() * sqrt * power_of_ten(decimals0);
    let denominator = q96.clone() * q96 * power_of_ten(decimals1);
    significant(numerator, denominator)
}

fn power_of_ten(exponent: u8) -> Nat {
    (0..exponent).fold(Nat::from(1u8), |power, _| power * 10u8)
}

/// `numerator / denominator` to six significant digits rounded down; the denominator is
/// positive.
fn significant(mut numerator: Nat, mut denominator: Nat) -> String {
    if numerator == Nat::from(0u8) {
        return "0".to_string();
    }
    let low = Nat::from(100_000u32);
    let high = Nat::from(1_000_000u32);
    // The digits are the quotient times 10 to the `shift`.
    let mut shift: i64 = 0;
    let digits = loop {
        let digits = numerator.clone() / denominator.clone();
        if digits < low {
            numerator *= 10u8;
            shift += 1;
        } else if digits >= high {
            denominator *= 10u8;
            shift -= 1;
        } else {
            // A nat writes "100_000"; its number writes "100000".
            break digits.0.to_string();
        }
    };
    // The leading digit stands for 10 to the `exponent`.
    let exponent = 5 - shift;
    if (-6..15).contains(&exponent) {
        plain(&digits, shift)
    } else {
        let mantissa = decimal(&digits, PRICE_DIGITS - 1);
        format!("{mantissa}e{exponent}")
    }
}

/// Six digits times 10 to the minus `shift`, as a plain decimal.
fn plain(digits: &str, shift: i64) -> String {
    match usize::try_from(shift) {
        Ok(decimals) => decimal(digits, decimals),
        Err(_) => {
            let zeros = usize::try_from(shift.unsigned_abs()).unwrap_or_default();
            format!("{digits}{}", "0".repeat(zeros))
        }
    }
}

#[cfg(test)]
mod tests;

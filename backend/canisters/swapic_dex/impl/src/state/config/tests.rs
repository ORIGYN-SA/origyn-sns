use candid::Principal;
use swapic_dex_core::types::{Fee, FeeTier, Limits, TickSpacing};

use super::*;
use crate::testing::user;

fn tier(pips: u32, spacing: i32) -> FeeTier {
    FeeTier {
        fee: Fee::new(pips).unwrap(),
        tick_spacing: TickSpacing::new(spacing).unwrap(),
    }
}

/// The default limits with the limit at `index` of `limit_ranges` set to `value`.
fn with_limit(index: usize, value: u32) -> Limits {
    let mut limits = default_limits();
    let field = [
        &mut limits.max_swap_steps,
        &mut limits.max_quote_routes,
        &mut limits.max_quote_steps,
        &mut limits.max_page_size,
        &mut limits.max_events_per_page,
        &mut limits.max_in_flight_per_caller,
        &mut limits.max_in_flight_total,
        &mut limits.max_open_transfers_per_token,
        &mut limits.ledger_call_timeout_seconds,
        &mut limits.settle_interval_seconds,
        &mut limits.settle_batch,
    ]
    .into_iter()
    .nth(index)
    .unwrap();
    *field = value;
    limits
}

#[test]
fn the_ranges_name_every_limit_in_field_order() {
    let names: Vec<&str> = limit_ranges(&default_limits())
        .iter()
        .map(|(range, _)| range.name)
        .collect();
    assert_eq!(
        names,
        [
            "max_swap_steps",
            "max_quote_routes",
            "max_quote_steps",
            "max_page_size",
            "max_events_per_page",
            "max_in_flight_per_caller",
            "max_in_flight_total",
            "max_open_transfers_per_token",
            "ledger_call_timeout_seconds",
            "settle_interval_seconds",
            "settle_batch",
        ]
    );
}

#[test]
fn each_range_reads_its_own_limit() {
    for index in 0..11 {
        let ranges = limit_ranges(&with_limit(index, 7));
        for (other, (_, value)) in ranges.iter().enumerate() {
            let default = limit_ranges(&default_limits())[other].1;
            let expected = if other == index { 7 } else { default };
            assert_eq!(*value, expected, "limit {other} after setting {index}");
        }
    }
}

#[test]
fn the_default_limits_are_inside_their_ranges() {
    assert_eq!(check_limits(&default_limits()), Ok(()));
}

#[test]
fn every_limit_takes_both_ends_of_its_range() {
    for (index, (range, _)) in limit_ranges(&default_limits()).into_iter().enumerate() {
        for value in [range.min, range.min + 1, range.max - 1, range.max] {
            assert_eq!(
                check_limits(&with_limit(index, value)),
                Ok(()),
                "{} = {value}",
                range.name
            );
        }
    }
}

#[test]
fn a_limit_outside_its_range_is_refused_with_its_range() {
    for (index, (range, _)) in limit_ranges(&default_limits()).into_iter().enumerate() {
        for value in [0, range.min - 1, range.max + 1, u32::MAX] {
            assert_eq!(
                check_limits(&with_limit(index, value)),
                Err(LimitError { range, value }),
                "{} = {value}",
                range.name
            );
        }
    }
}

#[test]
fn the_first_limit_out_of_range_is_the_one_reported() {
    let mut limits = with_limit(3, 0);
    limits.settle_batch = 0;
    let error = check_limits(&limits).unwrap_err();
    assert_eq!(error.range.name, "max_page_size");
}

#[test]
fn fee_tiers_need_at_least_one_tier() {
    assert_eq!(check_fee_tiers(&[]), Err(FeeTierListError::Empty));
}

#[test]
fn fee_tiers_with_distinct_fees_pass() {
    assert_eq!(check_fee_tiers(&[tier(3_000, 60)]), Ok(()));
    assert_eq!(
        check_fee_tiers(&[tier(500, 10), tier(3_000, 60), tier(10_000, 200)]),
        Ok(())
    );
}

#[test]
fn a_fee_given_twice_is_refused_even_with_another_spacing() {
    assert_eq!(
        check_fee_tiers(&[tier(500, 10), tier(3_000, 60), tier(500, 1)]),
        Err(FeeTierListError::RepeatedFee { pips: 500 })
    );
}

#[test]
fn up_to_three_distinct_guardians_pass() {
    let keys = [user(1), user(2), user(3)];
    for count in 0..=3 {
        assert_eq!(check_guardians(&keys[..count]), Ok(()), "{count} guardians");
    }
}

#[test]
fn a_fourth_guardian_is_refused() {
    let keys = [user(1), user(2), user(3), user(4)];
    assert_eq!(
        check_guardians(&keys),
        Err(GuardianListError::TooMany { count: 4 })
    );
}

#[test]
fn the_anonymous_principal_cannot_be_a_guardian() {
    assert_eq!(
        check_guardians(&[user(1), Principal::anonymous()]),
        Err(GuardianListError::Anonymous)
    );
}

#[test]
fn a_guardian_given_twice_is_refused() {
    assert_eq!(
        check_guardians(&[user(1), user(2), user(1)]),
        Err(GuardianListError::Repeated(user(1)))
    );
}

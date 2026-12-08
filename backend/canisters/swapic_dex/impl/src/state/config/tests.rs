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

/// `count` tiers with distinct fees: 1, 2, 3, ... pips, each with spacing 1.
fn tiers(count: u32) -> Vec<FeeTier> {
    (1..=count).map(|pips| tier(pips, 1)).collect()
}

#[test]
fn up_to_sixteen_fee_tiers_pass_and_a_seventeenth_is_refused() {
    assert_eq!(MAX_FEE_TIERS, 16);
    assert_eq!(check_fee_tiers(&tiers(16)), Ok(()));
    assert_eq!(
        check_fee_tiers(&tiers(17)),
        Err(FeeTierListError::TooMany { count: 17 })
    );
    assert_eq!(
        check_fee_tiers(&tiers(1_000)),
        Err(FeeTierListError::TooMany { count: 1_000 })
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

#[test]
fn a_commit_hash_of_up_to_64_bytes_passes() {
    assert_eq!(MAX_COMMIT_HASH_BYTES, 64);
    for hash in [String::new(), "a".repeat(40), "f".repeat(64)] {
        assert_eq!(check_commit_hash(&hash), Ok(()), "{} bytes", hash.len());
    }
}

#[test]
fn a_commit_hash_over_64_bytes_is_refused_with_its_length() {
    assert_eq!(
        check_commit_hash(&"f".repeat(65)),
        Err(CommitHashTooLong { bytes: 65 })
    );
    // The cap counts bytes, not characters: 33 two-byte characters are 66 bytes.
    assert_eq!(
        check_commit_hash(&"\u{e9}".repeat(33)),
        Err(CommitHashTooLong { bytes: 66 })
    );
    assert_eq!(
        check_commit_hash(&"x".repeat(400_000)),
        Err(CommitHashTooLong { bytes: 400_000 })
    );
}

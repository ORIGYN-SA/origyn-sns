use candid::{Nat, Principal};
use icrc_ledger_types::icrc1::transfer::TransferError;
use icrc_ledger_types::icrc2::allowance::Allowance;
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
use swapic_dex_api_canister::swap::SwapError;
use swapic_dex_core::types::{Fee, FeeTier, Limits, TickSpacing};

use super::*;
use crate::flows::swap;
use crate::flows::testkit::{
    exact_input, executed_at, market, refusal, run, to_wallet, wallet, DEPTH,
};
use crate::ledger::LedgerOutcome;
use crate::testing::{user, LedgerCall};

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

/// One `quote_many` call shares as many steps as one swap may take, so its worst case costs
/// what the worst quote of one route costs. A swap's limit never goes above the shared
/// steps: each route of `quote_many` gets at most a swap's steps.
#[test]
fn eff_quote_many_default_budget_equals_swap_steps() {
    let limits = default_limits();
    assert_eq!(limits.max_quote_steps, 5_000);
    assert_eq!(limits.max_quote_steps, limits.max_swap_steps);
    assert!(limits.max_quote_steps >= limits.max_swap_steps);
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

/// The range of `ledger_call_timeout_seconds`.
fn timeout_range() -> LimitRange {
    let (range, _) = limit_ranges(&default_limits())[8];
    assert_eq!(range.name, "ledger_call_timeout_seconds");
    range
}

#[test]
fn fix_ledger_call_timeout_is_at_most_50_seconds() {
    let range = timeout_range();
    assert_eq!((range.min, range.max), (10, 50));
    assert_eq!(default_limits().ledger_call_timeout_seconds, 50);
    assert_eq!(check_limits(&with_limit(8, 50)), Ok(()));
    for value in [51, 120, 300] {
        assert_eq!(
            check_limits(&with_limit(8, value)),
            Err(LimitError { range, value })
        );
    }
}

/// How long SNS root waits for the DEX to stop before an upgrade, and the time the longest
/// chain of ledger calls must leave of it, in seconds.
const STOP_WINDOW_SECONDS: u32 = 300;
const STOP_MARGIN_SECONDS: u32 = 50;

/// The ledger methods of `calls`, in order.
fn methods(calls: &[LedgerCall]) -> Vec<&'static str> {
    calls
        .iter()
        .map(|call| match call {
            LedgerCall::Transfer { .. } => "icrc1_transfer",
            LedgerCall::TransferFrom { .. } => "icrc2_transfer_from",
            LedgerCall::Fee { .. } => "icrc1_fee",
            LedgerCall::Allowance { .. } => "icrc2_allowance",
            _ => "another method",
        })
        .collect()
}

/// The longest chain of ledger calls one call context awaits in a row is a wallet swap to a
/// wallet: the deposit, the same deposit again after TooOld, the withdrawal of the output,
/// the rebuilt withdrawal again after TooOld, and the fee read after BadFee. Each call waits
/// for the answer before it. A second TooOld ends each of them, so no chain is longer: 5
/// calls of at most 50 s each leave 50 s of the 300 s stop window. On a ledger of another
/// kind the allowance read comes first and takes the resend's place (see the next test).
#[test]
fn fix_longest_ledger_call_chain_fits_the_stop_window() {
    let market = market();
    let icrc = &market.icrc;
    let args = exact_input(&[1, 2], 1_000, 0, wallet(), to_wallet());
    icrc.reply_transfer_from(refusal(TransferFromError::TooOld));
    icrc.reply_transfer_from(executed_at(7));
    icrc.reply_transfer(refusal(TransferError::TooOld));
    icrc.reply_transfer(refusal(TransferError::BadFee {
        expected_fee: Nat::from(20u8),
    }));
    icrc.reply_fee(LedgerOutcome::Ok(Nat::from(20u8)));
    assert!(run(swap(&market.custody, &args)).is_ok());
    let chain = methods(&icrc.calls());
    assert_eq!(
        chain,
        [
            "icrc2_transfer_from",
            "icrc2_transfer_from",
            "icrc1_transfer",
            "icrc1_transfer",
            "icrc1_fee"
        ]
    );
    let longest = u32::try_from(chain.len()).unwrap();
    assert_eq!(longest, 5);
    assert!(longest * timeout_range().max + STOP_MARGIN_SECONDS <= STOP_WINDOW_SECONDS);
    // A second TooOld ends the deposit's resend, and the rebuilt withdrawal's.
    icrc.reply_transfer_from(refusal(TransferFromError::TooOld));
    icrc.reply_transfer_from(refusal(TransferFromError::TooOld));
    assert_eq!(
        run(swap(&market.custody, &args)),
        Err(SwapError::DepositFailed(TransferFromError::TooOld))
    );
    icrc.reply_transfer_from(executed_at(8));
    icrc.reply_transfer(refusal(TransferError::TooOld));
    icrc.reply_transfer(refusal(TransferError::TooOld));
    assert!(run(swap(&market.custody, &args)).is_ok());
    let calls = icrc.calls();
    assert_eq!(
        methods(&calls[5..]),
        [
            "icrc2_transfer_from",
            "icrc2_transfer_from",
            "icrc2_transfer_from",
            "icrc1_transfer",
            "icrc1_transfer"
        ]
    );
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

/// On a ledger of another kind the deposit reads the payer's allowance first, and a refused
/// time refuses the deposit instead of sending it again: the read takes the resend's place.
/// The longest chain stays 5 calls: the allowance read, the deposit, the withdrawal of the
/// output, the rebuilt withdrawal after TooOld, and the fee read after BadFee.
#[test]
fn fix_longest_ledger_call_chain_fits_the_stop_window_on_other_ledgers() {
    let market = market();
    let icrc = &market.icrc;
    let info = swapic_dex_core::types::TokenInfo {
        ledger_kind: swapic_dex_core::types::LedgerKind::Other,
        ..crate::testing::token_info(crate::testing::ledger(6))
    };
    crate::flows::testkit::approve_info(&market.env, info);
    crate::flows::testkit::create_pool(&market.custody, 2, 6);
    crate::flows::testkit::provide(&market.custody, &market.env, (2, 6), DEPTH);
    let args = exact_input(&[6, 2], 1_000, 0, wallet(), to_wallet());
    let enough = || {
        LedgerOutcome::Ok(Allowance {
            allowance: Nat::from(1_010u16),
            expires_at: None,
        })
    };
    icrc.reply_allowance(enough());
    icrc.reply_transfer_from(executed_at(7));
    icrc.reply_transfer(refusal(TransferError::TooOld));
    icrc.reply_transfer(refusal(TransferError::BadFee {
        expected_fee: Nat::from(20u8),
    }));
    icrc.reply_fee(LedgerOutcome::Ok(Nat::from(20u8)));
    assert!(run(swap(&market.custody, &args)).is_ok());
    let chain = methods(&icrc.calls());
    assert_eq!(
        chain,
        [
            "icrc2_allowance",
            "icrc2_transfer_from",
            "icrc1_transfer",
            "icrc1_transfer",
            "icrc1_fee"
        ]
    );
    let longest = u32::try_from(chain.len()).unwrap();
    assert_eq!(longest, 5);
    assert!(longest * timeout_range().max + STOP_MARGIN_SECONDS <= STOP_WINDOW_SECONDS);
    // A refused time ends the deposit after the read, with the ledger's own error.
    icrc.reply_allowance(enough());
    icrc.reply_transfer_from(refusal(TransferFromError::TooOld));
    assert_eq!(
        run(swap(&market.custody, &args)),
        Err(SwapError::DepositFailed(TransferFromError::TooOld))
    );
    icrc.reply_allowance(enough());
    icrc.reply_transfer_from(refusal(TransferFromError::CreatedInFuture {
        ledger_time: 1,
    }));
    assert_eq!(
        run(swap(&market.custody, &args)),
        Err(SwapError::DepositFailed(
            TransferFromError::CreatedInFuture { ledger_time: 1 }
        ))
    );
    assert_eq!(
        methods(&icrc.calls()[5..]),
        [
            "icrc2_allowance",
            "icrc2_transfer_from",
            "icrc2_allowance",
            "icrc2_transfer_from"
        ]
    );
}

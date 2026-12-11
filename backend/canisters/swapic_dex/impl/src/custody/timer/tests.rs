use std::num::NonZeroU128;
use std::time::Duration;

use candid::Nat;
use icrc_ledger_types::icrc1::transfer::TransferError;
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
use swapic_dex_api_canister::WithdrawalStatus;
use swapic_dex_core::events::{Delivery, EventKind, RefundReason};
use swapic_dex_core::journal::{Purpose, TransferState};
use swapic_dex_core::types::{LedgerKind, PauseState, TokenId};

use super::*;
use crate::custody::testkit::*;
use crate::custody::{DepositOutcome, DepositRequest};
use crate::http::Runtime;
use crate::testing::{ledger, LedgerCall, TestEnv, TestLedger, START};

const MINUTE: Duration = Duration::from_secs(60);

fn on_ledger(kind: LedgerKind) -> (TestCustody, TestEnv, TestLedger, TokenId) {
    let (custody, env, icrc) = setup();
    let token = approve_kind(&env, 1, kind);
    fund(&env, alice(), token, 10_000);
    (custody, env, icrc, token)
}

/// Alice's withdrawal of `amount` whose first answer was lost.
fn lost_withdrawal(custody: &TestCustody, icrc: &TestLedger, amount: u128) {
    icrc.reply_transfer(lost());
    let reply = run(custody.withdraw(withdraw_args(ledger(1), amount))).unwrap();
    assert_eq!(reply.withdrawal.status, WithdrawalStatus::Pending);
}

/// Starts alice's withdrawal of `amount` on a held reply, then drops it as a trap would.
fn trapped_withdrawal(custody: &TestCustody, icrc: &TestLedger, amount: u128) {
    let release = icrc.hold_transfer();
    let custody = custody.clone();
    let call = start(async move { custody.withdraw(withdraw_args(ledger(1), amount)).await });
    drop(call);
    drop(release);
}

/// Starts alice's deposit of `amount` on a held reply, then drops it as a trap would.
fn trapped_deposit(custody: &TestCustody, icrc: &TestLedger, amount: u128) {
    let release = icrc.hold_transfer_from();
    let custody = custody.clone();
    let call = start(async move { custody.deposit(deposit_args(ledger(1), amount)).await });
    drop(call);
    drop(release);
}

fn transfer_calls(icrc: &TestLedger) -> Vec<LedgerCall> {
    icrc.calls()
        .into_iter()
        .filter(|call| {
            matches!(
                call,
                LedgerCall::Transfer { .. } | LedgerCall::TransferFrom { .. }
            )
        })
        .collect()
}

/// Moves the clock on by `by` and runs every timer then due.
fn after(env: &TestEnv, by: Duration) -> usize {
    env.advance(by);
    env.run_due_timers()
}

#[test]
fn hardening_44_no_timer_runs_while_nothing_is_open() {
    let (custody, env, icrc, _) = on_ledger(LedgerKind::Dfinity);
    assert!(env.timer_times().is_empty());
    icrc.reply_transfer(executed_at(1));
    assert!(run(custody.withdraw(withdraw_args(ledger(1), 100))).is_ok());
    // The commit that wrote the record scheduled one run; it finds nothing open and stops.
    assert_eq!(env.timer_times(), vec![START + 60_000_000_000]);
    assert_eq!(after(&env, MINUTE), 1);
    assert!(env.timer_times().is_empty());
    assert_eq!((heap::timer_at(), heap::cursor()), (None, None));
    assert_eq!(after(&env, MINUTE * 10), 0);
    // A Stuck record waits for an SNS upgrade: alone, it keeps no run going.
    fresh(|| {
        let (custody, env, icrc, token) = on_ledger(LedgerKind::Other);
        trapped_withdrawal(&custody, &icrc, 100);
        after(&env, MINUTE * 4);
        assert!(matches!(only_record().state, TransferState::Stuck { .. }));
        assert_eq!(after(&env, MINUTE), 1);
        assert!(env.timer_times().is_empty());
        assert_eq!(after(&env, MINUTE * 10), 0);
        assert_eq!(
            heap::open_count(token),
            1,
            "the Stuck record still counts as open"
        );
        // A new transfer starts the timer again.
        lost_withdrawal(&custody, &icrc, 100);
        assert_eq!(env.timer_times().len(), 1);
    });
}

#[test]
fn damaged_waiting_entries_stay_count_nowhere_and_keep_no_run_going() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    // Two calls counted as open whose entries no longer decode. Either may be a deposit the
    // ledger executed, so nothing deletes them: an upgrade with code that reads them can
    // still settle them.
    with_waiting(|waiting| {
        waiting.put_damaged(7);
        waiting.put_damaged(8);
    });
    heap::opened(token);
    heap::opened(token);
    lost_withdrawal(&custody, &icrc, 100);
    assert_eq!(heap::open_count(token), 3);
    let damaged_stay = || with_waiting(|waiting| waiting.contains(7) && waiting.contains(8));
    // Runs go on for the withdrawal. Each leaves the damaged entries in place and counts
    // the open transfers without them.
    for _ in 0..3 {
        icrc.reply_transfer(lost());
        assert_eq!(after(&env, MINUTE), 1);
        assert!(damaged_stay());
        assert_eq!(heap::open_count(token), 1, "only the withdrawal counts");
    }
    icrc.reply_transfer(executed_at(1));
    assert_eq!(after(&env, MINUTE), 1);
    assert!(records().is_empty());
    // With only damaged entries left, the next run stops the timer.
    assert_eq!(after(&env, MINUTE), 1);
    assert!(env.timer_times().is_empty());
    assert_eq!(after(&env, MINUTE * 10), 0);
    assert!(damaged_stay());
    assert!(heap::open_counts().is_empty());
    // They keep no token busy: with one open transfer allowed per token, a withdrawal starts.
    set_limits(&env, |limits| limits.max_open_transfers_per_token = 1);
    icrc.reply_transfer(executed_at(2));
    assert!(run(custody.withdraw(withdraw_args(ledger(1), 100))).is_ok());
    // After an upgrade they are counted nowhere either, and start no run.
    heap::reset();
    let upgraded_env = TestEnv::new();
    let upgraded = TestCustody::new(upgraded_env.clone(), icrc.clone());
    upgraded.restore(Vec::new());
    assert!(heap::open_counts().is_empty());
    assert!(upgraded_env.timer_times().is_empty());
    assert!(damaged_stay());
    // The metrics show how many there are.
    let metrics = read_state(|state| crate::http::metrics(state, &Runtime::default()));
    assert_eq!(metrics.damaged_waiting_deposits, 2);
}

#[test]
fn one_chain_of_runs_goes_on_while_a_transfer_is_open() {
    let (custody, env, icrc, _) = on_ledger(LedgerKind::Dfinity);
    lost_withdrawal(&custody, &icrc, 100);
    lost_withdrawal(&custody, &icrc, 100);
    custody.ensure_timer();
    assert_eq!(
        env.timer_times().len(),
        1,
        "one run is scheduled for any number of records"
    );
    icrc.reply_transfer(lost());
    icrc.reply_transfer(lost());
    assert_eq!(after(&env, MINUTE), 1);
    assert_eq!(env.timer_times(), vec![START + 120_000_000_000]);
    // A run whose time is no longer the scheduled one does nothing.
    let calls = icrc.calls().len();
    run(custody.clone().settle_run(START));
    assert_eq!(icrc.calls().len(), calls);
    assert_eq!(heap::timer_at(), Some(START + 120_000_000_000));
}

#[test]
fn a_schedule_that_never_ran_is_replaced() {
    let (custody, env, _, _) = on_ledger(LedgerKind::Dfinity);
    heap::set_timer_at(Some(START));
    custody.ensure_timer();
    assert!(env.timer_times().is_empty(), "a recent schedule stands");
    env.advance(Duration::from_secs(181));
    custody.ensure_timer();
    let at = START + 241_000_000_000;
    assert_eq!(env.timer_times(), vec![at]);
    assert_eq!(heap::timer_at(), Some(at));
}

#[test]
fn hardening_36_a_lost_withdrawal_is_resent_identically_until_it_settles() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    lost_withdrawal(&custody, &icrc, 100);
    icrc.reply_transfer(lost());
    after(&env, MINUTE);
    let record = only_record();
    assert_eq!(record.state, TransferState::Unknown { since: START });
    assert_eq!(record.attempts, 2);
    icrc.reply_transfer(refusal(TransferError::Duplicate {
        duplicate_of: Nat::from(9u8),
    }));
    let start = log_len();
    after(&env, MINUTE);
    assert!(records().is_empty());
    let settled = EventKind::TransferSettled {
        transfer: record.id,
        block_index: 9,
        duplicate: true,
    };
    assert_eq!(events_since(start), vec![settled]);
    let calls = transfer_calls(&icrc);
    assert_eq!(calls.len(), 3);
    assert!(
        calls.iter().all(|call| *call == calls[0]),
        "every resend is identical"
    );
    assert_eq!(balance(alice(), token), 10_000 - 110);
    after(&env, MINUTE);
    assert!(env.timer_times().is_empty());
}

#[test]
fn a_resent_withdrawal_refused_for_its_time_is_stuck_and_waits() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    lost_withdrawal(&custody, &icrc, 100);
    icrc.reply_transfer(refusal(TransferError::TooOld));
    after(&env, MINUTE);
    assert!(matches!(only_record().state, TransferState::Stuck { .. }));
    // A Stuck record waits for an upgrade: no more calls.
    after(&env, MINUTE * 5);
    assert_eq!(transfer_calls(&icrc).len(), 2);
    assert_eq!(balance(alice(), token), 10_000 - 110);
}

#[test]
fn a_dfinity_record_whose_answers_stay_lost_for_a_day_is_stuck() {
    let (custody, env, icrc, _) = on_ledger(LedgerKind::Dfinity);
    lost_withdrawal(&custody, &icrc, 100);
    env.advance(Duration::from_nanos(DEDUP_WINDOW));
    icrc.reply_transfer(lost());
    env.run_due_timers();
    assert!(matches!(only_record().state, TransferState::Stuck { .. }));
}

const DEDUP_WINDOW: u64 = swapic_dex_core::journal::DEDUP_WINDOW_NANOS;

#[test]
fn an_answer_still_on_its_way_is_not_resent() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    set_limits(&env, |limits| limits.settle_interval_seconds = 10);
    let release = icrc.hold_transfer();
    let mut call = {
        let custody = custody.clone();
        start(async move { custody.withdraw(withdraw_args(ledger(1), 100)).await })
    };
    // A run every 10 s until the call's 50 s wait and 60 s more have passed.
    for _ in 0..11 {
        assert_eq!(after(&env, Duration::from_secs(10)), 1);
    }
    assert_eq!(transfer_calls(&icrc).len(), 1, "the call may still answer");
    release.send(executed_at(3)).unwrap();
    assert!(call.poll().unwrap().is_ok());
    assert!(records().is_empty());
    assert_eq!(balance(alice(), token), 10_000 - 110);
}

#[test]
fn a_record_whose_resend_is_still_running_is_not_sent_twice() {
    let (custody, env, icrc, _) = on_ledger(LedgerKind::Dfinity);
    lost_withdrawal(&custody, &icrc, 100);
    let release = icrc.hold_transfer();
    after(&env, MINUTE);
    assert_eq!(env.waiting_tasks(), 1);
    after(&env, MINUTE);
    assert_eq!(
        transfer_calls(&icrc).len(),
        2,
        "one original call and one resend"
    );
    release.send(executed_at(4)).unwrap();
    env.run_started();
    assert!(records().is_empty());
}

#[test]
fn finding_c3_a_late_answer_after_the_timer_settled_pays_nothing_twice() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    // The first call's answer is still on its way when the timer counts it as lost.
    let late = icrc.hold_transfer();
    let mut call = {
        let custody = custody.clone();
        start(async move { custody.withdraw(withdraw_args(ledger(1), 100)).await })
    };
    icrc.reply_transfer(refusal(TransferError::Duplicate {
        duplicate_of: Nat::from(5u8),
    }));
    after(&env, Duration::from_secs(181));
    assert!(records().is_empty());
    let start = log_len();
    late.send(executed_at(5)).unwrap();
    let reply = call.poll().unwrap().unwrap();
    assert_eq!(reply.withdrawal.status, WithdrawalStatus::Pending);
    assert_eq!(log_len(), start, "the late answer settles nothing");
    assert_eq!(balance(alice(), token), 10_000 - 110);
}

#[test]
fn other_ledgers_mark_a_record_whose_answer_was_lost_stuck_without_a_call() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Other);
    trapped_withdrawal(&custody, &icrc, 100);
    after(&env, MINUTE);
    assert!(matches!(
        only_record().state,
        TransferState::InFlight { .. }
    ));
    let start = log_len();
    after(&env, MINUTE * 3);
    let record = only_record();
    assert_eq!(record.state, TransferState::Stuck { since: env.now() });
    let stuck = EventKind::TransferStuck {
        transfer: record.id,
    };
    assert_eq!(events_since(start), vec![stuck]);
    assert_eq!(transfer_calls(&icrc).len(), 1);
    assert_eq!(balance(alice(), token), 10_000 - 110);
}

#[test]
fn the_timer_finishes_started_transfers_while_everything_is_paused() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    lost_withdrawal(&custody, &icrc, 100);
    trapped_deposit(&custody, &icrc, 300);
    let all = PauseState {
        swaps: true,
        add_liquidity: true,
        remove_liquidity: true,
        deposits: true,
        withdrawals: true,
    };
    set_paused(&env, all);
    pause_token(&env, token, true);
    icrc.reply_transfer(executed_at(2));
    icrc.reply_transfer_from(executed_at(3));
    after(&env, Duration::from_secs(181));
    assert!(records().is_empty() && waiting().is_empty());
    assert_eq!(balance(alice(), token), 10_000 - 110 + 300);
}

#[test]
fn a_run_settles_at_most_a_batch_and_goes_on_from_there() {
    let (custody, env, icrc, _) = on_ledger(LedgerKind::Dfinity);
    set_limits(&env, |limits| limits.settle_batch = 2);
    for _ in 0..5 {
        lost_withdrawal(&custody, &icrc, 100);
    }
    for block in 0..5 {
        icrc.reply_transfer(executed_at(block));
    }
    let resent = |icrc: &TestLedger| transfer_calls(icrc).len() - 5;
    after(&env, MINUTE);
    assert_eq!((resent(&icrc), heap::cursor()), (2, Some(TransferId(1))));
    after(&env, MINUTE);
    assert_eq!((resent(&icrc), heap::cursor()), (4, Some(TransferId(3))));
    after(&env, MINUTE);
    assert_eq!((resent(&icrc), heap::cursor()), (5, None));
    assert!(records().is_empty());
    after(&env, MINUTE);
    assert!(env.timer_times().is_empty());
}

#[test]
fn a_trapped_deposit_call_is_saved_as_lost_and_resent() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    trapped_deposit(&custody, &icrc, 300);
    after(&env, MINUTE);
    assert_eq!(waiting().len(), 1, "too young to count as lost");
    icrc.reply_transfer_from(executed_at(8));
    let start = log_len();
    after(&env, MINUTE);
    let events = events_since(start);
    assert!(matches!(events[0], EventKind::DepositStarted { .. }));
    assert!(matches!(
        events[1],
        EventKind::TransferSettled { block_index: 8, .. }
    ));
    assert_eq!(balance(alice(), token), 10_300);
    assert!(waiting().is_empty() && records().is_empty());
}

#[test]
fn a_resent_deposit_refused_for_its_allowance_closes_without_a_credit() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    icrc.reply_transfer_from(lost());
    run(custody.deposit(deposit_args(ledger(1), 300))).unwrap_err();
    let lost_deposit = only_record();
    icrc.reply_transfer_from(refusal(TransferFromError::InsufficientAllowance {
        allowance: Nat::from(0u8),
    }));
    let start = log_len();
    after(&env, MINUTE);
    let events = events_since(start);
    assert!(
        matches!(
            &events[..],
            [EventKind::TransferFailed { transfer, .. }] if *transfer == lost_deposit.id
        ),
        "{events:?}"
    );
    assert!(records().is_empty());
    assert_eq!(transfer_calls(&icrc).len(), 2);
    assert_eq!(balance(alice(), token), 10_000);
}

#[test]
fn stale_deposit_calls_are_saved_a_batch_per_run() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    set_limits(&env, |limits| limits.settle_batch = 1);
    trapped_deposit(&custody, &icrc, 300);
    trapped_deposit(&custody, &icrc, 200);
    icrc.reply_transfer_from(executed_at(8));
    after(&env, Duration::from_secs(181));
    assert_eq!(waiting().len(), 1);
    assert_eq!(balance(alice(), token), 10_300);
    icrc.reply_transfer_from(executed_at(9));
    after(&env, MINUTE);
    assert!(waiting().is_empty() && records().is_empty());
    assert_eq!(balance(alice(), token), 10_500);
}

#[test]
fn a_stale_deposit_call_on_another_ledger_is_saved_stuck() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Other);
    trapped_deposit(&custody, &icrc, 300);
    let start = log_len();
    after(&env, Duration::from_secs(181));
    let record = only_record();
    assert!(matches!(record.state, TransferState::Stuck { .. }));
    let events = events_since(start);
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[1],
        EventKind::TransferStuck {
            transfer: record.id
        }
    );
    assert_eq!(
        transfer_calls(&icrc).len(),
        1,
        "no resend on another ledger"
    );
    assert_eq!(balance(alice(), token), 10_000);
}

#[test]
fn a_late_swap_deposit_goes_back_to_its_wallet_in_the_same_run() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    icrc.reply_transfer_from(lost());
    let request = DepositRequest {
        token,
        from: alice(),
        amount: NonZeroU128::new(300).unwrap(),
        purpose: Purpose::Swap,
    };
    let outcome = run(custody.deposit_all(vec![request]));
    let [DepositOutcome::Pending(transfer)] = &outcome[..] else {
        panic!("the answer was lost: {outcome:?}");
    };
    let transfer = *transfer;
    icrc.reply_transfer_from(executed_at(11));
    icrc.reply_transfer(executed_at(12));
    let start = log_len();
    after(&env, MINUTE);
    let events = events_since(start);
    let refunded = EventKind::DepositRefunded {
        purpose: Purpose::Swap,
        reason: RefundReason::LateSettle {
            transfer,
            block_index: 11,
            duplicate: false,
        },
        refunds: vec![Delivery::Wallet {
            transfer: TransferId(1),
            to: alice(),
            token,
            amount: 290,
            fee: 10,
        }],
        deposits: Vec::new(),
    };
    assert_eq!(events[0], refunded);
    assert!(matches!(
        events[1],
        EventKind::TransferSettled {
            block_index: 12,
            ..
        }
    ));
    assert!(records().is_empty());
    assert_eq!(balance(alice(), token), 10_000);
}

#[test]
fn hardening_51_restore_counts_open_transfers_and_starts_the_timer_again() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    lost_withdrawal(&custody, &icrc, 100);
    trapped_deposit(&custody, &icrc, 300);
    let open = heap::open_counts();
    assert_eq!(open.get(&token), Some(&2));
    // An upgrade empties the heap and drops the timers.
    heap::reset();
    let upgraded_env = TestEnv::new();
    upgraded_env.set_now(env.now() + 200_000_000_000);
    let upgraded = TestCustody::new(upgraded_env.clone(), icrc.clone());
    upgraded.restore(Vec::new());
    assert_eq!(heap::open_counts(), open);
    assert_eq!(upgraded_env.timer_times().len(), 1);
    icrc.reply_transfer(executed_at(1));
    icrc.reply_transfer_from(executed_at(2));
    after(&upgraded_env, MINUTE);
    assert!(records().is_empty() && waiting().is_empty());
    assert_eq!(balance(alice(), token), 10_000 - 110 + 300);
    after(&upgraded_env, MINUTE);
    assert!(upgraded_env.timer_times().is_empty());
    // With nothing open, a restore starts no timer.
    heap::reset();
    upgraded.restore(Vec::new());
    assert!(upgraded_env.timer_times().is_empty());
    assert!(heap::open_counts().is_empty());
}

use std::num::NonZeroU128;
use std::time::Duration;

use candid::Nat;
use icrc_ledger_types::icrc1::transfer::{TransferArg, TransferError};
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
use swapic_dex_api_canister::deposit::{DepositError, Response as DepositResponse};
use swapic_dex_api_canister::withdraw::{Response as WithdrawResponse, WithdrawError};
use swapic_dex_api_canister::CommonError;
use swapic_dex_api_canister::WithdrawalStatus;
use swapic_dex_core::events::{Delivery, EventKind, RefundReason};
use swapic_dex_core::journal::{Purpose, TransferState};
use swapic_dex_core::types::{LedgerKind, PauseState, TokenId};

use super::*;
use crate::custody::testkit::*;
use crate::custody::{DepositOutcome, DepositRequest};
use crate::http::Runtime;
use crate::ledger::LedgerOutcome;
use crate::testing::{ledger, LedgerCall, Release, TestEnv, TestLedger, START};

const MINUTE: Duration = Duration::from_secs(60);

/// The answer of one icrc1_transfer.
type WithdrawReply = LedgerOutcome<Nat, TransferError>;

/// The answer of one icrc2_transfer_from.
type DepositReply = LedgerOutcome<Nat, TransferFromError>;

fn on_ledger(kind: LedgerKind) -> (TestCustody, TestEnv, TestLedger, TokenId) {
    let (custody, env, icrc) = setup();
    let token = approve_kind(&env, 1, kind);
    fund(&env, alice(), token, 10_000);
    (custody, env, icrc, token)
}

/// Alice's withdrawal of `amount` whose first answer was lost. The lost answer closed the
/// token's switch; it opens again as after a fee read that answered.
fn lost_withdrawal(custody: &TestCustody, icrc: &TestLedger, amount: u128) {
    icrc.reply_transfer(lost());
    let reply = run(custody.withdraw(withdraw_args(ledger(1), amount))).unwrap();
    assert_eq!(reply.withdrawal.status, WithdrawalStatus::Pending);
    reopen(ledger(1));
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
        assert_eq!(heap::open_count(token), 0, "a Stuck record holds no room");
        assert_eq!(
            heap::stuck(alice().owner, token),
            1,
            "it counts against alice"
        );
        // A new transfer starts the timer again.
        lost_withdrawal(&custody, &icrc, 100);
        assert_eq!(env.timer_times().len(), 1);
    });
}

#[test]
fn damaged_waiting_entries_stay_count_nowhere_and_keep_no_run_going() {
    let (custody, _, icrc, token) = on_ledger(LedgerKind::Dfinity);
    // Two entries whose bytes no longer decode, as memory written before an upgrade may hold
    // them. Either may be a deposit the ledger executed, so nothing deletes them: an upgrade
    // with code that reads them can still settle them.
    with_waiting(|waiting| {
        waiting.put_damaged(7);
        waiting.put_damaged(8);
    });
    lost_withdrawal(&custody, &icrc, 100);
    // The upgrade counts everything again: they count nowhere but in their own count.
    heap::reset();
    let env = TestEnv::new();
    let custody = TestCustody::new(env.clone(), icrc.clone());
    custody.restore(Vec::new());
    assert_eq!(heap::open_count(token), 1, "only the withdrawal counts");
    assert_eq!(heap::damaged(), 2);
    let damaged_stay = || with_waiting(|waiting| waiting.contains(7) && waiting.contains(8));
    // Runs go on for the withdrawal and leave the damaged entries in place.
    for _ in 0..3 {
        icrc.reply_transfer(lost());
        assert_eq!(after(&env, MINUTE), 1);
        assert!(damaged_stay());
        assert_eq!(heap::open_count(token), 1);
        reopen(ledger(1));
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
    // The metrics show how many there are.
    let metrics = read_state(|state| crate::http::metrics(state, &Runtime::default()));
    assert_eq!(metrics.damaged_waiting_deposits, 2);
}

/// /metrics serves the count of damaged waiting entries that the last upgrade counted. Neither
/// it nor a settle run reads the waiting list: entries damaged since that count stay out of it
/// until the next upgrade counts them.
#[test]
fn fix_metrics_reads_a_stored_waiting_count() {
    let (custody, env, icrc, _) = on_ledger(LedgerKind::Dfinity);
    let shown = || {
        read_state(|state| crate::http::metrics(state, &Runtime::default()))
            .damaged_waiting_deposits
    };
    with_waiting(|waiting| {
        waiting.put_damaged(7);
        waiting.put_damaged(8);
    });
    assert_eq!(shown(), 0, "the list was never counted");
    // Settle runs leave the count alone.
    lost_withdrawal(&custody, &icrc, 100);
    icrc.reply_transfer(executed_at(1));
    assert_eq!(after(&env, MINUTE), 1);
    assert!(records().is_empty());
    assert_eq!(shown(), 0);
    // The upgrade counts them, once.
    custody.restore(Vec::new());
    assert_eq!(shown(), 2);
    with_waiting(|waiting| waiting.put_damaged(9));
    assert_eq!(after(&env, MINUTE), 1);
    assert_eq!(shown(), 2);
    custody.restore(Vec::new());
    assert_eq!(shown(), 3);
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
    reopen(ledger(1));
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

/// Every icrc1_transfer the ledger received, with its bounded wait in seconds.
fn sent_transfers(icrc: &TestLedger) -> Vec<(TransferArg, u32)> {
    icrc.calls()
        .into_iter()
        .filter_map(|call| match call {
            LedgerCall::Transfer { arg, timeout, .. } => Some((arg, timeout.seconds)),
            _ => None,
        })
        .collect()
}

/// Alice's withdrawal of 100 whose first call A waits on `a`, taken over by the settle
/// timer: the run at 60 s still waits, the run at 120 s, past A's 50 s wait and 60 s more,
/// sends the identical call B, which waits on `b`.
fn taken_over_withdrawal(
    custody: &TestCustody,
    env: &TestEnv,
    icrc: &TestLedger,
) -> (
    Running<WithdrawResponse>,
    Release<WithdrawReply>,
    Release<WithdrawReply>,
) {
    let a = icrc.hold_transfer();
    let call = {
        let custody = custody.clone();
        start(async move { custody.withdraw(withdraw_args(ledger(1), 100)).await })
    };
    let b = icrc.hold_transfer();
    let record = only_record();
    after(env, MINUTE);
    assert_eq!(
        sent_transfers(icrc).len(),
        1,
        "A's hold still counts at 60 s"
    );
    after(env, MINUTE);
    let sent = sent_transfers(icrc);
    assert_eq!(sent.len(), 2, "the timer took the record over at 120 s");
    assert_eq!(sent[0], sent[1], "B is A's call, its 50 s wait included");
    assert_eq!(only_record(), record, "the takeover wrote nothing");
    (call, a, b)
}

/// The answer A's ledger call gets after the timer sent B.
type LateAnswer = fn() -> WithdrawReply;

#[test]
fn fix_older_withdrawal_attempt_cannot_close_a_newer_resend() {
    let late: [(&str, LateAnswer); 8] = [
        ("TemporarilyUnavailable", || {
            refusal(TransferError::TemporarilyUnavailable)
        }),
        ("TooOld", || refusal(TransferError::TooOld)),
        ("BadFee", || {
            refusal(TransferError::BadFee {
                expected_fee: Nat::from(20u8),
            })
        }),
        ("InsufficientFunds", || {
            refusal(TransferError::InsufficientFunds {
                balance: Nat::from(0u8),
            })
        }),
        ("Rejected DestinationInvalid", || LedgerOutcome::Rejected {
            reject_code: Some(3),
            message: ErrorText::new("destination invalid"),
        }),
        ("Rejected SysFatal", || LedgerOutcome::Rejected {
            reject_code: Some(1),
            message: ErrorText::new("sys fatal"),
        }),
        ("CalleeFailed", callee_failed),
        ("lost", lost),
    ];
    for (name, answer) in late {
        fresh(move || {
            let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
            let (mut call, a, b) = taken_over_withdrawal(&custody, &env, &icrc);
            let record = only_record();
            let start = log_len();
            a.send(answer()).unwrap();
            let reply = call.poll().unwrap().unwrap();
            assert_eq!(reply.withdrawal.status, WithdrawalStatus::Pending, "{name}");
            assert_eq!(log_len(), start, "{name}: A's answer writes nothing");
            assert_eq!(only_record(), record, "{name}");
            assert_eq!(balance(alice(), token), 10_000 - 110, "{name}");
            // B executes: the recipient is paid once and alice is debited once.
            b.send(executed_at(77)).unwrap();
            env.run_started();
            let settled = EventKind::TransferSettled {
                transfer: record.id,
                block_index: 77,
                duplicate: false,
            };
            assert_eq!(events_since(start), vec![settled], "{name}");
            assert!(records().is_empty(), "{name}");
            assert_eq!(balance(alice(), token), 10_000 - 110, "{name}");
            assert_eq!(
                sent_transfers(&icrc).len(),
                2,
                "{name}: nothing else was sent"
            );
            assert_log_reruns();
            assert_invariants();
        });
    }
}

#[test]
fn an_older_attempt_that_executed_still_closes_the_record_once() {
    // A executed: its late answer closes the record, and B's Duplicate settles nothing.
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    let (mut call, a, b) = taken_over_withdrawal(&custody, &env, &icrc);
    let record = only_record();
    let start = log_len();
    a.send(executed_at(5)).unwrap();
    let reply = call.poll().unwrap().unwrap();
    let completed = WithdrawalStatus::Completed {
        block_index: Nat::from(5u8),
    };
    assert_eq!(reply.withdrawal.status, completed);
    b.send(refusal(TransferError::Duplicate {
        duplicate_of: Nat::from(5u8),
    }))
    .unwrap();
    env.run_started();
    let settled = EventKind::TransferSettled {
        transfer: record.id,
        block_index: 5,
        duplicate: false,
    };
    assert_eq!(events_since(start), vec![settled]);
    assert_eq!(balance(alice(), token), 10_000 - 110);
    // B executed first: A's late refusal finds the record closed.
    fresh(|| {
        let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
        let (mut call, a, b) = taken_over_withdrawal(&custody, &env, &icrc);
        b.send(executed_at(9)).unwrap();
        env.run_started();
        assert!(records().is_empty());
        let start = log_len();
        a.send(refusal(TransferError::TemporarilyUnavailable))
            .unwrap();
        let reply = call.poll().unwrap().unwrap();
        assert_eq!(reply.withdrawal.status, WithdrawalStatus::Pending);
        assert_eq!(log_len(), start);
        assert_eq!(balance(alice(), token), 10_000 - 110);
    });
}

#[test]
fn a_fee_read_the_timer_overtook_leaves_the_record_to_the_timer() {
    let (_, env, icrc) = setup();
    let fees = FeeHoldLedger::new(icrc.clone());
    let custody = Custody::new(env.clone(), fees.clone());
    let token = approve(&env, 1);
    fund(&env, alice(), token, 10_000);
    icrc.reply_transfer(refusal(TransferError::BadFee {
        expected_fee: Nat::from(20u8),
    }));
    let fee = fees.hold_fee();
    let mut call = {
        let custody = custody.clone();
        start(async move { custody.withdraw(withdraw_args(ledger(1), 100)).await })
    };
    // The fee read renewed A's hold: the timer takes the record over 110 s later.
    let b = icrc.hold_transfer();
    after(&env, MINUTE);
    after(&env, MINUTE);
    assert_eq!(sent_transfers(&icrc).len(), 2);
    let record = only_record();
    let start = log_len();
    fee.send(executed_at(20)).unwrap();
    let reply = call.poll().unwrap().unwrap();
    assert_eq!(reply.withdrawal.status, WithdrawalStatus::Pending);
    // The fee is stored; the record stays for B.
    assert_eq!(token_row(token).fee, 20);
    assert!(matches!(
        &events_since(start)[..],
        [EventKind::TokenFeeUpdated { .. }]
    ));
    assert_eq!(only_record(), record);
    assert_eq!(balance(alice(), token), 10_000 - 110);
    b.send(executed_at(3)).unwrap();
    env.run_started();
    assert!(records().is_empty());
    assert_eq!(balance(alice(), token), 10_000 - 110);
}

/// A resend names the fee of the record's first call, never the token's fee now: after a
/// deposit's BadFee stored 20, a lost withdrawal is sent again with fee 10 and debits 110 once.
#[test]
fn a_resend_names_the_first_calls_fee_after_the_stored_fee_changed() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    lost_withdrawal(&custody, &icrc, 100);
    icrc.reply_transfer_from(refusal(TransferFromError::BadFee {
        expected_fee: Nat::from(20u8),
    }));
    run(custody.deposit(deposit_args(ledger(1), 300))).unwrap_err();
    assert_eq!(token_row(token).fee, 20);
    icrc.reply_transfer(executed_at(5));
    after(&env, MINUTE);
    let sent = sent_transfers(&icrc);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1].0, sent[0].0);
    assert_eq!(sent[1].0.fee, Some(Nat::from(10u8)));
    assert!(records().is_empty());
    assert_eq!(balance(alice(), token), 10_000 - 110);
}

#[test]
fn fix_lowered_timeout_keeps_calls_inside_their_own_wait() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    set_limits(&env, |limits| limits.settle_interval_seconds = 10);
    let withdrawal = icrc.hold_transfer();
    let deposit = icrc.hold_transfer_from();
    let mut withdraw = {
        let custody = custody.clone();
        start(async move { custody.withdraw(withdraw_args(ledger(1), 100)).await })
    };
    let mut deposited = {
        let custody = custody.clone();
        start(async move { custody.deposit(deposit_args(ledger(1), 300)).await })
    };
    // Both calls went out with the 50 s wait; then the SNS lowers it to 10 s.
    set_limits(&env, |limits| limits.ledger_call_timeout_seconds = 10);
    assert_eq!(custody.stale_after(), 70_000_000_000);
    // Runs every 10 s up to 110 s: either call may still answer, so the withdrawal is not
    // sent again and the deposit is not saved as lost.
    for _ in 0..11 {
        assert_eq!(after(&env, Duration::from_secs(10)), 1);
    }
    assert_eq!(transfer_calls(&icrc).len(), 2);
    assert_eq!(waiting().len(), 1);
    assert!(records().iter().all(|record| record.attempts == 0));
    // The withdrawal answers TooOld: its resend keeps the wait of its first call.
    icrc.reply_transfer(executed_at(5));
    withdrawal.send(refusal(TransferError::TooOld)).unwrap();
    let reply = withdraw.poll().unwrap().unwrap();
    assert!(matches!(
        reply.withdrawal.status,
        WithdrawalStatus::Completed { .. }
    ));
    let waits: Vec<u32> = sent_transfers(&icrc)
        .iter()
        .map(|(_, wait)| *wait)
        .collect();
    assert_eq!(waits, vec![50, 50]);
    deposit.send(executed_at(6)).unwrap();
    assert!(deposited.poll().unwrap().is_ok());
    assert!(records().is_empty() && waiting().is_empty());
    assert_eq!(balance(alice(), token), 10_000 - 110 + 300);
    // A call sent now waits 10 s.
    icrc.reply_transfer(executed_at(7));
    assert!(run(custody.withdraw(withdraw_args(ledger(1), 100))).is_ok());
    assert_eq!(
        sent_transfers(&icrc).last().map(|(_, wait)| *wait),
        Some(10)
    );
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

/// Starts alice's deposit of 300, whose answer the test sends through the returned handle.
fn waiting_deposit(
    custody: &TestCustody,
    icrc: &TestLedger,
) -> (Running<DepositResponse>, Release<DepositReply>) {
    let answer = icrc.hold_transfer_from();
    let custody = custody.clone();
    let call = start(async move { custody.deposit(deposit_args(ledger(1), 300)).await });
    (call, answer)
}

#[test]
fn fix_surely_refused_deposit_after_takeover_closes_the_record() {
    // On a ledger of another kind the timer saves the call Stuck and never sends it again.
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Other);
    icrc.reply_allowance(allowed());
    let (mut call, answer) = waiting_deposit(&custody, &icrc);
    after(&env, MINUTE);
    after(&env, MINUTE);
    let record = only_record();
    assert!(matches!(record.state, TransferState::Stuck { .. }));
    assert!(waiting().is_empty());
    let start = log_len();
    let refused = TransferFromError::CreatedInFuture { ledger_time: START };
    answer.send(refusal(refused.clone())).unwrap();
    assert_eq!(
        call.poll().unwrap(),
        Err(DepositError::DepositFailed(refused))
    );
    let events = events_since(start);
    assert!(
        matches!(
            &events[..],
            [EventKind::TransferFailed { transfer, .. }] if *transfer == record.id
        ),
        "{events:?}"
    );
    assert!(records().is_empty());
    assert_eq!(heap::open_count(token), 0);
    assert_eq!(balance(alice(), token), 10_000);
    assert_eq!(transfer_calls(&icrc).len(), 1);
    // On a DFINITY ledger the run that saved the call may leave its resend to a later run.
    fresh(|| {
        let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
        let (mut call, answer) = waiting_deposit(&custody, &icrc);
        env.advance(Duration::from_secs(111));
        custody.save_stale_deposits();
        let record = only_record();
        let start = log_len();
        answer.send(refusal(TransferFromError::TooOld)).unwrap();
        assert_eq!(
            call.poll().unwrap(),
            Err(DepositError::DepositFailed(TransferFromError::TooOld))
        );
        let events = events_since(start);
        assert!(
            matches!(
                &events[..],
                [EventKind::TransferFailed { transfer, .. }] if *transfer == record.id
            ),
            "{events:?}"
        );
        assert!(records().is_empty() && waiting().is_empty());
        assert_eq!(heap::taken(0), None);
        assert_eq!(balance(alice(), token), 10_000);
        assert_eq!(transfer_calls(&icrc).len(), 1);
    });
    // Once the timer sent its own call, that call may still execute: the record stays.
    fresh(|| {
        let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
        let (mut call, answer) = waiting_deposit(&custody, &icrc);
        let resent = icrc.hold_transfer_from();
        after(&env, MINUTE);
        after(&env, MINUTE);
        let record = only_record();
        answer.send(refusal(TransferFromError::TooOld)).unwrap();
        assert_eq!(
            call.poll().unwrap(),
            Err(DepositError::DepositPending {
                transfer_id: record.id.0
            })
        );
        resent.send(executed_at(4)).unwrap();
        env.run_started();
        assert!(records().is_empty());
        assert_eq!(balance(alice(), token), 10_300);
    });
}

#[test]
fn a_resent_deposit_refused_for_its_allowance_closes_without_a_credit() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    icrc.reply_transfer_from(lost());
    run(custody.deposit(deposit_args(ledger(1), 300))).unwrap_err();
    reopen(ledger(1));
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
    icrc.reply_allowance(allowed());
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
    let outcome = run(custody.deposit_all_unchecked(vec![request]));
    let [DepositOutcome::Pending(transfer)] = &outcome[..] else {
        panic!("the answer was lost: {outcome:?}");
    };
    let transfer = *transfer;
    reopen(ledger(1));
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

/// Dustin's stopped ledger: on a ledger of another kind alice sends 1,000 withdrawals of 1, and
/// the first is answered with a CanisterError. That answer is unknown, so its record goes
/// Stuck at once, and it closes the token's switch: the other 999 are refused at once with
/// nothing admitted or written, and so is alice's deposit, before any allowance read. The
/// Stuck record holds no place in the token's room. Each run of the settle timer asks the
/// ledger for its fee: a CanisterError keeps the switch closed, an answer reopens it, and
/// alice's deposit and withdrawal work again. Another token is never held back.
#[test]
fn fix_review_a_stopped_ledger_closes_its_token_until_a_fee_read_answers() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Other);
    let other = approve(&env, 2);
    fund(&env, alice(), token, 100_000);
    fund(&env, alice(), other, 1_000);
    let withdraw = |byte| run(custody.withdraw(withdraw_args(ledger(byte), 1)));
    let deposit = || run(custody.deposit(deposit_args(ledger(1), 300)));
    icrc.reply_transfer(callee_failed());
    let first = withdraw(1).unwrap();
    assert_eq!(first.withdrawal.status, WithdrawalStatus::Pending);
    assert!(matches!(only_record().state, TransferState::Stuck { .. }));
    let before = (dump(), log_len());
    let down = CommonError::LedgerDown { token: ledger(1) };
    for _ in 1..1_000 {
        assert_eq!(withdraw(1), Err(WithdrawError::Rejected(down.clone())));
    }
    assert_eq!(deposit(), Err(DepositError::Rejected(down.clone())));
    assert_eq!(
        (dump(), log_len()),
        before,
        "a refused call commits nothing"
    );
    assert!(waiting().is_empty());
    assert_eq!(icrc.calls().len(), 1, "only the first reached the ledger");
    assert_eq!(heap::used_room(token), 0, "the Stuck record holds no room");
    assert_eq!(heap::stuck(alice().owner, token), 1);
    assert_eq!(crate::guards::in_flight(&alice().owner), (0, 0));
    icrc.reply_transfer(executed_at(5));
    assert!(withdraw(2).is_ok(), "another token is not held back");
    let fee_reads = || {
        icrc.calls()
            .iter()
            .filter(|call| matches!(call, LedgerCall::Fee { .. }))
            .count()
    };
    icrc.reply_fee(callee_failed());
    assert_eq!(after(&env, MINUTE), 1);
    assert_eq!(fee_reads(), 1);
    assert_eq!(deposit(), Err(DepositError::Rejected(down)));
    icrc.reply_fee(LedgerOutcome::Ok(Nat::from(10u8)));
    assert_eq!(after(&env, MINUTE), 1);
    assert_eq!(fee_reads(), 2);
    icrc.reply_allowance(allowed());
    icrc.reply_transfer_from(executed_at(6));
    assert!(deposit().is_ok());
    icrc.reply_transfer(executed_at(7));
    assert!(withdraw(1).is_ok());
    // With no ledger down and only a Stuck record left, the next run stops the timer.
    assert_eq!(after(&env, MINUTE), 1);
    assert!(env.timer_times().is_empty());
    assert_eq!(fee_reads(), 2);
}

/// On a DFINITY ledger a CanisterError leaves the withdrawal Unknown, holding its place, and
/// closes the token's switch. While it is closed the settle timer sends the record nothing
/// and asks the ledger for its fee instead, one read at a time. Once a read answers, the next
/// run sends the identical call.
#[test]
fn fix_review_resends_wait_until_the_ledger_answers_again() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    icrc.reply_transfer(callee_failed());
    let reply = run(custody.withdraw(withdraw_args(ledger(1), 100))).unwrap();
    assert_eq!(reply.withdrawal.status, WithdrawalStatus::Pending);
    assert_eq!(only_record().state, TransferState::Unknown { since: START });
    assert!(heap::is_down(token));
    assert_eq!(
        heap::used_room(token),
        1,
        "an Unknown record holds its place"
    );
    for _ in 0..3 {
        icrc.reply_fee(callee_failed());
        assert_eq!(after(&env, MINUTE), 1);
    }
    let read = icrc.hold_fee();
    assert_eq!(after(&env, MINUTE), 1);
    assert_eq!(after(&env, MINUTE), 1);
    let fee_reads = icrc
        .calls()
        .iter()
        .filter(|call| matches!(call, LedgerCall::Fee { .. }))
        .count();
    assert_eq!(fee_reads, 4, "a held read is never asked twice");
    assert_eq!(transfer_calls(&icrc).len(), 1, "no resend while it is down");
    read.send(LedgerOutcome::Ok(Nat::from(10u8))).unwrap();
    env.run_due_timers();
    assert!(!heap::is_down(token));
    icrc.reply_transfer(executed_at(9));
    assert_eq!(after(&env, MINUTE), 1);
    let calls = transfer_calls(&icrc);
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0], calls[1], "the identical call");
    assert!(records().is_empty());
    assert_eq!(balance(alice(), token), 10_000 - 110);
}

/// A ledger that does not answer is down like one that fails the call: a wait that runs out
/// (SysUnknown) closes the token's switch, on a withdrawal, a deposit or an allowance read.
/// New transfers of the token are refused with `LedgerDown`, nothing written, while another
/// token goes on. A fee read whose wait runs out keeps the switch closed; one that answers
/// reopens it. The run that reopens sends nothing, the next one sends the identical call. A
/// reply that does not decode is an answer: it closes nothing.
#[test]
fn fix_review_a_timeout_closes_the_switch_until_a_fee_read_answers() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    let other = approve(&env, 2);
    fund(&env, alice(), other, 1_000);
    let withdraw = |byte| run(custody.withdraw(withdraw_args(ledger(byte), 100)));
    let deposit = || run(custody.deposit(deposit_args(ledger(1), 300)));
    let fee_reads = || {
        icrc.calls()
            .iter()
            .filter(|call| matches!(call, LedgerCall::Fee { .. }))
            .count()
    };
    icrc.reply_transfer(lost());
    let first = withdraw(1).unwrap();
    assert_eq!(first.withdrawal.status, WithdrawalStatus::Pending);
    assert_eq!(only_record().state, TransferState::Unknown { since: START });
    assert!(heap::is_down(token));
    assert_eq!(env.timer_times().len(), 1);
    let down = CommonError::LedgerDown { token: ledger(1) };
    let before = (dump(), log_len());
    assert_eq!(withdraw(1), Err(WithdrawError::Rejected(down.clone())));
    assert_eq!(deposit(), Err(DepositError::Rejected(down.clone())));
    assert_eq!(
        (dump(), log_len()),
        before,
        "a refused call commits nothing"
    );
    assert_eq!(icrc.calls().len(), 1, "only the first reached the ledger");
    icrc.reply_transfer(executed_at(5));
    assert!(withdraw(2).is_ok(), "another token is not held back");
    // A fee read whose wait runs out is no answer either.
    icrc.reply_fee(lost());
    assert_eq!(after(&env, MINUTE), 1);
    assert_eq!(fee_reads(), 1);
    assert!(heap::is_down(token));
    assert_eq!(withdraw(1), Err(WithdrawError::Rejected(down.clone())));
    icrc.reply_fee(LedgerOutcome::Ok(Nat::from(10u8)));
    assert_eq!(after(&env, MINUTE), 1);
    assert_eq!(fee_reads(), 2);
    assert!(!heap::is_down(token));
    assert_eq!(
        sent_transfers(&icrc).len(),
        2,
        "the run that reopens sends nothing"
    );
    icrc.reply_transfer(executed_at(6));
    assert_eq!(after(&env, MINUTE), 1);
    let sent = sent_transfers(&icrc);
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[2], sent[0], "the identical call");
    assert!(records().is_empty());
    assert_eq!(balance(alice(), token), 10_000 - 110);
    // A deposit whose wait runs out closes the switch the same way.
    icrc.reply_transfer_from(lost());
    assert!(matches!(
        deposit(),
        Err(DepositError::DepositPending { .. })
    ));
    assert!(heap::is_down(token));
    assert_eq!(withdraw(1), Err(WithdrawError::Rejected(down)));
    // A reply that does not decode closes nothing: the ledger runs.
    icrc.reply_transfer(garbled());
    let garbled_reply = withdraw(2).unwrap();
    assert_eq!(garbled_reply.withdrawal.status, WithdrawalStatus::Pending);
    assert!(!heap::is_down(other));
    icrc.reply_transfer(executed_at(7));
    assert!(withdraw(2).is_ok());
    // So does an allowance read whose wait runs out, on a ledger of another kind.
    fresh(|| {
        let (custody, _, icrc, token) = on_ledger(LedgerKind::Other);
        icrc.reply_allowance(lost());
        let reply = run(custody.deposit(deposit_args(ledger(1), 300)));
        assert!(
            matches!(reply, Err(DepositError::LedgerCallFailed { .. })),
            "{reply:?}"
        );
        assert!(records().is_empty() && waiting().is_empty());
        assert!(heap::is_down(token));
        let down = CommonError::LedgerDown { token: ledger(1) };
        let refused = run(custody.deposit(deposit_args(ledger(1), 300)));
        assert_eq!(refused, Err(DepositError::Rejected(down)));
        assert_eq!(icrc.calls().len(), 1);
    });
}

/// a1 F1: while a DFINITY ledger is stopped, deposits already in flight each get a
/// CanisterError, so each is saved as a record whose answer was lost, and together they fill
/// the entry part of the token's room. Once a fee read reopens the token, the run that reopens
/// sends nothing, and the next run sends every one of those records again, past the shared
/// `settle_batch` of 1: the room is free after that one run, not after one batch a run, and a
/// new deposit lands.
#[test]
fn fix_review_a_reopened_token_drains_its_waiting_records_in_one_run() {
    let (custody, env, icrc, token) = on_ledger(LedgerKind::Dfinity);
    set_limits(&env, |limits| {
        limits.settle_batch = 1;
        limits.max_open_transfers_per_token = 8;
    });
    let room = crate::guards::entry_room(8);
    assert_eq!(room, 6);
    let answers: Vec<_> = (0..room).map(|_| icrc.hold_transfer_from()).collect();
    let mut calls: Vec<_> = (0..room)
        .map(|_| {
            let custody = custody.clone();
            start(async move { custody.deposit(deposit_args(ledger(1), 300)).await })
        })
        .collect();
    for answer in answers {
        answer.send(callee_failed()).unwrap();
    }
    for call in &mut calls {
        let reply = call.poll().unwrap();
        assert!(
            matches!(reply, Err(DepositError::DepositPending { .. })),
            "{reply:?}"
        );
    }
    assert_eq!(records().len(), 6);
    assert!(heap::is_down(token));
    assert_eq!(
        heap::used_room(token),
        room,
        "the entry part of the room is full"
    );
    let sent = || transfer_calls(&icrc).len();
    assert_eq!(sent(), 6);

    icrc.reply_fee(LedgerOutcome::Ok(Nat::from(10u8)));
    assert_eq!(after(&env, MINUTE), 1);
    assert!(!heap::is_down(token));
    assert_eq!(sent(), 6, "the run that reopens sends nothing");
    let busy = CommonError::TokenBusy { token: ledger(1) };
    assert_eq!(
        run(custody.deposit(deposit_args(ledger(1), 300))),
        Err(DepositError::Rejected(busy))
    );

    for _ in 0..room {
        icrc.reply_transfer_from(refusal(TransferFromError::InsufficientAllowance {
            allowance: Nat::from(0u8),
        }));
    }
    let start = log_len();
    assert_eq!(after(&env, MINUTE), 1);
    assert_eq!(sent(), 12, "every record is sent again in one run");
    let failed = events_since(start)
        .iter()
        .filter(|event| matches!(event, EventKind::TransferFailed { .. }))
        .count();
    assert_eq!(failed, 6);
    assert!(records().is_empty());
    assert_eq!(heap::used_room(token), 0, "the room is free");
    icrc.reply_transfer_from(executed_at(9));
    assert!(run(custody.deposit(deposit_args(ledger(1), 300))).is_ok());
    assert_eq!(balance(alice(), token), 10_300);
}

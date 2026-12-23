use std::time::Duration;

use candid::Nat;
use icrc_ledger_types::icrc1::transfer::TransferError;
use swapic_dex_core::journal::{deposit_memo, DepositCall, Purpose, TransferRecord};
use swapic_dex_core::store::Overlay;
use swapic_dex_core::types::TransferId;

use super::*;
use crate::guards::in_flight;
use crate::ledger::LedgerOutcome;
use crate::testing::{ledger, user, LedgerCall, GOVERNANCE, START};
use testkit::*;

/// The IC client's source: every call it makes goes through `Call::bounded_wait` and
/// `change_timeout`.
const IC_CLIENT: &str = include_str!("../ledger/ic.rs");

#[test]
fn finding_14_ledger_client_uses_bounded_wait() {
    let calls = IC_CLIENT.matches("Call::").count();
    let bounded = IC_CLIENT.matches("Call::bounded_wait(").count();
    assert!(bounded > 0);
    assert_eq!(calls, bounded, "every call is made with a bounded wait");
    assert!(!IC_CLIENT.contains("unbounded_wait"));
    assert!(IC_CLIENT.contains("call.change_timeout(timeout.seconds)"));
    // Every custody call carries the configured timeout.
    let (custody, env, icrc) = setup();
    set_limits(&env, |limits| limits.ledger_call_timeout_seconds = 45);
    let token = testkit::approve(&env, 1);
    fund(&env, alice(), token, 1_000);
    icrc.reply_transfer(refusal(TransferError::BadFee {
        expected_fee: Nat::from(1u8),
    }));
    icrc.reply_fee(LedgerOutcome::Ok(Nat::from(10u8)));
    assert!(run(custody.withdraw(withdraw_args(ledger(1), 100))).is_err());
    // Each lost answer closes the token's switch, and the settle timer's fee read, which
    // carries the timeout too, opens it again; the run after sends both calls again.
    icrc.reply_transfer(lost());
    assert!(run(custody.withdraw(withdraw_args(ledger(1), 100))).is_ok());
    icrc.reply_fee(LedgerOutcome::Ok(Nat::from(10u8)));
    env.advance(Duration::from_secs(60));
    env.run_due_timers();
    icrc.reply_transfer_from(lost());
    assert!(run(custody.deposit(deposit_args(ledger(1), 100))).is_err());
    icrc.reply_fee(LedgerOutcome::Ok(Nat::from(10u8)));
    env.advance(Duration::from_secs(60));
    env.run_due_timers();
    icrc.reply_transfer(executed_at(1));
    icrc.reply_transfer_from(executed_at(2));
    env.advance(Duration::from_secs(60));
    env.run_due_timers();
    assert!(records().is_empty());
    let timeouts: Vec<CallTimeout> = icrc
        .calls()
        .into_iter()
        .map(|call| match call {
            LedgerCall::Transfer { timeout, .. }
            | LedgerCall::TransferFrom { timeout, .. }
            | LedgerCall::Fee { timeout, .. }
            | LedgerCall::Allowance { timeout, .. }
            | LedgerCall::BalanceOf { timeout, .. }
            | LedgerCall::Metadata { timeout, .. }
            | LedgerCall::SupportedStandards { timeout, .. }
            | LedgerCall::MintingAccount { timeout, .. }
            | LedgerCall::CanisterInfo { timeout, .. } => timeout,
        })
        .collect();
    assert_eq!(timeouts.len(), 8);
    assert!(timeouts.iter().all(|timeout| timeout.seconds == 45));
}

/// The settle timer judges a waiting entry no call holds by the wait in force now, not by the
/// one its call went out with, which may have been longer. Even the smallest `lost_after`
/// outlasts the longest wait the range allows, so no entry counts as lost while its call can
/// still answer. Widening the range past that fails here.
#[test]
fn the_smallest_lost_after_outlasts_the_longest_call_timeout() {
    let ranges = crate::state::config::limit_ranges(&crate::state::config::default_limits());
    let Some((range, _)) = ranges
        .into_iter()
        .find(|(range, _)| range.name == "ledger_call_timeout_seconds")
    else {
        panic!("the timeout has a range");
    };
    let smallest = lost_after(CallTimeout { seconds: range.min });
    let longest = u64::from(range.max) * NANOS_PER_SECOND;
    assert!(smallest > longest, "{smallest} <= {longest}");
}

/// A withdrawal of `token`, whose ledger is `ledger(byte)`.
fn withdrawal_of(token: TokenId, byte: u8) -> Opening {
    Opening::Withdrawal {
        token,
        ledger: ledger(byte),
    }
}

/// A deposit of `token`, whose ledger is `ledger(byte)`.
fn deposit_of(token: TokenId, byte: u8) -> Opening {
    Opening::Deposit {
        token,
        ledger: ledger(byte),
    }
}

#[test]
fn admit_checks_the_token_caps_then_the_call_caps() {
    let (custody, env, _) = setup();
    let token = testkit::approve(&env, 1);
    let other = testkit::approve(&env, 2);
    set_limits(&env, |limits| {
        limits.max_open_transfers_per_token = 2;
        limits.max_in_flight_per_caller = 1;
    });
    heap::opened(Counted::withdrawal(token));
    let guard = custody
        .admit(user(1), &[withdrawal_of(token, 1), withdrawal_of(other, 2)])
        .unwrap();
    assert_eq!(in_flight(&user(1)), (1, 1));
    assert_eq!(
        custody
            .admit(user(1), &[withdrawal_of(other, 2)])
            .unwrap_err(),
        CommonError::TooManyInFlight
    );
    heap::opened(Counted::withdrawal(other));
    heap::opened(Counted::withdrawal(other));
    // A busy token is named before the call caps are checked.
    assert_eq!(
        custody
            .admit(user(1), &[withdrawal_of(token, 1), withdrawal_of(other, 2)])
            .unwrap_err(),
        CommonError::TokenBusy { token: ledger(2) }
    );
    drop(guard);
    assert_eq!(in_flight(&user(1)), (0, 0));
    assert!(custody.admit(user(1), &[withdrawal_of(token, 1)]).is_ok());
}

/// Each of `openings` is one transfer the call opens, so a call that opens several of one
/// token needs room for all of them.
#[test]
fn admit_counts_every_transfer_a_call_opens_for_each_token() {
    let (custody, env, _) = setup();
    let token = testkit::approve(&env, 1);
    let other = testkit::approve(&env, 2);
    set_limits(&env, |limits| limits.max_open_transfers_per_token = 2);
    heap::opened(Counted::withdrawal(token));
    let one = withdrawal_of(token, 1);
    let two = withdrawal_of(other, 2);
    assert!(custody.admit(user(1), &[one, two, two]).is_ok());
    assert_eq!(
        custody.admit(user(1), &[two, one, one]).unwrap_err(),
        CommonError::TokenBusy { token: ledger(1) }
    );
    assert_eq!(
        custody.admit(user(1), &[one, two, two, two]).unwrap_err(),
        CommonError::TokenBusy { token: ledger(2) }
    );
    assert_eq!(in_flight(&user(1)), (0, 0));
}

/// The executors of SNS governance are refused only by the tokens' open transfers. The caps on
/// calls in flight never refuse them, and they count toward the total all the same.
#[test]
fn admit_sns_checks_only_the_open_transfers_and_counts_the_call() {
    let (custody, env, _) = setup();
    let token = testkit::approve(&env, 1);
    set_limits(&env, |limits| {
        limits.max_open_transfers_per_token = 1;
        limits.max_in_flight_per_caller = 1;
        limits.max_in_flight_total = 1;
    });
    let user_call = custody.admit(user(1), &[]).unwrap();
    let first = custody.admit_sns(GOVERNANCE, &[]).unwrap();
    let second = custody
        .admit_sns(GOVERNANCE, &[(token, ledger(1))])
        .unwrap();
    assert_eq!(in_flight(&GOVERNANCE), (2, 3));
    assert_eq!(
        custody.admit(user(2), &[]).unwrap_err(),
        CommonError::TooManyInFlight
    );
    heap::opened(Counted::withdrawal(token));
    assert_eq!(
        custody
            .admit_sns(GOVERNANCE, &[(token, ledger(1))])
            .unwrap_err(),
        CommonError::TokenBusy { token: ledger(1) }
    );
    drop((user_call, first, second));
    assert_eq!(in_flight(&GOVERNANCE), (0, 0));
}

/// A call that deposits a token may fill only the entry part of its room, 3 of 4 here; a call
/// that only withdraws it may fill all of it. Open transfers and reserved room count, whoever
/// holds them. A landed deposit that waits for its other leg counts for entries, as it may
/// come back as a refund or a leftover; only exits leave it out.
#[test]
fn admit_keeps_the_exit_share_of_each_token_room() {
    let (custody, env, _) = setup();
    let token = testkit::approve(&env, 1);
    let other = testkit::approve(&env, 2);
    set_limits(&env, |limits| limits.max_open_transfers_per_token = 4);
    heap::opened(Counted::deposit(token, user(9)));
    heap::opened(Counted::withdrawal(token));
    let reserved = heap::reserve(Counted::withdrawal(token));
    let busy = CommonError::TokenBusy { token: ledger(1) };
    assert_eq!(
        custody.admit(user(1), &[deposit_of(token, 1)]).unwrap_err(),
        busy
    );
    assert_eq!(
        custody
            .admit(user(1), &[deposit_of(other, 2), deposit_of(token, 1)])
            .unwrap_err(),
        busy
    );
    assert!(custody.admit(user(1), &[withdrawal_of(token, 1)]).is_ok());
    // A call that deposits the token counts all it opens of it against the entry part.
    assert_eq!(
        custody
            .admit(user(1), &[deposit_of(token, 1), withdrawal_of(token, 1)])
            .unwrap_err(),
        busy
    );
    // The whole room is used. A landed deposit frees a place for exits only.
    let output = heap::reserve(Counted::withdrawal(token));
    assert_eq!(
        custody
            .admit(user(1), &[withdrawal_of(token, 1)])
            .unwrap_err(),
        busy
    );
    let landed = heap::landed(token);
    assert!(custody.admit(user(1), &[withdrawal_of(token, 1)]).is_ok());
    drop((reserved, output));
    assert!(custody.admit(user(1), &[deposit_of(token, 1)]).is_ok());
    assert_eq!(
        custody
            .admit(user(1), &[deposit_of(token, 1), deposit_of(token, 1)])
            .unwrap_err(),
        busy,
        "entries count the landed deposit"
    );
    assert!(custody
        .admit(user(1), &[withdrawal_of(token, 1); 3])
        .is_ok());
    drop(landed);
    assert!(custody
        .admit(user(1), &[withdrawal_of(token, 1), withdrawal_of(token, 1)])
        .is_ok());
    heap::opened(Counted::withdrawal(token));
    heap::opened(Counted::withdrawal(token));
    assert_eq!(
        custody
            .admit(user(1), &[withdrawal_of(token, 1)])
            .unwrap_err(),
        busy
    );
}

/// A call that opens any deposit is an entry for every token it opens: the withdrawal of a
/// wallet swap's output counts against the entry part of the output token's room too, so
/// held swaps can never take the exit share that withdrawals rely on.
#[test]
fn fix_review_a_call_with_a_deposit_is_an_entry_for_all_its_tokens() {
    let (custody, env, _) = setup();
    let token = testkit::approve(&env, 1);
    let other = testkit::approve(&env, 2);
    set_limits(&env, |limits| limits.max_open_transfers_per_token = 4);
    let held: Vec<_> = (0..3)
        .map(|_| heap::reserve(Counted::withdrawal(token)))
        .collect();
    let busy = CommonError::TokenBusy { token: ledger(1) };
    assert_eq!(
        custody
            .admit(user(1), &[deposit_of(other, 2), withdrawal_of(token, 1)])
            .unwrap_err(),
        busy,
        "a wallet swap from `other` into `token` is an entry for `token` too"
    );
    assert_eq!(
        custody
            .admit(user(1), &[withdrawal_of(token, 1), deposit_of(other, 2)])
            .unwrap_err(),
        busy,
        "whatever the order of its openings"
    );
    assert!(custody.admit(user(1), &[withdrawal_of(token, 1)]).is_ok());
    assert!(custody
        .admit(user(1), &[withdrawal_of(other, 2), withdrawal_of(token, 1)])
        .is_ok());
    drop(held);
    assert!(custody
        .admit(user(1), &[deposit_of(other, 2), withdrawal_of(token, 1)])
        .is_ok());
}

/// A down ledger refuses every call that opens a transfer of its token, the executors of SNS
/// governance included, before any room or cap is counted. Calls that open no transfer of it
/// go on.
#[test]
fn fix_review_a_down_ledger_refuses_its_token_first() {
    let (custody, env, _) = setup();
    let token = testkit::approve(&env, 1);
    let other = testkit::approve(&env, 2);
    heap::close_switch(token, ledger(1));
    let down = CommonError::LedgerDown { token: ledger(1) };
    assert_eq!(
        custody
            .admit(user(1), &[withdrawal_of(other, 2), deposit_of(token, 1)])
            .unwrap_err(),
        down
    );
    assert_eq!(
        custody
            .admit_sns(GOVERNANCE, &[(token, ledger(1))])
            .unwrap_err(),
        down
    );
    assert_eq!(in_flight(&user(1)), (0, 0));
    assert!(custody.admit(user(1), &[withdrawal_of(other, 2)]).is_ok());
    assert!(custody.admit(user(1), &[]).is_ok());
    heap::reopen_switch(token);
    assert!(custody.admit(user(1), &[deposit_of(token, 1)]).is_ok());
}

/// A payer may have `max_in_flight_per_caller` open deposits of each token, 2 here, counting
/// those the call opens and those reserved while an allowance is read. Other tokens, other
/// payers and exits are not held back.
#[test]
fn admit_caps_the_open_deposits_of_each_payer_and_token() {
    let (custody, env, _) = setup();
    let token = testkit::approve(&env, 1);
    let other = testkit::approve(&env, 2);
    set_limits(&env, |limits| limits.max_in_flight_per_caller = 2);
    heap::opened(Counted::deposit(token, user(1)));
    let reserved = heap::reserve(Counted::deposit(token, user(1)));
    let capped = CommonError::TooManyInFlight;
    assert_eq!(
        custody.admit(user(1), &[deposit_of(token, 1)]).unwrap_err(),
        capped
    );
    assert!(custody.admit(user(1), &[deposit_of(other, 2)]).is_ok());
    assert!(custody.admit(user(2), &[deposit_of(token, 1)]).is_ok());
    assert!(custody.admit(user(1), &[withdrawal_of(token, 1)]).is_ok());
    let three = [deposit_of(other, 2); 3];
    assert_eq!(custody.admit(user(2), &three).unwrap_err(), capped);
    drop(reserved);
    assert!(custody.admit(user(1), &[deposit_of(token, 1)]).is_ok());
    heap::opened(Counted::withdrawal(token));
    assert_eq!(
        heap::open_deposits(user(1), token),
        1,
        "withdrawals are no deposits"
    );
}

#[test]
fn commits_follow_the_open_records_and_start_the_timer() {
    let (custody, env, _) = setup();
    let token = testkit::approve(&env, 1);
    let call = DepositCall {
        token,
        from: alice(),
        amount: 5,
        purpose: Purpose::Deposit,
        memo: deposit_memo(0),
        created_at_time: START,
    };
    let opening = read_state(|state| {
        let mut overlay = Overlay::new(&state.store);
        let id = overlay.alloc_transfer_id().unwrap();
        overlay.set_transfer(id, Some(call.record(id, EventId(0))));
        overlay.into_changes()
    });
    let kind = || EventKind::TransferStuck {
        transfer: TransferId(0),
    };
    assert!(env.timer_times().is_empty());
    custody.commit(kind(), opening).unwrap();
    let counts = || {
        (
            heap::open_count(token),
            heap::open_deposits(alice().owner, token),
            heap::stuck(alice().owner, token),
        )
    };
    assert_eq!(counts(), (1, 1, 0));
    assert_eq!(env.timer_times().len(), 1);
    // A commit that writes no record changes no count and schedules nothing more.
    custody.commit(kind(), Changes::default()).unwrap();
    custody.ensure_timer();
    assert_eq!(env.timer_times().len(), 1);
    // A deposit that goes Stuck leaves its token's room and its payer's open deposits for its
    // payer's Stuck records, and a commit that changes a record schedules nothing.
    let rewrite = |record: TransferRecord| {
        read_state(|state| {
            let mut overlay = Overlay::new(&state.store);
            overlay.set_transfer(TransferId(0), Some(record));
            overlay.into_changes()
        })
    };
    let open = call.record(TransferId(0), EventId(0));
    custody
        .commit(kind(), rewrite(open.after_stuck(None, START)))
        .unwrap();
    assert_eq!(counts(), (0, 0, 1));
    custody
        .commit(kind(), rewrite(open.after_stuck(None, START + 1)))
        .unwrap();
    assert_eq!(counts(), (0, 0, 1));
    assert_eq!(env.timer_times().len(), 1);
    let delete = read_state(|state| {
        let mut overlay = Overlay::new(&state.store);
        overlay.set_transfer(TransferId(0), None);
        overlay.into_changes()
    });
    custody.commit(kind(), delete).unwrap();
    assert_eq!(counts(), (0, 0, 0));
}

#[test]
fn a_commit_that_saves_waiting_calls_removes_them_in_the_same_step() {
    let (custody, env, _) = setup();
    let token = testkit::approve(&env, 1);
    let request = DepositRequest {
        token,
        from: alice(),
        amount: std::num::NonZeroU128::new(5).unwrap(),
        purpose: Purpose::Deposit,
    };
    let (first, _) = with_waiting(|waiting| waiting.add(&request, None, START)).unwrap();
    let (second, _) = with_waiting(|waiting| waiting.add(&request, None, START)).unwrap();
    heap::opened(Counted::deposit(token, alice().owner));
    heap::opened(Counted::deposit(token, alice().owner));
    let kind = || EventKind::TransferStuck {
        transfer: TransferId(0),
    };
    fail_commits(0, 1);
    assert_eq!(
        custody.commit_saving(kind(), Changes::default(), &[first]),
        Err(SaveError::Commit(CommitError::LogFull))
    );
    assert_eq!(waiting().len(), 2);
    // A call that no longer waits refuses the whole commit.
    let start = log_len();
    assert_eq!(
        custody.commit_saving(kind(), Changes::default(), &[first, 99]),
        Err(SaveError::NotWaiting(99))
    );
    assert_eq!((log_len(), waiting().len()), (start, 2));
    custody
        .commit_saving(kind(), Changes::default(), &[first])
        .unwrap();
    assert_eq!(waiting().len(), 1);
    assert_eq!(heap::open_count(token), 1);
    let shown = snapshot();
    assert_eq!(shown.waiting.len(), 1);
    assert_eq!(shown.waiting[0].0, second);
    assert_eq!(shown.open.get(&token), Some(&1));
    assert_eq!(shown.timer_at, None);
    // A damaged entry still waits: the call that saves it has the call in memory. Its
    // token is unknown, so the counts are counted again.
    with_waiting(|waiting| waiting.put_damaged(50));
    heap::opened(Counted::deposit(token, alice().owner));
    custody
        .commit_saving(kind(), Changes::default(), &[50])
        .unwrap();
    assert!(!with_waiting(|waiting| waiting.contains(50)));
    assert_eq!(heap::open_count(token), 1);
}

#[test]
fn the_canister_custody_builds_without_touching_the_ic() {
    let custody = ic();
    let _ = custody.env();
    let (custody, _, _) = setup();
    assert_eq!(custody.stale_after(), 110_000_000_000);
    assert_eq!(custody.timeout(), CallTimeout { seconds: 50 });
}

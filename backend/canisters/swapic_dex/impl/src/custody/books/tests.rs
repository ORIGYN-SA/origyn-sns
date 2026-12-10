use std::time::Duration;

use candid::Nat;
use icrc_ledger_types::icrc1::transfer::TransferError;
use swapic_dex_api_canister::WithdrawalStatus;
use swapic_dex_core::events::{Delivery, RefundReason};
use swapic_dex_core::journal::{
    deposit_memo, DepositCall, ErrorText, LedgerError, Purpose, RetryReason, TransferKind,
    TransferState, WithdrawalAmounts, DEDUP_WINDOW_NANOS,
};
use swapic_dex_core::store::StoreScan;
use swapic_dex_core::types::{LedgerKind, PauseState, TransferId};

use super::*;
use crate::custody::fail_commits;
use crate::custody::heap::{self, Held};
use crate::custody::testkit::*;
use crate::custody::withdrawals::{add_withdrawal, NewWithdrawal};
use crate::ledger::CallTimeout;
use crate::state::mutate_state;
use crate::testing::{add_pool, ledger, LedgerCall, TestEnv, TestLedger, START};

fn refused(error: LedgerError) -> LedgerReply {
    LedgerReply::Refused(error)
}

fn lost_reply() -> LedgerReply {
    LedgerReply::Unknown {
        message: ErrorText::new("the bounded wait ended"),
    }
}

fn rejected() -> LedgerReply {
    LedgerReply::Rejected {
        message: ErrorText::new("the ledger is stopped"),
    }
}

/// Writes a withdrawal of `amount` to bob, fee 10, paid from alice's balance, as a withdraw
/// call commits it.
fn open_withdrawal(custody: &TestCustody, token: TokenId, amount: u128) -> TransferRecord {
    let event = custody.next_event();
    let now = custody.env().now();
    let withdrawal = NewWithdrawal {
        token,
        to: bob(),
        owner: Owner::Account(alice()),
        amounts: WithdrawalAmounts { amount, fee: 10 },
        purpose: Purpose::Withdraw,
    };
    let (changes, record) = read_state(|state| {
        let mut overlay = Overlay::new(&state.store);
        overlay.sub_balance(&alice(), token, amount + 10).unwrap();
        let record = add_withdrawal(&mut overlay, &withdrawal, event, now).unwrap();
        (overlay.into_changes(), record)
    });
    let kind = EventKind::WithdrawStarted {
        transfer: record.id,
        token,
        from: alice(),
        to: bob(),
        amount,
        fee: 10,
    };
    custody.commit(kind, changes).unwrap();
    record
}

/// Writes alice's deposit of `amount` for `purpose` whose first answer was lost.
fn open_deposit(
    custody: &TestCustody,
    token: TokenId,
    amount: u128,
    purpose: Purpose,
) -> TransferRecord {
    let call = DepositCall {
        token,
        from: alice(),
        amount,
        purpose,
        memo: deposit_memo(0),
        created_at_time: START,
    };
    let event = custody.next_event();
    let (changes, record) = read_state(|state| {
        let mut overlay = Overlay::new(&state.store);
        let id = overlay.alloc_transfer_id().unwrap();
        let record = call.record(id, event).after_unknown(&lost_reply(), START);
        overlay.set_transfer(id, Some(record.clone()));
        (overlay.into_changes(), record)
    });
    let kind = EventKind::DepositStarted {
        transfer: record.id,
        token,
        from: alice(),
        amount,
        purpose,
        memo: call.memo,
        created_at_time: START,
        reply: lost_reply(),
    };
    custody.commit(kind, changes).unwrap();
    record
}

/// Settles `reply` for `record` as the call that holds the record does.
fn settle<L: LedgerClient + Clone + 'static>(
    custody: &Custody<TestEnv, L>,
    record: &TransferRecord,
    reply: &LedgerReply,
) -> Closing {
    let now = custody.env().now();
    let hold = heap::hold(Held::Transfer(record.id), now, custody.stale_after())
        .expect("no other call holds the record");
    run(custody.settle(record, reply, &hold))
}

/// The record after a lost answer, as stored.
fn lose(custody: &TestCustody, record: &TransferRecord) -> TransferRecord {
    let closing = settle(custody, record, &lost_reply());
    assert_eq!(closing, Closing::Open);
    only_record()
}

/// A funded alice and a withdrawal of 500 on a fresh ledger of `kind`.
fn withdrawal_on(kind: LedgerKind) -> (TestCustody, TestEnv, TestLedger, TokenId, TransferRecord) {
    let (custody, env, icrc) = setup();
    let token = approve_kind(&env, 1, kind);
    fund(&env, alice(), token, 1_000);
    let record = open_withdrawal(&custody, token, 500);
    (custody, env, icrc, token, record)
}

#[test]
fn an_executed_withdrawal_closes_on_both_ledger_kinds_after_any_answers() {
    for kind in [LedgerKind::Dfinity, LedgerKind::Other] {
        for (reply, block, duplicate) in [
            (LedgerReply::Executed { block_index: 7 }, 7, false),
            (refused(LedgerError::Duplicate { duplicate_of: 5 }), 5, true),
        ] {
            for after_lost in [false, true] {
                let reply = reply.clone();
                fresh(move || {
                    let (custody, _, _, token, record) = withdrawal_on(kind);
                    let record = if after_lost {
                        record.presumed_unknown()
                    } else {
                        record
                    };
                    let start = log_len();
                    let closing = settle(&custody, &record, &reply);
                    assert_eq!(
                        closing,
                        Closing::Executed {
                            block_index: block,
                            refund: None
                        }
                    );
                    assert!(records().is_empty());
                    assert_eq!(balance(alice(), token), 490);
                    let settled = EventKind::TransferSettled {
                        transfer: record.id,
                        block_index: block,
                        duplicate,
                    };
                    assert_eq!(events_since(start), vec![settled]);
                    assert!(changes_of(start).balances.is_empty());
                });
            }
        }
    }
}

#[test]
fn a_definite_refusal_of_a_first_answer_gives_amount_and_fee_back_on_both_kinds() {
    let failures = [
        refused(LedgerError::TemporarilyUnavailable),
        refused(LedgerError::GenericError {
            error_code: 3,
            message: ErrorText::new("no"),
        }),
        refused(LedgerError::BadBurn { min_burn_amount: 1 }),
        refused(LedgerError::InsufficientAllowance { allowance: 0 }),
        rejected(),
    ];
    for kind in [LedgerKind::Dfinity, LedgerKind::Other] {
        for reply in failures.clone() {
            fresh(move || {
                let (custody, _, _, token, record) = withdrawal_on(kind);
                let start = log_len();
                let closing = settle(&custody, &record, &reply);
                let cause = FailCause::Reply(reply);
                assert_eq!(closing, Closing::Failed(cause.clone()));
                assert_eq!(balance(alice(), token), 1_000);
                assert!(records().is_empty());
                let failed = EventKind::TransferFailed {
                    transfer: record.id,
                    cause,
                };
                assert_eq!(events_since(start), vec![failed]);
                assert!(!token_row(token).paused);
            });
        }
    }
}

#[test]
fn a_lost_first_answer_waits_on_dfinity_ledgers_and_is_stuck_on_others() {
    {
        let reply = lost_reply();
        let (custody, env, _, token, record) = withdrawal_on(LedgerKind::Dfinity);
        env.advance(std::time::Duration::from_secs(3));
        let start = log_len();
        let closing = settle(&custody, &record, &reply);
        assert_eq!(closing, Closing::Open);
        let stored = only_record();
        assert_eq!(stored.state, TransferState::Unknown { since: env.now() });
        assert_eq!((stored.attempts, stored.any_unknown), (1, true));
        assert_eq!(stored.last_error, Some(reply.describe()));
        let pending = EventKind::TransferPending {
            transfer: record.id,
            attempt: 1,
            reply: reply.clone(),
        };
        assert_eq!(events_since(start), vec![pending]);
        // A second loss keeps the time of the first.
        env.advance(std::time::Duration::from_secs(3));
        settle(&custody, &stored, &reply);
        let again = only_record();
        assert_eq!(again.state, stored.state);
        assert_eq!(again.attempts, 2);
        assert_eq!(balance(alice(), token), 490);
    }
    fresh(|| {
        let (custody, _, _, token, record) = withdrawal_on(LedgerKind::Other);
        let start = log_len();
        let closing = settle(&custody, &record, &lost_reply());
        assert_eq!(closing, Closing::Open);
        let stored = only_record();
        assert_eq!(stored.state, TransferState::Stuck { since: START });
        assert!(stored.any_unknown);
        let stuck = EventKind::TransferStuck {
            transfer: record.id,
        };
        assert_eq!(events_since(start), vec![stuck]);
        assert_eq!(balance(alice(), token), 490);
    });
}

#[test]
fn after_a_lost_answer_only_proof_closes_a_dfinity_withdrawal() {
    // (reply, still open, stuck)
    let cases = [
        (refused(LedgerError::TooOld), true, true),
        (
            refused(LedgerError::BadFee { expected_fee: 3 }),
            true,
            false,
        ),
        (rejected(), true, false),
        (refused(LedgerError::TemporarilyUnavailable), true, false),
        (
            refused(LedgerError::CreatedInFuture { ledger_time: 1 }),
            true,
            false,
        ),
        (
            refused(LedgerError::InsufficientFunds { balance: 0 }),
            false,
            false,
        ),
    ];
    for (reply, open, stuck) in cases {
        fresh(move || {
            let (custody, _, _, token, record) = withdrawal_on(LedgerKind::Dfinity);
            let lost = lose(&custody, &record);
            let closing = settle(&custody, &lost, &reply);
            if open {
                assert_eq!(closing, Closing::Open, "{reply:?}");
                let state = only_record().state;
                assert_eq!(
                    matches!(state, TransferState::Stuck { .. }),
                    stuck,
                    "{reply:?}"
                );
                assert_eq!(balance(alice(), token), 490);
            } else {
                assert_eq!(closing, Closing::Failed(FailCause::Reply(reply)));
                assert_eq!(balance(alice(), token), 1_000);
            }
        });
    }
}

#[test]
fn a_withdrawal_whose_answers_stay_lost_for_a_day_is_stuck() {
    let (custody, env, _, _, record) = withdrawal_on(LedgerKind::Dfinity);
    let lost = lose(&custody, &record);
    env.set_now(START + DEDUP_WINDOW_NANOS - 1);
    settle(&custody, &lost, &lost_reply());
    assert!(matches!(only_record().state, TransferState::Unknown { .. }));
    env.set_now(START + DEDUP_WINDOW_NANOS);
    let start = log_len();
    settle(&custody, &only_record(), &lost_reply());
    assert_eq!(
        only_record().state,
        TransferState::Stuck {
            since: START + DEDUP_WINDOW_NANOS
        }
    );
    assert_eq!(
        events_since(start),
        vec![EventKind::TransferStuck {
            transfer: record.id
        }]
    );
}

#[test]
fn on_other_ledgers_a_withdrawal_with_a_lost_answer_never_fails() {
    for reply in [
        refused(LedgerError::InsufficientFunds { balance: 0 }),
        refused(LedgerError::TooOld),
        rejected(),
        lost_reply(),
    ] {
        fresh(move || {
            let (custody, _, _, token, record) = withdrawal_on(LedgerKind::Other);
            let lost = record.presumed_unknown();
            let closing = settle(&custody, &lost, &reply);
            assert_eq!(closing, Closing::Open);
            assert!(matches!(only_record().state, TransferState::Stuck { .. }));
            assert_eq!(balance(alice(), token), 490);
        });
    }
}

#[test]
fn a_refused_time_rebuilds_the_withdrawal_once() {
    for (error, reason) in [
        (LedgerError::TooOld, RetryReason::TooOld),
        (
            LedgerError::CreatedInFuture { ledger_time: 4 },
            RetryReason::CreatedInFuture,
        ),
    ] {
        fresh(move || {
            let (custody, env, _, token, record) = withdrawal_on(LedgerKind::Dfinity);
            env.advance(std::time::Duration::from_secs(5));
            let now = env.now();
            let start = log_len();
            let reply = refused(error);
            let Closing::Resend(rebuilt) = settle(&custody, &record, &reply) else {
                panic!("a refused time sends the call again");
            };
            assert_eq!(rebuilt.created_at_time, now);
            assert_eq!(rebuilt.state, TransferState::InFlight { since: now });
            assert_eq!((rebuilt.attempts, rebuilt.memo), (1, record.memo));
            assert_eq!(only_record(), rebuilt);
            let retried = EventKind::TransferRetried {
                transfer: record.id,
                reason,
                created_at_time: now,
            };
            assert_eq!(events_since(start), vec![retried]);
            // The rebuilt call gets no second rebuild.
            let closing = settle(&custody, &rebuilt, &reply);
            assert_eq!(closing, Closing::Failed(FailCause::Reply(reply)));
            assert_eq!(balance(alice(), token), 1_000);
        });
    }
}

#[test]
fn hardening_9_insufficient_funds_gives_the_withdrawal_back_and_pauses_the_token_once() {
    for kind in [LedgerKind::Dfinity, LedgerKind::Other] {
        fresh(move || {
            let (custody, env, _, token, record) = withdrawal_on(kind);
            let other = approve_kind(&env, 2, kind);
            let second = open_withdrawal(&custody, token, 100);
            let start = log_len();
            let reply = refused(LedgerError::InsufficientFunds { balance: 3 });
            let closing = settle(&custody, &record, &reply);
            assert_eq!(closing, Closing::Failed(FailCause::Reply(reply.clone())));
            assert_eq!(balance(alice(), token), 1_000 - 110);
            let expected = vec![
                EventKind::TransferFailed {
                    transfer: record.id,
                    cause: FailCause::Reply(reply.clone()),
                },
                EventKind::TokenPauseChanged {
                    token,
                    paused: true,
                    by: TokenPauseBy::Dex {
                        transfer: record.id,
                    },
                },
            ];
            assert_eq!(events_since(start), expected);
            // Only that token stops: the switches and every other token keep running.
            assert!(token_row(token).paused);
            assert_eq!(
                token_row(token).paused_by,
                Some(TokenPauseBy::Dex {
                    transfer: record.id
                })
            );
            assert!(!token_row(other).paused);
            assert_eq!(config().paused, PauseState::default());
            // Already paused: the next refusal pauses nothing again.
            let start = log_len();
            settle(&custody, &second, &reply);
            assert_eq!(events_since(start).len(), 1);
            assert_eq!(balance(alice(), token), 1_000);
        });
    }
}

#[test]
fn finding_10_badfee_rereads_fee_and_stores_the_fee_it_read() {
    for kind in [LedgerKind::Dfinity, LedgerKind::Other] {
        fresh(move || {
            let (custody, _, icrc, token, record) = withdrawal_on(kind);
            icrc.reply_fee(LedgerOutcome::Ok(Nat::from(15u8)));
            let start = log_len();
            // The fee the error names is never used.
            let reply = refused(LedgerError::BadFee { expected_fee: 0 });
            let closing = settle(&custody, &record, &reply);
            let cause = FailCause::FeeChanged {
                old_fee: 10,
                new_fee: Some(15),
            };
            assert_eq!(closing, Closing::Failed(cause.clone()));
            assert_eq!(token_row(token).fee, 15);
            assert_eq!(balance(alice(), token), 1_000);
            let expected = vec![
                EventKind::TokenFeeUpdated {
                    token,
                    old_fee: 10,
                    new_fee: 15,
                    by: TokenFeeBy::Dex,
                },
                EventKind::TransferFailed {
                    transfer: record.id,
                    cause,
                },
            ];
            assert_eq!(events_since(start), expected);
        });
    }
}

#[test]
fn a_slow_fee_read_after_badfee_keeps_the_timer_off_the_withdrawal() {
    let (_, env, icrc, token, record) = withdrawal_on(LedgerKind::Dfinity);
    let ledger = FeeHoldLedger::new(icrc.clone());
    let custody = Custody::new(env.clone(), ledger.clone());
    let answer = icrc.hold_transfer();
    let mut sending = {
        let custody = custody.clone();
        start(async move { custody.send_withdrawal(record, &token_row(token)).await })
    };
    // BadFee comes after 110 seconds, and the fee read then hangs.
    env.advance(Duration::from_secs(110));
    let fee = ledger.hold_fee();
    let bad_fee = || {
        refusal(TransferError::BadFee {
            expected_fee: Nat::from(0u8),
        })
    };
    answer.send(bad_fee()).unwrap();
    assert!(sending.poll().is_none());
    // At 190 seconds the settle timer finds the withdrawal still held and sends nothing.
    // Were it to send the call again, these would be the answers.
    icrc.reply_transfer(bad_fee());
    icrc.reply_fee(LedgerOutcome::Ok(Nat::from(15u8)));
    env.advance(Duration::from_secs(80));
    env.run_due_timers();
    fee.send(LedgerOutcome::Ok(Nat::from(15u8))).unwrap();
    assert!(matches!(
        sending.poll(),
        Some(WithdrawalStatus::FeeChanged { .. })
    ));
    let sent = icrc
        .calls()
        .iter()
        .filter(|call| matches!(call, LedgerCall::Transfer { .. }))
        .count();
    assert_eq!(sent, 1, "the timer sent nothing");
    assert_eq!(
        balance(alice(), token),
        1_000,
        "amount and fee came back once"
    );
    assert!(records().is_empty());
}

#[test]
fn a_withdrawal_closed_during_the_fee_read_gets_no_second_refund() {
    let (plain, env, icrc, token, record) = withdrawal_on(LedgerKind::Dfinity);
    let ledger = FeeHoldLedger::new(icrc);
    let custody = Custody::new(env.clone(), ledger.clone());
    let fee = ledger.hold_fee();
    let mut first = {
        let (custody, record) = (custody.clone(), record.clone());
        start(async move {
            let now = custody.env().now();
            let hold = heap::hold(Held::Transfer(record.id), now, custody.stale_after()).unwrap();
            let reply = refused(LedgerError::BadFee { expected_fee: 0 });
            custody.settle(&record, &reply, &hold).await
        })
    };
    // The fee read outlasts its hold, and another call closes the record meanwhile.
    env.advance(Duration::from_secs(181));
    let executed = LedgerReply::Executed { block_index: 3 };
    assert!(matches!(
        settle(&plain, &record, &executed),
        Closing::Executed { .. }
    ));
    fee.send(LedgerOutcome::Ok(Nat::from(15u8))).unwrap();
    assert_eq!(first.poll(), Some(Closing::Open));
    assert_eq!(
        balance(alice(), token),
        490,
        "the executed withdrawal gives nothing back"
    );
    assert!(records().is_empty());
}

#[test]
fn a_record_closed_or_changed_since_it_was_read_does_not_close_again() {
    let (custody, _, _, token, record) = withdrawal_on(LedgerKind::Dfinity);
    read_state(|state| {
        let store = &state.store;
        assert!(super::closing_changes(store, &record, false).is_ok());
        // The settle timer's copy counts its last answer as lost only in memory.
        assert!(super::closing_changes(store, &record.presumed_unknown(), false).is_ok());
        let changed = record.after_unknown(&lost_reply(), START);
        assert_eq!(
            super::closing_changes(store, &changed, false),
            Err(NotClosed::Changed)
        );
        let gone = TransferRecord {
            id: TransferId(99),
            ..record.clone()
        };
        assert_eq!(
            super::closing_changes(store, &gone, false),
            Err(NotClosed::Changed)
        );
    });
    // An answer to a copy read before another call wrote the record leaves it untouched.
    let stored = lose(&custody, &record);
    let start = log_len();
    let reply = refused(LedgerError::InsufficientFunds { balance: 3 });
    assert_eq!(settle(&custody, &record, &reply), Closing::Open);
    assert_eq!(log_len(), start);
    assert_eq!(only_record(), stored);
    assert_eq!(balance(alice(), token), 490);
}

#[test]
fn a_fee_that_cannot_be_read_or_did_not_change_is_not_stored() {
    // (the answer to the fee read, the fee read back)
    let cases = [
        (lost(), None),
        (
            LedgerOutcome::Ok(Nat::from(u128::MAX) + Nat::from(1u8)),
            None,
        ),
        (LedgerOutcome::Ok(Nat::from(10u8)), Some(10)),
    ];
    for (outcome, new_fee) in cases {
        fresh(move || {
            let (custody, _, icrc, token, record) = withdrawal_on(LedgerKind::Dfinity);
            icrc.reply_fee(outcome);
            let start = log_len();
            let reply = refused(LedgerError::BadFee { expected_fee: 99 });
            let closing = settle(&custody, &record, &reply);
            let cause = FailCause::FeeChanged {
                old_fee: 10,
                new_fee,
            };
            assert_eq!(closing, Closing::Failed(cause));
            assert_eq!(token_row(token).fee, 10);
            assert_eq!(events_since(start).len(), 1, "only the failure is written");
        });
    }
}

#[test]
fn hardening_28_a_fee_refresh_writes_only_the_token_row_and_touches_no_pool() {
    let (custody, env, icrc) = setup();
    let token = approve(&env, 1);
    let other = approve(&env, 2);
    mutate_state(|state| {
        add_pool(state, &env, (token, other), 500, 10);
        add_pool(state, &env, (token, other), 3_000, 60);
        add_pool(state, &env, (token, other), 10_000, 200);
    });
    fund(&env, alice(), token, 1_000);
    let record = open_withdrawal(&custody, token, 500);
    let pools = read_state(|state| state.store.scan_pools());
    icrc.reply_fee(LedgerOutcome::Ok(Nat::from(15u8)));
    let start = log_len();
    let reply = refused(LedgerError::BadFee { expected_fee: 20 });
    let before = token_row(token);
    settle(&custody, &record, &reply);
    let expected = Changes {
        tokens: vec![(token, TokenInfo { fee: 15, ..before })],
        ..Changes::default()
    };
    assert_eq!(changes_of(start), expected);
    let failed = changes_of(start + 1);
    assert!(failed.pools.is_empty() && failed.tokens.is_empty() && failed.ticks.is_empty());
    assert_eq!(read_state(|state| state.store.scan_pools()), pools);
    assert_eq!(token_row(other).fee, 10);
    let timeout = CallTimeout { seconds: 120 };
    assert_eq!(
        icrc.calls(),
        vec![LedgerCall::Fee {
            ledger: ledger(1),
            timeout
        }]
    );
}

#[test]
fn an_executed_deposit_record_credits_its_payer() {
    for (reply, block, duplicate) in [
        (LedgerReply::Executed { block_index: 8 }, 8, false),
        (refused(LedgerError::Duplicate { duplicate_of: 6 }), 6, true),
    ] {
        fresh(move || {
            let (custody, env, _) = setup();
            let token = approve(&env, 1);
            let record = open_deposit(&custody, token, 300, Purpose::Deposit);
            let start = log_len();
            let closing = settle(&custody, &record, &reply);
            assert_eq!(
                closing,
                Closing::Executed {
                    block_index: block,
                    refund: None
                }
            );
            assert_eq!(balance(alice(), token), 300);
            assert!(records().is_empty());
            let settled = EventKind::TransferSettled {
                transfer: record.id,
                block_index: block,
                duplicate,
            };
            assert_eq!(events_since(start), vec![settled]);
            assert_log_reruns();
        });
    }
}

#[test]
fn a_late_swap_or_liquidity_deposit_goes_back_to_its_wallet() {
    for purpose in [Purpose::Swap, Purpose::AddLiquidity] {
        fresh(move || {
            let (custody, env, _) = setup();
            let token = approve(&env, 1);
            let record = open_deposit(&custody, token, 300, purpose);
            let start = log_len();
            let reply = LedgerReply::Executed { block_index: 9 };
            let Closing::Executed {
                block_index: 9,
                refund: Some(refund),
            } = settle(&custody, &record, &reply)
            else {
                panic!("a late deposit is sent back");
            };
            assert_eq!(refund.kind, TransferKind::Withdrawal { to: alice() });
            assert_eq!((refund.amount, refund.fee), (290, Some(10)));
            assert_eq!(
                (refund.purpose, refund.owner),
                (Purpose::Refund, Owner::Account(alice()))
            );
            assert_eq!(only_record(), refund);
            // The deposit's tokens go straight into the refund: no balance changes.
            assert_eq!(balance(alice(), token), 0);
            assert!(changes_of(start).balances.is_empty());
            let refunded = EventKind::DepositRefunded {
                purpose,
                reason: RefundReason::LateSettle {
                    transfer: record.id,
                    block_index: 9,
                    duplicate: false,
                },
                refunds: vec![Delivery::Wallet {
                    transfer: refund.id,
                    to: alice(),
                    token,
                    amount: 290,
                    fee: 10,
                }],
                deposits: Vec::new(),
            };
            assert_eq!(events_since(start), vec![refunded]);
            assert_log_reruns();
        });
    }
}

#[test]
fn a_late_deposit_follows_its_token_row_as_it_is_after_the_answer() {
    for case in ["paused", "fee"] {
        fresh(move || {
            let (custody, env, icrc) = setup();
            let token = approve(&env, 1);
            open_deposit(&custody, token, 300, Purpose::Swap);
            // The settle timer sends the lost swap deposit again, and the token row changes
            // while the call is out.
            let resend = icrc.hold_transfer_from();
            env.advance(Duration::from_secs(181));
            env.run_due_timers();
            if case == "paused" {
                pause_token(&env, token, true);
            } else {
                custody.update_fee(token, 15);
            }
            icrc.reply_transfer(executed_at(9));
            let start = log_len();
            resend.send(executed_at(4)).unwrap();
            env.run_started();
            let EventKind::DepositRefunded { refunds, .. } = &events_since(start)[0] else {
                panic!("{case}: the late deposit is refunded");
            };
            let sent = icrc
                .calls()
                .iter()
                .filter(|call| matches!(call, LedgerCall::Transfer { .. }))
                .count();
            if case == "paused" {
                let kept = Delivery::DexBalance {
                    account: alice(),
                    token,
                    amount: 300,
                };
                assert_eq!(refunds, &vec![kept]);
                assert_eq!(sent, 0, "nothing goes to a paused token's ledger");
                assert_eq!(balance(alice(), token), 300);
            } else {
                let [Delivery::Wallet { amount, fee, .. }] = refunds[..] else {
                    panic!("the deposit goes back to its wallet");
                };
                assert_eq!(
                    (amount, fee, sent),
                    (285, 15, 1),
                    "the fee read after the answer"
                );
            }
            assert_log_reruns();
        });
    }
}

#[test]
fn a_late_deposit_that_cannot_go_back_stays_in_the_payer_balance() {
    // (amount, withdrawals paused, token paused)
    for (amount, withdrawals, token_paused) in
        [(10, false, false), (300, true, false), (300, false, true)]
    {
        fresh(move || {
            let (custody, env, _) = setup();
            let token = approve(&env, 1);
            let record = open_deposit(&custody, token, amount, Purpose::Swap);
            set_paused(
                &env,
                PauseState {
                    withdrawals,
                    ..PauseState::default()
                },
            );
            pause_token(&env, token, token_paused);
            let start = log_len();
            let reply = refused(LedgerError::Duplicate { duplicate_of: 4 });
            let closing = settle(&custody, &record, &reply);
            assert_eq!(
                closing,
                Closing::Executed {
                    block_index: 4,
                    refund: None
                }
            );
            assert_eq!(balance(alice(), token), amount);
            assert!(records().is_empty());
            let refunded = EventKind::DepositRefunded {
                purpose: Purpose::Swap,
                reason: RefundReason::LateSettle {
                    transfer: record.id,
                    block_index: 4,
                    duplicate: true,
                },
                refunds: vec![Delivery::DexBalance {
                    account: alice(),
                    token,
                    amount,
                }],
                deposits: Vec::new(),
            };
            assert_eq!(events_since(start), vec![refunded]);
            assert_log_reruns();
        });
    }
}

#[test]
fn a_deposit_proven_not_executed_closes_without_credit() {
    for reply in [
        refused(LedgerError::InsufficientAllowance { allowance: 1 }),
        refused(LedgerError::InsufficientFunds { balance: 1 }),
    ] {
        fresh(move || {
            let (custody, env, _) = setup();
            let token = approve(&env, 1);
            let record = open_deposit(&custody, token, 300, Purpose::Deposit);
            let closing = settle(&custody, &record, &reply);
            assert_eq!(closing, Closing::Failed(FailCause::Reply(reply)));
            assert_eq!(balance(alice(), token), 0);
            assert!(records().is_empty());
            // Only a withdrawal refused for lack of funds pauses its token.
            assert!(!token_row(token).paused);
        });
    }
}

#[test]
fn hardening_37_a_credit_that_does_not_fit_leaves_the_record_stuck() {
    // A landed deposit whose payer's balance filled up meanwhile.
    let (custody, env, _) = setup();
    let token = approve(&env, 1);
    let record = open_deposit(&custody, token, 300, Purpose::Deposit);
    fund(&env, alice(), token, u128::MAX - 299);
    let start = log_len();
    let reply = LedgerReply::Executed { block_index: 1 };
    let closing = settle(&custody, &record, &reply);
    assert_eq!(closing, Closing::Open);
    let stuck = only_record();
    assert!(matches!(stuck.state, TransferState::Stuck { .. }));
    assert_eq!(balance(alice(), token), u128::MAX - 299);
    let marked = EventKind::TransferStuck {
        transfer: record.id,
    };
    assert_eq!(events_since(start), vec![marked]);
    // A withdrawal refused while its owner's balance filled up.
    fresh(|| {
        let (custody, env, _, token, record) = withdrawal_on(LedgerKind::Dfinity);
        fund(&env, alice(), token, u128::MAX - 490);
        let reply = refused(LedgerError::TemporarilyUnavailable);
        let closing = settle(&custody, &record, &reply);
        assert_eq!(closing, Closing::Open);
        assert!(matches!(only_record().state, TransferState::Stuck { .. }));
        assert_eq!(balance(alice(), token), u128::MAX);
    });
}

#[test]
fn a_record_settled_already_stays_untouched() {
    let (custody, _, _, token, record) = withdrawal_on(LedgerKind::Dfinity);
    let reply = LedgerReply::Executed { block_index: 2 };
    settle(&custody, &record, &reply);
    let start = log_len();
    let again = settle(&custody, &record, &reply);
    assert_eq!(again, Closing::Open);
    assert_eq!(log_len(), start);
    assert_eq!(balance(alice(), token), 490);
}

#[test]
fn a_failed_commit_leaves_the_record_as_it_was() {
    let replies = [
        lost_reply(),
        refused(LedgerError::TooOld),
        LedgerReply::Executed { block_index: 3 },
        refused(LedgerError::TemporarilyUnavailable),
    ];
    for reply in replies {
        fresh(move || {
            let (custody, _, _, token, record) = withdrawal_on(LedgerKind::Dfinity);
            let start = log_len();
            fail_commits(0, 1);
            let closing = settle(&custody, &record, &reply);
            assert_eq!(closing, Closing::Open, "{reply:?}");
            assert_eq!(only_record(), record);
            assert_eq!(log_len(), start);
            assert_eq!(balance(alice(), token), 490);
        });
    }
    // A late deposit whose refund cannot be saved.
    fresh(|| {
        let (custody, env, _) = setup();
        let token = approve(&env, 1);
        let record = open_deposit(&custody, token, 300, Purpose::Swap);
        fail_commits(0, 1);
        let reply = LedgerReply::Executed { block_index: 3 };
        let closing = settle(&custody, &record, &reply);
        assert_eq!(closing, Closing::Open);
        assert_eq!(only_record(), record);
    });
}

#[test]
fn a_pause_or_fee_that_cannot_be_saved_still_settles_the_withdrawal() {
    let (custody, _, _, token, record) = withdrawal_on(LedgerKind::Dfinity);
    fail_commits(1, 1);
    let reply = refused(LedgerError::InsufficientFunds { balance: 0 });
    let closing = settle(&custody, &record, &reply);
    assert_eq!(closing, Closing::Failed(FailCause::Reply(reply)));
    assert!(!token_row(token).paused);
    assert_eq!(balance(alice(), token), 1_000);
    fresh(|| {
        let (custody, _, icrc, token, record) = withdrawal_on(LedgerKind::Dfinity);
        icrc.reply_fee(LedgerOutcome::Ok(Nat::from(15u8)));
        fail_commits(0, 1);
        let reply = refused(LedgerError::BadFee { expected_fee: 15 });
        let closing = settle(&custody, &record, &reply);
        let cause = FailCause::FeeChanged {
            old_fee: 10,
            new_fee: Some(15),
        };
        assert_eq!(closing, Closing::Failed(cause));
        assert_eq!(token_row(token).fee, 10);
        assert_eq!(balance(alice(), token), 1_000);
    });
}

#[test]
fn the_closing_credit_follows_the_record_kind_and_the_answer() {
    let (custody, env, _) = setup();
    let token = approve(&env, 1);
    fund(&env, alice(), token, 1_000);
    let withdrawal = open_withdrawal(&custody, token, 500);
    let deposit = open_deposit(&custody, token, 300, Purpose::Deposit);
    let protocol = TransferRecord {
        id: TransferId(99),
        owner: Owner::Protocol,
        ..withdrawal.clone()
    };
    read_state(|state| {
        let store = &state.store;
        let back = super::deletion_changes(store, &withdrawal, false).unwrap();
        assert_eq!(back.balances, vec![(alice(), token, 1_000)]);
        let none = super::deletion_changes(store, &withdrawal, true).unwrap();
        assert!(none.balances.is_empty());
        let credit = super::deletion_changes(store, &deposit, true).unwrap();
        assert_eq!(credit.balances, vec![(alice(), token, 790)]);
        let nothing = super::deletion_changes(store, &deposit, false).unwrap();
        assert!(nothing.balances.is_empty());
        let fees = super::deletion_changes(store, &protocol, false).unwrap();
        assert_eq!(fees.protocol_fees, vec![(token, 510)]);
        let huge = TransferRecord {
            amount: u128::MAX,
            ..withdrawal.clone()
        };
        assert_eq!(super::deletion_changes(store, &huge, false), None);
    });
    assert_eq!(protocol_fees(token), 0);
}

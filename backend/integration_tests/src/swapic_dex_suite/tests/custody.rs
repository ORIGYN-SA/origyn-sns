//! Deposits and withdrawals against the fake ledger, the real ICRC ledger and the real ICP
//! ledger: every subaccount and recipient, every answer a ledger can give to a first call and
//! to a resend after a lost answer, both ledger kinds, traps after the call, the settle timer,
//! the pause switches and the caps.

use std::collections::BTreeMap;

use candid::{Nat, Principal};
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc1::transfer::TransferError;
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
use swapic_dex_api_canister::deposit::{self, DepositError};
use swapic_dex_api_canister::withdraw::WithdrawError;
use swapic_dex_api_canister::{CommonError, LedgerKind, Limits, PauseState, PauseSwitch};
use swapic_dex_core::events::EventKind;

use crate::swapic_dex_suite::setup::custody::{
    alice, bob, carol, default_limits, open_status, sub, user, wire, with_custody,
    with_custody_limits, CustodyEnv, Open, Token, FAKE_FEE, REAL_FEE, SETTLE_SECONDS,
    TIMEOUT_SECONDS,
};
use crate::swapic_dex_suite::setup::fake_ledger::{FakeLedger, Method, Misbehaviour};
use crate::swapic_dex_suite::setup::ledgers::{self, LedgerCode};

#[test]
fn pocket_ic_ends_a_held_ledger_call_with_sys_unknown_once_the_bounded_wait_ends() {
    with_custody(|c| {
        let fake = c.fake_ledger(c.fake);
        c.ready_to_deposit(c.fake, alice(), 500);
        fake.hold_next(1);

        let call = c.submit_deposit(alice(), c.fake, 500);
        c.rounds(10);
        // The ledger executed the deposit and holds its reply: the DEX still waits.
        assert!(!c.finished(&call));
        assert_eq!(c.wallet(c.fake, alice()), 0);
        assert_eq!(c.dex_wallet(c.fake), 500);
        c.advance(TIMEOUT_SECONDS - 2);
        assert!(!c.finished(&call));

        // Past the timeout the IC ends the wait with SysUnknown (reject code 6), while the
        // ledger still holds its reply.
        c.advance(3);
        let reply: deposit::Response = c.outcome(call);
        let id = CustodyEnv::pending_deposit(reply);
        let record = c.transfer(id).unwrap();
        assert_eq!(open_status(&record), Open::Pending);
        let error = record.last_error.unwrap();
        assert!(
            error.contains("call rejected: 6 - Call deadline has expired."),
            "{error}"
        );

        // A wait that ran out closes the token until the ledger answers the settle timer's
        // fee read: a new deposit is refused at once.
        assert_eq!(
            c.deposit(alice(), c.fake, 500),
            Err(DepositError::Rejected(CommonError::LedgerDown {
                token: c.fake.ledger
            }))
        );
        // The late reply goes nowhere. The first settle run's fee read opens the token; the
        // next run sends the call again, the ledger answers Duplicate, and the deposit is
        // credited once.
        fake.release();
        c.rounds(5);
        c.run_settle_timer();
        assert_eq!(c.balance(alice(), c.fake), 0);
        c.run_settle_timer();
        assert_eq!(c.balance(alice(), c.fake), 500);
        assert!(c.transfers().is_empty());
        assert_eq!(c.dex_wallet(c.fake), 500);
        let sent = fake.received_through(Method::TransferFrom);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].arg, sent[1].arg);
    });
}

#[test]
fn deposits_and_withdrawals_work_from_every_subaccount_to_every_recipient() {
    with_custody(|c| {
        let token = c.icrc;
        let sources = [alice(), sub(user(1), 7)];
        let recipients = [
            None,
            Some(sub(user(1), 9)),
            Some(bob()),
            Some(sub(user(2), 4)),
        ];
        for from in sources {
            c.deposit_ok(token, from, 1_000_000);
            assert_eq!(c.balance(from, token), 1_000_000);
            assert_eq!(c.wallet(token, from), 0);
        }

        let mut paid: BTreeMap<Account, u128> = BTreeMap::new();
        for from in sources {
            for to in recipients {
                CustodyEnv::completed_block(&c.withdraw(from, token, 100_000, to));
                *paid.entry(to.unwrap_or(from)).or_default() += 100_000;
            }
            assert_eq!(c.balance(from, token), 1_000_000 - 4 * (100_000 + REAL_FEE));
        }
        for (account, amount) in paid {
            assert_eq!(c.wallet(token, account), amount);
        }
        // A recipient gets tokens in its wallet, never a DEX balance.
        for to in recipients.into_iter().flatten() {
            assert_eq!(c.balance(to, token), 0);
        }
    });
}

fn as_transfer_from(error: &TransferError) -> TransferFromError {
    match error.clone() {
        TransferError::BadFee { expected_fee } => TransferFromError::BadFee { expected_fee },
        TransferError::BadBurn { min_burn_amount } => {
            TransferFromError::BadBurn { min_burn_amount }
        }
        TransferError::InsufficientFunds { balance } => {
            TransferFromError::InsufficientFunds { balance }
        }
        TransferError::TooOld => TransferFromError::TooOld,
        TransferError::CreatedInFuture { ledger_time } => {
            TransferFromError::CreatedInFuture { ledger_time }
        }
        TransferError::TemporarilyUnavailable => TransferFromError::TemporarilyUnavailable,
        TransferError::Duplicate { duplicate_of } => TransferFromError::Duplicate { duplicate_of },
        TransferError::GenericError {
            error_code,
            message,
        } => TransferFromError::GenericError {
            error_code,
            message,
        },
    }
}

/// A ledger refusal and the number of calls that refuse in a row.
fn first_refusals() -> Vec<(TransferError, u32)> {
    vec![
        (
            TransferError::BadBurn {
                min_burn_amount: Nat::from(10u8),
            },
            1,
        ),
        (TransferError::TooOld, 2),
        (TransferError::CreatedInFuture { ledger_time: 5 }, 2),
        (TransferError::TemporarilyUnavailable, 1),
        (
            TransferError::GenericError {
                error_code: Nat::from(7u8),
                message: "not now".to_string(),
            },
            1,
        ),
    ]
}

#[test]
fn a_withdrawal_settles_by_its_first_answer_on_a_dfinity_ledger() {
    with_custody(|c| {
        let token = c.fake;
        let fake = c.fake_ledger(token);
        c.deposit_ok(token, alice(), 1_000_000);

        // A refusal: the tokens are back in the caller's DEX balance, never the recipient's.
        // TooOld and CreatedInFuture are sent once more with a new time first.
        for (error, count) in first_refusals() {
            let calls = fake.received().len();
            fake.fail_next(Method::Transfer, as_transfer_from(&error), count);
            assert_eq!(
                c.withdraw(alice(), token, 1_000, Some(bob())),
                Err(WithdrawError::WithdrawFailed(error))
            );
            assert_eq!(fake.received().len(), calls + count as usize);
            assert_eq!(c.balance(alice(), token), 1_000_000);
            assert_eq!(c.balance(bob(), token), 0);
            assert_eq!(c.wallet(token, bob()), 0);
            assert!(c.transfers().is_empty());
        }

        // A trap: the DEX cannot tell that nothing ran, so the withdrawal waits as after a
        // lost answer, and the token closes until the ledger answers the settle timer's fee
        // read. The resend then runs it, once.
        fake.misbehave_next(Method::Transfer, Misbehaviour::Trap, 1);
        let trapped = CustodyEnv::pending_withdrawal(c.withdraw(alice(), token, 1_000, None));
        assert_eq!(
            c.withdraw(alice(), token, 1_000, None),
            Err(WithdrawError::Rejected(CommonError::LedgerDown {
                token: token.ledger
            }))
        );
        assert_eq!(c.balance(alice(), token), 1_000_000 - (1_000 + FAKE_FEE));
        c.run_settle_timer();
        assert_eq!(c.status_of(trapped), Open::Pending);
        c.run_settle_timer();
        assert_eq!(c.transfer(trapped), None);
        assert_eq!(c.wallet(token, alice()), 1_000);

        // TooOld once, answered 5 seconds late: sent again with a new time, and it completes.
        fake.fail_next(Method::Transfer, TransferFromError::TooOld, 1);
        fake.hold_next(1);
        let calls = fake.received().len();
        let call = c.submit_withdraw(alice(), token, 1_000, Some(bob()));
        c.rounds(3);
        assert_eq!(fake.received().len(), calls + 1);
        c.advance(5);
        fake.release();
        CustodyEnv::completed_block(&c.outcome(call));
        let sent = &fake.received()[calls..];
        assert_eq!(sent.len(), 2);
        let first = sent[0].created_at_time().expect("the DEX sets the time");
        let second = sent[1].created_at_time().expect("the DEX sets the time");
        assert!(second >= first + 5_000_000_000, "{first} then {second}");
        assert_eq!(c.wallet(token, bob()), 1_000);

        // A lost answer: pending, then completed once by the settle timer, in the run after
        // the one whose fee read opened the token again.
        let id = c.lost_withdrawal(alice(), token, 1_000);
        assert_eq!(c.status_of(id), Open::Pending);
        c.run_settle_timer();
        assert_eq!(c.status_of(id), Open::Pending);
        c.run_settle_timer();
        assert!(c.transfers().is_empty());
        assert_eq!(c.wallet(token, alice()), 2_000);
        assert_eq!(
            c.balance(alice(), token),
            1_000_000 - 3 * (1_000 + FAKE_FEE)
        );
    });
}

#[test]
fn a_deposit_settles_by_its_first_answer_on_a_dfinity_ledger() {
    with_custody(|c| {
        let token = c.fake;
        let fake = c.fake_ledger(token);
        c.mint(token, alice(), 1_000_000);
        c.approve_dex(token, alice(), 1_000_000);
        let wallet = c.wallet(token, alice());

        let mut refusals: Vec<(TransferFromError, u32)> = first_refusals()
            .iter()
            .map(|(error, count)| (as_transfer_from(error), *count))
            .collect();
        refusals.extend([
            (
                TransferFromError::BadFee {
                    expected_fee: Nat::from(10u8),
                },
                1,
            ),
            (
                TransferFromError::InsufficientFunds {
                    balance: Nat::from(3u8),
                },
                1,
            ),
            (
                TransferFromError::InsufficientAllowance {
                    allowance: Nat::from(3u8),
                },
                1,
            ),
        ]);
        for (error, count) in refusals {
            let calls = fake.received().len();
            let events = c.event_count();
            fake.fail_next(Method::TransferFrom, error.clone(), count);
            assert_eq!(
                c.deposit(alice(), token, 1_000),
                Err(DepositError::DepositFailed(error))
            );
            assert_eq!(fake.received().len(), calls + count as usize);
            // A refused deposit leaves no trace.
            assert_eq!(c.event_count(), events);
            assert!(c.transfers().is_empty());
        }

        // A trap: the DEX cannot tell that nothing ran, so the deposit waits as after a lost
        // answer, and the token closes until the ledger answers the settle timer's fee read.
        // The resend then lands it, once.
        fake.misbehave_next(Method::TransferFrom, Misbehaviour::Trap, 1);
        let trapped = CustodyEnv::pending_deposit(c.deposit(alice(), token, 1_000));
        assert_eq!(
            c.deposit(alice(), token, 1_000),
            Err(DepositError::Rejected(CommonError::LedgerDown {
                token: token.ledger
            }))
        );
        assert_eq!(c.wallet(token, alice()), wallet);
        assert_eq!(c.balance(alice(), token), 0);
        c.run_settle_timer();
        assert_eq!(c.status_of(trapped), Open::Pending);
        c.run_settle_timer();
        assert_eq!(c.transfer(trapped), None);
        assert_eq!(c.balance(alice(), token), 1_000);
        assert_eq!(c.wallet(token, alice()), wallet - (1_000 + FAKE_FEE));

        // TooOld once: sent again with a new time, and it lands.
        fake.fail_next(Method::TransferFrom, TransferFromError::TooOld, 1);
        let reply = c.deposit(alice(), token, 1_000);
        assert!(reply.is_ok(), "{reply:?}");

        // A lost answer: pending, then credited once by the settle timer, in the run after the
        // one whose fee read opened the token again.
        let id = c.lost_deposit(alice(), token, 1_000);
        assert_eq!(c.status_of(id), Open::Pending);
        c.run_settle_timer();
        assert_eq!(c.status_of(id), Open::Pending);
        c.run_settle_timer();
        assert!(c.transfers().is_empty());
        assert_eq!(c.balance(alice(), token), 3_000);
        assert_eq!(c.wallet(token, alice()), wallet - 3 * (1_000 + FAKE_FEE));
    });
}

/// Plans an answer that proves nothing after a lost one.
fn plan_waiting_answer(fake: &FakeLedger, method: Method, case: usize) {
    let error = match case {
        0 => TransferFromError::BadFee {
            expected_fee: Nat::from(10u8),
        },
        1 => TransferFromError::CreatedInFuture { ledger_time: 5 },
        2 => TransferFromError::TemporarilyUnavailable,
        3 => TransferFromError::GenericError {
            error_code: Nat::from(7u8),
            message: "not now".to_string(),
        },
        4 => TransferFromError::BadBurn {
            min_burn_amount: Nat::from(10u8),
        },
        _ => return fake.misbehave_next(method, Misbehaviour::Trap, 1),
    };
    fake.fail_next(method, error, 1);
}

const WAITING_ANSWERS: usize = 6;

/// The case of `plan_waiting_answer` that traps. A trapped resend also closes the token until
/// the ledger answers a fee read, so the record waits one settle run more.
const TRAP: usize = 5;

#[test]
fn a_lost_withdrawal_settles_by_the_answers_to_its_resends_on_a_dfinity_ledger() {
    with_custody(|c| {
        let token = c.fake;
        let fake = c.fake_ledger(token);
        c.deposit_ok(token, alice(), 1_000_000);
        let start = c.event_count();

        // BadFee, CreatedInFuture, TemporarilyUnavailable, GenericError, BadBurn or a trap
        // after a lost answer prove nothing: the record waits, and the next resend gets
        // Duplicate. It is paid once. Each lost answer closes the token until the first settle
        // run's fee read opens it; resends start in the run after.
        for case in 0..WAITING_ANSWERS {
            let id = c.lost_withdrawal(alice(), token, 1_000);
            c.run_settle_timer();
            plan_waiting_answer(&fake, Method::Transfer, case);
            c.run_settle_timer();
            assert_eq!(c.status_of(id), Open::Pending, "answer {case}");
            if case == TRAP {
                assert_eq!(
                    c.withdraw(alice(), token, 1_000, None),
                    Err(WithdrawError::Rejected(CommonError::LedgerDown {
                        token: token.ledger
                    }))
                );
                c.run_settle_timer();
                assert_eq!(c.status_of(id), Open::Pending, "answer {case}");
            }
            c.run_settle_timer();
            assert_eq!(c.transfer(id), None, "answer {case}");
        }
        assert_eq!(c.wallet(token, alice()), WAITING_ANSWERS as u128 * 1_000);
        // A BadFee after a lost answer never changes the fee.
        assert!(!c
            .kinds_since(start)
            .iter()
            .any(|kind| matches!(kind, EventKind::TokenFeeUpdated { .. })));
        assert_eq!(c.fee_of(token), FAKE_FEE);

        // TooOld after a lost answer: the ledger can no longer tell. Stuck, never sent again.
        let id = c.lost_withdrawal(alice(), token, 1_000);
        c.run_settle_timer();
        fake.fail_next(Method::Transfer, TransferFromError::TooOld, 1);
        c.run_settle_timer();
        assert_eq!(c.status_of(id), Open::Stuck);
        let calls = fake.received().len();
        c.run_settle_timer();
        c.run_settle_timer();
        assert_eq!(fake.received().len(), calls);
    });
}

#[test]
fn a_lost_deposit_settles_by_the_answers_to_its_resends_on_a_dfinity_ledger() {
    with_custody(|c| {
        let token = c.fake;
        let fake = c.fake_ledger(token);
        c.mint(token, alice(), 1_000_000);
        c.approve_dex(token, alice(), 1_000_000);

        // Each lost answer closes the token until the first settle run's fee read opens it;
        // resends start in the run after.
        for case in 0..WAITING_ANSWERS {
            let id = c.lost_deposit(alice(), token, 1_000);
            c.run_settle_timer();
            plan_waiting_answer(&fake, Method::TransferFrom, case);
            c.run_settle_timer();
            assert_eq!(c.status_of(id), Open::Pending, "answer {case}");
            if case == TRAP {
                assert_eq!(
                    c.deposit(alice(), token, 1_000),
                    Err(DepositError::Rejected(CommonError::LedgerDown {
                        token: token.ledger
                    }))
                );
                c.run_settle_timer();
                assert_eq!(c.status_of(id), Open::Pending, "answer {case}");
            }
            c.run_settle_timer();
            assert_eq!(c.transfer(id), None, "answer {case}");
        }
        assert_eq!(c.balance(alice(), token), WAITING_ANSWERS as u128 * 1_000);

        // A lost refusal: the resend gets the refusal again, which proves that nothing ran.
        // No allowance: InsufficientAllowance.
        c.mint(token, bob(), 5_000);
        let id = c.lost_deposit(bob(), token, 1_000);
        c.run_settle_timer();
        c.run_settle_timer();
        assert_eq!(c.transfer(id), None);
        assert_eq!(c.balance(bob(), token), 0);
        assert_eq!(c.wallet(token, bob()), 5_000);
        // Not enough in the wallet: InsufficientFunds.
        c.approve_dex(token, bob(), 1_000_000);
        let id = c.lost_deposit(bob(), token, 100_000);
        c.run_settle_timer();
        c.run_settle_timer();
        assert_eq!(c.transfer(id), None);
        assert_eq!(c.balance(bob(), token), 0);
        assert_eq!(c.wallet(token, bob()), 5_000 - FAKE_FEE);

        // TooOld after a lost answer: Stuck.
        let id = c.lost_deposit(alice(), token, 1_000);
        c.run_settle_timer();
        fake.fail_next(Method::TransferFrom, TransferFromError::TooOld, 1);
        c.run_settle_timer();
        assert_eq!(c.status_of(id), Open::Stuck);
    });
}

#[test]
fn on_a_ledger_approved_as_other_a_lost_answer_goes_stuck_at_once_and_is_never_sent_again() {
    with_custody(|c| {
        let token = c.fake_other;
        let fake = c.fake_ledger(token);
        c.deposit_ok(token, alice(), 1_000_000);

        // Each lost answer closes the token until a settle run's fee read opens it.
        let withdrawal = c.lost_withdrawal(alice(), token, 1_000);
        c.run_settle_timer();
        c.ready_to_deposit(token, bob(), 1_000);
        let deposit = c.lost_deposit(bob(), token, 1_000);
        c.run_settle_timer();
        // A trap may follow a transfer on such a ledger: Stuck as well.
        fake.misbehave_next(Method::Transfer, Misbehaviour::Trap, 1);
        let trapped = CustodyEnv::pending_withdrawal(c.withdraw(alice(), token, 1_000, None));
        let calls = fake.received().len();
        for _ in 0..3 {
            c.run_settle_timer();
        }
        assert_eq!(fake.received().len(), calls);
        for id in [withdrawal, deposit, trapped] {
            assert_eq!(c.status_of(id), Open::Stuck);
        }

        // A definite refusal still fails at once.
        fake.fail_next(
            Method::Transfer,
            TransferFromError::TemporarilyUnavailable,
            1,
        );
        assert_eq!(
            c.withdraw(alice(), token, 1_000, None),
            Err(WithdrawError::WithdrawFailed(
                TransferError::TemporarilyUnavailable
            ))
        );
        assert_eq!(
            c.balance(alice(), token),
            1_000_000 - 2 * (1_000 + FAKE_FEE)
        );
    });
}

#[test]
fn lost_answers_on_the_real_icrc_and_icp_ledgers_settle_once_even_after_the_allowance_is_revoked() {
    with_custody(|c| {
        let icp = c.add_token(LedgerCode::Icp, LedgerKind::Dfinity, REAL_FEE);
        for token in [c.icrc, icp] {
            // The deposit executed and its answer was lost; the user then revokes the
            // allowance. The resend gets Duplicate, since the ledger checks duplicates before
            // allowances: credited once.
            c.ready_to_deposit(token, alice(), 1_000_000);
            let id = c.lost_deposit(alice(), token, 1_000_000);
            assert_eq!(c.wallet(token, alice()), 0);
            c.mint(token, alice(), REAL_FEE);
            c.approve_dex(token, alice(), 0);
            // The lost answer closed the token: the first settle run's fee read opens it, and
            // the next run sends the call again. So for each lost answer below.
            c.run_settle_timer();
            c.run_settle_timer();
            assert_eq!(c.transfer(id), None);
            assert_eq!(c.balance(alice(), token), 1_000_000);

            // The withdrawal executed and its answer was lost: completed once.
            let id = c.lost_withdrawal(alice(), token, 500_000);
            c.run_settle_timer();
            c.run_settle_timer();
            assert_eq!(c.transfer(id), None);
            assert_eq!(c.wallet(token, alice()), 500_000);
            assert_eq!(c.balance(alice(), token), 500_000 - REAL_FEE);

            // A lost refusal: no allowance, so the resend gets InsufficientAllowance.
            c.mint(token, bob(), 100_000);
            let id = c.lost_deposit(bob(), token, 50_000);
            c.run_settle_timer();
            c.run_settle_timer();
            assert_eq!(c.transfer(id), None);
            assert_eq!(c.balance(bob(), token), 0);
            assert_eq!(c.wallet(token, bob()), 100_000);
            // A lost refusal: the allowance but not the funds, so InsufficientFunds.
            c.approve_dex(token, bob(), 1_000_000);
            let id = c.lost_deposit(bob(), token, 500_000);
            c.run_settle_timer();
            c.run_settle_timer();
            assert_eq!(c.transfer(id), None);
            assert_eq!(c.balance(bob(), token), 0);
            assert_eq!(c.wallet(token, bob()), 100_000 - REAL_FEE);
        }
    });
}

#[test]
fn a_callback_that_traps_after_the_ledger_call_is_recovered_by_the_settle_timer() {
    with_custody(|c| {
        let token = c.fake;
        let fake = c.fake_ledger(token);
        c.deposit_ok(token, alice(), 1_000_000);

        // The ledger pays, then the DEX's callback traps: the caller gets a reject and the
        // record stays InFlight.
        c.trap_after_next_ledger_call();
        let call = c.submit_withdraw(alice(), token, 1_000, None);
        assert!(c.raw_outcome(call).is_err());
        assert_eq!(c.wallet(token, alice()), 1_000);
        let records = c.transfers();
        assert_eq!(records.len(), 1);
        assert_eq!(open_status(&records[0]), Open::InFlight);
        // Before the call timeout plus 60 seconds the timer leaves it alone.
        c.run_settle_timer();
        assert_eq!(fake.received_through(Method::Transfer).len(), 1);
        // Then it sends the call again, and Duplicate settles it once.
        c.advance(TIMEOUT_SECONDS);
        c.run_settle_timer();
        assert!(c.transfers().is_empty());
        assert_eq!(fake.received_through(Method::Transfer).len(), 2);
        assert_eq!(c.wallet(token, alice()), 1_000);
        assert_eq!(c.balance(alice(), token), 1_000_000 - 1_000 - FAKE_FEE);

        // The ledger takes a deposit, then the callback traps: only the waiting entry is
        // left, and the timer saves it as a lost answer, sends it again and credits it once.
        c.ready_to_deposit(token, bob(), 2_000);
        c.trap_after_next_ledger_call();
        let call = c.submit_deposit(bob(), token, 2_000);
        assert!(c.raw_outcome(call).is_err());
        assert_eq!(c.custody().waiting.len(), 1);
        assert!(c.transfers().is_empty());
        assert_eq!(c.wallet(token, bob()), 0);
        c.advance(TIMEOUT_SECONDS);
        c.run_settle_timer();
        c.run_settle_timer();
        assert!(c.custody().waiting.is_empty());
        assert!(c.transfers().is_empty());
        assert_eq!(c.balance(bob(), token), 2_000);
        assert_eq!(
            fake.received_through(Method::TransferFrom)
                .iter()
                .filter(|received| received.caller == c.dex_id())
                .count(),
            3
        );
        // The DEX trapped on purpose, twice; the log shows it.
        let traps = c
            .log_lines()
            .into_iter()
            .filter(|line| line.contains("inttest: trap after the ledger call"))
            .count();
        assert_eq!(traps, 2);
    });
}

#[test]
fn the_settle_timer_runs_while_the_switches_and_the_token_are_paused() {
    with_custody(|c| {
        let token = c.fake;
        c.deposit_ok(token, alice(), 1_000_000);
        // Each lost answer closes the token until a settle run's fee read opens it.
        let withdrawal = c.lost_withdrawal(alice(), token, 1_000);
        c.run_settle_timer();
        c.ready_to_deposit(token, bob(), 1_000);
        let deposit = c.lost_deposit(bob(), token, 1_000);
        let all = PauseState {
            swaps: true,
            add_liquidity: true,
            remove_liquidity: true,
            deposits: true,
            withdrawals: true,
        };
        c.set_paused(all);
        c.pause_token(token, true);

        // The fee read opens the token, and the next run settles both.
        c.run_settle_timer();
        assert_eq!(c.status_of(withdrawal), Open::Pending);
        c.run_settle_timer();
        assert_eq!(c.transfer(withdrawal), None);
        assert_eq!(c.transfer(deposit), None);
        assert_eq!(c.wallet(token, alice()), 1_000);
        assert_eq!(c.balance(bob(), token), 1_000);
        // New calls stay refused.
        assert_eq!(
            c.withdraw(alice(), token, 1_000, None),
            Err(WithdrawError::Rejected(CommonError::Paused(
                PauseSwitch::Withdrawals
            )))
        );
        c.set_paused(PauseState::default());
        assert_eq!(
            c.withdraw(alice(), token, 1_000, None),
            Err(WithdrawError::Rejected(CommonError::TokenPaused {
                token: token.ledger
            }))
        );
        c.pause_token(token, false);
        CustodyEnv::completed_block(&c.withdraw(alice(), token, 1_000, None));
    });
}

#[test]
fn the_outstanding_call_caps_refuse_calls_beyond_their_limits() {
    let limits = Limits {
        max_in_flight_per_caller: 1,
        max_in_flight_total: 2,
        ..default_limits()
    };
    with_custody_limits(Some(limits), |c| {
        let fake = c.fake_ledger(c.fake);
        for account in [alice(), bob()] {
            c.deposit_ok(c.fake, account, 100_000);
        }
        for account in [alice(), carol()] {
            c.deposit_ok(c.icrc, account, 100_000);
        }

        // Alice's withdrawal waits on the ledger: her next call is refused, on any token.
        fake.hold_next(2);
        let first = c.submit_withdraw(alice(), c.fake, 1_000, None);
        c.rounds(5);
        assert!(!c.finished(&first));
        assert_eq!(
            c.withdraw(alice(), c.icrc, 1_000, None),
            Err(WithdrawError::Rejected(CommonError::TooManyInFlight))
        );
        // Bob's call is the second one in flight: the next caller is refused too.
        let second = c.submit_withdraw(bob(), c.fake, 1_000, None);
        c.rounds(5);
        assert!(!c.finished(&second));
        assert_eq!(
            c.withdraw(carol(), c.icrc, 1_000, None),
            Err(WithdrawError::Rejected(CommonError::TooManyInFlight))
        );

        // Once the ledger answers, everyone can call again.
        fake.release();
        CustodyEnv::completed_block(&c.outcome(first));
        CustodyEnv::completed_block(&c.outcome(second));
        CustodyEnv::completed_block(&c.withdraw(alice(), c.icrc, 1_000, None));
        CustodyEnv::completed_block(&c.withdraw(carol(), c.icrc, 1_000, None));
    });
}

#[test]
fn hardening_39_deposit_and_withdraw_refuse_a_token_the_sns_has_not_approved_before_calling_it() {
    with_custody(|c| {
        let ledger = ledgers::install(&c.pic(), LedgerCode::Fake, c.minter, FAKE_FEE);
        let token = Token {
            ledger,
            code: LedgerCode::Fake,
            kind: LedgerKind::Dfinity,
            fee: FAKE_FEE,
        };
        c.ready_to_deposit(token, alice(), 10_000);
        let events = c.event_count();

        let refused = CommonError::TokenNotApproved { token: ledger };
        assert_eq!(
            c.deposit(alice(), token, 1_000),
            Err(DepositError::Rejected(refused.clone()))
        );
        assert_eq!(
            c.withdraw(alice(), token, 1_000, None),
            Err(WithdrawError::Rejected(refused))
        );
        assert!(c.fake_ledger(token).received().is_empty());
        assert_eq!(c.event_count(), events);
    });
}

#[test]
fn a_withdrawal_to_the_minting_account_the_dex_or_anonymous_is_refused_before_anything_moves() {
    with_custody(|c| {
        let anonymous = Account {
            owner: Principal::anonymous(),
            subaccount: None,
        };
        for token in [c.icrc, c.fake] {
            c.deposit_ok(token, alice(), 100_000);
            let events = c.event_count();
            for to in [c.minting_account(), c.dex_account(), anonymous] {
                assert_eq!(
                    c.withdraw(alice(), token, 1_000, Some(to)),
                    Err(WithdrawError::Rejected(CommonError::RecipientNotAllowed {
                        recipient: wire(to)
                    }))
                );
            }
            assert_eq!(c.event_count(), events);
            assert_eq!(c.balance(alice(), token), 100_000);
        }
        assert!(c
            .fake_ledger(c.fake)
            .received_through(Method::Transfer)
            .is_empty());
    });
}

#[test]
fn hardening_44_no_timer_runs_while_no_transfer_is_open() {
    with_custody(|c| {
        assert_eq!(c.custody().timer_at, None);
        c.deposit_ok(c.fake, alice(), 10_000);
        c.run_settle_timer();
        assert_eq!(c.custody().timer_at, None);

        // An open transfer starts the timer. Its lost answer closed the token: the first run
        // reads the fee, which opens it. The run that settles it schedules one more run, which
        // finds nothing open and stops the timer.
        let id = c.lost_withdrawal(alice(), c.fake, 1_000);
        assert!(c.custody().timer_at.is_some());
        c.run_settle_timer();
        assert_eq!(c.status_of(id), Open::Pending);
        c.run_settle_timer();
        assert_eq!(c.transfer(id), None);
        c.run_settle_timer();
        assert_eq!(c.custody().timer_at, None);
        assert!(c.custody().open.iter().all(|(_, count)| *count == 0));
        c.advance(10 * SETTLE_SECONDS);
        assert_eq!(c.custody().timer_at, None);

        // A Stuck transfer waits for an SNS upgrade: alone, it keeps no timer running. Its
        // lost answer closed the token, so one run reads the fee, which opens it, and the
        // next run stops the timer.
        c.deposit_ok(c.fake_other, alice(), 10_000);
        let stuck = c.lost_withdrawal(alice(), c.fake_other, 1_000);
        assert_eq!(c.status_of(stuck), Open::Stuck);
        assert!(c.custody().timer_at.is_some());
        c.run_settle_timer();
        assert!(c.custody().timer_at.is_some());
        c.run_settle_timer();
        assert_eq!(c.custody().timer_at, None);
        c.advance(10 * SETTLE_SECONDS);
        assert_eq!(c.custody().timer_at, None);
        assert_eq!(c.status_of(stuck), Open::Stuck);
    });
}

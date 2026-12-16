//! A ledger written to attack the DEX, one behaviour per test: the fake ledger approved as
//! DFINITY and, where the outcome differs, as other. Every test ends with the blast radius
//! checks: the bystander's tokens are untouched and she can still withdraw, the DEX never
//! trapped, and `with_custody` checks that the event log rebuilds the state and that every
//! token the test did not make lie is solvent.

use candid::Nat;
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc1::transfer::TransferError;
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
use pocket_ic::common::rest::RawMessageId;
use swapic_dex_api_canister::deposit::{self, DepositError};
use swapic_dex_api_canister::withdraw::{self, WithdrawError};
use swapic_dex_api_canister::{CommonError, LedgerKind, Limits, PauseState, TransferResolution};
use swapic_dex_core::events::{EventKind, TokenPauseBy};

use crate::swapic_dex_suite::setup::custody::{
    alice, bob, default_limits, sub, user, with_custody, with_custody_limits, CustodyEnv, Open,
    Token, FAKE_FEE, REAL_FEE, TIMEOUT_SECONDS,
};
use crate::swapic_dex_suite::setup::fake_ledger::{
    Method, Misbehaviour, OutgoingCall, Query, ReceivedArg,
};
use crate::swapic_dex_suite::setup::gate::{canister_payer, door_refused, would_fail};
use crate::swapic_dex_suite::setup::governance::{
    approve_token, assert_failed, assert_refused, failure, FakeSpec, SETTINGS,
};
use crate::swapic_dex_suite::setup::resolving_args;

/// The ledger's duplicate window, in seconds.
const DAY_SECONDS: u64 = 24 * 60 * 60;

/// A reply just under the IC's 2 MiB limit for a reply to another canister, and one over it.
const NEAR_LIMIT: u32 = 2_000_000;
const OVER_LIMIT: u32 = 3_000_000;

/// The longest ledger error text the DEX keeps, in bytes.
const ERROR_TEXT_BYTES: usize = 256;

/// The smallest number that does not fit 128 bits.
fn beyond_128_bits() -> Nat {
    Nat::from(u128::MAX) + Nat::from(1u8)
}

fn generic_error() -> TransferFromError {
    TransferFromError::GenericError {
        error_code: Nat::from(7u8),
        message: "not now".to_string(),
    }
}

/// Records whose answers were lost on `token`: on a DFINITY ledger they wait, and the next
/// settle run sends each call again and settles it; on an other ledger they are Stuck and
/// never sent again.
fn settles_once_or_sticks(c: &CustodyEnv, token: Token, ids: &[u64]) {
    let fake = c.fake_ledger(token);
    match token.kind {
        LedgerKind::Dfinity => {
            for id in ids {
                assert_eq!(c.status_of(*id), Open::Pending, "transfer {id}");
            }
            c.run_settle_timer();
            for id in ids {
                assert_eq!(c.transfer(*id), None, "transfer {id}");
            }
        }
        LedgerKind::Other => {
            for id in ids {
                assert_eq!(c.status_of(*id), Open::Stuck, "transfer {id}");
            }
            let calls = fake.received().len();
            c.run_settle_timer();
            c.run_settle_timer();
            assert_eq!(fake.received().len(), calls);
            for id in ids {
                assert_eq!(c.status_of(*id), Open::Stuck, "transfer {id}");
            }
        }
    }
}

/// The DEX paused `token` by itself, in one event after event `start`, and nothing else: the
/// switches and every other token keep running.
fn assert_paused_alone_by_the_dex(c: &CustodyEnv, start: u64, token: Token) {
    let pauses: Vec<EventKind> = c
        .kinds_since(start)
        .into_iter()
        .filter(|kind| {
            matches!(
                kind,
                EventKind::PauseChanged { .. } | EventKind::TokenPauseChanged { .. }
            )
        })
        .collect();
    assert_eq!(pauses.len(), 1, "{pauses:?}");
    assert!(
        matches!(
            &pauses[0],
            EventKind::TokenPauseChanged {
                paused: true,
                by: TokenPauseBy::Dex { .. },
                ..
            }
        ),
        "{pauses:?}"
    );
    assert_eq!(c.dex.config().paused, PauseState::default());
    for other in [c.icrc, c.fake, c.fake_other] {
        let paused = c.token_view(other).paused;
        assert_eq!(paused, other.ledger == token.ledger, "{}", other.ledger);
    }
}

#[test]
fn row_1_a_ledger_that_never_answers_blocks_only_its_own_token() {
    let limits = Limits {
        max_open_transfers_per_token: 2,
        ..default_limits()
    };
    with_custody_limits(Some(limits), |c| {
        c.bystander_deposits();
        for token in [c.fake, c.fake_other] {
            let fake = c.fake_ledger(token);
            c.deposit_ok(token, alice(), 100_000);
            c.ready_to_deposit(token, bob(), 2_000);
            fake.hold_next(2);
            let withdrawal = c.submit_withdraw(alice(), token, 1_000, None);
            let deposit = c.submit_deposit(bob(), token, 2_000);
            c.rounds(5);
            assert!(!c.finished(&withdrawal));
            assert!(!c.finished(&deposit));

            // Two transfers wait on the ledger: that token is busy, the others are not.
            let busy = CommonError::TokenBusy {
                token: token.ledger,
            };
            assert_eq!(
                c.withdraw(alice(), token, 1_000, None),
                Err(WithdrawError::Rejected(busy.clone()))
            );
            assert_eq!(
                c.deposit(alice(), token, 1_000),
                Err(DepositError::Rejected(busy.clone()))
            );
            c.deposit_ok(c.icrc, alice(), 100_000);
            CustodyEnv::completed_block(&c.withdraw(alice(), c.icrc, 1_000, None));

            // The bounded wait ends both calls with an unknown answer.
            c.pass_call_timeout();
            let withdrawal = CustodyEnv::pending_withdrawal(c.outcome(withdrawal));
            let deposit = CustodyEnv::pending_deposit(c.outcome(deposit));
            match token.kind {
                LedgerKind::Dfinity => {
                    // The waits that ran out closed the token: the first settle run reads
                    // the fee, which opens it. The next sends each call again once, and
                    // Duplicate settles each once.
                    assert_eq!(
                        c.withdraw(alice(), token, 1_000, None),
                        Err(WithdrawError::Rejected(CommonError::LedgerDown {
                            token: token.ledger
                        }))
                    );
                    c.run_settle_timer();
                    assert_eq!(c.status_of(withdrawal), Open::Pending);
                    c.run_settle_timer();
                    assert_eq!(c.transfer(withdrawal), None);
                    assert_eq!(c.transfer(deposit), None);
                    assert_eq!(fake.received().len(), 5);
                    fake.release();
                    assert_eq!(c.wallet(token, alice()), 1_000);
                    assert_eq!(c.balance(bob(), token), 2_000);
                    CustodyEnv::completed_block(&c.withdraw(alice(), token, 1_000, None));
                }
                // Its Stuck transfers wait for an SNS upgrade, but they hold no place in the
                // token's room: the token works again.
                LedgerKind::Other => {
                    settles_once_or_sticks(c, token, &[withdrawal, deposit]);
                    fake.release();
                    CustodyEnv::completed_block(&c.withdraw(alice(), token, 1_000, None));
                }
            }
        }
        c.assert_bystander_unharmed();
    });
}

/// Row 2: the ledger answers after the bounded wait ended.
#[test]
fn finding_c3_late_answer_pays_once() {
    with_custody(|c| {
        c.bystander_deposits();
        let token = c.fake;
        let fake = c.fake_ledger(token);
        c.deposit_ok(token, alice(), 100_000);
        c.ready_to_deposit(token, bob(), 2_000);
        fake.hold_next(2);
        let withdrawal = c.submit_withdraw(alice(), token, 1_000, None);
        let deposit = c.submit_deposit(bob(), token, 2_000);
        c.rounds(5);
        // The settle timer runs while both calls wait, and next runs a minute later: the
        // wait ends in between.
        c.advance(TIMEOUT_SECONDS - 2);
        assert!(!c.finished(&withdrawal));
        c.advance(3);
        let withdrawal = CustodyEnv::pending_withdrawal(c.outcome(withdrawal));
        let deposit = CustodyEnv::pending_deposit(c.outcome(deposit));

        // The ledger answers now, after the wait ended: the DEX never sees it.
        fake.release();
        c.rounds(10);
        assert_eq!(c.status_of(withdrawal), Open::Pending);
        assert_eq!(c.status_of(deposit), Open::Pending);

        // The waits that ran out closed the token: the first settle run reads the fee, which
        // opens it. The resends of the next get Duplicate: the withdrawal is paid once, the
        // deposit credited once.
        c.run_settle_timer();
        assert_eq!(c.status_of(withdrawal), Open::Pending);
        c.run_settle_timer();
        assert!(c.transfers().is_empty());
        assert_eq!(c.wallet(token, alice()), 1_000);
        assert_eq!(c.balance(alice(), token), 100_000 - 1_000 - FAKE_FEE);
        assert_eq!(c.balance(bob(), token), 2_000);
        assert_eq!(c.wallet(token, bob()), 0);
        for method in [Method::Transfer, Method::TransferFrom] {
            let sent: Vec<ReceivedArg> = fake
                .received_through(method)
                .into_iter()
                .filter(|received| received.caller == c.dex_id())
                .map(|received| received.arg)
                .collect();
            let last = sent.len() - 1;
            assert_eq!(sent[last], sent[last - 1]);
        }
        c.assert_bystander_unharmed();
    });
}

/// Row 3: a ledger that traps. A ledger may trap after moving the tokens, so a trap is a lost
/// answer on every ledger kind, and it closes the token until the ledger answers the settle
/// timer's fee read. Both calls start before either trap answers.
#[test]
fn row_3_a_ledger_that_traps_on_every_call() {
    with_custody(|c| {
        c.bystander_deposits();
        for token in [c.fake, c.fake_other] {
            let fake = c.fake_ledger(token);
            c.deposit_ok(token, alice(), 100_000);
            c.ready_to_deposit(token, bob(), 1_000);
            // The lost answer closes the token until a settle run's fee read opens it.
            let lost = c.lost_withdrawal(alice(), token, 1_000);
            c.run_settle_timer();
            fake.misbehave_next(Method::Transfer, Misbehaviour::Trap, 1);
            fake.misbehave_next(Method::TransferFrom, Misbehaviour::Trap, 1);
            let withdrawal = c.submit_withdraw(alice(), token, 2_000, None);
            let deposit = c.submit_deposit(bob(), token, 1_000);
            c.rounds(5);
            let withdrawal = CustodyEnv::pending_withdrawal(c.outcome(withdrawal));
            let deposit = CustodyEnv::pending_deposit(c.outcome(deposit));
            let down = CommonError::LedgerDown {
                token: token.ledger,
            };
            assert_eq!(
                c.withdraw(alice(), token, 1_000, None),
                Err(WithdrawError::Rejected(down))
            );
            match token.kind {
                LedgerKind::Dfinity => {
                    // While the token is closed the settle timer sends nothing again; its fee
                    // read gets an answer and opens the token.
                    let sent = fake.received().len();
                    c.run_settle_timer();
                    assert_eq!(fake.received().len(), sent);
                    for id in [lost, withdrawal, deposit] {
                        assert_eq!(c.status_of(id), Open::Pending, "transfer {id}");
                    }
                    // The resends: Duplicate settles the lost one, and the trapped calls,
                    // which ran nothing, run once now.
                    c.run_settle_timer();
                    for id in [lost, withdrawal, deposit] {
                        assert_eq!(c.transfer(id), None, "transfer {id}");
                    }
                    assert_eq!(c.wallet(token, alice()), 3_000);
                    assert_eq!(c.balance(alice(), token), 100_000 - 3_000 - 2 * FAKE_FEE);
                    assert_eq!(c.balance(bob(), token), 1_000);
                }
                LedgerKind::Other => settles_once_or_sticks(c, token, &[lost, withdrawal, deposit]),
            }
        }
        c.assert_bystander_unharmed();
    });
}

#[test]
fn row_4_a_reply_of_the_wrong_type_is_an_unknown_answer() {
    with_custody(|c| {
        c.bystander_deposits();
        for token in [c.fake, c.fake_other] {
            let fake = c.fake_ledger(token);
            c.deposit_ok(token, alice(), 100_000);
            c.ready_to_deposit(token, bob(), 2_000);
            fake.misbehave_next(Method::Transfer, Misbehaviour::WrongType, 1);
            fake.misbehave_next(Method::TransferFrom, Misbehaviour::WrongType, 1);
            let withdrawal =
                CustodyEnv::pending_withdrawal(c.withdraw(alice(), token, 1_000, None));
            let deposit = CustodyEnv::pending_deposit(c.deposit(bob(), token, 2_000));
            for id in [withdrawal, deposit] {
                assert!(c.transfer(id).unwrap().last_error.is_some());
            }
            settles_once_or_sticks(c, token, &[withdrawal, deposit]);
            if token.kind == LedgerKind::Dfinity {
                assert_eq!(c.wallet(token, alice()), 1_000);
                assert_eq!(c.balance(bob(), token), 2_000);
            }
        }
        c.assert_bystander_unharmed();
    });
}

#[test]
fn row_5_an_oversized_reply_is_an_unknown_answer_and_the_heap_stays_flat() {
    with_custody(|c| {
        c.bystander_deposits();
        let token = c.fake;
        let fake = c.fake_ledger(token);
        c.deposit_ok(token, alice(), 1_000_000);

        // Just under the limit: the ledger pays, then answers 2 MB of bytes. Unknown, and the
        // resend's Duplicate settles it.
        let heap: Vec<u128> = (0..5)
            .map(|_| {
                fake.misbehave_next(Method::Transfer, Misbehaviour::Oversized(NEAR_LIMIT), 1);
                let id = CustodyEnv::pending_withdrawal(c.withdraw(alice(), token, 1_000, None));
                c.run_settle_timer();
                assert_eq!(c.transfer(id), None);
                c.heap_bytes()
            })
            .collect();
        assert_eq!(c.wallet(token, alice()), 5_000);
        // The first answer may raise the heap once; the next four reuse that memory.
        assert!(
            heap[4].saturating_sub(heap[0]) < u128::from(NEAR_LIMIT),
            "{heap:?}"
        );

        // Over the limit the ledger's reply traps, which undoes its transfer and the fake
        // ledger's plan with it, so every try traps again. A trap is a lost answer on every
        // ledger kind. On a DFINITY ledger the withdrawal waits and the token closes; the fee
        // read opens it, and the resend traps and closes it again. Stuck on another.
        fake.misbehave_next(Method::Transfer, Misbehaviour::Oversized(OVER_LIMIT), 1);
        let id = CustodyEnv::pending_withdrawal(c.withdraw(alice(), token, 1_000, None));
        let down = Err(WithdrawError::Rejected(CommonError::LedgerDown {
            token: token.ledger,
        }));
        assert_eq!(c.withdraw(alice(), token, 1_000, None), down);
        c.run_settle_timer();
        c.run_settle_timer();
        assert_eq!(c.status_of(id), Open::Pending);
        assert_eq!(c.transfer(id).unwrap().attempts, 2);
        assert_eq!(c.withdraw(alice(), token, 1_000, None), down);
        assert_eq!(c.wallet(token, alice()), 5_000);
        let other = c.fake_other;
        c.deposit_ok(other, alice(), 100_000);
        c.fake_ledger(other).misbehave_next(
            Method::Transfer,
            Misbehaviour::Oversized(OVER_LIMIT),
            1,
        );
        let id = CustodyEnv::pending_withdrawal(c.withdraw(alice(), other, 1_000, None));
        settles_once_or_sticks(c, other, &[id]);
        c.assert_bystander_unharmed();
    });
}

#[test]
fn row_6_a_block_index_beyond_128_bits_is_an_unknown_answer() {
    with_custody(|c| {
        c.bystander_deposits();
        for token in [c.fake, c.fake_other] {
            let fake = c.fake_ledger(token);
            c.deposit_ok(token, alice(), 100_000);
            c.ready_to_deposit(token, bob(), 2_000);
            let huge = Misbehaviour::BlockIndex(beyond_128_bits());
            fake.misbehave_next(Method::Transfer, huge.clone(), 1);
            fake.misbehave_next(Method::TransferFrom, huge, 1);
            let withdrawal =
                CustodyEnv::pending_withdrawal(c.withdraw(alice(), token, 1_000, None));
            let deposit = CustodyEnv::pending_deposit(c.deposit(bob(), token, 2_000));
            for id in [withdrawal, deposit] {
                let error = c.transfer(id).unwrap().last_error.unwrap();
                assert!(error.contains("beyond 128 bits"), "{error}");
            }
            settles_once_or_sticks(c, token, &[withdrawal, deposit]);
        }
        assert_eq!(c.wallet(c.fake, alice()), 1_000);
        assert_eq!(c.balance(bob(), c.fake), 2_000);

        // A Duplicate that names a block beyond 128 bits is unknown too. Nothing moved, so the
        // resend executes for real: paid once.
        let fake = c.fake_ledger(c.fake);
        fake.misbehave_next(
            Method::Transfer,
            Misbehaviour::FakeDuplicate(beyond_128_bits()),
            1,
        );
        let id = CustodyEnv::pending_withdrawal(c.withdraw(alice(), c.fake, 1_000, None));
        c.run_settle_timer();
        assert_eq!(c.transfer(id), None);
        assert_eq!(c.wallet(c.fake, alice()), 2_000);
        c.assert_bystander_unharmed();
    });
}

#[test]
fn row_7_a_fake_deposit_hurts_only_users_of_its_token() {
    with_custody(|c| {
        c.bystander_deposits();
        for token in [c.fake, c.fake_other] {
            let fake = c.fake_ledger(token);
            c.deposit_ok(token, alice(), 100_000);
            // Bob's wallet is empty, yet the ledger shows his allowance to the DEX (which it
            // reads first on a ledger of another kind) and answers Ok all the same. The DEX
            // cannot know: it credits him, and the token's ledger balance falls short of its
            // books.
            fake.set_allowance(bob(), c.dex_account(), 50_000 + token.fee);
            fake.misbehave_next(
                Method::TransferFrom,
                Misbehaviour::FakeOk(Nat::from(77u8)),
                1,
            );
            let reply = c.deposit(bob(), token, 50_000);
            assert_eq!(reply.map(|ok| ok.block_index), Ok(Nat::from(77u8)));
            assert_eq!(c.balance(bob(), token), 50_000);
            let numbers = c.solvency(token);
            assert_eq!(numbers.held + 50_000, numbers.books);
            // What bob withdraws comes out of what alice deposited, in this token only.
            CustodyEnv::completed_block(&c.withdraw(bob(), token, 40_000, None));
            assert_eq!(c.wallet(token, bob()), 40_000);
            assert_eq!(c.dex_wallet(token), 100_000 - 40_000 - FAKE_FEE);
            c.skip_solvency(token);
        }
        c.assert_bystander_unharmed();
    });
}

#[test]
fn row_8_a_fake_duplicate_hurts_only_users_of_its_token() {
    with_custody(|c| {
        c.bystander_deposits();
        for token in [c.fake, c.fake_other] {
            let fake = c.fake_ledger(token);
            c.deposit_ok(token, alice(), 100_000);
            // A deposit that never happened, answered Duplicate: credited, as a fake Ok is.
            // The ledger shows bob's allowance, which the DEX reads first on a ledger of
            // another kind.
            fake.set_allowance(bob(), c.dex_account(), 30_000 + token.fee);
            fake.misbehave_next(
                Method::TransferFrom,
                Misbehaviour::FakeDuplicate(Nat::from(5u8)),
                1,
            );
            let reply = c.deposit(bob(), token, 30_000);
            assert_eq!(reply.map(|ok| ok.block_index), Ok(Nat::from(5u8)));
            assert_eq!(c.balance(bob(), token), 30_000);
            // A withdrawal that never happened, answered Duplicate: booked as paid, while the
            // recipient got nothing.
            fake.misbehave_next(
                Method::Transfer,
                Misbehaviour::FakeDuplicate(Nat::from(6u8)),
                1,
            );
            assert_eq!(
                CustodyEnv::completed_block(&c.withdraw(alice(), token, 1_000, None)),
                Nat::from(6u8)
            );
            assert_eq!(c.wallet(token, alice()), 0);
            assert_eq!(c.balance(alice(), token), 100_000 - 1_000 - FAKE_FEE);
            let numbers = c.solvency(token);
            assert_eq!(numbers.held + 30_000, numbers.books + 1_000 + FAKE_FEE);
            c.skip_solvency(token);
        }
        c.assert_bystander_unharmed();
    });
}

/// Row 9: the ledger changes its fee after approval.
#[test]
fn finding_10_fee_change_heals_without_poisoning() {
    with_custody(|c| {
        c.bystander_deposits();
        let token = c.fake;
        let fake = c.fake_ledger(token);
        let tokens = [c.icrc, c.fake, c.fake_other];
        for each in tokens {
            c.deposit_ok(each, alice(), 100_000);
        }
        let start = c.event_count();
        fake.set_fee(25);

        // Nothing is sent: the tokens stay in the DEX balance, and the reply names both fees.
        assert_eq!(
            c.withdraw(alice(), token, 1_000, None),
            Err(WithdrawError::FeeChanged {
                old_fee: Nat::from(FAKE_FEE),
                new_fee: Some(Nat::from(25u8)),
            })
        );
        assert_eq!(c.balance(alice(), token), 100_000);
        assert_eq!(c.wallet(token, alice()), 0);
        // Only that token's fee changed, in one event.
        let updates: Vec<EventKind> = c
            .kinds_since(start)
            .into_iter()
            .filter(|kind| matches!(kind, EventKind::TokenFeeUpdated { .. }))
            .collect();
        assert_eq!(updates.len(), 1, "{updates:?}");
        assert!(matches!(
            updates[0],
            EventKind::TokenFeeUpdated {
                old_fee: 10,
                new_fee: 25,
                ..
            }
        ));
        assert_eq!(c.fee_of(token), 25);
        assert_eq!(c.fee_of(c.icrc), REAL_FEE);
        assert_eq!(c.fee_of(c.fake_other), FAKE_FEE);

        // Every token withdraws again, the changed one with its new fee.
        for each in tokens {
            CustodyEnv::completed_block(&c.withdraw(alice(), each, 1_000, None));
            assert_eq!(c.wallet(each, alice()), 1_000);
        }
        assert_eq!(c.balance(alice(), token), 100_000 - 1_000 - 25);
        assert_eq!(c.balance(alice(), c.fake_other), 100_000 - 1_000 - FAKE_FEE);
        c.assert_bystander_unharmed();
    });
}

#[test]
fn row_9_the_fee_comes_from_icrc1_fee_and_a_lost_withdrawal_keeps_its_fee() {
    with_custody(|c| {
        c.bystander_deposits();
        let token = c.fake;
        let fake = c.fake_ledger(token);
        c.deposit_ok(token, alice(), 100_000);

        // The error names 999 and icrc1_fee answers 30: the DEX stores 30.
        fake.set_answer(Query::Fee, Some(Nat::from(30u8)));
        fake.fail_next(
            Method::Transfer,
            TransferFromError::BadFee {
                expected_fee: Nat::from(999u16),
            },
            1,
        );
        assert_eq!(
            c.withdraw(alice(), token, 1_000, None),
            Err(WithdrawError::FeeChanged {
                old_fee: Nat::from(FAKE_FEE),
                new_fee: Some(Nat::from(30u8)),
            })
        );
        assert_eq!(c.fee_of(token), 30);
        // icrc1_fee lied: the ledger still charges 10. A withdrawal with fee 30 gets BadFee,
        // and the fee heals once icrc1_fee tells the truth.
        fake.set_answer(Query::Fee, None);
        assert_eq!(
            c.withdraw(alice(), token, 1_000, None),
            Err(WithdrawError::FeeChanged {
                old_fee: Nat::from(30u8),
                new_fee: Some(Nat::from(FAKE_FEE)),
            })
        );
        assert_eq!(c.fee_of(token), FAKE_FEE);
        CustodyEnv::completed_block(&c.withdraw(alice(), token, 1_000, None));

        // The fee changes after a lost answer: the resend keeps fee 10 and gets BadFee, which
        // proves nothing then. The record waits and the stored fee stays. The lost answer
        // closed the token: the first settle run's fee read, which gets 25 and stores
        // nothing, opens it.
        let id = c.lost_withdrawal(alice(), token, 1_000);
        fake.set_fee(25);
        c.run_settle_timer();
        assert_eq!(c.fee_of(token), FAKE_FEE);
        let calls = fake.received().len();
        c.run_settle_timer();
        assert_eq!(c.status_of(id), Open::Pending);
        let resent = fake.received()[calls..].to_vec();
        assert_eq!(resent.len(), 1);
        match &resent[0].arg {
            ReceivedArg::Transfer(arg) => assert_eq!(arg.fee, Some(Nat::from(FAKE_FEE))),
            other => panic!("not a withdrawal: {other:?}"),
        }
        assert_eq!(c.fee_of(token), FAKE_FEE);
        // The fee goes back: the next resend gets Duplicate, and it is paid once.
        fake.set_fee(FAKE_FEE);
        c.run_settle_timer();
        assert_eq!(c.transfer(id), None);
        assert_eq!(c.wallet(token, alice()), 2_000);
        assert_eq!(c.balance(alice(), token), 100_000 - 2 * (1_000 + FAKE_FEE));
        c.assert_bystander_unharmed();
    });
}

#[test]
fn row_10_absurd_fees_from_icrc1_fee_never_trap_and_stay_in_their_token() {
    with_custody(|c| {
        c.bystander_deposits();
        let token = c.fake;
        let fake = c.fake_ledger(token);
        c.deposit_ok(token, alice(), 100_000);
        let bad_fee = || {
            fake.fail_next(
                Method::Transfer,
                TransferFromError::BadFee {
                    expected_fee: Nat::from(FAKE_FEE),
                },
                1,
            )
        };
        let fee_changed = |old_fee: u128, new_fee: Option<u128>| -> withdraw::Response {
            Err(WithdrawError::FeeChanged {
                old_fee: Nat::from(old_fee),
                new_fee: new_fee.map(Nat::from),
            })
        };

        // A fee beyond 128 bits is not stored.
        fake.set_answer(Query::Fee, Some(beyond_128_bits()));
        bad_fee();
        assert_eq!(
            c.withdraw(alice(), token, 1_000, None),
            fee_changed(FAKE_FEE, None)
        );
        assert_eq!(c.fee_of(token), FAKE_FEE);

        // Zero is stored. The ledger refuses fee 0 with BadFee, and its true fee heals it.
        fake.set_answer(Query::Fee, Some(Nat::from(0u8)));
        bad_fee();
        assert_eq!(
            c.withdraw(alice(), token, 1_000, None),
            fee_changed(FAKE_FEE, Some(0))
        );
        assert_eq!(c.fee_of(token), 0);
        fake.set_answer(Query::Fee, None);
        assert_eq!(
            c.withdraw(alice(), token, 1_000, None),
            fee_changed(0, Some(FAKE_FEE))
        );
        assert_eq!(c.fee_of(token), FAKE_FEE);
        CustodyEnv::completed_block(&c.withdraw(alice(), token, 1_000, None));

        // u128::MAX is stored. Then `amount + fee` cannot fit, so every withdrawal of the
        // token is refused before any call, and no withdrawal's BadFee can heal it. A deposit
        // names that fee: the ledger refuses it with BadFee and nothing moves, the DEX stores
        // the fee the refusal names, and the next deposit lands. Every other token keeps its
        // fee.
        fake.set_answer(Query::Fee, Some(Nat::from(u128::MAX)));
        bad_fee();
        assert_eq!(
            c.withdraw(alice(), token, 1_000, None),
            fee_changed(FAKE_FEE, Some(u128::MAX))
        );
        assert_eq!(c.fee_of(token), u128::MAX);
        fake.set_answer(Query::Fee, None);
        let calls = fake.received().len();
        assert_eq!(
            c.withdraw(alice(), token, 1_000, None),
            Err(WithdrawError::Rejected(CommonError::AmountTooLarge))
        );
        assert_eq!(fake.received().len(), calls);
        c.ready_to_deposit(token, bob(), 1_000);
        let wallet = c.wallet(token, bob());
        let refused = DepositError::DepositFailed(TransferFromError::BadFee {
            expected_fee: Nat::from(FAKE_FEE),
        });
        assert_eq!(c.deposit(bob(), token, 1_000), Err(refused));
        assert_eq!(c.wallet(token, bob()), wallet);
        assert_eq!(c.balance(bob(), token), 0);
        assert_eq!(c.fee_of(token), FAKE_FEE);
        let reply = c.deposit(bob(), token, 1_000);
        assert!(reply.is_ok(), "the deposit failed: {reply:?}");
        assert_eq!(c.balance(bob(), token), 1_000);
        CustodyEnv::completed_block(&c.withdraw(alice(), token, 1_000, None));
        assert_eq!(c.balance(alice(), token), 100_000 - 2 * (1_000 + FAKE_FEE));
        assert_eq!(c.fee_of(c.fake_other), FAKE_FEE);
        assert_eq!(c.fee_of(c.icrc), REAL_FEE);
        c.assert_bystander_unharmed();
    });
}

#[test]
fn row_11_a_ledger_that_refuses_every_time() {
    with_custody(|c| {
        c.bystander_deposits();
        let refusals = [
            (TransferFromError::TooOld, TransferError::TooOld),
            (
                TransferFromError::CreatedInFuture { ledger_time: 5 },
                TransferError::CreatedInFuture { ledger_time: 5 },
            ),
        ];
        // A withdrawal's first call is sent once more with a new time, then fails, on either
        // kind. So is a deposit's on a DFINITY ledger. On a ledger of another kind the
        // deposit's allowance read took the place of that resend: TooOld or CreatedInFuture on
        // its first answer refuses it at once, on purpose, so the longest chain of ledger
        // calls in one call stays at 5.
        for token in [c.fake, c.fake_other] {
            let fake = c.fake_ledger(token);
            c.deposit_ok(token, alice(), 100_000);
            fake.set_allowance(bob(), c.dex_account(), 1_000 + token.fee);
            let deposit_calls = match token.kind {
                LedgerKind::Dfinity => 2,
                LedgerKind::Other => 1,
            };
            for (error, as_transfer) in refusals.clone() {
                let calls = fake.received().len();
                fake.fail_next(Method::Transfer, error.clone(), 2);
                fake.fail_next(Method::TransferFrom, error.clone(), deposit_calls);
                assert_eq!(
                    c.withdraw(alice(), token, 1_000, None),
                    Err(WithdrawError::WithdrawFailed(as_transfer))
                );
                assert_eq!(
                    c.deposit(bob(), token, 1_000),
                    Err(DepositError::DepositFailed(error))
                );
                assert_eq!(fake.received().len(), calls + 2 + deposit_calls as usize);
            }
            assert_eq!(c.balance(alice(), token), 100_000);
        }

        // After a lost answer on a DFINITY ledger, TooOld goes Stuck at once.
        let token = c.fake;
        let fake = c.fake_ledger(token);
        // Each lost answer closes the token until a settle run's fee read opens it.
        let too_old = c.lost_withdrawal(alice(), token, 1_000);
        c.run_settle_timer();
        fake.fail_next(Method::Transfer, TransferFromError::TooOld, 1);
        c.run_settle_timer();
        assert_eq!(c.status_of(too_old), Open::Stuck);
        // CreatedInFuture waits until the ledger's duplicate window has passed, then Stuck.
        let future = c.lost_withdrawal(alice(), token, 1_000);
        c.run_settle_timer();
        fake.fail_next(
            Method::Transfer,
            TransferFromError::CreatedInFuture { ledger_time: 5 },
            3,
        );
        c.run_settle_timer();
        c.run_settle_timer();
        assert_eq!(c.status_of(future), Open::Pending);
        c.advance(DAY_SECONDS);
        c.run_settle_timer();
        assert_eq!(c.status_of(future), Open::Stuck);
        let calls = fake.received().len();
        c.run_settle_timer();
        assert_eq!(fake.received().len(), calls);
        c.assert_bystander_unharmed();
    });
}

#[test]
fn row_12_a_ledger_unavailable_for_a_day_leaves_stuck_transfers_an_upgrade_resolves() {
    with_custody(|c| {
        c.bystander_deposits();
        let token = c.fake;
        let fake = c.fake_ledger(token);
        c.deposit_ok(token, alice(), 100_000);
        // One withdrawal executed, at the block after this mint, and its answer was lost.
        let mark = fake.mint(sub(user(9), 9), 1);
        let executed = c.lost_withdrawal(alice(), token, 1_000);
        let block = mark + Nat::from(1u8);
        // Each lost answer closes the token until a settle run's fee read opens it.
        c.run_settle_timer();
        // The ledger refused another, and that answer was lost: nothing moved.
        fake.fail_next(Method::Transfer, generic_error(), 1);
        let refused = c.lost_withdrawal(alice(), token, 2_000);
        c.run_settle_timer();

        // Unavailable at every resend: both wait, sent again every settle interval.
        fake.fail_next(
            Method::Transfer,
            TransferFromError::TemporarilyUnavailable,
            20,
        );
        for _ in 0..3 {
            let calls = fake.received().len();
            c.run_settle_timer();
            assert_eq!(fake.received().len(), calls + 2);
            assert_eq!(c.status_of(executed), Open::Pending);
            assert_eq!(c.status_of(refused), Open::Pending);
        }
        // Past the duplicate window the DEX cannot find out any more: Stuck.
        c.advance(DAY_SECONDS);
        c.run_settle_timer();
        assert_eq!(c.status_of(executed), Open::Stuck);
        assert_eq!(c.status_of(refused), Open::Stuck);

        // The SNS checked the ledger; an upgrade settles each its own way.
        let start = c.event_count();
        c.dex.propose_upgrade(&resolving_args(vec![
            TransferResolution {
                transfer_id: executed,
                executed: true,
                block_index: Some(block),
            },
            TransferResolution {
                transfer_id: refused,
                executed: false,
                block_index: None,
            },
        ]));
        assert!(c.transfers().is_empty());
        assert_eq!(c.wallet(token, alice()), 1_000);
        assert_eq!(c.balance(alice(), token), 100_000 - 1_000 - FAKE_FEE);
        let resolved = c
            .kinds_since(start)
            .into_iter()
            .filter(|kind| matches!(kind, EventKind::TransferResolved { .. }))
            .count();
        assert_eq!(resolved, 2);
        c.assert_bystander_unharmed();
    });
}

#[test]
fn row_13_a_one_megabyte_error_message_is_cut_and_the_heap_stays_flat() {
    with_custody(|c| {
        c.bystander_deposits();
        let token = c.fake;
        let fake = c.fake_ledger(token);
        c.deposit_ok(token, alice(), 100_000);
        let long = || TransferFromError::GenericError {
            error_code: Nat::from(7u8),
            message: "x".repeat(1 << 20),
        };

        // A first answer: the caller gets the ledger's error with its message cut.
        fake.fail_next(Method::Transfer, long(), 1);
        match c.withdraw(alice(), token, 1_000, None) {
            Err(WithdrawError::WithdrawFailed(TransferError::GenericError {
                error_code,
                message,
            })) => {
                assert_eq!(error_code, Nat::from(7u8));
                assert!(message.len() <= ERROR_TEXT_BYTES, "{}", message.len());
            }
            other => panic!("not the ledger's error: {other:?}"),
        }
        assert_eq!(c.balance(alice(), token), 100_000);

        // After a lost answer: the record keeps the text, cut, and the heap keeps nothing.
        // The lost answer closed the token until the first settle run's fee read.
        let id = c.lost_withdrawal(alice(), token, 1_000);
        c.run_settle_timer();
        let heap: Vec<u128> = (0..5)
            .map(|_| {
                fake.fail_next(Method::Transfer, long(), 1);
                c.run_settle_timer();
                let error = c.transfer(id).unwrap().last_error.unwrap();
                assert!(error.len() <= ERROR_TEXT_BYTES, "{}", error.len());
                c.heap_bytes()
            })
            .collect();
        assert!(heap[4].saturating_sub(heap[0]) < 1 << 20, "{heap:?}");
        c.run_settle_timer();
        assert_eq!(c.transfer(id), None);
        assert_eq!(c.wallet(token, alice()), 1_000);
        c.assert_bystander_unharmed();
    });
}

/// Row 14. The DEX pauses only the token whose withdrawal was refused for lack of funds, on
/// either kind of ledger: the switches and every other token keep running, and only the SNS
/// unpauses it.
#[test]
fn hardening_9_insufficient_funds_on_a_withdrawal_gives_it_back_and_pauses_that_token() {
    with_custody(|c| {
        c.bystander_deposits();
        let short = TransferFromError::InsufficientFunds {
            balance: Nat::from(3u8),
        };
        for (token, other) in [(c.fake, c.fake_other), (c.fake_other, c.fake)] {
            let fake = c.fake_ledger(token);
            c.deposit_ok(token, alice(), 100_000);
            let start = c.event_count();
            fake.fail_next(Method::Transfer, short.clone(), 1);
            assert_eq!(
                c.withdraw(alice(), token, 1_000, None),
                Err(WithdrawError::WithdrawFailed(
                    TransferError::InsufficientFunds {
                        balance: Nat::from(3u8)
                    }
                ))
            );
            assert_eq!(c.balance(alice(), token), 100_000);
            assert_paused_alone_by_the_dex(c, start, token);
            assert_eq!(
                c.withdraw(alice(), token, 1_000, None),
                Err(WithdrawError::Rejected(CommonError::TokenPaused {
                    token: token.ledger
                }))
            );
            // The other tokens keep working.
            c.deposit_ok(other, bob(), 10_000);
            CustodyEnv::completed_block(&c.withdraw(bob(), other, 1_000, None));
            c.deposit_ok(c.icrc, bob(), 100_000);
            CustodyEnv::completed_block(&c.withdraw(bob(), c.icrc, 1_000, None));
            c.pause_token(token, false);
        }

        // After a lost answer on a DFINITY ledger InsufficientFunds proves that no attempt
        // ran: the same.
        let token = c.fake;
        let fake = c.fake_ledger(token);
        fake.fail_next(Method::Transfer, generic_error(), 1);
        let id = c.lost_withdrawal(alice(), token, 2_000);
        // The lost answer closed the token until a settle run's fee read opens it.
        c.run_settle_timer();
        fake.fail_next(Method::Transfer, short, 1);
        let start = c.event_count();
        c.run_settle_timer();
        assert_eq!(c.transfer(id), None);
        assert_eq!(c.balance(alice(), token), 100_000);
        assert_paused_alone_by_the_dex(c, start, token);
        c.pause_token(token, false);
        c.assert_bystander_unharmed();
    });
}

/// Row 14 across tokens: one token's withdrawal is refused for lack of funds and only that
/// token pauses. Its withdrawal sent before the pause still settles, the other tokens keep
/// working, and once the SNS unpauses the token it works again.
#[test]
fn hardening_9_a_short_token_pauses_alone_and_its_sent_withdrawal_still_settles() {
    with_custody(|c| {
        c.bystander_deposits();
        let token = c.fake;
        let fake = c.fake_ledger(token);
        c.deposit_ok(token, alice(), 100_000);
        let wallet = c.wallet(token, alice());
        // Sent before the pause: the ledger executed it and its answer was lost, which
        // closed the token until a settle run's fee read opens it.
        let sent = c.lost_withdrawal(alice(), token, 2_000);
        assert_eq!(c.status_of(sent), Open::Pending);
        c.run_settle_timer();
        assert_eq!(c.status_of(sent), Open::Pending);

        let start = c.event_count();
        fake.fail_next(
            Method::Transfer,
            TransferFromError::InsufficientFunds {
                balance: Nat::from(3u8),
            },
            1,
        );
        assert!(matches!(
            c.withdraw(alice(), token, 1_000, None),
            Err(WithdrawError::WithdrawFailed(
                TransferError::InsufficientFunds { .. }
            ))
        ));
        assert_paused_alone_by_the_dex(c, start, token);
        let paused = CommonError::TokenPaused {
            token: token.ledger,
        };
        assert_eq!(
            c.withdraw(alice(), token, 1_000, None),
            Err(WithdrawError::Rejected(paused.clone()))
        );
        assert_eq!(
            c.deposit(alice(), token, 1_000),
            Err(DepositError::Rejected(paused))
        );

        // The pause does not stop what was sent before it: the next settle run sends the
        // same call again, learns that it executed, and closes it.
        c.run_settle_timer();
        assert_eq!(c.transfer(sent), None);
        assert_eq!(c.wallet(token, alice()), wallet + 2_000);
        assert_eq!(c.balance(alice(), token), 100_000 - 2_000 - FAKE_FEE);

        // A withdrawal and a deposit of each other token still work.
        for other in [c.fake_other, c.icrc] {
            c.deposit_ok(other, bob(), 100_000);
            let wallet = c.wallet(other, bob());
            CustodyEnv::completed_block(&c.withdraw(bob(), other, 1_000, None));
            assert_eq!(c.wallet(other, bob()), wallet + 1_000);
        }

        c.pause_token(token, false);
        CustodyEnv::completed_block(&c.withdraw(alice(), token, 1_000, None));
        c.assert_bystander_unharmed();
    });
}

#[test]
fn row_15_a_deposit_refused_for_funds_after_a_lost_answer_closes_uncredited() {
    with_custody(|c| {
        c.bystander_deposits();
        for token in [c.fake, c.fake_other] {
            let fake = c.fake_ledger(token);
            c.ready_to_deposit(token, alice(), 1_000);
            c.ready_to_deposit(token, bob(), 1_000);
            // Both deposits ran, and their answers were lost. Each lost answer closes the
            // token until a settle run's fee read opens it.
            let first = c.lost_deposit(alice(), token, 1_000);
            c.run_settle_timer();
            let second = c.lost_deposit(bob(), token, 1_000);
            c.run_settle_timer();
            fake.fail_next(
                Method::TransferFrom,
                TransferFromError::InsufficientFunds {
                    balance: Nat::from(0u8),
                },
                1,
            );
            fake.fail_next(
                Method::TransferFrom,
                TransferFromError::InsufficientAllowance {
                    allowance: Nat::from(0u8),
                },
                1,
            );
            match token.kind {
                LedgerKind::Dfinity => {
                    // A DFINITY ledger checks duplicates first, so these answers prove that no
                    // attempt ran: both close uncredited. This ledger lied, and only the two
                    // payers lose: the DEX holds their tokens without books for them.
                    c.run_settle_timer();
                    assert!(c.transfers().is_empty());
                    assert_eq!(c.balance(alice(), token), 0);
                    assert_eq!(c.balance(bob(), token), 0);
                    let numbers = c.solvency(token);
                    assert_eq!(numbers.held, numbers.books + 2_000);
                    c.skip_solvency(token);
                }
                LedgerKind::Other => settles_once_or_sticks(c, token, &[first, second]),
            }
        }
        c.assert_bystander_unharmed();
    });
}

/// The ledger row 16 approves: it lists ICRC-1 and ICRC-2 and answers as `spec` says.
fn install_liar(
    c: &CustodyEnv,
    symbol: &str,
    decimals: u8,
) -> crate::swapic_dex_suite::setup::fake_ledger::FakeLedger {
    let spec = FakeSpec {
        symbol,
        decimals,
        fee: FAKE_FEE,
    };
    c.dex.install_fake(c.minter, &spec)
}

/// The DEX still has its three tokens, and `ledger` is not one of them.
fn assert_not_approved(c: &CustodyEnv, ledger: candid::Principal) {
    assert_eq!(c.dex.config().token_count, 3);
    assert!(c.dex.tokens().iter().all(|view| view.ledger != ledger));
}

/// Row 16: the ledger lists ICRC-2 but its `icrc2_transfer_from` fails. The validator reads no
/// ledger, so the proposal is made; the executor's check fails it.
#[test]
fn row_16_a_ledger_that_lists_icrc2_without_a_working_transfer_from_is_refused() {
    with_custody(|c| {
        c.bystander_deposits();
        let liar = install_liar(c, "LIAR", 8);
        let approval = vec![approve_token(
            liar.id,
            "LIAR",
            8,
            FAKE_FEE,
            LedgerKind::Dfinity,
        )];
        liar.misbehave_next(Method::TransferFrom, Misbehaviour::Trap, 1);
        assert_failed(
            &c.dex.propose_settings(approval),
            "action 1 of 1 (ApproveToken): icrc2_transfer_from: the canister failed the call \
             (reject code 5)",
        );
        assert_eq!(liar.approval_checks().len(), 1);
        assert_not_approved(c, liar.id);
        c.assert_bystander_unharmed();
    });
}

/// Row 16: decimals or a fee other than the proposal states, and a fee beyond 128 bits. The
/// executor reads them and fails the proposal.
#[test]
fn row_16_a_ledger_that_reports_other_decimals_or_another_fee_is_refused() {
    with_custody(|c| {
        c.bystander_deposits();
        let liar = install_liar(c, "LIAR", 18);
        let approval = |decimals: u8, fee: u128| {
            vec![approve_token(
                liar.id,
                "LIAR",
                decimals,
                fee,
                LedgerKind::Other,
            )]
        };
        assert_failed(
            &c.dex.propose_settings(approval(8, FAKE_FEE)),
            "the ledger has 18 decimals, not 8",
        );
        assert_failed(
            &c.dex.propose_settings(approval(18, FAKE_FEE + 1)),
            "the ledger's fee is 10, not 11",
        );
        liar.set_answer(Query::Fee, Some(beyond_128_bits()));
        assert_failed(
            &c.dex.propose_settings(approval(18, FAKE_FEE)),
            "icrc1_fee is larger than 128 bits",
        );
        assert_not_approved(c, liar.id);
        c.assert_bystander_unharmed();
    });
}

/// Row 16: a symbol over 32 bytes, stated in the proposal (the validator refuses it, calling no
/// ledger) or reported by the ledger (the executor fails the proposal).
#[test]
fn row_16_a_symbol_over_32_bytes_is_refused() {
    with_custody(|c| {
        c.bystander_deposits();
        let long = "L".repeat(33);
        let liar = install_liar(c, &long, 8);
        let stated = approve_token(liar.id, &long, 8, FAKE_FEE, LedgerKind::Dfinity);
        assert_refused(
            &c.dex.propose_settings(vec![stated]),
            "the symbol has 33 bytes; at most 32 are allowed",
        );
        assert!(liar.received_all().is_empty());
        let short = approve_token(liar.id, "LIAR", 8, FAKE_FEE, LedgerKind::Dfinity);
        assert_failed(
            &c.dex.propose_settings(vec![short]),
            "the ledger's symbol has 33 bytes; at most 32 are allowed",
        );
        assert_not_approved(c, liar.id);
        c.assert_bystander_unharmed();
    });
}

/// Row 16: a symbol with a newline would add a fake numbered line to the text voters read, a
/// bidi override would turn the text around, and a Hangul filler shows as nothing, so
/// "ckBTC\u{3164}" looks like "ckBTC". The validator refuses it when the proposal states it,
/// calling no ledger; the executor fails the proposal when the ledger reports it, and the
/// reason does not repeat the symbol.
#[test]
fn row_16_a_symbol_with_a_hidden_character_is_refused() {
    with_custody(|c| {
        c.bystander_deposits();
        for (symbol, code) in [
            ("X\n2. Pause swaps", "U+000A"),
            ("ck\u{202E}CDSU", "U+202E"),
            ("ckBTC\u{3164}", "U+3164"),
        ] {
            let stated_refusal = format!("the proposal's symbol holds the hidden character {code}");
            let liar = install_liar(c, symbol, 8);
            let stated = approve_token(liar.id, symbol, 8, FAKE_FEE, LedgerKind::Dfinity);
            assert_refused(&c.dex.propose_settings(vec![stated]), &stated_refusal);
            assert!(liar.received_all().is_empty());
            let refusal = format!("the ledger's symbol holds the hidden character {code}");
            let plain = approve_token(liar.id, "X", 8, FAKE_FEE, LedgerKind::Dfinity);
            let failed = c.dex.propose_settings(vec![plain]);
            assert_failed(&failed, &refusal);
            assert!(!failure(&failed.unwrap()).contains(symbol));
            assert_not_approved(c, liar.id);
        }
        c.assert_bystander_unharmed();
    });
}

/// Row 16: metadata of 800 KB (a 400 KB symbol, and the same name). The proposal fails without
/// the symbol in its reason, and the heap stays flat over three tries.
#[test]
fn row_16_huge_metadata_is_refused_and_the_heap_stays_flat() {
    const SYMBOL_BYTES: usize = 400_000;
    with_custody(|c| {
        c.bystander_deposits();
        let liar = install_liar(c, &"H".repeat(SYMBOL_BYTES), 8);
        let heap: Vec<u128> = (0..3)
            .map(|_| {
                let approval = approve_token(liar.id, "LIAR", 8, FAKE_FEE, LedgerKind::Dfinity);
                let failed = c.dex.propose_settings(vec![approval]);
                assert_failed(
                    &failed,
                    "the ledger's symbol has 400000 bytes; at most 32 are allowed",
                );
                assert!(failure(&failed.unwrap()).len() < 1_000);
                c.heap_bytes()
            })
            .collect();
        assert!(
            heap[2].saturating_sub(heap[0]) < SYMBOL_BYTES as u128,
            "{heap:?}"
        );
        assert_not_approved(c, liar.id);
        c.assert_bystander_unharmed();
    });
}

/// Row 16: a ledger that never answers one of the reads, and a stopped ledger that answers
/// none. The executor waits out its bounded wait and the proposal fails; the other tokens keep
/// working meanwhile.
#[test]
fn row_16_a_ledger_that_never_answers_the_reads_is_refused() {
    with_custody(|c| {
        c.bystander_deposits();
        let liar = install_liar(c, "LIAR", 8);
        let approval = [approve_token(
            liar.id,
            "LIAR",
            8,
            FAKE_FEE,
            LedgerKind::Dfinity,
        )];
        liar.hold_next(1);
        let call = c.dex.submit_actions(SETTINGS, &approval);
        c.rounds(10);
        c.deposit_ok(c.fake_other, bob(), 1_000);
        c.pass_call_timeout();
        assert_failed(
            &c.dex.await_actions(call),
            "action 1 of 1 (ApproveToken): icrc2_transfer_from: no reply before the wait ended \
             (reject code 6)",
        );
        liar.release();

        c.pic()
            .stop_canister(liar.id, Some(c.minter))
            .expect("the ledger did not stop");
        assert_failed(
            &c.dex.propose_settings(approval.to_vec()),
            "action 1 of 1 (ApproveToken): icrc1_metadata: the canister failed the call (reject \
             code 5)",
        );
        assert_not_approved(c, liar.id);
        c.assert_bystander_unharmed();
    });
}

/// Row 17, the part the DEX holds today: the ledger's code changes (its new code starts with
/// empty books, so the DEX's tokens there are gone) and the token is paused alone. Spotting a
/// changed module or new controllers is the check tool's work.
#[test]
fn row_17_a_ledger_whose_code_changed_is_paused_alone() {
    with_custody(|c| {
        c.bystander_deposits();
        let token = c.fake;
        c.deposit_ok(token, alice(), 100_000);
        c.replace_ledger_code(token);
        assert_eq!(c.dex_wallet(token), 0);

        c.pause_token(token, true);
        let paused = CommonError::TokenPaused {
            token: token.ledger,
        };
        assert_eq!(
            c.withdraw(alice(), token, 1_000, None),
            Err(WithdrawError::Rejected(paused.clone()))
        );
        assert_eq!(
            c.deposit(alice(), token, 1_000),
            Err(DepositError::Rejected(paused))
        );
        assert_eq!(c.balance(alice(), token), 100_000);
        assert!(!c.dex.config().paused.withdrawals);
        c.deposit_ok(c.fake_other, bob(), 1_000);
        CustodyEnv::completed_block(&c.withdraw(bob(), c.fake_other, 500, None));
        c.skip_solvency(token);
        c.assert_bystander_unharmed();
    });
}

#[test]
fn row_18_a_ledger_that_calls_back_into_the_dex_cannot_spend_twice() {
    with_custody(|c| {
        c.bystander_deposits();
        let token = c.fake;
        let fake = c.fake_ledger(token);
        // The ledger's own account, which only the ledger controls.
        let attacker = Account {
            owner: token.ledger,
            subaccount: None,
        };
        fake.mint(attacker, 100_000);
        fake.set_allowance(attacker, c.dex_account(), 1_000_000);
        let deposit = OutgoingCall::new(
            c.dex_id(),
            "deposit",
            CustodyEnv::deposit_args(token, 10_000, attacker),
        );
        let everything = 10_000 - FAKE_FEE;
        let withdraw = OutgoingCall::new(
            c.dex_id(),
            "withdraw",
            CustodyEnv::withdraw_args(token, everything, attacker, None),
        );
        let deposited = |reply: Vec<u8>| {
            let reply: deposit::Response = CustodyEnv::decode(&reply);
            assert!(reply.is_ok(), "{reply:?}");
        };
        let refused = WithdrawError::InsufficientDexBalance {
            token: token.ledger,
            balance: Nat::from(0u8),
            required: Nat::from(10_000u32),
        };
        deposited(fake.call_as_ledger(deposit.clone()).unwrap());
        assert_eq!(c.balance(attacker, token), 10_000);

        // Withdraw everything, and while the DEX waits, the same again: the debit was
        // committed before the ledger call, so the second sees nothing left.
        fake.misbehave_next(Method::Transfer, Misbehaviour::Reenter(withdraw.clone()), 1);
        let reply: withdraw::Response =
            CustodyEnv::decode(&fake.call_as_ledger(withdraw.clone()).unwrap());
        CustodyEnv::completed_block(&reply);
        let reentered: withdraw::Response =
            CustodyEnv::decode(fake.reentries()[0].as_ref().unwrap());
        assert_eq!(reentered, Err(refused.clone()));
        assert_eq!(c.balance(attacker, token), 0);

        // Deposit, and while the DEX waits, withdraw it: a deposit is credited only after its
        // answer, so the withdrawal sees nothing.
        fake.misbehave_next(
            Method::TransferFrom,
            Misbehaviour::Reenter(withdraw.clone()),
            1,
        );
        deposited(fake.call_as_ledger(deposit.clone()).unwrap());
        let reentered: withdraw::Response =
            CustodyEnv::decode(fake.reentries()[1].as_ref().unwrap());
        assert_eq!(reentered, Err(refused));
        assert_eq!(c.balance(attacker, token), 10_000);

        // Deposit, and while the DEX waits, deposit again: two deposits, each credited once.
        fake.misbehave_next(
            Method::TransferFrom,
            Misbehaviour::Reenter(deposit.clone()),
            1,
        );
        deposited(fake.call_as_ledger(deposit.clone()).unwrap());
        deposited(fake.reentries()[2].clone().unwrap());
        assert_eq!(c.balance(attacker, token), 30_000);

        // Withdraw, and while the DEX waits, deposit: both count once.
        fake.misbehave_next(Method::Transfer, Misbehaviour::Reenter(deposit), 1);
        let reply: withdraw::Response = CustodyEnv::decode(&fake.call_as_ledger(withdraw).unwrap());
        CustodyEnv::completed_block(&reply);
        deposited(fake.reentries()[3].clone().unwrap());
        assert_eq!(c.balance(attacker, token), 30_000);
        assert_eq!(
            c.wallet(token, attacker),
            100_000 - 5 * (10_000 + FAKE_FEE) + 2 * everything
        );
        c.assert_bystander_unharmed();
    });
}

/// Row 19: a stopped ledger rejects every call, which the DEX cannot tell from a ledger that
/// trapped after moving the tokens: the withdrawal is a lost answer on every ledger kind, and
/// the token closes, so the next calls are refused before anything is sent. Once the ledger
/// answers the settle timer's fee read, the token opens again.
#[test]
fn row_19_a_stopped_ledger_rejects_the_call() {
    with_custody(|c| {
        c.bystander_deposits();
        for token in [c.fake, c.fake_other] {
            c.deposit_ok(token, alice(), 100_000);
            c.ready_to_deposit(token, bob(), 1_000);
            // The lost answer closes the token until a settle run's fee read opens it.
            let lost = c.lost_withdrawal(alice(), token, 1_000);
            c.run_settle_timer();
            c.stop_ledger(token);
            let withdrawal =
                CustodyEnv::pending_withdrawal(c.withdraw(alice(), token, 2_000, None));
            let down = CommonError::LedgerDown {
                token: token.ledger,
            };
            assert_eq!(
                c.deposit(bob(), token, 1_000),
                Err(DepositError::Rejected(down.clone()))
            );
            assert_eq!(
                c.withdraw(alice(), token, 1_000, None),
                Err(WithdrawError::Rejected(down))
            );
            assert_eq!(c.balance(alice(), token), 100_000 - 3_000 - 2 * FAKE_FEE);
            match token.kind {
                LedgerKind::Dfinity => {
                    // The fee read fails too: the token stays closed, and nothing is sent
                    // again.
                    c.run_settle_timer();
                    for id in [lost, withdrawal] {
                        assert_eq!(c.status_of(id), Open::Pending, "transfer {id}");
                    }
                    // The fee read answers and opens the token; then the resends settle the
                    // lost one by Duplicate and run the rejected one once.
                    c.start_ledger(token);
                    c.run_settle_timer();
                    c.run_settle_timer();
                    for id in [lost, withdrawal] {
                        assert_eq!(c.transfer(id), None, "transfer {id}");
                    }
                    assert_eq!(c.wallet(token, alice()), 3_000);
                }
                LedgerKind::Other => {
                    for id in [lost, withdrawal] {
                        assert_eq!(c.status_of(id), Open::Stuck, "transfer {id}");
                    }
                    c.start_ledger(token);
                    c.run_settle_timer();
                    settles_once_or_sticks(c, token, &[lost, withdrawal]);
                }
            }
            let landed = c.deposit(bob(), token, 1_000);
            assert!(landed.is_ok(), "{landed:?}");
            assert_eq!(c.balance(bob(), token), 1_000);
        }
        c.assert_bystander_unharmed();
    });
}

#[test]
fn row_20_a_fake_withdrawal_hurts_only_its_recipient() {
    with_custody(|c| {
        c.bystander_deposits();
        for token in [c.fake, c.fake_other] {
            let fake = c.fake_ledger(token);
            c.deposit_ok(token, alice(), 100_000);
            fake.misbehave_next(Method::Transfer, Misbehaviour::FakeOk(Nat::from(5u8)), 1);
            assert_eq!(
                CustodyEnv::completed_block(&c.withdraw(alice(), token, 1_000, Some(bob()))),
                Nat::from(5u8)
            );
            // Booked as paid; bob got nothing, and the DEX still holds the tokens.
            assert_eq!(c.wallet(token, bob()), 0);
            assert_eq!(c.balance(alice(), token), 100_000 - 1_000 - FAKE_FEE);
            let numbers = c.solvency(token);
            assert_eq!(numbers.held, numbers.books + 1_000 + FAKE_FEE);
            c.skip_solvency(token);
        }
        c.assert_bystander_unharmed();
    });
}

#[test]
fn row_23_open_transfers_of_one_token_make_only_that_token_busy() {
    let limits = Limits {
        max_open_transfers_per_token: 3,
        ..default_limits()
    };
    with_custody_limits(Some(limits), |c| {
        c.bystander_deposits();
        for token in [c.fake, c.fake_other] {
            c.deposit_ok(token, alice(), 100_000);
            // Three open transfers fill the room: on a DFINITY ledger, lost answers that wait
            // for the settle timer; on another, where a lost answer is Stuck at once and holds
            // no room, three withdrawals the ledger holds.
            let fake = c.fake_ledger(token);
            let (lost, held) = match token.kind {
                LedgerKind::Dfinity => {
                    // Each lost answer closes the token until a settle run's fee read opens
                    // it; while it is closed the run sends nothing again.
                    let ids: Vec<u64> = (0..3)
                        .map(|_| {
                            let id = c.lost_withdrawal(alice(), token, 1_000);
                            c.run_settle_timer();
                            id
                        })
                        .collect();
                    (ids, Vec::new())
                }
                LedgerKind::Other => {
                    fake.hold_next(3);
                    let calls: Vec<RawMessageId> = (0..3)
                        .map(|_| c.submit_withdraw(alice(), token, 1_000, None))
                        .collect();
                    c.rounds(5);
                    (Vec::new(), calls)
                }
            };
            let busy = CommonError::TokenBusy {
                token: token.ledger,
            };
            assert_eq!(
                c.withdraw(alice(), token, 1_000, None),
                Err(WithdrawError::Rejected(busy.clone()))
            );
            assert_eq!(
                c.deposit(bob(), token, 1_000),
                Err(DepositError::Rejected(busy.clone()))
            );
            // Every other token works.
            c.deposit_ok(c.icrc, bob(), 100_000);
            CustodyEnv::completed_block(&c.withdraw(bob(), c.icrc, 1_000, None));

            // The settle timer closes the lost ones; the held ones complete once the ledger
            // answers. The token is free again.
            match token.kind {
                LedgerKind::Dfinity => settles_once_or_sticks(c, token, &lost),
                LedgerKind::Other => {
                    fake.release();
                    c.rounds(10);
                    for call in held {
                        let reply: withdraw::Response = c.outcome(call);
                        CustodyEnv::completed_block(&reply);
                    }
                }
            }
            CustodyEnv::completed_block(&c.withdraw(alice(), token, 1_000, None));
        }
        c.assert_bystander_unharmed();
    });
}

#[test]
fn row_24_huge_balance_and_allowance_answers_change_nothing() {
    with_custody(|c| {
        c.bystander_deposits();
        let token = c.fake;
        let fake = c.fake_ledger(token);
        fake.set_answer(Query::BalanceOf, Some(beyond_128_bits()));
        fake.set_answer(Query::Allowance, Some(beyond_128_bits()));

        // The DEX never asks these for money: deposits and withdrawals go on as before.
        c.ready_to_deposit(token, alice(), 10_000);
        let reply = c.deposit(alice(), token, 10_000);
        assert!(reply.is_ok(), "{reply:?}");
        CustodyEnv::completed_block(&c.withdraw(alice(), token, 1_000, None));
        // The lost answer closed the token: the first settle run's fee read opens it, and
        // the next sends the call again.
        let lost = c.lost_withdrawal(alice(), token, 1_000);
        c.run_settle_timer();
        c.run_settle_timer();
        assert_eq!(c.transfer(lost), None);
        assert_eq!(c.balance(alice(), token), 10_000 - 2 * (1_000 + FAKE_FEE));

        // The lies end before the checks read the DEX's ledger balance.
        fake.set_answer(Query::BalanceOf, None);
        fake.set_answer(Query::Allowance, None);
        assert_eq!(c.wallet(token, alice()), 2_000);
        c.assert_bystander_unharmed();
    });
}

// The swap and liquidity parts of rows 7, 8, 18 and 20.

use swapic_dex_api_canister::add_liquidity::{self, AddLiquidityError, AddLiquidityOk};
use swapic_dex_api_canister::swap::{self, SwapError, SwapOk};
use swapic_dex_api_canister::{
    Delivery, LiquidityAmounts, LiquidityFailure, SwapFailure, WithdrawalStatus,
};

use crate::swapic_dex_suite::setup::trading::{
    add_args, amounts, exact_input, exact_output, from_dex, from_wallet, nat, open_args, quote_of,
    raw, reserve, swap_args, to_dex, to_wallet, withdrawal_of, Pool, FEE_MEDIUM,
};

/// The account of the ledger of `token` itself, which only that ledger controls.
fn ledger_account(token: Token) -> Account {
    Account {
        owner: token.ledger,
        subaccount: None,
    }
}

/// A range the price stays out of, so that a position there holds only `token`, and the
/// amounts that put `amount` of `token` in it.
fn one_sided(pool: &Pool, token: Token, amount: u128) -> ((i32, i32), LiquidityAmounts) {
    if token == pool.token0 {
        ((600, 1_200), amounts(amount, 0))
    } else {
        ((-1_200, -600), amounts(0, amount))
    }
}

/// The ledger of `token` calls `outer` as itself and, while the DEX waits for the `method`
/// transfer that call makes, calls `inner`. Returns both replies.
fn with_reentry(
    c: &CustodyEnv,
    token: Token,
    method: Method,
    outer: OutgoingCall,
    inner: OutgoingCall,
) -> (Vec<u8>, Vec<u8>) {
    let fake = c.fake_ledger(token);
    let earlier = fake.reentries().len();
    fake.misbehave_next(method, Misbehaviour::Reenter(inner), 1);
    let outer = fake
        .call_as_ledger(outer)
        .expect("the ledger's call failed");
    let inner = fake.reentries()[earlier]
        .clone()
        .expect("the reentrant call failed");
    (outer, inner)
}

fn swapped(reply: &[u8]) -> SwapOk {
    let reply: swap::Response = CustodyEnv::decode(reply);
    reply.expect("the swap failed")
}

fn added(reply: &[u8]) -> AddLiquidityOk {
    let reply: add_liquidity::Response = CustodyEnv::decode(reply);
    reply.expect("the liquidity was not added")
}

/// `reply` refuses a liquidity call for lack of `token` in a DEX balance holding `balance`.
fn refused_for_balance(reply: &[u8], token: Token, balance: u128) {
    let reply: add_liquidity::Response = CustodyEnv::decode(reply);
    assert!(
        matches!(
            &reply,
            Err(AddLiquidityError::Rejected(LiquidityFailure::InsufficientDexBalance {
                token: refused,
                balance: held,
                ..
            })) if *refused == token.ledger && *held == nat(balance)
        ),
        "{reply:?}"
    );
}

/// Rows 7 and 8 for swaps: the ledger answers the deposit of a swap from bob's empty wallet
/// with `lie`, and shows his allowance, which the DEX reads first on a ledger of another
/// kind. The swap runs on the deposit that never happened and bob takes real tokens,
/// but only out of the pools of the lying token; no pool pays more than it holds, and every
/// other pool stays as it was. Bob is a canister, so his swaps reach the method without the
/// door, as an attacker's would; the same swaps sent by ingress meet the door.
fn fake_deposits_drain_only_their_pools(lie: fn(Nat) -> Misbehaviour) {
    with_custody(|c| {
        c.bystander_deposits();
        let payer = canister_payer(&c.dex);
        let bob = payer.account;
        let honest = c.liquid_pool(c.icrc, c.add_fake(FAKE_FEE), FEE_MEDIUM);
        let mut untouched = vec![(honest, c.pool_view(&honest))];
        for token in [c.fake, c.fake_other] {
            let pool = c.liquid_pool(token, c.icrc, FEE_MEDIUM);
            let held = reserve(&c.pool_view(&pool), c.icrc);
            let take = held / 10 * 9;
            let route = exact_output(c.icrc, &[(token, FEE_MEDIUM)], take, 0);
            let cost = raw(&c.quote(&quote_of(&route)).expect("no quote").amount_in);
            let route = exact_output(c.icrc, &[(token, FEE_MEDIUM)], take, cost);
            let args = swap_args(route, from_wallet(bob), to_dex(bob));
            c.fake_ledger(token)
                .set_allowance(bob, c.dex_account(), cost + token.fee);
            c.fake_ledger(token)
                .misbehave_next(Method::TransferFrom, lie(Nat::from(77u8)), 1);
            let ok = c.swap(bob.owner, &args).expect("the swap failed");
            assert_eq!((raw(&ok.amount_in), raw(&ok.amount_out)), (cost, take));
            assert_eq!(c.balance(bob, c.icrc), take);
            assert_eq!(reserve(&c.pool_view(&pool), c.icrc), held - take);
            // The token's books count tokens its ledger never moved.
            let numbers = c.solvency(token);
            assert_eq!(numbers.held + cost, numbers.books);
            c.skip_solvency(token);
            // What bob took is real: he withdraws it.
            let wallet = c.wallet(c.icrc, bob);
            CustodyEnv::completed_block(&c.withdraw(bob, c.icrc, take - REAL_FEE, None));
            assert_eq!(c.wallet(c.icrc, bob), wallet + take - REAL_FEE);
            // However much the ledger lets him pay, the pool pays no more than it holds: the
            // ledger lies again and credits him 2^100 tokens, which he offers from his DEX
            // balance.
            let left = held - take;
            let plenty = 1u128 << 100;
            c.fake_ledger(token)
                .set_allowance(bob, c.dex_account(), plenty + token.fee);
            c.fake_ledger(token)
                .misbehave_next(Method::TransferFrom, lie(Nat::from(78u8)), 1);
            let credited = c.deposit(bob, token, plenty);
            assert!(credited.is_ok(), "{credited:?}");
            let route = exact_output(c.icrc, &[(token, FEE_MEDIUM)], left + 1, plenty);
            let args = swap_args(route, from_dex(bob), to_dex(bob));
            let short = SwapFailure::NotEnoughLiquidity { pool: pool.key };
            let door = c.moves_nothing(|| door_refused(&c.dex, bob.owner, &args));
            assert_eq!(door.reason, would_fail(&short));
            let reply = c.moves_nothing(|| payer.swap(&c.dex, &args));
            assert_eq!(reply, Err(SwapError::Rejected(short)));
            // The pools without this token, and the pools of the other lying token, did not
            // move.
            for (pool, view) in &untouched {
                assert_eq!(c.pool_view(pool), *view);
            }
            untouched.push((pool, c.pool_view(&pool)));
        }
        c.assert_bystander_unharmed();
    });
}

/// Rows 8 and 20 for swaps: alice swaps from her DEX balance to bob's wallet, and the ledger
/// answers the withdrawal of the output with `lie`. The DEX books it as paid while bob got
/// nothing, and still holds the tokens: only bob, a user of that token, is hurt.
fn fake_output_withdrawals_hurt_only_their_recipient(lie: fn(Nat) -> Misbehaviour) {
    with_custody(|c| {
        c.bystander_deposits();
        let honest = c.liquid_pool(c.icrc, c.add_fake(FAKE_FEE), FEE_MEDIUM);
        let untouched = c.pool_view(&honest);
        c.deposit_ok(c.icrc, alice(), 200_000);
        for token in [c.fake, c.fake_other] {
            let pool = c.liquid_pool(token, c.icrc, FEE_MEDIUM);
            let before = c.solvency(token);
            let pool_held = reserve(&c.pool_view(&pool), token);
            let alice_held = c.balance(alice(), c.icrc);
            c.fake_ledger(token)
                .misbehave_next(Method::Transfer, lie(Nat::from(5u8)), 1);
            let route = exact_input(c.icrc, &[(token, FEE_MEDIUM)], 100_000, 0);
            let args = swap_args(route, from_dex(alice()), to_wallet(bob()));
            let sent = withdrawal_of(&c.swap(alice().owner, &args).expect("the swap failed"));
            assert_eq!(
                sent.status,
                WithdrawalStatus::Completed {
                    block_index: Nat::from(5u8)
                }
            );
            let paid = raw(&sent.amount) + raw(&sent.fee);
            assert_eq!(c.balance(alice(), c.icrc), alice_held - 100_000);
            assert_eq!(reserve(&c.pool_view(&pool), token), pool_held - paid);
            // Booked as paid; bob got nothing, and the DEX still holds the tokens.
            assert_eq!(c.wallet(token, bob()), 0);
            let after = c.solvency(token);
            assert_eq!(after.held, before.held);
            assert_eq!(after.held, after.books + paid);
            c.skip_solvency(token);
        }
        assert_eq!(c.pool_view(&honest), untouched);
        c.assert_bystander_unharmed();
    });
}

#[test]
fn row_7_a_fake_deposit_lets_a_swap_drain_only_the_pools_of_its_token() {
    fake_deposits_drain_only_their_pools(Misbehaviour::FakeOk);
}

#[test]
fn row_8_a_fake_duplicate_deposit_lets_a_swap_drain_only_the_pools_of_its_token() {
    fake_deposits_drain_only_their_pools(Misbehaviour::FakeDuplicate);
}

#[test]
fn row_8_a_fake_duplicate_for_a_swap_output_hurts_only_its_recipient() {
    fake_output_withdrawals_hurt_only_their_recipient(Misbehaviour::FakeDuplicate);
}

#[test]
fn row_20_a_fake_withdrawal_of_a_swap_output_hurts_only_its_recipient() {
    fake_output_withdrawals_hurt_only_their_recipient(Misbehaviour::FakeOk);
}

#[test]
fn row_18_a_ledger_that_calls_back_during_a_swap_cannot_spend_twice() {
    with_custody(|c| {
        c.bystander_deposits();
        let token = c.fake;
        let pool = c.liquid_pool(token, c.icrc, FEE_MEDIUM);
        let attacker = ledger_account(token);
        let fake = c.fake_ledger(token);
        fake.mint(attacker, 1_000_000);
        fake.set_allowance(attacker, c.dex_account(), 1_000_000);
        let dex = c.dex_id();
        let amount = 10_000;
        let (ticks, desired) = one_sided(&pool, token, amount);
        let open = open_args(&pool, ticks, desired.clone(), from_wallet(attacker));
        let opened = added(
            &fake
                .call_as_ledger(OutgoingCall::new(dex, "open_position", open))
                .unwrap(),
        );
        let id = opened.position_id;
        let sell = |from| {
            let route = exact_input(token, &[(c.icrc, FEE_MEDIUM)], amount, 0);
            OutgoingCall::new(dex, "swap", swap_args(route, from, to_dex(attacker)))
        };
        let held = c.balance(attacker, token);
        let mut bought = 0;

        // A swap from the wallet, and while the DEX waits for its deposit, the ledger spends
        // the deposit again from the DEX balance: by a swap, a withdrawal or add_liquidity.
        // A deposit is credited only after its answer, so each sees only what was there.
        let (outer, inner) = with_reentry(
            c,
            token,
            Method::TransferFrom,
            sell(from_wallet(attacker)),
            sell(from_dex(attacker)),
        );
        bought += raw(&swapped(&outer).amount_out);
        let inner: swap::Response = CustodyEnv::decode(&inner);
        let short = SwapFailure::InsufficientDexBalance {
            token: token.ledger,
            balance: nat(held),
            required: nat(amount),
        };
        assert_eq!(inner, Err(SwapError::Rejected(short)));

        let withdrawal = CustodyEnv::withdraw_args(token, amount, attacker, None);
        let (outer, inner) = with_reentry(
            c,
            token,
            Method::TransferFrom,
            sell(from_wallet(attacker)),
            OutgoingCall::new(dex, "withdraw", withdrawal),
        );
        bought += raw(&swapped(&outer).amount_out);
        let inner: withdraw::Response = CustodyEnv::decode(&inner);
        let short = WithdrawError::InsufficientDexBalance {
            token: token.ledger,
            balance: nat(held),
            required: nat(amount + FAKE_FEE),
        };
        assert_eq!(inner, Err(short));

        let add = add_args(id, desired, from_dex(attacker));
        let (outer, inner) = with_reentry(
            c,
            token,
            Method::TransferFrom,
            sell(from_wallet(attacker)),
            OutgoingCall::new(dex, "add_liquidity", add),
        );
        bought += raw(&swapped(&outer).amount_out);
        refused_for_balance(&inner, token, held);
        assert_eq!(c.position(id).unwrap().liquidity, opened.liquidity);

        // A deposit while the DEX waits: two deposits, each counted once.
        let deposit = CustodyEnv::deposit_args(token, amount, attacker);
        let (outer, inner) = with_reentry(
            c,
            token,
            Method::TransferFrom,
            sell(from_wallet(attacker)),
            OutgoingCall::new(dex, "deposit", deposit),
        );
        bought += raw(&swapped(&outer).amount_out);
        let inner: deposit::Response = CustodyEnv::decode(&inner);
        assert!(inner.is_ok(), "{inner:?}");
        assert_eq!(c.balance(attacker, token), held + amount);
        assert_eq!(c.balance(attacker, c.icrc), bought);

        // Everything bought, swapped back to the wallet; while the DEX sends the output, the
        // same swap again: its input left the DEX balance before the call.
        let route = exact_input(c.icrc, &[(token, FEE_MEDIUM)], bought, 0);
        let back = swap_args(route, from_dex(attacker), to_wallet(attacker));
        let wallet = c.wallet(token, attacker);
        let (outer, inner) = with_reentry(
            c,
            token,
            Method::Transfer,
            OutgoingCall::new(dex, "swap", back.clone()),
            OutgoingCall::new(dex, "swap", back),
        );
        let sent = withdrawal_of(&swapped(&outer));
        assert!(matches!(sent.status, WithdrawalStatus::Completed { .. }));
        let inner: swap::Response = CustodyEnv::decode(&inner);
        let short = SwapFailure::InsufficientDexBalance {
            token: c.icrc.ledger,
            balance: nat(0),
            required: nat(bought),
        };
        assert_eq!(inner, Err(SwapError::Rejected(short)));
        assert_eq!(c.balance(attacker, c.icrc), 0);
        assert_eq!(c.wallet(token, attacker), wallet + raw(&sent.amount));
        c.assert_bystander_unharmed();
    });
}

#[test]
fn row_18_a_ledger_that_calls_back_during_add_liquidity_cannot_spend_twice() {
    with_custody(|c| {
        c.bystander_deposits();
        let token = c.fake;
        let pool = c.liquid_pool(token, c.icrc, FEE_MEDIUM);
        let attacker = ledger_account(token);
        let fake = c.fake_ledger(token);
        fake.mint(attacker, 1_000_000);
        fake.set_allowance(attacker, c.dex_account(), 1_000_000);
        let dex = c.dex_id();
        let amount = 10_000;
        let (ticks, desired) = one_sided(&pool, token, amount);

        // A position opened from the wallet, and while the DEX waits for its deposit, the
        // same from the DEX balance: the deposit is credited only after its answer.
        let open = |from| {
            let args = open_args(&pool, ticks, desired.clone(), from);
            OutgoingCall::new(dex, "open_position", args)
        };
        let (outer, inner) = with_reentry(
            c,
            token,
            Method::TransferFrom,
            open(from_wallet(attacker)),
            open(from_dex(attacker)),
        );
        let opened = added(&outer);
        refused_for_balance(&inner, token, 0);
        let id = opened.position_id;
        let mut liquidity = raw(&opened.liquidity);

        // Liquidity added from the wallet, and while the DEX waits for its deposit, the
        // ledger spends the deposit again from the DEX balance: by add_liquidity, a
        // withdrawal or a swap.
        let add =
            |from| OutgoingCall::new(dex, "add_liquidity", add_args(id, desired.clone(), from));
        let held = c.balance(attacker, token);
        let (outer, inner) = with_reentry(
            c,
            token,
            Method::TransferFrom,
            add(from_wallet(attacker)),
            add(from_dex(attacker)),
        );
        liquidity += raw(&added(&outer).liquidity_added);
        refused_for_balance(&inner, token, held);

        let held = c.balance(attacker, token);
        let withdrawal = CustodyEnv::withdraw_args(token, amount, attacker, None);
        let (outer, inner) = with_reentry(
            c,
            token,
            Method::TransferFrom,
            add(from_wallet(attacker)),
            OutgoingCall::new(dex, "withdraw", withdrawal),
        );
        liquidity += raw(&added(&outer).liquidity_added);
        let inner: withdraw::Response = CustodyEnv::decode(&inner);
        let short = WithdrawError::InsufficientDexBalance {
            token: token.ledger,
            balance: nat(held),
            required: nat(amount + FAKE_FEE),
        };
        assert_eq!(inner, Err(short));

        let held = c.balance(attacker, token);
        let route = exact_input(token, &[(c.icrc, FEE_MEDIUM)], amount, 0);
        let sell = swap_args(route, from_dex(attacker), to_dex(attacker));
        let (outer, inner) = with_reentry(
            c,
            token,
            Method::TransferFrom,
            add(from_wallet(attacker)),
            OutgoingCall::new(dex, "swap", sell),
        );
        liquidity += raw(&added(&outer).liquidity_added);
        let inner: swap::Response = CustodyEnv::decode(&inner);
        let short = SwapFailure::InsufficientDexBalance {
            token: token.ledger,
            balance: nat(held),
            required: nat(amount),
        };
        assert_eq!(inner, Err(SwapError::Rejected(short)));

        // A deposit while the DEX waits: two deposits, each counted once.
        let held = c.balance(attacker, token);
        let deposit = CustodyEnv::deposit_args(token, amount, attacker);
        let (outer, inner) = with_reentry(
            c,
            token,
            Method::TransferFrom,
            add(from_wallet(attacker)),
            OutgoingCall::new(dex, "deposit", deposit),
        );
        let last = added(&outer);
        liquidity += raw(&last.liquidity_added);
        let inner: deposit::Response = CustodyEnv::decode(&inner);
        assert!(inner.is_ok(), "{inner:?}");
        // An unused part at or below the fee stays in the DEX balance.
        let kept: u128 = last
            .refunds
            .iter()
            .map(|refund| match refund {
                Delivery::DexBalance(credit) => raw(&credit.amount),
                Delivery::Wallet(_) => 0,
            })
            .sum();
        assert_eq!(c.balance(attacker, token), held + amount + kept);
        assert_eq!(raw(&c.position(id).unwrap().liquidity), liquidity);
        c.assert_bystander_unharmed();
    });
}

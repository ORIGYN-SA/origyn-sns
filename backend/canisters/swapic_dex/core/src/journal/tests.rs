use candid::Principal;
use minicbor::{Decode, Encode};
use proptest::prelude::*;

use super::*;
use crate::types::LedgerKind;

const NOW: u64 = 1_700_000_000_000_000_000;
const LATER: u64 = NOW + 5_000_000_000;

fn alice() -> Account {
    Account::new(Principal::from_slice(&[1; 10]), None)
}

fn bob() -> Account {
    Account::new(Principal::from_slice(&[2; 10]), Some([7; 32]))
}

fn dex() -> Principal {
    Principal::from_slice(&[9; 10])
}

fn pull() -> TransferRecord {
    TransferRecord::pull(
        TransferId(41),
        TokenId(3),
        alice(),
        1_000,
        Purpose::Funding(EventId(8)),
        NOW,
    )
    .unwrap()
}

fn push() -> TransferRecord {
    let amounts = PushAmounts {
        gross: 1_000,
        fee: 10,
    };
    TransferRecord::push(
        TransferId(42),
        TokenId(3),
        bob(),
        Owner::Account(alice()),
        amounts,
        Purpose::Withdraw,
        NOW,
    )
    .unwrap()
}

fn lost() -> LedgerReply {
    LedgerReply::Unknown {
        message: ErrorText::new("SysUnknown: timeout"),
    }
}

/// The record after one lost reply: the second column of the table.
fn after_lost(record: TransferRecord) -> TransferRecord {
    record.after_unknown(&lost(), NOW)
}

fn refused(error: LedgerError) -> LedgerReply {
    LedgerReply::Refused(error)
}

fn rejected() -> LedgerReply {
    LedgerReply::Rejected {
        message: ErrorText::new("canister stopped"),
    }
}

fn dfinity(record: &TransferRecord, reply: &LedgerReply) -> Settlement {
    on_reply(record, LedgerKind::Dfinity, reply, LATER)
}

fn other(record: &TransferRecord, reply: &LedgerReply) -> Settlement {
    on_reply(record, LedgerKind::Other, reply, LATER)
}

fn failed(reply: &LedgerReply) -> Settlement {
    Settlement::Failed {
        cause: FailCause::Reply(reply.clone()),
        pause_withdrawals: false,
    }
}

/// Every refusal that proves nothing after a lost reply.
fn other_errors() -> Vec<LedgerReply> {
    vec![
        refused(LedgerError::BadBurn { min_burn_amount: 5 }),
        refused(LedgerError::TemporarilyUnavailable),
        refused(LedgerError::GenericError {
            error_code: 7,
            message: ErrorText::new("throttled"),
        }),
        rejected(),
    ]
}

fn round_trip<T>(value: &T) -> T
where
    T: Encode<()> + for<'b> Decode<'b, ()>,
{
    minicbor::decode(&minicbor::to_vec(value).unwrap()).unwrap()
}

#[test]
fn memo_is_the_prefix_then_the_big_endian_id() {
    assert_eq!(
        &memo(TransferId(0x0102_0304_0506_0708)),
        b"SWAPICDX\x01\x02\x03\x04\x05\x06\x07\x08"
    );
    assert_eq!(&memo(TransferId(0))[..8], &MEMO_PREFIX);
    assert_ne!(memo(TransferId(1)), memo(TransferId(2)));
    assert_eq!(&memo(TransferId(u64::MAX))[8..], &[0xFF; 8]);
}

#[test]
fn pull_records_hold_the_amount_without_a_fee() {
    let record = pull();
    assert_eq!(record.kind, TransferKind::Pull { from: alice() });
    assert_eq!(record.owner, Owner::Account(alice()));
    assert_eq!(
        (record.gross, record.amount, record.fee),
        (1_000, 1_000, None)
    );
    assert_eq!(record.memo, memo(TransferId(41)));
    assert_eq!(record.created_at_time, NOW);
    assert_eq!(record.state, TransferState::InFlight { since: NOW });
    assert_eq!(
        (
            record.attempts,
            record.any_unknown,
            record.last_error.clone()
        ),
        (0, false, None)
    );
    assert!(!record.is_push());
    assert_eq!(
        TransferRecord::pull(TransferId(1), TokenId(3), alice(), 0, Purpose::Deposit, NOW),
        Err(JournalError::ZeroAmount)
    );
}

#[test]
fn push_records_pay_the_fee_out_of_gross() {
    let record = push();
    assert_eq!(record.kind, TransferKind::Push { to: bob() });
    assert_eq!(
        (record.gross, record.amount, record.fee),
        (1_000, 990, Some(10))
    );
    assert!(record.is_push());
    let build = |gross, fee| {
        let amounts = PushAmounts { gross, fee };
        TransferRecord::push(
            TransferId(1),
            TokenId(3),
            bob(),
            Owner::Protocol,
            amounts,
            Purpose::ProtocolFees,
            NOW,
        )
    };
    assert_eq!(build(11, 10).unwrap().amount, 1);
    assert_eq!(
        build(10, 10),
        Err(JournalError::GrossNotAboveFee { gross: 10, fee: 10 })
    );
    assert_eq!(
        build(9, 10),
        Err(JournalError::GrossNotAboveFee { gross: 9, fee: 10 })
    );
    assert_eq!(build(u128::MAX, 0).unwrap().amount, u128::MAX);
}

// The settlement table, first column: every earlier attempt had a definite answer.

#[test]
fn table_ok_settles_before_a_lost_reply() {
    let reply = LedgerReply::Executed {
        block_index: 812_345,
    };
    let settled = Settlement::Settled {
        block_index: 812_345,
        duplicate: false,
    };
    assert_eq!(dfinity(&pull(), &reply), settled);
    assert_eq!(dfinity(&push(), &reply), settled);
}

#[test]
fn table_duplicate_settles_before_a_lost_reply() {
    let reply = refused(LedgerError::Duplicate { duplicate_of: 77 });
    let settled = Settlement::Settled {
        block_index: 77,
        duplicate: true,
    };
    assert_eq!(dfinity(&pull(), &reply), settled);
    assert_eq!(dfinity(&push(), &reply), settled);
}

#[test]
fn table_badfee_push_rebuilds_with_the_new_fee_once() {
    let reply = refused(LedgerError::BadFee { expected_fee: 20 });
    assert_eq!(dfinity(&push(), &reply), Settlement::RefreshFee);
    let rebuilt = push().rebuilt_with_fee(&reply, 20, LATER).unwrap();
    assert_eq!(
        (rebuilt.amount, rebuilt.fee, rebuilt.gross),
        (980, Some(20), 1_000)
    );
    assert_eq!(rebuilt.created_at_time, LATER);
    assert_eq!(rebuilt.state, TransferState::InFlight { since: LATER });
    assert_eq!(rebuilt.memo, push().memo);
    assert_eq!(rebuilt.attempts, 1);
    // A second BadFee in the same call fails the push for sure.
    assert_eq!(dfinity(&rebuilt, &reply), failed(&reply));
}

#[test]
fn table_badfee_push_fails_when_the_new_fee_eats_the_gross() {
    let reply = refused(LedgerError::BadFee {
        expected_fee: 1_000,
    });
    assert_eq!(
        push().rebuilt_with_fee(&reply, 1_000, LATER),
        Err(FailCause::FeeNotCovered { fee: 1_000 })
    );
    assert_eq!(
        push().rebuilt_with_fee(&reply, u128::MAX, LATER),
        Err(FailCause::FeeNotCovered { fee: u128::MAX })
    );
    assert_eq!(
        push().rebuilt_with_fee(&reply, 999, LATER).unwrap().amount,
        1
    );
}

#[test]
fn table_badfee_on_a_pull_fails() {
    // A pull sets no fee, so the ledger cannot refuse its fee; if it does, nothing moved.
    let reply = refused(LedgerError::BadFee { expected_fee: 20 });
    assert_eq!(dfinity(&pull(), &reply), failed(&reply));
    assert_eq!(
        pull().rebuilt_with_fee(&reply, 20, LATER),
        Err(FailCause::Reply(reply))
    );
}

#[test]
fn table_too_old_retries_once_then_fails() {
    let reply = refused(LedgerError::TooOld);
    for record in [pull(), push()] {
        let retry = Settlement::Retry {
            reason: RetryReason::TooOld,
        };
        assert_eq!(dfinity(&record, &reply), retry);
        let rebuilt = record.rebuilt(&reply, LATER);
        assert_eq!(rebuilt.created_at_time, LATER);
        assert_eq!(rebuilt.state, TransferState::InFlight { since: LATER });
        assert_eq!(
            (rebuilt.amount, rebuilt.fee, rebuilt.memo),
            (record.amount, record.fee, record.memo)
        );
        assert_eq!(dfinity(&rebuilt, &reply), failed(&reply));
    }
}

#[test]
fn table_created_in_future_retries_once_then_fails() {
    let reply = refused(LedgerError::CreatedInFuture {
        ledger_time: NOW - 1,
    });
    for record in [pull(), push()] {
        let retry = Settlement::Retry {
            reason: RetryReason::CreatedInFuture,
        };
        assert_eq!(dfinity(&record, &reply), retry);
        let rebuilt = record.rebuilt(&reply, LATER);
        assert_eq!(dfinity(&rebuilt, &reply), failed(&reply));
    }
}

#[test]
fn table_pull_insufficient_funds_or_allowance_fails() {
    for reply in [
        refused(LedgerError::InsufficientFunds { balance: 3 }),
        refused(LedgerError::InsufficientAllowance { allowance: 3 }),
    ] {
        assert_eq!(dfinity(&pull(), &reply), failed(&reply));
    }
}

#[test]
fn table_push_insufficient_funds_fails_and_pauses_withdrawals() {
    let reply = refused(LedgerError::InsufficientFunds { balance: 3 });
    let expected = Settlement::Failed {
        cause: FailCause::Reply(reply.clone()),
        pause_withdrawals: true,
    };
    assert_eq!(dfinity(&push(), &reply), expected);
}

#[test]
fn table_other_errors_fail_before_a_lost_reply() {
    let mut replies = other_errors();
    // A push cannot be refused for allowance; if a ledger says so, it is just another error.
    replies.push(refused(LedgerError::InsufficientAllowance { allowance: 0 }));
    for reply in replies {
        assert_eq!(dfinity(&push(), &reply), failed(&reply), "{reply:?}");
    }
    for reply in other_errors() {
        assert_eq!(dfinity(&pull(), &reply), failed(&reply), "{reply:?}");
    }
}

#[test]
fn table_unknown_stays_unknown_before_a_lost_reply() {
    assert_eq!(dfinity(&pull(), &lost()), Settlement::Unknown);
    assert_eq!(dfinity(&push(), &lost()), Settlement::Unknown);
}

// The settlement table, second column: some earlier attempt had no definite answer.

#[test]
fn table_ok_settles_after_a_lost_reply() {
    let reply = LedgerReply::Executed { block_index: 9 };
    let settled = Settlement::Settled {
        block_index: 9,
        duplicate: false,
    };
    assert_eq!(dfinity(&after_lost(pull()), &reply), settled);
    assert_eq!(dfinity(&after_lost(push()), &reply), settled);
}

#[test]
fn table_duplicate_settles_after_a_lost_reply() {
    let reply = refused(LedgerError::Duplicate {
        duplicate_of: 812_345,
    });
    let settled = Settlement::Settled {
        block_index: 812_345,
        duplicate: true,
    };
    assert_eq!(dfinity(&after_lost(pull()), &reply), settled);
    assert_eq!(dfinity(&after_lost(push()), &reply), settled);
}

#[test]
fn table_badfee_push_stays_unknown_after_a_lost_reply() {
    let reply = refused(LedgerError::BadFee { expected_fee: 20 });
    assert_eq!(dfinity(&after_lost(push()), &reply), Settlement::Unknown);
}

#[test]
fn table_too_old_after_a_lost_reply_is_stuck() {
    let reply = refused(LedgerError::TooOld);
    assert_eq!(dfinity(&after_lost(pull()), &reply), Settlement::Stuck);
    assert_eq!(dfinity(&after_lost(push()), &reply), Settlement::Stuck);
}

#[test]
fn table_created_in_future_stays_unknown_after_a_lost_reply() {
    let reply = refused(LedgerError::CreatedInFuture { ledger_time: 0 });
    assert_eq!(dfinity(&after_lost(pull()), &reply), Settlement::Unknown);
    assert_eq!(dfinity(&after_lost(push()), &reply), Settlement::Unknown);
}

#[test]
fn table_pull_insufficient_funds_or_allowance_fails_after_a_lost_reply() {
    for reply in [
        refused(LedgerError::InsufficientFunds { balance: 0 }),
        refused(LedgerError::InsufficientAllowance { allowance: 0 }),
    ] {
        assert_eq!(dfinity(&after_lost(pull()), &reply), failed(&reply));
    }
}

#[test]
fn table_push_insufficient_funds_fails_and_pauses_after_a_lost_reply() {
    let reply = refused(LedgerError::InsufficientFunds { balance: 0 });
    let expected = Settlement::Failed {
        cause: FailCause::Reply(reply.clone()),
        pause_withdrawals: true,
    };
    assert_eq!(dfinity(&after_lost(push()), &reply), expected);
}

#[test]
fn table_other_errors_stay_unknown_after_a_lost_reply() {
    for record in [after_lost(pull()), after_lost(push())] {
        for reply in other_errors() {
            assert_eq!(dfinity(&record, &reply), Settlement::Unknown, "{reply:?}");
        }
    }
    let allowance = refused(LedgerError::InsufficientAllowance { allowance: 0 });
    assert_eq!(
        dfinity(&after_lost(push()), &allowance),
        Settlement::Unknown
    );
}

#[test]
fn table_unknown_stays_unknown_after_a_lost_reply() {
    assert_eq!(dfinity(&after_lost(pull()), &lost()), Settlement::Unknown);
    assert_eq!(dfinity(&after_lost(push()), &lost()), Settlement::Unknown);
}

#[test]
fn dfinity_lost_reply_after_the_24_hour_window_is_stuck() {
    let record = after_lost(push());
    let end = record.created_at_time + DEDUP_WINDOW_NANOS;
    assert_eq!(
        on_reply(&record, LedgerKind::Dfinity, &lost(), end - 1),
        Settlement::Unknown
    );
    assert_eq!(
        on_reply(&record, LedgerKind::Dfinity, &lost(), end),
        Settlement::Stuck
    );
    let busy = refused(LedgerError::TemporarilyUnavailable);
    assert_eq!(
        on_reply(&record, LedgerKind::Dfinity, &busy, end),
        Settlement::Stuck
    );
    // A settling answer still settles after the window.
    let done = refused(LedgerError::Duplicate { duplicate_of: 1 });
    assert!(matches!(
        on_reply(&record, LedgerKind::Dfinity, &done, u64::MAX),
        Settlement::Settled { .. }
    ));
    // The window never wraps for a record made at the end of time.
    let late = TransferRecord {
        created_at_time: u64::MAX,
        ..record
    };
    assert_eq!(
        on_reply(&late, LedgerKind::Dfinity, &lost(), u64::MAX - 1),
        Settlement::Unknown
    );
}

#[test]
fn other_ledger_lost_reply_goes_straight_to_stuck() {
    assert_eq!(other(&pull(), &lost()), Settlement::Stuck);
    assert_eq!(other(&push(), &lost()), Settlement::Stuck);
}

#[test]
fn other_ledger_uses_the_first_column_before_a_lost_reply() {
    let ok = LedgerReply::Executed { block_index: 1 };
    assert_eq!(dfinity(&push(), &ok), other(&push(), &ok));
    let funds = refused(LedgerError::InsufficientFunds { balance: 0 });
    assert_eq!(other(&push(), &funds), dfinity(&push(), &funds));
    let too_old = refused(LedgerError::TooOld);
    assert_eq!(other(&pull(), &too_old), dfinity(&pull(), &too_old));
    let bad_fee = refused(LedgerError::BadFee { expected_fee: 1 });
    assert_eq!(other(&push(), &bad_fee), Settlement::RefreshFee);
    for reply in other_errors() {
        assert_eq!(other(&pull(), &reply), failed(&reply));
    }
    // After a rebuild without any lost reply, a lost reply is still Stuck.
    let rebuilt = pull().rebuilt(&too_old, LATER);
    assert_eq!(other(&rebuilt, &lost()), Settlement::Stuck);
}

#[test]
fn other_ledger_after_a_lost_reply_is_stuck_unless_it_executed() {
    let executed = LedgerReply::Executed { block_index: 12 };
    let duplicate = refused(LedgerError::Duplicate { duplicate_of: 13 });
    let mut unproven = other_errors();
    unproven.extend([
        refused(LedgerError::InsufficientFunds { balance: 0 }),
        refused(LedgerError::InsufficientAllowance { allowance: 0 }),
        refused(LedgerError::TooOld),
        lost(),
    ]);
    for record in [after_lost(pull()), after_lost(push())] {
        // Proof of execution settles even here: the record must not wait for an upgrade.
        assert_eq!(
            other(&record, &executed),
            Settlement::Settled {
                block_index: 12,
                duplicate: false
            }
        );
        assert_eq!(
            other(&record, &duplicate),
            Settlement::Settled {
                block_index: 13,
                duplicate: true
            }
        );
        for reply in &unproven {
            assert_eq!(other(&record, reply), Settlement::Stuck, "{reply:?}");
        }
    }
}

#[test]
fn finding_c3_unknown_keeps_debit() {
    // Alice withdraws; the reply is lost. The record stays, her debit stays, nothing returns.
    let record = push();
    assert_eq!(dfinity(&record, &lost()), Settlement::Unknown);
    let waiting = record.after_unknown(&lost(), NOW);
    assert_eq!(waiting.state, TransferState::Unknown { since: NOW });
    assert!(waiting.any_unknown);
    assert_eq!(
        (waiting.gross, waiting.amount, waiting.memo),
        (record.gross, record.amount, record.memo)
    );
    // The retry is the identical call: same memo, same created_at_time, same amounts.
    let TimerStep::Resend(resent) = timer_step(&waiting, LedgerKind::Dfinity, LATER, 0) else {
        panic!("expected a resend");
    };
    assert_eq!(resent.created_at_time, record.created_at_time);
    // Errors that prove nothing never give the tokens back.
    for reply in other_errors() {
        assert_eq!(dfinity(&resent, &reply), Settlement::Unknown);
    }
    // The ledger says the first attempt ran: paid once, and nothing returns to the books.
    let duplicate = refused(LedgerError::Duplicate {
        duplicate_of: 812_345,
    });
    assert!(matches!(
        dfinity(&resent, &duplicate),
        Settlement::Settled {
            duplicate: true,
            ..
        }
    ));
    assert_eq!(resent.closing_credit(true), None);
}

/// What one cell of the reply table settles to.
#[derive(Clone, Copy, Debug)]
enum Cell {
    Settled,
    Duplicate,
    Failed,
    FailedAndPause,
    Unknown,
    Stuck,
    RetryTooOld,
    RetryInFuture,
    RefreshFee,
}

impl Cell {
    fn settlement(self, reply: &LedgerReply) -> Settlement {
        let failed = |pause_withdrawals| Settlement::Failed {
            cause: FailCause::Reply(reply.clone()),
            pause_withdrawals,
        };
        match self {
            Cell::Settled => Settlement::Settled {
                block_index: 5,
                duplicate: false,
            },
            Cell::Duplicate => Settlement::Settled {
                block_index: 6,
                duplicate: true,
            },
            Cell::Failed => failed(false),
            Cell::FailedAndPause => failed(true),
            Cell::Unknown => Settlement::Unknown,
            Cell::Stuck => Settlement::Stuck,
            Cell::RetryTooOld => Settlement::Retry {
                reason: RetryReason::TooOld,
            },
            Cell::RetryInFuture => Settlement::Retry {
                reason: RetryReason::CreatedInFuture,
            },
            Cell::RefreshFee => Settlement::RefreshFee,
        }
    }
}

/// Every reply a ledger call can get, in the order of the rows of the table below.
fn every_reply() -> [LedgerReply; 12] {
    [
        LedgerReply::Executed { block_index: 5 },
        refused(LedgerError::Duplicate { duplicate_of: 6 }),
        refused(LedgerError::InsufficientFunds { balance: 0 }),
        refused(LedgerError::InsufficientAllowance { allowance: 0 }),
        refused(LedgerError::BadFee { expected_fee: 20 }),
        refused(LedgerError::TooOld),
        refused(LedgerError::CreatedInFuture { ledger_time: NOW }),
        refused(LedgerError::BadBurn { min_burn_amount: 5 }),
        refused(LedgerError::TemporarilyUnavailable),
        refused(LedgerError::GenericError {
            error_code: 7,
            message: ErrorText::new("throttled"),
        }),
        rejected(),
        lost(),
    ]
}

/// The whole reply table at once: every reply, before and after a lost reply, for a push and
/// a pull, on a DFINITY ledger and on another one. A lost reply must never give tokens back
/// unless a reply proves that no attempt executed.
#[test]
fn finding_c3_on_reply_table() {
    use Cell::*;
    // Each row is one reply of `every_reply`; its cells are, in order: DFINITY push,
    // DFINITY pull, other push, other pull.
    let first_reply = [
        [Settled, Settled, Settled, Settled],
        [Duplicate, Duplicate, Duplicate, Duplicate],
        [FailedAndPause, Failed, FailedAndPause, Failed], // InsufficientFunds
        [Failed, Failed, Failed, Failed],                 // InsufficientAllowance
        [RefreshFee, Failed, RefreshFee, Failed],         // BadFee
        [RetryTooOld, RetryTooOld, RetryTooOld, RetryTooOld],
        [RetryInFuture, RetryInFuture, RetryInFuture, RetryInFuture],
        [Failed, Failed, Failed, Failed], // BadBurn
        [Failed, Failed, Failed, Failed], // TemporarilyUnavailable
        [Failed, Failed, Failed, Failed], // GenericError
        [Failed, Failed, Failed, Failed], // Rejected
        [Unknown, Unknown, Stuck, Stuck], // lost
    ];
    // Still the first column, but the record was rebuilt once already: no second rebuild.
    let after_a_rebuild = [
        [Settled, Settled, Settled, Settled],
        [Duplicate, Duplicate, Duplicate, Duplicate],
        [FailedAndPause, Failed, FailedAndPause, Failed], // InsufficientFunds
        [Failed, Failed, Failed, Failed],                 // InsufficientAllowance
        [Failed, Failed, Failed, Failed],                 // BadFee
        [Failed, Failed, Failed, Failed],                 // TooOld
        [Failed, Failed, Failed, Failed],                 // CreatedInFuture
        [Failed, Failed, Failed, Failed],                 // BadBurn
        [Failed, Failed, Failed, Failed],                 // TemporarilyUnavailable
        [Failed, Failed, Failed, Failed],                 // GenericError
        [Failed, Failed, Failed, Failed],                 // Rejected
        [Unknown, Unknown, Stuck, Stuck],                 // lost
    ];
    // The second column: an earlier reply was lost.
    let after_a_lost_reply = [
        [Settled, Settled, Settled, Settled],
        [Duplicate, Duplicate, Duplicate, Duplicate],
        [FailedAndPause, Failed, Stuck, Stuck], // InsufficientFunds
        [Unknown, Failed, Stuck, Stuck],        // InsufficientAllowance
        [Unknown, Unknown, Stuck, Stuck],       // BadFee
        [Stuck, Stuck, Stuck, Stuck],           // TooOld
        [Unknown, Unknown, Stuck, Stuck],       // CreatedInFuture
        [Unknown, Unknown, Stuck, Stuck],       // BadBurn
        [Unknown, Unknown, Stuck, Stuck],       // TemporarilyUnavailable
        [Unknown, Unknown, Stuck, Stuck],       // GenericError
        [Unknown, Unknown, Stuck, Stuck],       // Rejected
        [Unknown, Unknown, Stuck, Stuck],       // lost
    ];
    // The second column once DFINITY's 24 hours are over: what would wait is Stuck.
    let after_the_window = [
        [Settled, Settled, Settled, Settled],
        [Duplicate, Duplicate, Duplicate, Duplicate],
        [FailedAndPause, Failed, Stuck, Stuck], // InsufficientFunds
        [Stuck, Failed, Stuck, Stuck],          // InsufficientAllowance
        [Stuck, Stuck, Stuck, Stuck],           // BadFee
        [Stuck, Stuck, Stuck, Stuck],           // TooOld
        [Stuck, Stuck, Stuck, Stuck],           // CreatedInFuture
        [Stuck, Stuck, Stuck, Stuck],           // BadBurn
        [Stuck, Stuck, Stuck, Stuck],           // TemporarilyUnavailable
        [Stuck, Stuck, Stuck, Stuck],           // GenericError
        [Stuck, Stuck, Stuck, Stuck],           // Rejected
        [Stuck, Stuck, Stuck, Stuck],           // lost
    ];
    let too_old = refused(LedgerError::TooOld);
    let window_end = NOW + DEDUP_WINDOW_NANOS;
    let columns = [
        ("first reply", push(), pull(), LATER, first_reply),
        (
            "after a rebuild",
            push().rebuilt(&too_old, NOW),
            pull().rebuilt(&too_old, NOW),
            LATER,
            after_a_rebuild,
        ),
        (
            "after a lost reply",
            after_lost(push()),
            after_lost(pull()),
            LATER,
            after_a_lost_reply,
        ),
        (
            "after the window",
            after_lost(push()),
            after_lost(pull()),
            window_end,
            after_the_window,
        ),
    ];
    for (column, push_record, pull_record, now, table) in columns {
        for (reply, row) in every_reply().iter().zip(table) {
            let cells = [
                (LedgerKind::Dfinity, &push_record, "push"),
                (LedgerKind::Dfinity, &pull_record, "pull"),
                (LedgerKind::Other, &push_record, "push"),
                (LedgerKind::Other, &pull_record, "pull"),
            ];
            for ((ledger, record, kind), cell) in cells.into_iter().zip(row) {
                assert_eq!(
                    on_reply(record, ledger, reply, now),
                    cell.settlement(reply),
                    "{column}: {ledger:?} {kind}, {reply:?}"
                );
            }
        }
    }
}

#[test]
fn finding_10_badfee_rereads_fee() {
    // A ledger may report any fee in BadFee, 0 included. The settlement carries no fee at
    // all, so the canister has to read icrc1_fee itself, and the rebuilt push uses that value
    // whatever the error said.
    for expected_fee in [0, 1, 15, u128::MAX] {
        let reply = refused(LedgerError::BadFee { expected_fee });
        assert_eq!(dfinity(&push(), &reply), Settlement::RefreshFee);
        let rebuilt = push().rebuilt_with_fee(&reply, 15, LATER).unwrap();
        assert_eq!((rebuilt.fee, rebuilt.amount), (Some(15), 985));
    }
}

#[test]
fn finding_10_minting_account_refused() {
    let minting = Account::new(Principal::from_slice(&[5; 10]), None);
    assert_eq!(
        check_recipient(&minting, &dex(), Some(&minting)),
        Err(RecipientError::MintingAccount)
    );
    // Another subaccount of the minting principal is an ordinary account.
    let sibling = Account::new(minting.owner, Some([1; 32]));
    assert_eq!(check_recipient(&sibling, &dex(), Some(&minting)), Ok(()));
}

#[test]
fn recipients_exclude_anonymous_and_the_dex() {
    let anonymous = Account::new(Principal::anonymous(), None);
    assert_eq!(
        check_recipient(&anonymous, &dex(), None),
        Err(RecipientError::Anonymous)
    );
    for sub in [None, Some([3; 32])] {
        let own = Account::new(dex(), sub);
        assert_eq!(
            check_recipient(&own, &dex(), None),
            Err(RecipientError::Dex)
        );
    }
    assert_eq!(check_recipient(&alice(), &dex(), None), Ok(()));
    assert_eq!(check_recipient(&alice(), &dex(), Some(&bob())), Ok(()));
}

#[test]
fn finding_d2_error_text_truncated() {
    let long = "x".repeat(1_000);
    assert_eq!(ErrorText::new(&long).as_str().len(), 256);
    // A three-byte character across the limit is dropped whole.
    let text = format!("{}€", "a".repeat(255));
    let cut = ErrorText::new(&text);
    assert_eq!(cut.as_str(), "a".repeat(255));
    assert_eq!(ErrorText::new("short").as_str(), "short");
    assert_eq!(ErrorText::new("").as_str(), "");
    // Stored text longer than the limit is refused when read back.
    let stored = minicbor::to_vec("y".repeat(257)).unwrap();
    assert!(minicbor::decode::<ErrorText>(&stored).is_err());
    let exact = minicbor::to_vec("y".repeat(256)).unwrap();
    assert_eq!(
        minicbor::decode::<ErrorText>(&exact)
            .unwrap()
            .as_str()
            .len(),
        256
    );
    // A reply carrying a huge message still describes itself in at most 256 bytes.
    let reply = LedgerReply::Unknown {
        message: ErrorText::new(&long),
    };
    assert!(reply.describe().as_str().len() <= 256);
}

#[test]
fn unknown_keeps_its_first_since_and_counts_attempts() {
    let first = push().after_unknown(&lost(), NOW);
    let second = first.after_unknown(&lost(), LATER);
    assert_eq!(second.state, TransferState::Unknown { since: NOW });
    assert_eq!(second.attempts, 2);
    assert_eq!(second.last_error, Some(lost().describe()));
}

#[test]
fn stuck_records_keep_their_tokens_in_place() {
    let reply = refused(LedgerError::TooOld);
    let stuck = after_lost(push()).after_stuck(Some(&reply), LATER);
    assert_eq!(stuck.state, TransferState::Stuck { since: LATER });
    assert_eq!(stuck.attempts, 2);
    assert_eq!(stuck.last_error, Some(reply.describe()));
    let marked = push().after_stuck(None, LATER);
    assert_eq!(marked.state, TransferState::Stuck { since: LATER });
    assert!(marked.any_unknown);
    assert_eq!((marked.attempts, marked.last_error), (0, None));
}

#[test]
fn closing_credit_follows_the_books() {
    let credit = |amount| {
        Some(Credit {
            owner: Owner::Account(alice()),
            token: TokenId(3),
            amount,
        })
    };
    // A pull that executed credits its amount; one that did not moves nothing.
    assert_eq!(pull().closing_credit(true), credit(1_000));
    assert_eq!(pull().closing_credit(false), None);
    // A push that failed gives the whole gross back; one that executed is already paid.
    assert_eq!(push().closing_credit(false), credit(1_000));
    assert_eq!(push().closing_credit(true), None);
}

#[test]
fn timer_waits_for_young_and_stuck_records() {
    let record = push();
    assert_eq!(
        timer_step(&record, LedgerKind::Dfinity, NOW + 100, 100),
        TimerStep::Wait
    );
    assert_eq!(
        timer_step(&record, LedgerKind::Dfinity, NOW - 1, 100),
        TimerStep::Wait
    );
    let stuck = record.after_stuck(None, NOW);
    assert_eq!(
        timer_step(&stuck, LedgerKind::Dfinity, u64::MAX, 0),
        TimerStep::Wait
    );
    assert_eq!(
        timer_step(&stuck, LedgerKind::Other, u64::MAX, 0),
        TimerStep::Wait
    );
}

#[test]
fn timer_resends_old_in_flight_and_unknown_records_on_dfinity_ledgers() {
    let record = push();
    let expected = TimerStep::Resend(Box::new(record.presumed_unknown()));
    assert_eq!(
        timer_step(&record, LedgerKind::Dfinity, NOW + 101, 100),
        expected
    );
    assert!(record.presumed_unknown().any_unknown);
    let waiting = after_lost(push());
    assert_eq!(
        timer_step(&waiting, LedgerKind::Dfinity, NOW, u64::MAX),
        TimerStep::Resend(Box::new(waiting.clone()))
    );
}

#[test]
fn timer_marks_other_ledger_records_stuck() {
    assert_eq!(
        timer_step(&push(), LedgerKind::Other, NOW + 101, 100),
        TimerStep::MarkStuck
    );
    assert_eq!(
        timer_step(&after_lost(pull()), LedgerKind::Other, NOW, 100),
        TimerStep::MarkStuck
    );
}

#[test]
fn late_funding_goes_back_to_the_wallet() {
    let record = pull();
    assert_eq!(
        late_funding(&record, 10, false, false),
        LateFunding::Refund {
            to: alice(),
            gross: 1_000,
        }
    );
    assert_eq!(
        late_funding(&record, 999, false, false),
        LateFunding::Refund {
            to: alice(),
            gross: 1_000
        }
    );
}

#[test]
fn late_funding_stays_credited_when_it_cannot_go_back() {
    let record = pull();
    // Dust at or below the fee, a paused withdrawal switch or a paused token.
    assert_eq!(
        late_funding(&record, 1_000, false, false),
        LateFunding::Keep
    );
    assert_eq!(late_funding(&record, 10, true, false), LateFunding::Keep);
    assert_eq!(late_funding(&record, 10, false, true), LateFunding::Keep);
    // A deposit is meant to stay; a push is not a funding pull.
    let deposit = TransferRecord {
        purpose: Purpose::Deposit,
        ..pull()
    };
    assert_eq!(late_funding(&deposit, 10, false, false), LateFunding::Keep);
    assert_eq!(late_funding(&push(), 10, false, false), LateFunding::Keep);
}

#[test]
fn records_and_replies_round_trip() {
    let stuck = after_lost(push()).after_stuck(Some(&lost()), LATER);
    for record in [pull(), push(), stuck] {
        assert_eq!(round_trip(&record), record);
    }
    let protocol = TransferRecord {
        owner: Owner::Protocol,
        purpose: Purpose::ProtocolFees,
        ..push()
    };
    assert_eq!(round_trip(&protocol), protocol);
    for purpose in [
        Purpose::Deposit,
        Purpose::Funding(EventId(1)),
        Purpose::Withdraw,
        Purpose::Payout(EventId(2)),
        Purpose::Refund(EventId(u64::MAX)),
        Purpose::ProtocolFees,
    ] {
        assert_eq!(round_trip(&purpose), purpose);
    }
    let mut replies = other_errors();
    replies.extend([
        LedgerReply::Executed {
            block_index: u128::MAX,
        },
        lost(),
        refused(LedgerError::BadFee { expected_fee: 1 }),
        refused(LedgerError::InsufficientFunds { balance: 2 }),
        refused(LedgerError::InsufficientAllowance { allowance: 3 }),
        refused(LedgerError::TooOld),
        refused(LedgerError::CreatedInFuture { ledger_time: 4 }),
        refused(LedgerError::Duplicate { duplicate_of: 5 }),
    ]);
    for reply in replies {
        assert_eq!(round_trip(&reply), reply);
        let cause = FailCause::Reply(reply);
        assert_eq!(round_trip(&cause), cause);
    }
    let cause = FailCause::FeeNotCovered { fee: 9 };
    assert_eq!(round_trip(&cause), cause);
    for reason in [
        RetryReason::BadFee { new_fee: 1 },
        RetryReason::TooOld,
        RetryReason::CreatedInFuture,
    ] {
        assert_eq!(round_trip(&reason), reason);
    }
}

/// The old memo named the operation and named some of them wrong. Here the memo only names
/// the transfer; the journal record behind it says what the transfer is for.
#[test]
fn hardening_3_memo_points_at_the_journal_record() {
    let deposit = TransferRecord::pull(
        TransferId(7),
        TokenId(3),
        alice(),
        10,
        Purpose::Deposit,
        NOW,
    )
    .unwrap();
    let funding = TransferRecord::pull(
        TransferId(7),
        TokenId(3),
        alice(),
        10,
        Purpose::Funding(EventId(2)),
        NOW,
    )
    .unwrap();
    assert_eq!(deposit.memo, funding.memo);
    assert_eq!(deposit.memo, memo(TransferId(7)));
    assert_eq!(deposit.memo[..8], MEMO_PREFIX);
    assert_eq!(deposit.memo[8..], 7u64.to_be_bytes());
    assert_ne!(memo(TransferId(7)), memo(TransferId(8)));
}

/// The old memo held the amount and grew with it. Every memo here is 16 bytes.
#[test]
fn hardening_6_memo_is_always_16_bytes() {
    for id in [0, 1, u64::from(u32::MAX), u64::MAX] {
        assert_eq!(memo(TransferId(id)).len(), 16);
    }
    for amount in [1, u128::from(u64::MAX), u128::MAX] {
        let record = TransferRecord::pull(
            TransferId(u64::MAX),
            TokenId(0),
            alice(),
            amount,
            Purpose::Deposit,
            NOW,
        )
        .unwrap();
        // Stored as a 16-byte string: header 50, then the memo.
        let mut field = vec![0x50];
        field.extend_from_slice(&record.memo);
        let stored = minicbor::to_vec(&record).unwrap();
        assert!(stored.windows(17).any(|w| w == field.as_slice()));
    }
}

/// The amount is not part of the memo, so two transfers with the same id and different
/// amounts carry the same memo.
#[test]
fn hardening_40_memo_holds_no_amount() {
    let memos: Vec<_> = [1, 1_000, u128::from(u64::MAX) + 1, u128::MAX]
        .into_iter()
        .map(|amount| {
            let amounts = PushAmounts {
                gross: amount,
                fee: 0,
            };
            TransferRecord::push(
                TransferId(3),
                TokenId(1),
                bob(),
                Owner::Protocol,
                amounts,
                Purpose::ProtocolFees,
                NOW,
            )
            .unwrap()
            .memo
        })
        .collect();
    assert!(memos.iter().all(|m| *m == memo(TransferId(3))));
}

/// A ledger with the ICRC-1 reference limit of 32 memo bytes accepts every memo, whatever
/// the amount.
#[test]
fn hardening_93_memo_fits_a_32_byte_limit_for_any_amount() {
    const REFERENCE_LIMIT: usize = 32;
    let largest = TransferRecord::pull(
        TransferId(u64::MAX),
        TokenId(0),
        alice(),
        u128::MAX,
        Purpose::Deposit,
        NOW,
    )
    .unwrap();
    assert!(largest.memo.len() <= REFERENCE_LIMIT);
}

/// The old ledger client panicked on InsufficientFunds after the debit was committed. Here
/// every reply is an answer, and this one fails the push for sure, in both columns.
#[test]
fn hardening_9_insufficient_funds_is_an_answer_not_a_panic() {
    let reply = refused(LedgerError::InsufficientFunds { balance: 0 });
    let failed = Settlement::Failed {
        cause: FailCause::Reply(reply.clone()),
        pause_withdrawals: true,
    };
    assert_eq!(dfinity(&push(), &reply), failed);
    assert_eq!(dfinity(&after_lost(push()), &reply), failed);
    assert_eq!(other(&push(), &reply), failed);
}

/// A short DEX account must not cost the withdrawer the claim: the refused push gives the
/// whole gross back to its owner, and withdrawals pause so the next withdrawer is not sent
/// to the same short account.
#[test]
fn hardening_35_a_refused_push_gives_the_gross_back() {
    let record = push();
    let reply = refused(LedgerError::InsufficientFunds { balance: 3 });
    let Settlement::Failed {
        pause_withdrawals, ..
    } = dfinity(&record, &reply)
    else {
        panic!("expected a failed push");
    };
    assert!(pause_withdrawals);
    let back = Credit {
        owner: Owner::Account(alice()),
        token: record.token,
        amount: record.gross,
    };
    assert_eq!(record.closing_credit(false), Some(back));
}

/// BadBurn panicked in the old client too. Before a lost reply it fails the push for sure,
/// on both kinds of ledger, and the gross goes back.
#[test]
fn hardening_76_bad_burn_fails_the_push_and_gives_the_gross_back() {
    for error in [
        LedgerError::BadBurn { min_burn_amount: 5 },
        LedgerError::InsufficientFunds { balance: 0 },
    ] {
        let reply = refused(error);
        assert!(matches!(
            dfinity(&push(), &reply),
            Settlement::Failed { .. }
        ));
        assert!(matches!(other(&push(), &reply), Settlement::Failed { .. }));
    }
    assert_eq!(
        push().closing_credit(false).map(|credit| credit.amount),
        Some(1_000)
    );
}

/// The old rescue transfer had no created_at_time, so the ledger could not catch a second
/// send. The closest payout here, a protocol fee collection, is a journaled push like any
/// other: it has a created_at_time and a memo, and a resend keeps both.
#[test]
fn hardening_15_protocol_fee_payouts_carry_created_at_time() {
    let amounts = PushAmounts {
        gross: 500,
        fee: 10,
    };
    let record = TransferRecord::push(
        TransferId(9),
        TokenId(1),
        bob(),
        Owner::Protocol,
        amounts,
        Purpose::ProtocolFees,
        NOW,
    )
    .unwrap();
    assert_eq!(
        (record.created_at_time, record.memo),
        (NOW, memo(TransferId(9)))
    );
    let waiting = record.after_unknown(&lost(), NOW);
    let TimerStep::Resend(resent) = timer_step(&waiting, LedgerKind::Dfinity, LATER, 0) else {
        panic!("expected a resend");
    };
    assert_eq!(
        (resent.created_at_time, resent.memo),
        (record.created_at_time, record.memo)
    );
}

/// Every transfer carries created_at_time, so the ledger can answer Duplicate to a resend.
/// A resend after a lost reply keeps the time; a retry after TooOld is a new transfer with
/// a new time.
#[test]
fn hardening_36_every_transfer_carries_created_at_time() {
    assert_eq!((pull().created_at_time, push().created_at_time), (NOW, NOW));
    let waiting = after_lost(push());
    let TimerStep::Resend(resent) = timer_step(&waiting, LedgerKind::Dfinity, LATER, 0) else {
        panic!("expected a resend");
    };
    assert_eq!(resent.created_at_time, NOW);
    let retried = push().rebuilt(&refused(LedgerError::TooOld), LATER);
    assert_eq!(retried.created_at_time, LATER);
}

/// The old BadFee handling rewrote the fee in every pool inside the reply handler. Here the
/// answer rebuilds only the record it belongs to, with the fee the canister read again.
#[test]
fn hardening_38_badfee_changes_only_the_record_in_hand() {
    let record = push();
    let reply = refused(LedgerError::BadFee { expected_fee: 20 });
    assert_eq!(dfinity(&record, &reply), Settlement::RefreshFee);
    let rebuilt = record.rebuilt_with_fee(&reply, 20, LATER).unwrap();
    assert_eq!(
        (
            rebuilt.id,
            rebuilt.token,
            rebuilt.kind,
            rebuilt.owner,
            rebuilt.gross,
            rebuilt.purpose
        ),
        (
            record.id,
            record.token,
            record.kind,
            record.owner,
            record.gross,
            record.purpose
        )
    );
    assert_eq!((rebuilt.fee, rebuilt.amount), (Some(20), 980));
}

/// The old swap refund went to the caller's default account, not to the subaccount that
/// paid. A late funding refund goes to the exact account the pull came from.
#[test]
fn hardening_72_refund_goes_back_to_the_source_account() {
    let source = Account::new(alice().owner, Some([7; 32]));
    let record = TransferRecord::pull(
        TransferId(5),
        TokenId(3),
        source,
        1_000,
        Purpose::Funding(EventId(8)),
        NOW,
    )
    .unwrap();
    assert_eq!(
        late_funding(&record, 10, false, false),
        LateFunding::Refund {
            to: source,
            gross: 1_000,
        }
    );
    assert_ne!(source, Account::new(alice().owner, None));
}

#[test]
fn damaged_records_and_replies_are_refused() {
    use crate::store::testing::refuses_damaged_copies;
    let unknown = after_lost(pull());
    let stuck = after_lost(push()).after_stuck(Some(&lost()), LATER);
    let protocol = TransferRecord {
        owner: Owner::Protocol,
        purpose: Purpose::ProtocolFees,
        ..push()
    };
    for record in [pull(), push(), unknown, stuck, protocol] {
        refuses_damaged_copies(&record);
        refuses_damaged_copies(&record.kind);
        refuses_damaged_copies(&record.owner);
        refuses_damaged_copies(&record.state);
    }
    for purpose in [
        Purpose::Deposit,
        Purpose::Funding(EventId(1)),
        Purpose::Withdraw,
        Purpose::Payout(EventId(2)),
        Purpose::Refund(EventId(3)),
        Purpose::ProtocolFees,
    ] {
        refuses_damaged_copies(&purpose);
    }
    let mut replies = other_errors();
    replies.extend([
        LedgerReply::Executed { block_index: 1 },
        lost(),
        refused(LedgerError::BadFee { expected_fee: 1 }),
        refused(LedgerError::InsufficientFunds { balance: 2 }),
        refused(LedgerError::InsufficientAllowance { allowance: 3 }),
        refused(LedgerError::TooOld),
        refused(LedgerError::CreatedInFuture { ledger_time: 4 }),
        refused(LedgerError::Duplicate { duplicate_of: 5 }),
    ]);
    for reply in replies {
        refuses_damaged_copies(&reply);
        if let LedgerReply::Refused(error) = &reply {
            refuses_damaged_copies(error);
        }
        refuses_damaged_copies(&FailCause::Reply(reply));
    }
    refuses_damaged_copies(&FailCause::FeeNotCovered { fee: 9 });
    for reason in [
        RetryReason::BadFee { new_fee: 1 },
        RetryReason::TooOld,
        RetryReason::CreatedInFuture,
    ] {
        refuses_damaged_copies(&reason);
    }
}

#[test]
fn record_with_a_short_memo_is_refused() {
    let mut bytes = minicbor::to_vec(pull()).unwrap();
    // The memo is a 16-byte string: header 0x50. Claim 15 bytes instead.
    let at = bytes.iter().position(|b| *b == 0x50).unwrap();
    bytes[at] = 0x4f;
    assert!(minicbor::decode::<TransferRecord>(&bytes).is_err());
}

proptest! {
    #[test]
    fn journal_decoders_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..128)) {
        let _ = minicbor::decode::<TransferRecord>(&bytes);
        let _ = minicbor::decode::<LedgerReply>(&bytes);
        let _ = minicbor::decode::<ErrorText>(&bytes);
    }

    #[test]
    fn error_text_is_always_a_short_prefix(text in ".{0,400}") {
        let cut = ErrorText::new(&text);
        prop_assert!(cut.as_str().len() <= ErrorText::MAX_BYTES);
        prop_assert!(text.starts_with(cut.as_str()));
        prop_assert!(text.len() <= ErrorText::MAX_BYTES || cut.as_str().len() + 4 > ErrorText::MAX_BYTES);
    }
}

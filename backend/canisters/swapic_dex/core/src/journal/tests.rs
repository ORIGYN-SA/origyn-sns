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

fn start(purpose: Purpose) -> RecordStart {
    RecordStart {
        purpose,
        event: EventId(8),
        now: NOW,
    }
}

fn deposit() -> TransferRecord {
    TransferRecord::deposit(
        TransferId(41),
        TokenId(3),
        alice(),
        1_000,
        start(Purpose::Swap),
    )
    .unwrap()
}

fn withdrawal() -> TransferRecord {
    let amounts = WithdrawalAmounts {
        amount: 990,
        fee: 10,
    };
    TransferRecord::withdrawal(
        TransferId(42),
        TokenId(3),
        bob(),
        Owner::Account(alice()),
        amounts,
        start(Purpose::Withdraw),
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
fn deposit_memo_is_its_own_prefix_then_the_big_endian_attempt() {
    assert_eq!(
        &deposit_memo(0x0102_0304_0506_0708),
        b"SWAPICDP\x01\x02\x03\x04\x05\x06\x07\x08"
    );
    assert_eq!(&deposit_memo(u64::MAX)[8..], &[0xFF; 8]);
    assert_ne!(deposit_memo(1), deposit_memo(2));
    // A deposit memo never equals a withdrawal memo, whatever the numbers.
    assert_ne!(deposit_memo(5), memo(TransferId(5)));
}

fn deposit_call() -> DepositCall {
    DepositCall {
        token: TokenId(3),
        from: alice(),
        amount: 1_000,
        purpose: Purpose::AddLiquidity,
        memo: deposit_memo(77),
        created_at_time: NOW - 3,
    }
}

#[test]
fn a_deposit_call_becomes_a_record_with_its_own_memo_and_time() {
    let record = deposit_call().record(TransferId(41), EventId(8));
    assert_eq!(record.memo, deposit_memo(77));
    assert_eq!(record.created_at_time, NOW - 3);
    assert_eq!(record.state, TransferState::InFlight { since: NOW - 3 });
    assert_eq!(record.kind, TransferKind::Deposit { from: alice() });
    assert_eq!(record.owner, Owner::Account(alice()));
    assert_eq!((record.id, record.token), (TransferId(41), TokenId(3)));
    assert_eq!((record.amount, record.fee), (1_000, None));
    assert_eq!(
        (record.purpose, record.event),
        (Purpose::AddLiquidity, EventId(8))
    );
    assert_eq!(record.in_transit(), None);
}

#[test]
fn a_deposit_call_survives_its_encoding() {
    let call = DepositCall {
        amount: u128::MAX,
        ..deposit_call()
    };
    assert_eq!(round_trip(&call), call);
}

#[test]
fn deposit_records_hold_the_amount_without_a_fee() {
    let record = deposit();
    assert_eq!(record.kind, TransferKind::Deposit { from: alice() });
    assert_eq!(record.owner, Owner::Account(alice()));
    assert_eq!((record.amount, record.fee), (1_000, None));
    assert_eq!(record.in_transit(), None);
    assert_eq!((record.purpose, record.event), (Purpose::Swap, EventId(8)));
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
    assert!(!record.is_withdrawal());
    assert_eq!(
        TransferRecord::deposit(
            TransferId(1),
            TokenId(3),
            alice(),
            0,
            start(Purpose::Deposit)
        ),
        Err(JournalError::ZeroAmount)
    );
}

#[test]
fn withdrawal_records_hold_the_amount_and_the_fee_on_top() {
    let record = withdrawal();
    assert_eq!(record.kind, TransferKind::Withdrawal { to: bob() });
    assert_eq!((record.amount, record.fee), (990, Some(10)));
    assert_eq!(record.in_transit(), Some(1_000));
    assert!(record.is_withdrawal());
    let build = |amount, fee| {
        let amounts = WithdrawalAmounts { amount, fee };
        TransferRecord::withdrawal(
            TransferId(1),
            TokenId(3),
            bob(),
            Owner::Protocol,
            amounts,
            start(Purpose::ProtocolFees),
        )
    };
    assert_eq!(build(1, 10).unwrap().in_transit(), Some(11));
    assert_eq!(build(0, 10), Err(JournalError::ZeroAmount));
    assert_eq!(
        build(u128::MAX, 1),
        Err(JournalError::AmountTooLarge {
            amount: u128::MAX,
            fee: 1
        })
    );
    assert_eq!(build(u128::MAX, 0).unwrap().in_transit(), Some(u128::MAX));
    assert_eq!(
        WithdrawalAmounts {
            amount: u128::MAX - 5,
            fee: 5
        }
        .total(),
        Some(u128::MAX)
    );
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
    assert_eq!(dfinity(&deposit(), &reply), settled);
    assert_eq!(dfinity(&withdrawal(), &reply), settled);
}

#[test]
fn table_duplicate_settles_before_a_lost_reply() {
    let reply = refused(LedgerError::Duplicate { duplicate_of: 77 });
    let settled = Settlement::Settled {
        block_index: 77,
        duplicate: true,
    };
    assert_eq!(dfinity(&deposit(), &reply), settled);
    assert_eq!(dfinity(&withdrawal(), &reply), settled);
}

#[test]
fn table_badfee_withdrawal_refreshes_the_fee_and_fails() {
    let reply = refused(LedgerError::BadFee { expected_fee: 20 });
    assert_eq!(dfinity(&withdrawal(), &reply), Settlement::RefreshFee);
    // Never resent with another fee: after a rebuild for the time, BadFee still fails it.
    let rebuilt = withdrawal().rebuilt(&refused(LedgerError::TooOld), LATER);
    assert_eq!(dfinity(&rebuilt, &reply), Settlement::RefreshFee);
}

#[test]
fn table_badfee_on_a_deposit_fails() {
    // A deposit sets no fee, so the ledger cannot refuse its fee; if it does, nothing moved.
    let reply = refused(LedgerError::BadFee { expected_fee: 20 });
    assert_eq!(dfinity(&deposit(), &reply), failed(&reply));
}

#[test]
fn table_too_old_retries_once_then_fails() {
    let reply = refused(LedgerError::TooOld);
    for record in [deposit(), withdrawal()] {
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
    for record in [deposit(), withdrawal()] {
        let retry = Settlement::Retry {
            reason: RetryReason::CreatedInFuture,
        };
        assert_eq!(dfinity(&record, &reply), retry);
        let rebuilt = record.rebuilt(&reply, LATER);
        assert_eq!(dfinity(&rebuilt, &reply), failed(&reply));
    }
}

#[test]
fn table_deposit_insufficient_funds_or_allowance_fails() {
    for reply in [
        refused(LedgerError::InsufficientFunds { balance: 3 }),
        refused(LedgerError::InsufficientAllowance { allowance: 3 }),
    ] {
        assert_eq!(dfinity(&deposit(), &reply), failed(&reply));
    }
}

#[test]
fn table_withdrawal_insufficient_funds_fails_and_pauses_withdrawals() {
    let reply = refused(LedgerError::InsufficientFunds { balance: 3 });
    let expected = Settlement::Failed {
        cause: FailCause::Reply(reply.clone()),
        pause_withdrawals: true,
    };
    assert_eq!(dfinity(&withdrawal(), &reply), expected);
}

#[test]
fn table_other_errors_fail_before_a_lost_reply() {
    let mut replies = other_errors();
    // A withdrawal cannot be refused for allowance; if a ledger says so, it is just another error.
    replies.extend([refused(LedgerError::InsufficientAllowance { allowance: 0 })]);
    for reply in replies {
        assert_eq!(dfinity(&withdrawal(), &reply), failed(&reply), "{reply:?}");
    }
    for reply in other_errors() {
        assert_eq!(dfinity(&deposit(), &reply), failed(&reply), "{reply:?}");
    }
}

#[test]
fn table_unknown_stays_unknown_before_a_lost_reply() {
    assert_eq!(dfinity(&deposit(), &lost()), Settlement::Unknown);
    assert_eq!(dfinity(&withdrawal(), &lost()), Settlement::Unknown);
}

// The settlement table, second column: some earlier attempt had no definite answer.

#[test]
fn table_ok_settles_after_a_lost_reply() {
    let reply = LedgerReply::Executed { block_index: 9 };
    let settled = Settlement::Settled {
        block_index: 9,
        duplicate: false,
    };
    assert_eq!(dfinity(&after_lost(deposit()), &reply), settled);
    assert_eq!(dfinity(&after_lost(withdrawal()), &reply), settled);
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
    assert_eq!(dfinity(&after_lost(deposit()), &reply), settled);
    assert_eq!(dfinity(&after_lost(withdrawal()), &reply), settled);
}

#[test]
fn table_badfee_withdrawal_stays_unknown_after_a_lost_reply() {
    let reply = refused(LedgerError::BadFee { expected_fee: 20 });
    assert_eq!(
        dfinity(&after_lost(withdrawal()), &reply),
        Settlement::Unknown
    );
}

#[test]
fn table_too_old_after_a_lost_reply_is_stuck() {
    let reply = refused(LedgerError::TooOld);
    assert_eq!(dfinity(&after_lost(deposit()), &reply), Settlement::Stuck);
    assert_eq!(
        dfinity(&after_lost(withdrawal()), &reply),
        Settlement::Stuck
    );
}

#[test]
fn table_created_in_future_stays_unknown_after_a_lost_reply() {
    let reply = refused(LedgerError::CreatedInFuture { ledger_time: 0 });
    assert_eq!(dfinity(&after_lost(deposit()), &reply), Settlement::Unknown);
    assert_eq!(
        dfinity(&after_lost(withdrawal()), &reply),
        Settlement::Unknown
    );
}

#[test]
fn table_deposit_insufficient_funds_or_allowance_fails_after_a_lost_reply() {
    for reply in [
        refused(LedgerError::InsufficientFunds { balance: 0 }),
        refused(LedgerError::InsufficientAllowance { allowance: 0 }),
    ] {
        assert_eq!(dfinity(&after_lost(deposit()), &reply), failed(&reply));
    }
}

#[test]
fn table_withdrawal_insufficient_funds_fails_and_pauses_after_a_lost_reply() {
    let reply = refused(LedgerError::InsufficientFunds { balance: 0 });
    let expected = Settlement::Failed {
        cause: FailCause::Reply(reply.clone()),
        pause_withdrawals: true,
    };
    assert_eq!(dfinity(&after_lost(withdrawal()), &reply), expected);
}

#[test]
fn table_other_errors_stay_unknown_after_a_lost_reply() {
    for record in [after_lost(deposit()), after_lost(withdrawal())] {
        for reply in other_errors() {
            assert_eq!(dfinity(&record, &reply), Settlement::Unknown, "{reply:?}");
        }
    }
    let allowance = refused(LedgerError::InsufficientAllowance { allowance: 0 });
    assert_eq!(
        dfinity(&after_lost(withdrawal()), &allowance),
        Settlement::Unknown
    );
}

#[test]
fn table_unknown_stays_unknown_after_a_lost_reply() {
    assert_eq!(
        dfinity(&after_lost(deposit()), &lost()),
        Settlement::Unknown
    );
    assert_eq!(
        dfinity(&after_lost(withdrawal()), &lost()),
        Settlement::Unknown
    );
}

#[test]
fn dfinity_lost_reply_after_the_24_hour_window_is_stuck() {
    let record = after_lost(withdrawal());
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
    assert_eq!(other(&deposit(), &lost()), Settlement::Stuck);
    assert_eq!(other(&withdrawal(), &lost()), Settlement::Stuck);
}

#[test]
fn other_ledger_uses_the_first_column_before_a_lost_reply() {
    let ok = LedgerReply::Executed { block_index: 1 };
    assert_eq!(dfinity(&withdrawal(), &ok), other(&withdrawal(), &ok));
    let funds = refused(LedgerError::InsufficientFunds { balance: 0 });
    assert_eq!(other(&withdrawal(), &funds), dfinity(&withdrawal(), &funds));
    let too_old = refused(LedgerError::TooOld);
    assert_eq!(other(&deposit(), &too_old), dfinity(&deposit(), &too_old));
    let bad_fee = refused(LedgerError::BadFee { expected_fee: 1 });
    assert_eq!(other(&withdrawal(), &bad_fee), Settlement::RefreshFee);
    for reply in other_errors() {
        assert_eq!(other(&deposit(), &reply), failed(&reply));
    }
    // After a rebuild without any lost reply, a lost reply is still Stuck.
    let rebuilt = deposit().rebuilt(&too_old, LATER);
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
    for record in [after_lost(deposit()), after_lost(withdrawal())] {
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
    let record = withdrawal();
    assert_eq!(dfinity(&record, &lost()), Settlement::Unknown);
    let waiting = record.after_unknown(&lost(), NOW);
    assert_eq!(waiting.state, TransferState::Unknown { since: NOW });
    assert!(waiting.any_unknown);
    assert_eq!(
        (waiting.in_transit(), waiting.amount, waiting.memo),
        (record.in_transit(), record.amount, record.memo)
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
    assert_eq!(resent.closing_credit(true), Ok(None));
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

/// The whole reply table at once: every reply, before and after a lost reply, for a
/// withdrawal and a deposit, on a DFINITY ledger and on another one. A lost reply must never give tokens back
/// unless a reply proves that no attempt executed.
#[test]
fn finding_c3_on_reply_table() {
    use Cell::*;
    // Each row is one reply of `every_reply`; its cells are, in order: DFINITY withdrawal,
    // DFINITY deposit, other withdrawal, other deposit.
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
        [RefreshFee, Failed, RefreshFee, Failed],         // BadFee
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
        ("first reply", withdrawal(), deposit(), LATER, first_reply),
        (
            "after a rebuild",
            withdrawal().rebuilt(&too_old, NOW),
            deposit().rebuilt(&too_old, NOW),
            LATER,
            after_a_rebuild,
        ),
        (
            "after a lost reply",
            after_lost(withdrawal()),
            after_lost(deposit()),
            LATER,
            after_a_lost_reply,
        ),
        (
            "after the window",
            after_lost(withdrawal()),
            after_lost(deposit()),
            window_end,
            after_the_window,
        ),
    ];
    for (column, withdrawal_record, deposit_record, now, table) in columns {
        for (reply, row) in every_reply().iter().zip(table) {
            let cells = [
                (LedgerKind::Dfinity, &withdrawal_record, "withdrawal"),
                (LedgerKind::Dfinity, &deposit_record, "deposit"),
                (LedgerKind::Other, &withdrawal_record, "withdrawal"),
                (LedgerKind::Other, &deposit_record, "deposit"),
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
    // all, so the canister has to read icrc1_fee itself. The withdrawal is never resent with
    // another fee: it fails, its amount plus fee goes back to its owner, and the cause carries
    // the old fee and the fee read back, never the one in the error.
    for expected_fee in [0, 1, 15, u128::MAX] {
        let reply = refused(LedgerError::BadFee { expected_fee });
        assert_eq!(dfinity(&withdrawal(), &reply), Settlement::RefreshFee);
        assert_eq!(other(&withdrawal(), &reply), Settlement::RefreshFee);
    }
    let back = withdrawal().closing_credit(false).unwrap().unwrap();
    assert_eq!((back.owner, back.amount), (Owner::Account(alice()), 1_000));
    for new_fee in [Some(15), None] {
        let cause = FailCause::FeeChanged {
            old_fee: 10,
            new_fee,
        };
        assert_eq!(round_trip(&cause), cause);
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
    let first = withdrawal().after_unknown(&lost(), NOW);
    let second = first.after_unknown(&lost(), LATER);
    assert_eq!(second.state, TransferState::Unknown { since: NOW });
    assert_eq!(second.attempts, 2);
    assert_eq!(second.last_error, Some(lost().describe()));
}

#[test]
fn stuck_records_keep_their_tokens_in_place() {
    let reply = refused(LedgerError::TooOld);
    let stuck = after_lost(withdrawal()).after_stuck(Some(&reply), LATER);
    assert_eq!(stuck.state, TransferState::Stuck { since: LATER });
    assert_eq!(stuck.attempts, 2);
    assert_eq!(stuck.last_error, Some(reply.describe()));
    let marked = withdrawal().after_stuck(None, LATER);
    assert_eq!(marked.state, TransferState::Stuck { since: LATER });
    assert!(marked.any_unknown);
    assert_eq!((marked.attempts, marked.last_error), (0, None));
}

#[test]
fn closing_credit_follows_the_books() {
    let credit = |amount| {
        Ok(Some(Credit {
            owner: Owner::Account(alice()),
            token: TokenId(3),
            amount,
        }))
    };
    // A deposit that executed credits its amount; one that did not moves nothing.
    assert_eq!(deposit().closing_credit(true), credit(1_000));
    assert_eq!(deposit().closing_credit(false), Ok(None));
    // A withdrawal that failed gives amount plus fee back; one that executed is already paid.
    assert_eq!(withdrawal().closing_credit(false), credit(1_000));
    assert_eq!(withdrawal().closing_credit(true), Ok(None));
    // A sum that does not fit is refused, never cut.
    let huge = TransferRecord {
        amount: u128::MAX,
        ..withdrawal()
    };
    assert_eq!(huge.in_transit(), None);
    assert_eq!(huge.closing_credit(false), Err(CreditOverflow));
}

#[test]
fn timer_waits_for_young_and_stuck_records() {
    let record = withdrawal();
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
    let record = withdrawal();
    let expected = TimerStep::Resend(Box::new(record.presumed_unknown()));
    assert_eq!(
        timer_step(&record, LedgerKind::Dfinity, NOW + 101, 100),
        expected
    );
    assert!(record.presumed_unknown().any_unknown);
    let waiting = after_lost(withdrawal());
    assert_eq!(
        timer_step(&waiting, LedgerKind::Dfinity, NOW, u64::MAX),
        TimerStep::Resend(Box::new(waiting.clone()))
    );
}

#[test]
fn timer_marks_other_ledger_records_stuck() {
    assert_eq!(
        timer_step(&withdrawal(), LedgerKind::Other, NOW + 101, 100),
        TimerStep::MarkStuck
    );
    assert_eq!(
        timer_step(&after_lost(deposit()), LedgerKind::Other, NOW, 100),
        TimerStep::MarkStuck
    );
}

#[test]
fn late_deposit_goes_back_to_the_wallet_less_the_fee() {
    let refund = |amount, fee| LateDeposit::Refund {
        to: alice(),
        amounts: WithdrawalAmounts { amount, fee },
    };
    assert_eq!(late_deposit(&deposit(), 10, false, false), refund(990, 10));
    assert_eq!(late_deposit(&deposit(), 999, false, false), refund(1, 999));
    let liquidity = TransferRecord {
        purpose: Purpose::AddLiquidity,
        ..deposit()
    };
    assert_eq!(late_deposit(&liquidity, 0, false, false), refund(1_000, 0));
}

#[test]
fn late_deposit_stays_credited_when_it_cannot_go_back() {
    let record = deposit();
    // Dust at or below the fee, a paused withdrawal switch or a paused token.
    for fee in [1_000, 1_001, u128::MAX] {
        assert_eq!(late_deposit(&record, fee, false, false), LateDeposit::Keep);
    }
    assert_eq!(late_deposit(&record, 10, true, false), LateDeposit::Keep);
    assert_eq!(late_deposit(&record, 10, false, true), LateDeposit::Keep);
    // A `deposit` call is meant to stay; a withdrawal is not a deposit.
    let plain = TransferRecord {
        purpose: Purpose::Deposit,
        ..deposit()
    };
    assert_eq!(late_deposit(&plain, 10, false, false), LateDeposit::Keep);
    assert_eq!(
        late_deposit(&withdrawal(), 10, false, false),
        LateDeposit::Keep
    );
}

#[test]
fn only_swap_and_liquidity_deposits_go_back_when_late() {
    let sent_back = [Purpose::Swap, Purpose::AddLiquidity];
    for purpose in [
        Purpose::Deposit,
        Purpose::Withdraw,
        Purpose::Swap,
        Purpose::AddLiquidity,
        Purpose::RemoveLiquidity,
        Purpose::CollectFees,
        Purpose::Refund,
        Purpose::ProtocolFees,
    ] {
        assert_eq!(
            purpose.refunds_late_deposit(),
            sent_back.contains(&purpose),
            "{purpose:?}"
        );
    }
}

#[test]
fn a_refund_lands_the_deposit_less_one_fee_or_nothing() {
    let amounts = |amount, fee| Some(WithdrawalAmounts { amount, fee });
    assert_eq!(refund_amounts(1_000, 10, false, false), amounts(990, 10));
    assert_eq!(refund_amounts(1_000, 999, false, false), amounts(1, 999));
    assert_eq!(refund_amounts(1_000, 0, false, false), amounts(1_000, 0));
    // What leaves the books is exactly the deposit.
    let total = refund_amounts(u128::MAX, 7, false, false).and_then(|a| a.total());
    assert_eq!(total, Some(u128::MAX));
    // Dust at or below the fee, a paused withdrawal switch or a paused token: nothing goes back.
    for fee in [1_000, 1_001, u128::MAX] {
        assert_eq!(refund_amounts(1_000, fee, false, false), None);
    }
    assert_eq!(refund_amounts(1_000, 10, true, false), None);
    assert_eq!(refund_amounts(1_000, 10, false, true), None);
}

#[test]
fn records_and_replies_round_trip() {
    let stuck = after_lost(withdrawal()).after_stuck(Some(&lost()), LATER);
    for record in [deposit(), withdrawal(), stuck] {
        assert_eq!(round_trip(&record), record);
    }
    let protocol = TransferRecord {
        owner: Owner::Protocol,
        purpose: Purpose::ProtocolFees,
        ..withdrawal()
    };
    assert_eq!(round_trip(&protocol), protocol);
    for purpose in [
        Purpose::Deposit,
        Purpose::Withdraw,
        Purpose::Swap,
        Purpose::AddLiquidity,
        Purpose::RemoveLiquidity,
        Purpose::CollectFees,
        Purpose::Refund,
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
    let cause = FailCause::FeeChanged {
        old_fee: 9,
        new_fee: Some(u128::MAX),
    };
    assert_eq!(round_trip(&cause), cause);
    for reason in [RetryReason::TooOld, RetryReason::CreatedInFuture] {
        assert_eq!(round_trip(&reason), reason);
    }
}

/// The old memo named the operation and named some of them wrong. Here the memo only names
/// the transfer; the journal record behind it says what the transfer is for.
#[test]
fn hardening_3_memo_points_at_the_journal_record() {
    let build = |purpose| {
        TransferRecord::deposit(TransferId(7), TokenId(3), alice(), 10, start(purpose)).unwrap()
    };
    let (plain, swap) = (build(Purpose::Deposit), build(Purpose::Swap));
    assert_eq!(plain.memo, swap.memo);
    assert_eq!(plain.memo, memo(TransferId(7)));
    assert_eq!(plain.memo[..8], MEMO_PREFIX);
    assert_eq!(plain.memo[8..], 7u64.to_be_bytes());
    assert_ne!(memo(TransferId(7)), memo(TransferId(8)));
}

/// The old memo held the amount and grew with it. Every memo here is 16 bytes.
#[test]
fn hardening_6_memo_is_always_16_bytes() {
    for id in [0, 1, u64::from(u32::MAX), u64::MAX] {
        assert_eq!(memo(TransferId(id)).len(), 16);
    }
    for amount in [1, u128::from(u64::MAX), u128::MAX] {
        let record = TransferRecord::deposit(
            TransferId(u64::MAX),
            TokenId(0),
            alice(),
            amount,
            start(Purpose::Deposit),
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
            let amounts = WithdrawalAmounts { amount, fee: 0 };
            TransferRecord::withdrawal(
                TransferId(3),
                TokenId(1),
                bob(),
                Owner::Protocol,
                amounts,
                start(Purpose::ProtocolFees),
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
    let largest = TransferRecord::deposit(
        TransferId(u64::MAX),
        TokenId(0),
        alice(),
        u128::MAX,
        start(Purpose::Deposit),
    )
    .unwrap();
    assert!(largest.memo.len() <= REFERENCE_LIMIT);
}

/// The old ledger client panicked on InsufficientFunds after the debit was committed. Here
/// every reply is an answer, and this one fails the withdrawal for sure, in both columns.
#[test]
fn hardening_9_insufficient_funds_is_an_answer_not_a_panic() {
    let reply = refused(LedgerError::InsufficientFunds { balance: 0 });
    let failed = Settlement::Failed {
        cause: FailCause::Reply(reply.clone()),
        pause_withdrawals: true,
    };
    assert_eq!(dfinity(&withdrawal(), &reply), failed);
    assert_eq!(dfinity(&after_lost(withdrawal()), &reply), failed);
    assert_eq!(other(&withdrawal(), &reply), failed);
}

/// A short DEX account must not cost the withdrawer the claim: the refused withdrawal gives
/// amount plus fee back to its owner, and withdrawals pause so the next withdrawer is not
/// sent to the same short account.
#[test]
fn hardening_35_a_refused_withdrawal_gives_amount_and_fee_back() {
    let record = withdrawal();
    let reply = refused(LedgerError::InsufficientFunds { balance: 3 });
    let Settlement::Failed {
        pause_withdrawals, ..
    } = dfinity(&record, &reply)
    else {
        panic!("expected a failed withdrawal");
    };
    assert!(pause_withdrawals);
    let back = Credit {
        owner: Owner::Account(alice()),
        token: record.token,
        amount: 1_000,
    };
    assert_eq!(record.closing_credit(false), Ok(Some(back)));
}

/// BadBurn panicked in the old client too. Before a lost reply it fails the withdrawal for
/// sure, on both kinds of ledger, and amount plus fee goes back.
#[test]
fn hardening_76_bad_burn_fails_the_withdrawal_and_gives_amount_and_fee_back() {
    for error in [
        LedgerError::BadBurn { min_burn_amount: 5 },
        LedgerError::InsufficientFunds { balance: 0 },
    ] {
        let reply = refused(error);
        assert!(matches!(
            dfinity(&withdrawal(), &reply),
            Settlement::Failed { .. }
        ));
        assert!(matches!(
            other(&withdrawal(), &reply),
            Settlement::Failed { .. }
        ));
    }
    assert_eq!(
        withdrawal()
            .closing_credit(false)
            .map(|credit| credit.map(|credit| credit.amount)),
        Ok(Some(1_000))
    );
}

/// The old rescue transfer had no created_at_time, so the ledger could not catch a second
/// send. The closest withdrawal here, a protocol fee collection, is journaled like any
/// other: it has a created_at_time and a memo, and a resend keeps both.
#[test]
fn hardening_15_protocol_fee_withdrawals_carry_created_at_time() {
    let amounts = WithdrawalAmounts {
        amount: 490,
        fee: 10,
    };
    let record = TransferRecord::withdrawal(
        TransferId(9),
        TokenId(1),
        bob(),
        Owner::Protocol,
        amounts,
        start(Purpose::ProtocolFees),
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
    assert_eq!(
        (deposit().created_at_time, withdrawal().created_at_time),
        (NOW, NOW)
    );
    let waiting = after_lost(withdrawal());
    let TimerStep::Resend(resent) = timer_step(&waiting, LedgerKind::Dfinity, LATER, 0) else {
        panic!("expected a resend");
    };
    assert_eq!(resent.created_at_time, NOW);
    let retried = withdrawal().rebuilt(&refused(LedgerError::TooOld), LATER);
    assert_eq!(retried.created_at_time, LATER);
}

/// The old BadFee handling rewrote the fee in every pool inside the reply handler. Here the
/// answer names no pool and no fee: it settles only the record in hand, whose amount plus
/// fee goes back to its own owner.
#[test]
fn hardening_38_badfee_settles_only_the_record_in_hand() {
    let record = withdrawal();
    let reply = refused(LedgerError::BadFee { expected_fee: 20 });
    assert_eq!(dfinity(&record, &reply), Settlement::RefreshFee);
    assert_eq!(
        record.closing_credit(false),
        Ok(Some(Credit {
            owner: record.owner,
            token: record.token,
            amount: 1_000,
        }))
    );
}

/// The old swap refund went to the caller's default account, not to the subaccount that
/// paid. A late deposit refund goes to the exact account the deposit came from.
#[test]
fn hardening_72_refund_goes_back_to_the_source_account() {
    let source = Account::new(alice().owner, Some([7; 32]));
    let record = TransferRecord::deposit(
        TransferId(5),
        TokenId(3),
        source,
        1_000,
        start(Purpose::Swap),
    )
    .unwrap();
    assert_eq!(
        late_deposit(&record, 10, false, false),
        LateDeposit::Refund {
            to: source,
            amounts: WithdrawalAmounts {
                amount: 990,
                fee: 10
            },
        }
    );
    assert_ne!(source, Account::new(alice().owner, None));
}

#[test]
fn damaged_records_and_replies_are_refused() {
    use crate::store::testing::refuses_damaged_copies;
    let unknown = after_lost(deposit());
    let stuck = after_lost(withdrawal()).after_stuck(Some(&lost()), LATER);
    let protocol = TransferRecord {
        owner: Owner::Protocol,
        purpose: Purpose::ProtocolFees,
        ..withdrawal()
    };
    for record in [deposit(), withdrawal(), unknown, stuck, protocol] {
        refuses_damaged_copies(&record);
        refuses_damaged_copies(&record.kind);
        refuses_damaged_copies(&record.owner);
        refuses_damaged_copies(&record.state);
    }
    for purpose in [
        Purpose::Deposit,
        Purpose::Withdraw,
        Purpose::Swap,
        Purpose::AddLiquidity,
        Purpose::RemoveLiquidity,
        Purpose::CollectFees,
        Purpose::Refund,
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
    refuses_damaged_copies(&FailCause::FeeChanged {
        old_fee: 9,
        new_fee: None,
    });
    for reason in [RetryReason::TooOld, RetryReason::CreatedInFuture] {
        refuses_damaged_copies(&reason);
    }
}

#[test]
fn record_with_a_short_memo_is_refused() {
    let mut bytes = minicbor::to_vec(deposit()).unwrap();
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

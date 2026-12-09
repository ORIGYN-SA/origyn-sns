use candid::Nat;
use icrc_ledger_types::icrc1::transfer::TransferError;
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
use swapic_dex_core::journal::{ErrorText, LedgerError, LedgerReply};
use swapic_dex_core::types::LedgerKind;

use super::*;
use crate::custody::testkit::{callee_failed, executed_at, garbled, lost, not_run, refusal};

fn huge() -> Nat {
    Nat::from(u128::MAX) + Nat::from(1u8)
}

#[test]
fn an_executed_call_keeps_its_block_index() {
    let executed = answer::<TransferError>(executed_at(812_345), LedgerKind::Dfinity);
    assert_eq!(
        executed,
        Answer::Executed {
            block_index: 812_345
        }
    );
    let max = answer::<TransferError>(executed_at(u128::MAX), LedgerKind::Other);
    assert_eq!(
        max,
        Answer::Executed {
            block_index: u128::MAX
        }
    );
}

#[test]
fn a_number_beyond_128_bits_is_an_unknown_answer() {
    let block = answer::<TransferError>(LedgerOutcome::Ok(huge()), LedgerKind::Dfinity);
    assert!(matches!(block, Answer::Unknown { .. }), "{block:?}");
    let error = TransferError::Duplicate {
        duplicate_of: huge(),
    };
    let duplicate = answer(refusal(error), LedgerKind::Dfinity);
    assert!(matches!(duplicate, Answer::Unknown { .. }), "{duplicate:?}");
    assert!(duplicate.message().contains("beyond 128 bits"));
}

#[test]
fn rejects_and_losses_by_ledger_kind() {
    // A trapped or rejecting DFINITY ledger ran nothing; another ledger may have.
    let dfinity = answer::<TransferError>(callee_failed(), LedgerKind::Dfinity);
    assert!(matches!(dfinity, Answer::Rejected { .. }));
    let other = answer::<TransferError>(callee_failed(), LedgerKind::Other);
    assert!(matches!(other, Answer::Unknown { .. }));
    for kind in [LedgerKind::Dfinity, LedgerKind::Other] {
        let never_ran = answer::<TransferError>(not_run(), kind);
        assert!(matches!(never_ran, Answer::Rejected { .. }));
        assert!(matches!(
            answer::<TransferError>(lost(), kind),
            Answer::Unknown { .. }
        ));
        assert!(matches!(
            answer::<TransferError>(garbled(), kind),
            Answer::Unknown { .. }
        ));
    }
}

#[test]
fn replies_and_messages_follow_the_answer() {
    let refused_answer = answer(refusal(TransferError::TooOld), LedgerKind::Dfinity);
    assert_eq!(
        refused_answer.reply(),
        LedgerReply::Refused(LedgerError::TooOld)
    );
    assert_eq!(refused_answer.message(), "Refused(TooOld)");
    let executed = answer::<TransferError>(executed_at(3), LedgerKind::Dfinity);
    assert_eq!(executed.reply(), LedgerReply::Executed { block_index: 3 });
    let rejected = answer::<TransferError>(not_run(), LedgerKind::Dfinity);
    assert_eq!(
        rejected.reply(),
        LedgerReply::Rejected {
            message: ErrorText::new("the ledger's queue is full")
        }
    );
    assert_eq!(rejected.message(), "the ledger's queue is full");
    let unknown = answer::<TransferError>(lost(), LedgerKind::Dfinity);
    assert_eq!(unknown.message(), "the bounded wait ended");
    assert!(matches!(unknown.reply(), LedgerReply::Unknown { .. }));
}

#[test]
fn hardening_76_every_ledger_error_is_a_typed_answer_and_never_a_trap() {
    let transfer_errors = [
        (
            TransferError::BadFee {
                expected_fee: Nat::from(9u8),
            },
            LedgerError::BadFee { expected_fee: 9 },
        ),
        (
            TransferError::BadBurn {
                min_burn_amount: Nat::from(8u8),
            },
            LedgerError::BadBurn { min_burn_amount: 8 },
        ),
        (
            TransferError::InsufficientFunds {
                balance: Nat::from(7u8),
            },
            LedgerError::InsufficientFunds { balance: 7 },
        ),
        (TransferError::TooOld, LedgerError::TooOld),
        (
            TransferError::CreatedInFuture { ledger_time: 6 },
            LedgerError::CreatedInFuture { ledger_time: 6 },
        ),
        (
            TransferError::TemporarilyUnavailable,
            LedgerError::TemporarilyUnavailable,
        ),
        (
            TransferError::Duplicate {
                duplicate_of: Nat::from(5u8),
            },
            LedgerError::Duplicate { duplicate_of: 5 },
        ),
        (
            TransferError::GenericError {
                error_code: Nat::from(4u8),
                message: "no".to_string(),
            },
            LedgerError::GenericError {
                error_code: 4,
                message: ErrorText::new("no"),
            },
        ),
    ];
    for (error, journal) in transfer_errors {
        assert_eq!(error.to_journal(), Some(journal.clone()));
        let refused_answer = answer(refusal(error.clone()), LedgerKind::Dfinity);
        assert_eq!(
            refused_answer,
            Answer::Refused {
                error: journal,
                original: error
            }
        );
    }
    let transfer_from_errors = [
        (
            TransferFromError::BadFee {
                expected_fee: Nat::from(9u8),
            },
            LedgerError::BadFee { expected_fee: 9 },
        ),
        (
            TransferFromError::BadBurn {
                min_burn_amount: Nat::from(8u8),
            },
            LedgerError::BadBurn { min_burn_amount: 8 },
        ),
        (
            TransferFromError::InsufficientFunds {
                balance: Nat::from(7u8),
            },
            LedgerError::InsufficientFunds { balance: 7 },
        ),
        (
            TransferFromError::InsufficientAllowance {
                allowance: Nat::from(3u8),
            },
            LedgerError::InsufficientAllowance { allowance: 3 },
        ),
        (TransferFromError::TooOld, LedgerError::TooOld),
        (
            TransferFromError::CreatedInFuture { ledger_time: 6 },
            LedgerError::CreatedInFuture { ledger_time: 6 },
        ),
        (
            TransferFromError::Duplicate {
                duplicate_of: Nat::from(5u8),
            },
            LedgerError::Duplicate { duplicate_of: 5 },
        ),
        (
            TransferFromError::TemporarilyUnavailable,
            LedgerError::TemporarilyUnavailable,
        ),
        (
            TransferFromError::GenericError {
                error_code: Nat::from(4u8),
                message: "no".to_string(),
            },
            LedgerError::GenericError {
                error_code: 4,
                message: ErrorText::new("no"),
            },
        ),
    ];
    for (error, journal) in transfer_from_errors {
        assert_eq!(error.to_journal(), Some(journal.clone()));
        assert_eq!(error.clone().cut(), error);
    }
}

#[test]
fn errors_with_numbers_beyond_128_bits_have_no_journal_form() {
    let transfer = [
        TransferError::BadFee {
            expected_fee: huge(),
        },
        TransferError::BadBurn {
            min_burn_amount: huge(),
        },
        TransferError::InsufficientFunds { balance: huge() },
        TransferError::Duplicate {
            duplicate_of: huge(),
        },
        TransferError::GenericError {
            error_code: huge(),
            message: String::new(),
        },
    ];
    for error in transfer {
        assert_eq!(error.to_journal(), None, "{error:?}");
    }
    let transfer_from = [
        TransferFromError::BadFee {
            expected_fee: huge(),
        },
        TransferFromError::BadBurn {
            min_burn_amount: huge(),
        },
        TransferFromError::InsufficientFunds { balance: huge() },
        TransferFromError::InsufficientAllowance { allowance: huge() },
        TransferFromError::Duplicate {
            duplicate_of: huge(),
        },
        TransferFromError::GenericError {
            error_code: huge(),
            message: String::new(),
        },
    ];
    for error in transfer_from {
        assert_eq!(error.to_journal(), None, "{error:?}");
    }
}

#[test]
fn finding_d2_error_text_truncated_in_answers_and_replies() {
    let long = "é".repeat(1_000_000);
    let error = TransferError::GenericError {
        error_code: Nat::from(1u8),
        message: long.clone(),
    };
    let Answer::Refused {
        error: journal,
        original,
    } = answer(refusal(error), LedgerKind::Dfinity)
    else {
        panic!("a ledger error is a refusal");
    };
    let LedgerError::GenericError { message, .. } = journal else {
        panic!("the journal keeps the kind of error");
    };
    assert_eq!(message.as_str().len(), 256);
    let TransferError::GenericError { message, .. } = original else {
        panic!("the caller gets the ledger's own error");
    };
    assert_eq!(message.len(), 256);
    assert!(long.starts_with(&message));
    let error = TransferFromError::GenericError {
        error_code: Nat::from(1u8),
        message: long,
    };
    let TransferFromError::GenericError { message, .. } = error.cut() else {
        panic!("cutting keeps the kind of error");
    };
    assert_eq!(message.len(), 256);
    // Errors without text are unchanged.
    assert_eq!(TransferError::TooOld.cut(), TransferError::TooOld);
}

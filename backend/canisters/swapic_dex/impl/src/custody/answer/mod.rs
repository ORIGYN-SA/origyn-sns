//! Ledger outcomes of transfer calls as the journal reads them.
//!
//! A ledger refusal keeps the ledger's own error for the caller's reply, with a long message
//! cut. A number the ledger sends that does not fit 128 bits (a block index, a fee, a
//! balance) makes no answer the DEX can use, so the answer counts as unknown, as a reply that
//! does not decode does. CanisterReject and CanisterError prove nothing ran only on a DFINITY
//! ledger; another ledger may have moved the tokens before it failed.

use candid::Nat;
use icrc_ledger_types::icrc1::transfer::TransferError;
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
use swapic_dex_core::journal::{ErrorText, LedgerError, LedgerReply};
use swapic_dex_core::types::LedgerKind;

use crate::ledger::LedgerOutcome;
use crate::wire::u128_from_nat;

/// One transfer call's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer<E> {
    Executed {
        block_index: u128,
    },
    /// The ledger refused: `error` as the journal stores it, `original` as the ledger sent it,
    /// a long message cut.
    Refused {
        error: LedgerError,
        original: E,
    },
    /// The call surely did not run.
    Rejected {
        message: ErrorText,
    },
    /// No definite answer: the call may or may not have run.
    Unknown {
        message: ErrorText,
    },
}

impl<E> Answer<E> {
    /// The answer as the journal and the events record it.
    pub fn reply(&self) -> LedgerReply {
        match self {
            Self::Executed { block_index } => LedgerReply::Executed {
                block_index: *block_index,
            },
            Self::Refused { error, .. } => LedgerReply::Refused(error.clone()),
            Self::Rejected { message } => LedgerReply::Rejected {
                message: message.clone(),
            },
            Self::Unknown { message } => LedgerReply::Unknown {
                message: message.clone(),
            },
        }
    }

    /// The text a caller gets when no ledger error describes the answer: the reject or loss
    /// message, or the reply itself.
    pub fn message(&self) -> String {
        match self {
            Self::Rejected { message } | Self::Unknown { message } => message.as_str().to_owned(),
            other => other.reply().describe().as_str().to_owned(),
        }
    }
}

/// A ledger refusal the DEX reads: the ICRC-1 `TransferError` or the ICRC-2
/// `TransferFromError`.
pub trait IcrcError: Clone {
    /// The refusal as the journal stores it; `None` when a number in it does not fit 128 bits.
    fn to_journal(&self) -> Option<LedgerError>;
    /// The same refusal with a long message cut to the error text limit.
    fn cut(self) -> Self;
}

/// What `outcome`, the outcome of a transfer call to a ledger of `kind`, means.
pub fn answer<E: IcrcError>(outcome: LedgerOutcome<Nat, E>, kind: LedgerKind) -> Answer<E> {
    match outcome {
        LedgerOutcome::Ok(block) => match u128_from_nat(&block) {
            Some(block_index) => Answer::Executed { block_index },
            None => beyond_128_bits("block index"),
        },
        LedgerOutcome::LedgerError(original) => match original.to_journal() {
            Some(error) => Answer::Refused {
                error,
                original: original.cut(),
            },
            None => beyond_128_bits("error"),
        },
        LedgerOutcome::CalleeFailed { message, .. } => match kind {
            LedgerKind::Dfinity => Answer::Rejected { message },
            LedgerKind::Other => Answer::Unknown { message },
        },
        LedgerOutcome::Rejected { message, .. } => Answer::Rejected { message },
        LedgerOutcome::Unknown { message, .. } | LedgerOutcome::DecodeFailed { message } => {
            Answer::Unknown { message }
        }
    }
}

fn beyond_128_bits<E>(what: &str) -> Answer<E> {
    Answer::Unknown {
        message: ErrorText::new(&format!(
            "the ledger answered a {what} with a number beyond 128 bits"
        )),
    }
}

fn amount(value: &Nat) -> Option<u128> {
    u128_from_nat(value)
}

fn cut_message(message: &str) -> String {
    ErrorText::new(message).as_str().to_owned()
}

impl IcrcError for TransferError {
    fn to_journal(&self) -> Option<LedgerError> {
        Some(match self {
            Self::BadFee { expected_fee } => LedgerError::BadFee {
                expected_fee: amount(expected_fee)?,
            },
            Self::BadBurn { min_burn_amount } => LedgerError::BadBurn {
                min_burn_amount: amount(min_burn_amount)?,
            },
            Self::InsufficientFunds { balance } => LedgerError::InsufficientFunds {
                balance: amount(balance)?,
            },
            Self::TooOld => LedgerError::TooOld,
            Self::CreatedInFuture { ledger_time } => LedgerError::CreatedInFuture {
                ledger_time: *ledger_time,
            },
            Self::TemporarilyUnavailable => LedgerError::TemporarilyUnavailable,
            Self::Duplicate { duplicate_of } => LedgerError::Duplicate {
                duplicate_of: amount(duplicate_of)?,
            },
            Self::GenericError {
                error_code,
                message,
            } => LedgerError::GenericError {
                error_code: amount(error_code)?,
                message: ErrorText::new(message),
            },
        })
    }

    fn cut(self) -> Self {
        match self {
            Self::GenericError {
                error_code,
                message,
            } => Self::GenericError {
                error_code,
                message: cut_message(&message),
            },
            other => other,
        }
    }
}

impl IcrcError for TransferFromError {
    fn to_journal(&self) -> Option<LedgerError> {
        Some(match self {
            Self::BadFee { expected_fee } => LedgerError::BadFee {
                expected_fee: amount(expected_fee)?,
            },
            Self::BadBurn { min_burn_amount } => LedgerError::BadBurn {
                min_burn_amount: amount(min_burn_amount)?,
            },
            Self::InsufficientFunds { balance } => LedgerError::InsufficientFunds {
                balance: amount(balance)?,
            },
            Self::InsufficientAllowance { allowance } => LedgerError::InsufficientAllowance {
                allowance: amount(allowance)?,
            },
            Self::TooOld => LedgerError::TooOld,
            Self::CreatedInFuture { ledger_time } => LedgerError::CreatedInFuture {
                ledger_time: *ledger_time,
            },
            Self::Duplicate { duplicate_of } => LedgerError::Duplicate {
                duplicate_of: amount(duplicate_of)?,
            },
            Self::TemporarilyUnavailable => LedgerError::TemporarilyUnavailable,
            Self::GenericError {
                error_code,
                message,
            } => LedgerError::GenericError {
                error_code: amount(error_code)?,
                message: ErrorText::new(message),
            },
        })
    }

    fn cut(self) -> Self {
        match self {
            Self::GenericError {
                error_code,
                message,
            } => Self::GenericError {
                error_code,
                message: cut_message(&message),
            },
            other => other,
        }
    }
}

#[cfg(test)]
mod tests;

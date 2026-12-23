//! Ledger outcomes of transfer calls as the journal reads them.
//!
//! A ledger refusal keeps the ledger's own error for the caller's reply, with a long message
//! cut. A refusal is a refusal whatever its numbers: a number the DEX only reports (an
//! allowance, a balance, a minimum burn amount, an error code) that does not fit 128 bits
//! reads as `u128::MAX` in the journal form. A number the DEX acts on (a block index, a
//! duplicate's block, an expected fee) that does not fit makes no answer the DEX can use, so
//! the answer counts as unknown, as a reply that does not decode does. CanisterReject and CanisterError prove nothing on any ledger: even
//! DFINITY's ledgers write the block and then await the archiving of old blocks before they
//! reply, so a trap after that await rejects a transfer that happened. The DEX treats such
//! an answer as lost, and the settle timer sends the identical call again.

use candid::Nat;
use icrc_ledger_types::icrc1::transfer::TransferError;
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
use swapic_dex_core::journal::{ErrorText, LedgerError, LedgerReply};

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
    /// The refusal as the journal stores it: a number the DEX only reports saturates at
    /// `u128::MAX`; `None` when a number the DEX acts on does not fit 128 bits.
    fn to_journal(&self) -> Option<LedgerError>;
    /// The same refusal with a long message cut to the error text limit.
    fn cut(self) -> Self;
}

/// What `outcome`, the outcome of a transfer call to a ledger of any kind, means.
pub fn answer<E: IcrcError>(outcome: LedgerOutcome<Nat, E>) -> Answer<E> {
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
        LedgerOutcome::Rejected { message, .. } => Answer::Rejected { message },
        LedgerOutcome::CalleeFailed { message, .. }
        | LedgerOutcome::Unknown { message, .. }
        | LedgerOutcome::DecodeFailed { message } => Answer::Unknown { message },
    }
}

fn beyond_128_bits<E>(what: &str) -> Answer<E> {
    Answer::Unknown {
        message: ErrorText::new(&format!(
            "the ledger answered a {what} with a number beyond 128 bits"
        )),
    }
}

/// A number the DEX acts on: a block index, a duplicate's block or an expected fee. `None`
/// when it does not fit 128 bits.
fn acted_on(value: &Nat) -> Option<u128> {
    u128_from_nat(value)
}

/// A number the DEX only reports: an allowance, a balance, a minimum burn amount or an error
/// code. One that does not fit 128 bits reads as `u128::MAX`; the caller's reply keeps the
/// ledger's exact number.
fn reported(value: &Nat) -> u128 {
    u128_from_nat(value).unwrap_or(u128::MAX)
}

fn cut_message(message: &str) -> String {
    ErrorText::new(message).as_str().to_owned()
}

impl IcrcError for TransferError {
    fn to_journal(&self) -> Option<LedgerError> {
        Some(match self {
            Self::BadFee { expected_fee } => LedgerError::BadFee {
                expected_fee: acted_on(expected_fee)?,
            },
            Self::BadBurn { min_burn_amount } => LedgerError::BadBurn {
                min_burn_amount: reported(min_burn_amount),
            },
            Self::InsufficientFunds { balance } => LedgerError::InsufficientFunds {
                balance: reported(balance),
            },
            Self::TooOld => LedgerError::TooOld,
            Self::CreatedInFuture { ledger_time } => LedgerError::CreatedInFuture {
                ledger_time: *ledger_time,
            },
            Self::TemporarilyUnavailable => LedgerError::TemporarilyUnavailable,
            Self::Duplicate { duplicate_of } => LedgerError::Duplicate {
                duplicate_of: acted_on(duplicate_of)?,
            },
            Self::GenericError {
                error_code,
                message,
            } => LedgerError::GenericError {
                error_code: reported(error_code),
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
                expected_fee: acted_on(expected_fee)?,
            },
            Self::BadBurn { min_burn_amount } => LedgerError::BadBurn {
                min_burn_amount: reported(min_burn_amount),
            },
            Self::InsufficientFunds { balance } => LedgerError::InsufficientFunds {
                balance: reported(balance),
            },
            Self::InsufficientAllowance { allowance } => LedgerError::InsufficientAllowance {
                allowance: reported(allowance),
            },
            Self::TooOld => LedgerError::TooOld,
            Self::CreatedInFuture { ledger_time } => LedgerError::CreatedInFuture {
                ledger_time: *ledger_time,
            },
            Self::Duplicate { duplicate_of } => LedgerError::Duplicate {
                duplicate_of: acted_on(duplicate_of)?,
            },
            Self::TemporarilyUnavailable => LedgerError::TemporarilyUnavailable,
            Self::GenericError {
                error_code,
                message,
            } => LedgerError::GenericError {
                error_code: reported(error_code),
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

//! What the three commands share: the error that stops a command, its exit code, and the
//! rule for reading a DEX that keeps writing events.

use std::fmt;

use candid::Principal;
use swapic_dex_api_canister::Account;
use swapic_dex_core::invariants::Violation;
use swapic_dex_core::replay::ReplayError;

use crate::ledgers::{ApprovalFailure, LedgerValues};
use crate::log::{LogError, LogFailure};
use crate::source::SourceError;

#[cfg(test)]
mod tests;

/// How many times a command reads the DEX again when its log grew while the command read.
pub const ATTEMPTS: u32 = 3;

/// The exit code when every check passes.
pub const EXIT_OK: u8 = 0;
/// The exit code when a check fails, an answer that does not verify included.
pub const EXIT_FAILED: u8 = 1;
/// The exit code of a usage error or a network that does not answer.
pub const EXIT_ERROR: u8 = 2;

/// Why a command stopped before it could give its result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandError {
    /// A read failed: the network, a refused call, an answer that does not decode, or an
    /// answer that does not verify.
    Source(SourceError),
    /// The event log fails its checks.
    Log(LogFailure),
    /// The events do not rebuild a state.
    Replay(ReplayError),
    /// The books do not add up within 128 bits.
    Holdings(Violation),
    /// An approval in the log disagrees with the token rows the events write.
    Approvals(ApprovalFailure),
    /// The DEX wrote new events during every attempt, so no attempt read one state.
    KeptChanging { attempts: u32 },
    /// A ledger answered a balance past 128 bits.
    BalanceTooLarge { ledger: Principal, balance: String },
    /// `--ack` names a ledger that is not an approved token.
    NotApproved { ledger: Principal },
    /// `--ack` names another pair than the ledger has; `running` is `None` when the
    /// canister does not exist.
    AckMismatch {
        ledger: Principal,
        named: Box<LedgerValues>,
        running: Option<Box<LedgerValues>>,
    },
}

impl CommandError {
    /// 1 when the DEX fails a check or an answer does not verify, 2 when the tool could not
    /// read or was used wrong.
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Log(_)
            | Self::Replay(_)
            | Self::Holdings(_)
            | Self::Approvals(_)
            | Self::BalanceTooLarge { .. }
            | Self::Source(SourceError::Untrusted { .. }) => EXIT_FAILED,
            Self::Source(SourceError::Call { .. } | SourceError::StateTree { .. })
            | Self::KeptChanging { .. }
            | Self::NotApproved { .. }
            | Self::AckMismatch { .. } => EXIT_ERROR,
        }
    }
}

impl From<SourceError> for CommandError {
    fn from(error: SourceError) -> Self {
        Self::Source(error)
    }
}

impl From<LogError> for CommandError {
    fn from(error: LogError) -> Self {
        match error {
            LogError::Source(error) => Self::Source(error),
            LogError::Failed(failure) => Self::Log(failure),
        }
    }
}

impl From<ReplayError> for CommandError {
    fn from(error: ReplayError) -> Self {
        Self::Replay(error)
    }
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(error) => error.fmt(f),
            Self::Log(failure) => write!(f, "the event log fails its check: {failure}"),
            Self::Replay(ReplayError::Apply { event, error }) => write!(
                f,
                "the events do not rebuild a state: the changes of event {} do not apply: {error:?}",
                event.0
            ),
            Self::Holdings(violation) => {
                write!(f, "the books do not add up within 128 bits: {violation:?}")
            }
            Self::Approvals(failure) => {
                write!(f, "the approvals in the event log fail their check: {failure}")
            }
            Self::KeptChanging { attempts } => write!(
                f,
                "the DEX wrote new events while the tool read it, {attempts} times in a row; run the command again"
            ),
            Self::BalanceTooLarge { ledger, balance } => write!(
                f,
                "the ledger {ledger} answered a balance of {balance}, which does not fit 128 bits"
            ),
            Self::NotApproved { ledger } => write!(f, "{ledger} is not an approved token's ledger"),
            Self::AckMismatch {
                ledger,
                named,
                running,
            } => match running {
                Some(running) => write!(
                    f,
                    "the ledger {ledger} has {}, not {}; nothing was recorded",
                    running.describe(),
                    named.describe()
                ),
                None => write!(
                    f,
                    "the ledger {ledger} does not exist; nothing was recorded"
                ),
            },
        }
    }
}

/// The DEX's own account on every ledger: custody sends and receives every token through
/// the DEX's default subaccount.
pub fn dex_account(dex: Principal) -> Account {
    Account {
        owner: dex,
        subaccount: None,
    }
}

/// `symbol (ledger)`, how the lines name a token.
pub fn token_name(symbol: &str, ledger: Principal) -> String {
    format!("{symbol} ({ledger})")
}

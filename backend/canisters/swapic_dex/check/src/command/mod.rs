//! What the three commands share: the error that stops a command, its exit code, and the
//! rule that a failed check stands whatever stops the command after it.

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

/// How many times `verify` compares the live queries again when the DEX wrote new events
/// while it compared them.
pub const ATTEMPTS: u32 = 3;

/// The exit code when every check passed and everything was checked.
pub const EXIT_OK: u8 = 0;
/// The exit code when a check failed, an answer that does not verify included, whatever
/// else happened in the run.
pub const EXIT_FAILED: u8 = 1;
/// The exit code when no check failed but the run could not finish or check everything: a
/// usage error, a network that does not answer, a log past `--max-events`.
pub const EXIT_ERROR: u8 = 2;

/// Why a command stopped before it could give its result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandError {
    /// A read failed: the network, a refused call, an answer that does not decode, or an
    /// answer that does not verify.
    Source(SourceError),
    /// The event log fails its checks.
    Log(LogFailure),
    /// The DEX states a log of more events than `--max-events`, so the tool stopped reading:
    /// a limit of this run, not a failed check.
    TooLong { log_length: u64, max_events: u64 },
    /// The nodes kept answering with a state older than one the run had already read.
    Stale { tries: u32 },
    /// The events do not rebuild a state.
    Replay(ReplayError),
    /// The books do not add up within 128 bits.
    Holdings(Violation),
    /// An approval in the log disagrees with the token rows the events write.
    Approvals(ApprovalFailure),
    /// The DEX wrote new events during every attempt, so no attempt read one state.
    KeptChanging { attempts: u32 },
    /// `--ack` names a ledger that is not an approved token.
    NotApproved { ledger: Principal },
    /// `--ack` names another pair than the ledger has; `running` is `None` when the
    /// canister does not exist.
    AckMismatch {
        ledger: Principal,
        named: Box<LedgerValues>,
        running: Option<Box<LedgerValues>>,
    },
    /// Checks that had already failed when `then` stopped the command. They stand: the run
    /// fails whatever stopped it.
    FailedThenStopped {
        failed: Vec<String>,
        then: Box<CommandError>,
    },
}

impl CommandError {
    /// 1 when the DEX fails a check or an answer does not verify, 2 when the tool could not
    /// read, could not finish, or was used wrong.
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Log(_)
            | Self::Replay(_)
            | Self::Holdings(_)
            | Self::Approvals(_)
            | Self::FailedThenStopped { .. }
            | Self::Source(SourceError::Untrusted { .. }) => EXIT_FAILED,
            Self::Source(SourceError::Call { .. } | SourceError::StateTree { .. })
            | Self::TooLong { .. }
            | Self::Stale { .. }
            | Self::KeptChanging { .. }
            | Self::NotApproved { .. }
            | Self::AckMismatch { .. } => EXIT_ERROR,
        }
    }
}

/// `error`, kept behind the checks in `failed` that had already failed when it stopped the
/// command: a failure stands, so a later read error never hides it or turns it into exit 2.
pub fn stand(failed: &[String], error: CommandError) -> CommandError {
    if failed.is_empty() {
        return error;
    }
    let (mut all, then) = match error {
        CommandError::FailedThenStopped { failed, then } => (failed, then),
        error => (Vec::new(), Box::new(error)),
    };
    all.splice(0..0, failed.iter().cloned());
    CommandError::FailedThenStopped { failed: all, then }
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
            LogError::TooLong {
                log_length,
                max_events,
            } => Self::TooLong {
                log_length,
                max_events,
            },
            LogError::Stale { tries } => Self::Stale { tries },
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
            Self::TooLong {
                log_length,
                max_events,
            } => write!(
                f,
                "the DEX states a log of {log_length} events, more than --max-events {max_events}, so the tool stopped reading; run it again with a larger --max-events"
            ),
            Self::Stale { tries } => write!(
                f,
                "the nodes answered {tries} times in a row with a state older than one the tool had already read; run the command again"
            ),
            Self::Replay(ReplayError::Apply { event, error }) => write!(
                f,
                "the events do not rebuild a state: the changes of event {} do not apply: {error:?}",
                event.0
            ),
            Self::Replay(ReplayError::SwapRefused { event, failure }) => write!(
                f,
                "the events do not rebuild a state: the swap of event {} does not run again, so its crossed tick rows are unknown: {failure:?}",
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
            Self::FailedThenStopped { failed, then } => write!(
                f,
                "{}; then the command stopped: {then}",
                failed.join("; ")
            ),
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

/// `symbol (ledger)`, how the lines name a token. The symbol is the DEX's text, so a hidden
/// character prints escaped.
pub fn token_name(symbol: &str, ledger: Principal) -> String {
    format!("{} ({ledger})", crate::render::visible(symbol))
}

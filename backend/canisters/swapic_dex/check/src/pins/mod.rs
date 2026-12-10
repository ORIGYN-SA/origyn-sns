//! What ties a run to known DEX code and to an earlier run.
//!
//! The DEX writes its own log and sets the data the IC certifies, so a log that checks out
//! proves only that the code running now stands behind it: code that rebuilt the whole log
//! from the first event and certified the new tip would pass every other check. Two pins
//! close that gap. The module hash the state tree certifies, against
//! `--expect-module-hash`, ties the run to known code. The chained hash after the first N
//! events, against `--expect-tip N:HASH` taken from an earlier run, proves the log only grew
//! since that run.

use std::fmt;
use std::str::FromStr;

use serde::Serialize;
use swapic_dex_core::events::{self, GENESIS_PARENT};

use crate::hash::{Hash256, HashError};
use crate::log::CheckedLog;
use crate::source::{RootKey, Source, SourceError};

#[cfg(test)]
mod tests;

/// `--expect-tip N:HASH`: the events and the tip of an earlier run's `event log` line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct TipPin {
    pub events: u64,
    pub tip: Hash256,
}

/// Why the text of `--expect-tip` is not a pin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TipPinError {
    /// No `:` between the events and the hash.
    NoColon {
        text: String,
    },
    /// The part before the `:` is not a count of events.
    Events {
        text: String,
    },
    Hash(HashError),
}

impl FromStr for TipPin {
    type Err = TipPinError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (events, tip) = text.split_once(':').ok_or_else(|| TipPinError::NoColon {
            text: text.to_owned(),
        })?;
        Ok(Self {
            events: events.parse().map_err(|_| TipPinError::Events {
                text: events.to_owned(),
            })?,
            tip: tip.parse().map_err(TipPinError::Hash)?,
        })
    }
}

impl fmt::Display for TipPinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoColon { text } => write!(
                f,
                "{text:?} is not N:HASH, the events and the tip of an earlier run's \"event log\" line"
            ),
            Self::Events { text } => write!(f, "{text:?} is not a number of events"),
            Self::Hash(error) => error.fmt(f),
        }
    }
}

/// The DEX's module hash as the certified state tree has it, and the hash expected.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CodeCheck {
    /// `None` when the DEX has no code.
    pub found: Option<Hash256>,
    /// `--expect-module-hash`.
    pub expected: Option<Hash256>,
}

impl CodeCheck {
    pub fn passed(&self) -> bool {
        self.expected
            .is_none_or(|expected| self.found == Some(expected))
    }

    pub fn line(&self) -> String {
        let found = self
            .found
            .map_or_else(|| "no code".to_owned(), |hash| hash.to_string());
        match self.expected {
            None => format!(
                "module hash: {found}; the code was not checked against an expected hash (--expect-module-hash)"
            ),
            Some(expected) if self.found == Some(expected) => {
                format!("module hash: {found}, as expected")
            }
            Some(expected) => format!(
                "module hash: expected {expected}, the certified state tree has {found}: FAILED"
            ),
        }
    }
}

/// Reads the DEX's module hash with one certified read of the state tree.
pub async fn read_code<S: Source>(
    source: &S,
    expected: Option<Hash256>,
) -> Result<CodeCheck, SourceError> {
    let found = source
        .canister_info(source.dex())
        .await?
        .and_then(|info| info.module_hash);
    Ok(CodeCheck { found, expected })
}

/// What a command checks its log against: the DEX's code, read once per run, and the tip
/// of an earlier run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pins {
    pub code: CodeCheck,
    pub tip: Option<TipPin>,
}

/// The log against the tip of an earlier run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum HistoryCheck {
    /// No `--expect-tip`.
    NotPinned,
    /// The first `pin.events` events chain to `pin.tip`: the log only grew since.
    Grew { pin: TipPin },
    /// The log has fewer events than the earlier run saw.
    Shorter { pin: TipPin },
    /// The first `pin.events` events chain to `found`, not to `pin.tip`.
    Rewritten { pin: TipPin, found: Hash256 },
}

impl HistoryCheck {
    pub fn passed(&self) -> bool {
        matches!(self, Self::NotPinned | Self::Grew { .. })
    }
}

/// Checks `log` against `pin`. The log is checked already: its events chain from the zero
/// parent to the certified tip, so the hash of event N - 1 is the chained hash after the
/// first N events.
pub fn history(log: &CheckedLog, pin: Option<TipPin>) -> HistoryCheck {
    let Some(pin) = pin else {
        return HistoryCheck::NotPinned;
    };
    match chain_hash(&log.blocks, pin.events) {
        None => HistoryCheck::Shorter { pin },
        Some(found) if found == pin.tip => HistoryCheck::Grew { pin },
        Some(found) => HistoryCheck::Rewritten { pin, found },
    }
}

/// The chained hash after the first `events` blocks: the hash of the last of them, or the
/// zero parent for none. `None` when there are fewer blocks.
fn chain_hash(blocks: &[Vec<u8>], events: u64) -> Option<Hash256> {
    let count = usize::try_from(events).ok()?;
    match count.checked_sub(1) {
        None => Some(Hash256(GENESIS_PARENT)),
        Some(last) => blocks.get(last).map(|bytes| Hash256(events::hash(bytes))),
    }
}

/// What every outcome says about the log it read: its length and tip, the root key that
/// checked it, the code the DEX runs, and the log against an earlier run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LogReport {
    pub root_key: RootKey,
    pub events: u64,
    pub tip: Hash256,
    pub module_hash: CodeCheck,
    pub history: HistoryCheck,
}

impl LogReport {
    pub fn new(root_key: RootKey, log: &CheckedLog, pins: &Pins) -> Self {
        Self {
            root_key,
            events: log.event_count(),
            tip: log.tip,
            module_hash: pins.code.clone(),
            history: history(log, pins.tip),
        }
    }

    pub fn passed(&self) -> bool {
        self.module_hash.passed() && self.history.passed()
    }

    /// The first lines of every outcome.
    pub fn lines(&self) -> Vec<String> {
        vec![
            format!(
                "event log: {} events, tip {}, {} and chained from the first event",
                self.events, self.tip, self.root_key
            ),
            self.module_hash.line(),
            self.history_line(),
        ]
    }

    fn history_line(&self) -> String {
        match &self.history {
            HistoryCheck::NotPinned => format!(
                "history: not pinned to an earlier run; a later run proves the log only grew since this one with --expect-tip {}:{}",
                self.events, self.tip
            ),
            HistoryCheck::Grew { pin } => format!(
                "history: the first {} events chain to {}, as in the earlier run: the log only grew since",
                pin.events, pin.tip
            ),
            HistoryCheck::Shorter { pin } => format!(
                "history: the earlier run saw {} events and the log has {}: the history was rewritten: FAILED",
                pin.events, self.events
            ),
            HistoryCheck::Rewritten { pin, found } => format!(
                "history: the first {} events chain to {found}, the earlier run saw {}: the history was rewritten: FAILED",
                pin.events, pin.tip
            ),
        }
    }
}

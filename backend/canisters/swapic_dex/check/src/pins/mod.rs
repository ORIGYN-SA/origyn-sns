//! What ties a run to known DEX code and to an earlier run.
//!
//! The DEX writes its own log and sets the data the IC certifies, so a log that checks out
//! proves only that the code running now stands behind it: code that rebuilt the whole log
//! from the first event and certified the new tip would pass every other check. Two pins
//! close that gap. The module hash and the controllers the state tree certifies, against
//! `--expect-module-hash` and `--expect-controllers`, tie the run to known code; they are
//! read before the first page and again after the last one, and a change between the two
//! fails the run. The chained hash after the first N events, against `--expect-tip N:HASH`
//! taken from an earlier run, proves the log only grew since that run.

use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

use candid::Principal;
use serde::Serialize;
use swapic_dex_core::events::{self, GENESIS_PARENT};

use crate::command::CommandError;
use crate::hash::{Hash256, HashError};
use crate::log::{CheckedLog, STALE_TRIES};
use crate::render;
use crate::source::{CanisterInfo, CertTime, Certified, RootKey, Source, SourceError};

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

/// The DEX's code and controllers as one certificate of the state tree has them, and the
/// values expected.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CodeCheck {
    /// `None` when the DEX has no code.
    pub found: Option<Hash256>,
    /// `--expect-module-hash`.
    pub expected: Option<Hash256>,
    /// The DEX's controllers, sorted; none when the canister does not exist.
    pub controllers: Vec<Principal>,
    /// `--expect-controllers`, sorted.
    pub expected_controllers: Option<Vec<Principal>>,
    /// The code and the controllers read again after the last page, when they differ from
    /// the first read: part of the log may be certified by other code.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed: Option<CodeRead>,
}

/// One read of the DEX's code and controllers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CodeRead {
    /// `None` when the DEX has no code.
    pub module_hash: Option<Hash256>,
    /// Sorted; none when the canister does not exist.
    pub controllers: Vec<Principal>,
}

impl CodeRead {
    fn from_info(info: Option<CanisterInfo>) -> Self {
        let (module_hash, controllers) = info.map_or((None, Vec::new()), |info| {
            (info.module_hash, info.controllers)
        });
        Self {
            module_hash,
            controllers: sorted(controllers),
        }
    }
}

/// `principals` sorted, each once.
pub fn sorted(principals: Vec<Principal>) -> Vec<Principal> {
    let set: BTreeSet<Principal> = principals.into_iter().collect();
    set.into_iter().collect()
}

impl CodeCheck {
    pub fn passed(&self) -> bool {
        self.failures().is_empty()
    }

    /// The lines of the checks that failed.
    pub fn failures(&self) -> Vec<String> {
        let mut failed = Vec::new();
        if self
            .expected
            .is_some_and(|expected| self.found != Some(expected))
        {
            failed.push(self.hash_line());
        }
        if self
            .expected_controllers
            .as_ref()
            .is_some_and(|expected| *expected != self.controllers)
        {
            failed.push(self.controllers_line());
        }
        failed.extend(self.changed_line());
        failed
    }

    /// The module hash line, the controllers line, and a line when either changed during
    /// the run.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![self.hash_line(), self.controllers_line()];
        lines.extend(self.changed_line());
        lines
    }

    /// The module hash, and the hash expected.
    pub fn hash_line(&self) -> String {
        let found = describe(self.found);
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

    fn controllers_line(&self) -> String {
        let found = render::principals(&self.controllers);
        match &self.expected_controllers {
            None => format!(
                "controllers: {found}; not checked against expected controllers (--expect-controllers)"
            ),
            Some(expected) if *expected == self.controllers => {
                format!("controllers: {found}, as expected")
            }
            Some(expected) => format!(
                "controllers: expected {}, the certified state tree has {found}: FAILED",
                render::principals(expected)
            ),
        }
    }

    fn changed_line(&self) -> Option<String> {
        self.changed.as_ref().map(|after| {
            format!(
                "code: after the last page the DEX runs {} with the controllers {}, not what the run read first, so part of the log may be certified by other code: FAILED",
                describe(after.module_hash),
                render::principals(&after.controllers)
            )
        })
    }
}

fn describe(hash: Option<Hash256>) -> String {
    hash.map_or_else(|| "no code".to_owned(), |hash| hash.to_string())
}

/// Reads the DEX's module hash and controllers with one certified read of the state tree.
pub async fn read_code<S: Source>(
    source: &S,
    expected: Option<Hash256>,
    expected_controllers: Option<Vec<Principal>>,
) -> Result<Certified<CodeCheck>, SourceError> {
    let info = source.canister_info(source.dex()).await?;
    let read = CodeRead::from_info(info.value);
    Ok(Certified {
        value: CodeCheck {
            found: read.module_hash,
            expected,
            controllers: read.controllers,
            expected_controllers: expected_controllers.map(sorted),
            changed: None,
        },
        time: info.time,
    })
}

/// Reads the DEX's module hash and controllers again, from a certificate no older than
/// `not_before` (the last page of the log), and records them in `code` when they differ
/// from the first read. A node that answers an older certificate is asked again after a
/// pause, at most `STALE_TRIES` times in a row.
pub async fn read_code_again<S: Source>(
    source: &S,
    code: &CodeCheck,
    not_before: CertTime,
) -> Result<CodeCheck, CommandError> {
    Ok(read_code_after(source, code, not_before).await?.value)
}

/// `read_code_again`, with the time of the certificate that answered.
pub async fn read_code_after<S: Source>(
    source: &S,
    code: &CodeCheck,
    not_before: CertTime,
) -> Result<Certified<CodeCheck>, CommandError> {
    let mut tries: u32 = 0;
    loop {
        let info = source.canister_info(source.dex()).await?;
        if info.time >= not_before {
            let read = CodeRead::from_info(info.value);
            let first = (code.found, &code.controllers);
            let changed = (first != (read.module_hash, &read.controllers)).then_some(read);
            let value = CodeCheck {
                changed,
                ..code.clone()
            };
            return Ok(Certified {
                value,
                time: info.time,
            });
        }
        tries = tries.saturating_add(1);
        if tries > STALE_TRIES {
            return Err(CommandError::Stale { tries });
        }
        source.pause().await;
    }
}

/// What a command checks its log against: the DEX's code and controllers, read once before
/// the log, and the tip of an earlier run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pins {
    pub code: CodeCheck,
    pub tip: Option<TipPin>,
    /// The time of the certificate of the code's read: the first page of the log must be
    /// certified no earlier.
    pub read_at: CertTime,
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
    /// The report of `log`, with the code and controllers `code` read, against the tip of an
    /// earlier run.
    pub fn new(root_key: RootKey, log: &CheckedLog, code: CodeCheck, tip: Option<TipPin>) -> Self {
        Self {
            root_key,
            events: log.event_count(),
            tip: log.tip,
            module_hash: code,
            history: history(log, tip),
        }
    }

    pub fn passed(&self) -> bool {
        self.module_hash.passed() && self.history.passed()
    }

    /// The lines of the checks that failed: the history against an earlier run. The code's
    /// failures are the run's own, see `CodeCheck::failures`.
    pub fn history_failures(&self) -> Vec<String> {
        if self.history.passed() {
            Vec::new()
        } else {
            vec![self.history_line()]
        }
    }

    /// The first lines of every outcome.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "event log: {} events, tip {}, {} and chained from the first event",
            self.events, self.tip, self.root_key
        )];
        lines.extend(self.module_hash.lines());
        lines.push(self.history_line());
        lines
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

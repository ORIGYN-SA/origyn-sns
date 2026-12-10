//! The event log, downloaded page by page and checked: the IC certifies its tip hash, and
//! every event names the hash of the one before it, back to the zero parent of the first.

use std::fmt;

use swapic_dex_core::events::{self, DecodeError, Event, GENESIS_PARENT};
use swapic_dex_core::replay::{self, ChainError};

use crate::hash::Hash256;
use crate::source::{Source, SourceError};

#[cfg(test)]
mod tests;

/// The events asked for per page. The DEX cuts a page to its own page size and byte cap.
const PAGE_LENGTH: u32 = u32::MAX;

/// The longest log the tool reads unless `--max-events` says otherwise. The tool keeps the
/// whole log in memory, a few hundred bytes per event, so a million events take about half a
/// gigabyte and a thousand pages at the DEX's default of 1,000 events per page. A DEX past
/// it needs a bigger `--max-events`, given on purpose.
pub const DEFAULT_MAX_EVENTS: u64 = 1_000_000;

/// A downloaded log whose tip the IC certifies and whose chain is whole.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedLog {
    /// The stored bytes of every event, in order.
    pub blocks: Vec<Vec<u8>>,
    pub events: Vec<Event>,
    /// The hash of the last event's bytes, as certified.
    pub tip: Hash256,
}

impl CheckedLog {
    pub fn event_count(&self) -> u64 {
        count(&self.blocks)
    }
}

/// Why the log could not be read, or failed its checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogError {
    Source(SourceError),
    Failed(LogFailure),
}

/// How the log the DEX sent fails its checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogFailure {
    /// A page that does not start at the event asked for.
    PageStart {
        asked: u64,
        got: u64,
    },
    /// A page with no event before the end of the log.
    EmptyPage {
        start: u64,
        log_length: u64,
    },
    /// More events than the log length the DEX states.
    PastEnd {
        events: u64,
        log_length: u64,
    },
    /// A log longer than the tool reads.
    TooLong {
        log_length: u64,
        max_events: u64,
    },
    /// A tip hash that is not 32 bytes.
    TipLength {
        len: usize,
    },
    NoCertificate,
    /// The certificate certifies other data than the tip hash.
    NotCertified {
        certified: Vec<u8>,
        tip: Hash256,
    },
    /// Event `index` is not an event.
    Undecodable {
        index: usize,
        error: DecodeError,
    },
    /// The events are not one hash chain from the zero parent to the certified tip.
    Chain(ChainError),
}

impl From<SourceError> for LogError {
    fn from(error: SourceError) -> Self {
        Self::Source(error)
    }
}

impl From<LogFailure> for LogError {
    fn from(failure: LogFailure) -> Self {
        Self::Failed(failure)
    }
}

/// Downloads the events after the `known` ones (bytes already downloaded from the same DEX,
/// or none) up to the log length of the last page, and checks the whole log: the tip hash of
/// the last page against its certificate, then every event's parent hash from the zero
/// parent on. A page that states a log longer than `max_events` stops the download.
pub async fn download<S: Source>(
    source: &S,
    known: Vec<Vec<u8>>,
    max_events: u64,
) -> Result<CheckedLog, LogError> {
    let mut blocks = known;
    loop {
        let next = count(&blocks);
        let page = source.event_page(next, PAGE_LENGTH).await?;
        if page.log_length > max_events {
            return Err(LogFailure::TooLong {
                log_length: page.log_length,
                max_events,
            }
            .into());
        }
        if page.start != next {
            return Err(LogFailure::PageStart {
                asked: next,
                got: page.start,
            }
            .into());
        }
        let received = page.blocks.len();
        blocks.extend(page.blocks);
        let total = count(&blocks);
        if total > page.log_length {
            return Err(LogFailure::PastEnd {
                events: total,
                log_length: page.log_length,
            }
            .into());
        }
        if total == page.log_length {
            return check(source, blocks, &page.tip_hash, page.certificate.as_deref());
        }
        if received == 0 {
            return Err(LogFailure::EmptyPage {
                start: next,
                log_length: page.log_length,
            }
            .into());
        }
    }
}

/// The DEX's log length now, from an empty page.
pub async fn current_length<S: Source>(source: &S, from: u64) -> Result<u64, SourceError> {
    Ok(source.event_page(from, 0).await?.log_length)
}

fn check<S: Source>(
    source: &S,
    blocks: Vec<Vec<u8>>,
    tip_hash: &[u8],
    certificate: Option<&[u8]>,
) -> Result<CheckedLog, LogError> {
    let tip = Hash256::from_slice(tip_hash).map_err(|_| LogFailure::TipLength {
        len: tip_hash.len(),
    })?;
    let certificate = certificate.ok_or(LogFailure::NoCertificate)?;
    let certified = source.certified_data(certificate)?;
    if certified != tip.0 {
        return Err(LogFailure::NotCertified { certified, tip }.into());
    }
    let events = blocks
        .iter()
        .enumerate()
        .map(|(index, bytes)| {
            events::decode(bytes).map_err(|error| LogFailure::Undecodable { index, error })
        })
        .collect::<Result<Vec<_>, _>>()?;
    replay::verify_chain(&blocks, GENESIS_PARENT, tip.0).map_err(LogFailure::Chain)?;
    Ok(CheckedLog {
        blocks,
        events,
        tip,
    })
}

fn count(blocks: &[Vec<u8>]) -> u64 {
    u64::try_from(blocks.len()).unwrap_or(u64::MAX)
}

impl fmt::Display for LogFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PageStart { asked, got } => write!(
                f,
                "asked for the events from {asked}, the DEX sent the events from {got}"
            ),
            Self::EmptyPage { start, log_length } => write!(
                f,
                "the DEX sent no event from {start} while its log has {log_length} events"
            ),
            Self::PastEnd { events, log_length } => write!(
                f,
                "the DEX sent {events} events while its log has {log_length}"
            ),
            Self::TooLong {
                log_length,
                max_events,
            } => write!(
                f,
                "the DEX states a log of {log_length} events, more than --max-events {max_events}, so the tool stopped reading"
            ),
            Self::TipLength { len } => write!(f, "the tip hash has {len} bytes, not 32"),
            Self::NoCertificate => f.write_str("the DEX sent no certificate with the tip hash"),
            Self::NotCertified { certified, tip } => write!(
                f,
                "the certificate certifies {}, but the tip hash is {tip}",
                hex::encode(certified)
            ),
            Self::Undecodable { index, error } => {
                write!(f, "event {index} does not decode: {error:?}")
            }
            Self::Chain(ChainError::Undecodable { index, error }) => {
                write!(f, "event {index} does not decode: {error:?}")
            }
            Self::Chain(ChainError::BrokenLink { index }) => match index.checked_sub(1) {
                Some(before) => write!(
                    f,
                    "event {index} does not name the hash of event {before} as its parent"
                ),
                None => f.write_str("event 0 does not name the zero parent"),
            },
            Self::Chain(ChainError::TipMismatch { found }) => write!(
                f,
                "the last event hashes to {}, not to the certified tip",
                hex::encode(found)
            ),
        }
    }
}

impl fmt::Display for LogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(error) => error.fmt(f),
            Self::Failed(failure) => write!(f, "the event log fails its check: {failure}"),
        }
    }
}

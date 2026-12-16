//! The event log, downloaded page by page and checked: the IC certifies its tip hash, and
//! every event names the hash of the one before it, back to the zero parent of the first.

use std::fmt;

use swapic_dex_api_canister::GetEventBytesResult;
use swapic_dex_core::events::{self, DecodeError, Event, GENESIS_PARENT};
use swapic_dex_core::replay::{self, ChainError};

use crate::hash::Hash256;
use crate::source::{CertTime, Source, SourceError};

#[cfg(test)]
mod tests;

/// The events asked for per page. The DEX cuts a page to its own page size and byte cap.
const PAGE_LENGTH: u32 = u32::MAX;

/// The longest log the tool reads unless `--max-events` says otherwise. The tool keeps the
/// whole log in memory, a few hundred bytes per event, so a million events take about half a
/// gigabyte and a thousand pages at the DEX's default of 1,000 events per page. A DEX past
/// it needs a bigger `--max-events`, given on purpose.
pub const DEFAULT_MAX_EVENTS: u64 = 1_000_000;

/// How many times in a row a read is asked again because the node that answered is behind:
/// it answers a log shorter than the one the tool holds, or a certificate older than a state
/// the run has already read. The nodes of a subnet are a few rounds apart at most, so a
/// pause or two reaches one that is current.
pub const STALE_TRIES: u32 = 10;

/// The events asked for by the page request after `stale` stale answers in a row. A node
/// answers a query it answered before from its query cache, with the certificate it had
/// then, for up to a minute while the canister does not change. Each request asked again
/// differs from the one before, so the node runs it again on its latest certified state.
fn page_length(stale: u32) -> u32 {
    PAGE_LENGTH.saturating_sub(stale)
}

/// A downloaded log whose tip the IC certifies and whose chain is whole.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedLog {
    /// The stored bytes of every event, in order.
    pub blocks: Vec<Vec<u8>>,
    pub events: Vec<Event>,
    /// The hash of the last event's bytes, as certified.
    pub tip: Hash256,
    /// The time of the certificate of the tip: the log was the DEX's whole log then.
    pub certified_at: CertTime,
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
    /// The DEX states a log of more events than the tool reads.
    TooLong {
        log_length: u64,
        max_events: u64,
    },
    /// The nodes kept answering with a log older than one the run had already read.
    Stale {
        tries: u32,
    },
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
    /// A page with more events than the log length it states.
    PastEnd {
        events: u64,
        log_length: u64,
    },
    /// A log of `log_length` events, certified after the tool had read a certified log of
    /// `held`: events the DEX had certified are gone.
    Shrank {
        held: u64,
        log_length: u64,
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

/// Downloads the events after those of `known` (a log already downloaded and checked from
/// the same DEX, or none) up to the log length of the last page, and checks them: the tip
/// hash of the last page against its certificate, then the parent hash of every new event,
/// from the tip of `known` (the zero parent without it) to the certified tip. A page that
/// states a log longer than `max_events` stops the download.
///
/// The last page must be certified no earlier than `not_before`, the latest certificate the
/// run has read: then the log is the DEX's whole log at a time after every read before it.
/// A node that is behind, or that answers from its query cache, answers an older
/// certificate, or a log shorter than `known`, and is asked again after a pause with a
/// request it has not answered before, at most `STALE_TRIES` times in a row.
pub async fn download<S: Source>(
    source: &S,
    known: Option<CheckedLog>,
    max_events: u64,
    not_before: CertTime,
) -> Result<CheckedLog, LogError> {
    let (mut blocks, mut events, parent, known_at) = match known {
        Some(log) => (log.blocks, log.events, log.tip.0, Some(log.certified_at)),
        None => (Vec::new(), Vec::new(), GENESIS_PARENT, None),
    };
    let held = blocks.len();
    let held_events = count(&blocks);
    let mut stale = 0;
    loop {
        let next = count(&blocks);
        let page = source.event_page(next, page_length(stale)).await?;
        if page.log_length > max_events {
            return Err(LogError::TooLong {
                log_length: page.log_length,
                max_events,
            });
        }
        if page.log_length < next {
            shrank(source, &page, held_events, known_at)?;
            stale = wait(source, stale).await?;
            continue;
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
            let (tip, time) = certify(source, &page.tip_hash, page.certificate.as_deref())?;
            if time < not_before {
                stale = wait(source, stale).await?;
                continue;
            }
            let new = blocks.get(held..).unwrap_or_default();
            for (index, bytes) in new.iter().enumerate() {
                let index = held.saturating_add(index);
                events.push(
                    events::decode(bytes)
                        .map_err(|error| LogFailure::Undecodable { index, error })?,
                );
            }
            replay::verify_chain(new, parent, tip.0)
                .map_err(|error| LogFailure::Chain(shift(error, held)))?;
            return Ok(CheckedLog {
                blocks,
                events,
                tip,
                certified_at: time,
            });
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

/// Fails when `page`, shorter than the `held` events of a log certified at `known_at`, is
/// certified no earlier: the DEX itself dropped events it had certified. Only a shorter page
/// whose certificate verifies, with an older time, is from a node that is behind; one whose
/// certificate fails stops the download with that failure.
fn shrank<S: Source>(
    source: &S,
    page: &GetEventBytesResult,
    held: u64,
    known_at: Option<CertTime>,
) -> Result<(), LogError> {
    let Some(known_at) = known_at else {
        return Ok(());
    };
    if page.log_length >= held {
        return Ok(());
    }
    let (_, time) = certify(source, &page.tip_hash, page.certificate.as_deref())?;
    if time < known_at {
        return Ok(());
    }
    Err(LogFailure::Shrank {
        held,
        log_length: page.log_length,
    }
    .into())
}

/// Counts one more stale answer, and waits before the read is asked again; stops after
/// `STALE_TRIES` in a row.
async fn wait<S: Source>(source: &S, stale: u32) -> Result<u32, LogError> {
    let stale = stale.saturating_add(1);
    if stale > STALE_TRIES {
        return Err(LogError::Stale { tries: stale });
    }
    source.pause().await;
    Ok(stale)
}

/// The tip hash a page states, once its certificate verifies and certifies it, with the
/// certificate's time.
fn certify<S: Source>(
    source: &S,
    tip_hash: &[u8],
    certificate: Option<&[u8]>,
) -> Result<(Hash256, CertTime), LogError> {
    let tip = Hash256::from_slice(tip_hash).map_err(|_| LogFailure::TipLength {
        len: tip_hash.len(),
    })?;
    let certificate = certificate.ok_or(LogFailure::NoCertificate)?;
    let certified = source.certified_data(certificate)?;
    if certified.value != tip.0 {
        return Err(LogFailure::NotCertified {
            certified: certified.value,
            tip,
        }
        .into());
    }
    Ok((tip, certified.time))
}

/// `error`, found in the blocks after the first `held`, with its index counted from event 0.
fn shift(error: ChainError, held: usize) -> ChainError {
    match error {
        ChainError::Undecodable { index, error } => ChainError::Undecodable {
            index: index.saturating_add(held),
            error,
        },
        ChainError::BrokenLink { index } => ChainError::BrokenLink {
            index: index.saturating_add(held),
        },
        ChainError::TipMismatch { found } => ChainError::TipMismatch { found },
    }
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
            Self::Shrank { held, log_length } => write!(
                f,
                "the DEX certified a log of {log_length} events after it had certified one of {held}: events it had certified are gone"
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
        crate::command::CommandError::from(self.clone()).fmt(f)
    }
}

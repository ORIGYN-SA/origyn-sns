use swapic_dex_api_canister::GetEventBytesResult;
use swapic_dex_core::events;

use super::*;
use crate::testkit::{FakeDex, FakeSource};

fn run<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future)
}

fn edit_pages(source: &FakeSource, edit: impl Fn(&mut GetEventBytesResult) + 'static) {
    source.edits.borrow_mut().event_page = Some(Box::new(edit));
}

/// Serves `bytes` in place of block `index`.
fn replace_block(source: &FakeSource, index: u64, bytes: Vec<u8>) {
    edit_pages(source, move |page| {
        let start = page.start;
        for (block, number) in page.blocks.iter_mut().zip(start..) {
            if number == index {
                *block = bytes.clone();
            }
        }
    });
}

/// Block `index` of the session with its event changed by `change`, encoded again.
fn changed_block(source: &FakeSource, index: usize, change: impl FnOnce(&mut Event)) -> Vec<u8> {
    let mut event = events::decode(&source.dex.borrow().blocks[index]).unwrap();
    change(&mut event);
    events::encode(&event).unwrap()
}

fn failure(source: &FakeSource) -> LogFailure {
    match run(download(source, Vec::new(), DEFAULT_MAX_EVENTS)) {
        Err(LogError::Failed(failure)) => failure,
        other => panic!("expected a failed log, got {other:?}"),
    }
}

#[test]
fn downloads_and_checks_the_whole_log_page_by_page() {
    let source = FakeSource::session();
    let log = run(download(&source, Vec::new(), DEFAULT_MAX_EVENTS)).unwrap();
    let dex = source.dex.borrow();
    assert_eq!(log.blocks, dex.blocks);
    assert_eq!(log.tip, Hash256(dex.tip));
    assert_eq!(log.event_count(), u64::try_from(dex.blocks.len()).unwrap());
    assert_eq!(log.events.len(), dex.blocks.len());
    assert_eq!(log.events[0].parent_hash, GENESIS_PARENT);
    // Pages hold at most 3 events.
    let pages = source
        .calls
        .borrow()
        .iter()
        .filter(|call| **call == "get_event_bytes")
        .count();
    assert_eq!(pages, dex.blocks.len().div_ceil(3));
    assert!(source.called("certified_data"));
}

#[test]
fn a_log_of_the_install_alone_checks() {
    let source = FakeSource::new(FakeDex::installed());
    let log = run(download(&source, Vec::new(), DEFAULT_MAX_EVENTS)).unwrap();
    assert_eq!(log.event_count(), 1);
}

#[test]
fn known_blocks_are_not_asked_again_but_checked_again() {
    let source = FakeSource::session();
    let known: Vec<Vec<u8>> = source.dex.borrow().blocks[..4].to_vec();
    edit_pages(&source, |page| {
        assert!(page.start >= 4, "asked again from {}", page.start)
    });
    let log = run(download(&source, known, DEFAULT_MAX_EVENTS)).unwrap();
    assert_eq!(log.blocks, source.dex.borrow().blocks);

    let source = FakeSource::session();
    let mut known: Vec<Vec<u8>> = source.dex.borrow().blocks[..4].to_vec();
    known[2] = vec![0xFF];
    let failure = match run(download(&source, known, DEFAULT_MAX_EVENTS)) {
        Err(LogError::Failed(failure)) => failure,
        other => panic!("expected a failed log, got {other:?}"),
    };
    assert!(matches!(failure, LogFailure::Undecodable { index: 2, .. }));
}

#[test]
fn a_changed_block_breaks_the_link_of_the_next() {
    let source = FakeSource::session();
    let changed = changed_block(&source, 5, |event| event.time += 1);
    replace_block(&source, 5, changed);
    let failure = failure(&source);
    assert_eq!(
        failure,
        LogFailure::Chain(ChainError::BrokenLink { index: 6 })
    );
    assert_eq!(
        failure.to_string(),
        "event 6 does not name the hash of event 5 as its parent"
    );
}

#[test]
fn a_changed_last_block_misses_the_certified_tip() {
    let source = FakeSource::session();
    let last = source.dex.borrow().blocks.len() - 1;
    let changed = changed_block(&source, last, |event| event.time += 1);
    let found = events::hash(&changed);
    replace_block(&source, u64::try_from(last).unwrap(), changed);
    let failure = failure(&source);
    assert_eq!(
        failure,
        LogFailure::Chain(ChainError::TipMismatch { found })
    );
    assert_eq!(
        failure.to_string(),
        format!(
            "the last event hashes to {}, not to the certified tip",
            hex::encode(found)
        )
    );
}

#[test]
fn the_first_event_must_name_the_zero_parent() {
    let source = FakeSource::new(FakeDex::installed());
    let changed = changed_block(&source, 0, |event| event.parent_hash = [1; 32]);
    let tip = events::hash(&changed);
    replace_block(&source, 0, changed);
    let tip_bytes = tip.to_vec();
    let edit = source.edits.borrow_mut().event_page.take().unwrap();
    edit_pages(&source, move |page| {
        edit(page);
        page.tip_hash = tip_bytes.clone();
        page.certificate = Some(tip_bytes.clone());
    });
    let failure = failure(&source);
    assert_eq!(
        failure,
        LogFailure::Chain(ChainError::BrokenLink { index: 0 })
    );
    assert_eq!(failure.to_string(), "event 0 does not name the zero parent");
}

#[test]
fn certified_data_other_than_the_tip_fails() {
    let source = FakeSource::session();
    *source.certified.borrow_mut() = Some(vec![7; 32]);
    let tip = Hash256(source.dex.borrow().tip);
    let failure = failure(&source);
    assert_eq!(
        failure,
        LogFailure::NotCertified {
            certified: vec![7; 32],
            tip
        }
    );
    assert_eq!(
        failure.to_string(),
        format!(
            "the certificate certifies {}, but the tip hash is {tip}",
            "07".repeat(32)
        )
    );
}

#[test]
fn a_tip_without_certificate_fails() {
    let source = FakeSource::session();
    edit_pages(&source, |page| page.certificate = None);
    let failure = failure(&source);
    assert_eq!(failure, LogFailure::NoCertificate);
    assert_eq!(
        failure.to_string(),
        "the DEX sent no certificate with the tip hash"
    );
}

#[test]
fn a_tip_hash_of_another_length_fails() {
    let source = FakeSource::session();
    edit_pages(&source, |page| page.tip_hash.truncate(31));
    let failure = failure(&source);
    assert_eq!(failure, LogFailure::TipLength { len: 31 });
    assert_eq!(failure.to_string(), "the tip hash has 31 bytes, not 32");
}

#[test]
fn a_block_that_is_not_an_event_fails() {
    let source = FakeSource::session();
    replace_block(&source, 3, vec![0xFF, 0x00]);
    let failure = failure(&source);
    assert!(matches!(failure, LogFailure::Undecodable { index: 3, .. }));
    assert!(failure.to_string().starts_with("event 3 does not decode: "));
}

#[test]
fn a_page_from_another_start_fails() {
    let source = FakeSource::session();
    edit_pages(&source, |page| {
        if page.start == 3 {
            page.start = 2;
        }
    });
    let failure = failure(&source);
    assert_eq!(failure, LogFailure::PageStart { asked: 3, got: 2 });
    assert_eq!(
        failure.to_string(),
        "asked for the events from 3, the DEX sent the events from 2"
    );
}

#[test]
fn an_empty_page_before_the_end_fails() {
    let source = FakeSource::session();
    edit_pages(&source, |page| {
        if page.start == 3 {
            page.blocks.clear();
        }
    });
    let length = u64::try_from(source.dex.borrow().blocks.len()).unwrap();
    let failure = failure(&source);
    assert_eq!(
        failure,
        LogFailure::EmptyPage {
            start: 3,
            log_length: length
        }
    );
    assert_eq!(
        failure.to_string(),
        format!("the DEX sent no event from 3 while its log has {length} events")
    );
}

#[test]
fn more_events_than_the_log_length_fails() {
    let source = FakeSource::session();
    edit_pages(&source, |page| page.log_length = 2);
    let failure = failure(&source);
    assert_eq!(
        failure,
        LogFailure::PastEnd {
            events: 3,
            log_length: 2
        }
    );
    assert_eq!(
        failure.to_string(),
        "the DEX sent 3 events while its log has 2"
    );
}

#[test]
fn a_failed_read_is_a_source_error() {
    let source = FakeSource::session();
    source.failing.set(Some("get_event_bytes"));
    assert!(matches!(
        run(download(&source, Vec::new(), DEFAULT_MAX_EVENTS)),
        Err(LogError::Source(SourceError::Call { .. }))
    ));

    let source = FakeSource::session();
    source.failing.set(Some("certified_data"));
    let error = run(download(&source, Vec::new(), DEFAULT_MAX_EVENTS)).unwrap_err();
    assert!(matches!(error, LogError::Source(_)));
    assert_eq!(
        error.to_string(),
        format!(
            "the call certified_data to {} failed: the fake network refused",
            crate::testkit::dex_id()
        )
    );
}

#[test]
fn the_current_length_comes_from_an_empty_page() {
    let source = FakeSource::session();
    let length = u64::try_from(source.dex.borrow().blocks.len()).unwrap();
    assert_eq!(run(current_length(&source, length)), Ok(length));
    source.grow.set(1);
    assert_eq!(run(current_length(&source, length)), Ok(length + 1));
    source.failing.set(Some("get_event_bytes"));
    assert!(run(current_length(&source, length)).is_err());
}

#[test]
fn every_failure_reads_plainly() {
    let undecodable = events::decode(&[0xFF]).unwrap_err();
    assert_eq!(
        LogFailure::Chain(ChainError::Undecodable {
            index: 4,
            error: undecodable.clone()
        })
        .to_string(),
        format!("event 4 does not decode: {undecodable:?}")
    );
    assert_eq!(
        LogError::Failed(LogFailure::NoCertificate).to_string(),
        "the event log fails its check: the DEX sent no certificate with the tip hash"
    );
}

#[test]
fn a_log_longer_than_the_cap_stops_the_download() {
    let source = FakeSource::session();
    let length = u64::try_from(source.dex.borrow().blocks.len()).unwrap();
    assert!(run(download(&source, Vec::new(), length)).is_ok());
    assert_eq!(
        run(download(&source, Vec::new(), length - 1)),
        Err(LogError::Failed(LogFailure::TooLong {
            log_length: length,
            max_events: length - 1
        }))
    );
    // A DEX that claims an endless log is stopped at its first page.
    edit_pages(&source, |page| page.log_length = u64::MAX);
    let error = run(download(&source, Vec::new(), DEFAULT_MAX_EVENTS)).unwrap_err();
    assert_eq!(
        error.to_string(),
        format!(
            "the event log fails its check: the DEX states a log of {} events, more than --max-events 1000000, so the tool stopped reading",
            u64::MAX
        )
    );
    let pages = source
        .calls
        .borrow()
        .iter()
        .filter(|call| **call == "get_event_bytes")
        .count();
    // The whole log once, then one page for each stopped download.
    let whole = source.dex.borrow().blocks.len().div_ceil(3);
    assert_eq!(pages, whole + 2);
}

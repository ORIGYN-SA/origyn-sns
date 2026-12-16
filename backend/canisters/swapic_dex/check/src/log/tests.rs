use std::collections::BTreeMap;

use swapic_dex_api_canister::GetEventBytesResult;
use swapic_dex_core::events;

use super::*;
use crate::testkit::{account, fake_certificate, FakeDex, FakeSource};
use swapic_dex_core::types::TokenId;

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
    match run(download(source, None, DEFAULT_MAX_EVENTS, CertTime(0))) {
        Err(LogError::Failed(failure)) => failure,
        other => panic!("expected a failed log, got {other:?}"),
    }
}

#[test]
fn downloads_and_checks_the_whole_log_page_by_page() {
    let source = FakeSource::session();
    let log = run(download(&source, None, DEFAULT_MAX_EVENTS, CertTime(0))).unwrap();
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
    let log = run(download(&source, None, DEFAULT_MAX_EVENTS, CertTime(0))).unwrap();
    assert_eq!(log.event_count(), 1);
}

#[test]
fn a_known_log_is_not_asked_again_and_only_the_new_events_are_checked() {
    let source = FakeSource::session();
    let known = run(download(&source, None, DEFAULT_MAX_EVENTS, CertTime(0))).unwrap();
    let held = known.event_count();
    source
        .dex
        .borrow_mut()
        .deposit(TokenId(0), account(3, None), 5);
    edit_pages(&source, move |page| {
        assert!(page.start >= held, "asked again from {}", page.start)
    });
    let log = run(download(
        &source,
        Some(known.clone()),
        DEFAULT_MAX_EVENTS,
        CertTime(0),
    ))
    .unwrap();
    assert_eq!(log.blocks, source.dex.borrow().blocks);
    assert_eq!(log.events[..known.events.len()], known.events[..]);
    assert_eq!(log.event_count(), held + 1);
    assert!(log.certified_at > known.certified_at);

    // A new event that does not name the known tip breaks the chain where it starts.
    let changed = changed_block(&source, usize::try_from(held).unwrap(), |event| {
        event.parent_hash = [1; 32];
    });
    let tip = events::hash(&changed);
    *source.edits.borrow_mut() = Default::default();
    edit_pages(&source, move |page| {
        page.blocks = vec![changed.clone()];
        page.tip_hash = tip.to_vec();
        page.certificate = Some(fake_certificate(&tip, u64::MAX));
    });
    let held_index = usize::try_from(held).unwrap();
    assert_eq!(
        run(download(
            &source,
            Some(known),
            DEFAULT_MAX_EVENTS,
            CertTime(0)
        )),
        Err(LogError::Failed(LogFailure::Chain(
            ChainError::BrokenLink { index: held_index }
        )))
    );
}

#[test]
fn a_node_behind_the_held_log_is_asked_again_after_a_pause() {
    let source = FakeSource::session();
    let known = run(download(&source, None, DEFAULT_MAX_EVENTS, CertTime(0))).unwrap();
    // Two answers from a node that misses the last event, then a current one.
    source.behind.set(2);
    let log = run(download(
        &source,
        Some(known.clone()),
        DEFAULT_MAX_EVENTS,
        CertTime(0),
    ))
    .unwrap();
    assert_eq!(log.blocks, known.blocks);
    assert_eq!(source.count("pause"), 2);
}

#[test]
fn a_last_page_certified_before_the_floor_is_asked_again() {
    let source = FakeSource::session();
    let known = run(download(&source, None, DEFAULT_MAX_EVENTS, CertTime(0))).unwrap();
    let floor = CertTime(source.clock.get() + 5_000_000_000);
    // Each page is a second later: the fifth is the first at the floor.
    let log = run(download(&source, Some(known), DEFAULT_MAX_EVENTS, floor)).unwrap();
    assert_eq!(log.certified_at, floor);
    assert_eq!(source.count("pause"), 4);
}

#[test]
fn a_page_from_the_query_cache_is_asked_again_with_other_arguments() {
    // A node answers a query it answered before from its query cache, with the certificate
    // it had then. A later run reads a newer certificate first, so the cached page is older
    // than its floor: the page is asked again with a request the node has not answered.
    let source = FakeSource::session();
    *source.query_cache.borrow_mut() = Some(BTreeMap::new());
    let first = run(download(&source, None, DEFAULT_MAX_EVENTS, CertTime(0))).unwrap();
    let floor = CertTime(source.clock.get() + 1_000_000_000);
    source.clock.set(floor.0);
    let log = run(download(&source, None, DEFAULT_MAX_EVENTS, floor)).unwrap();
    assert_eq!(log.blocks, first.blocks);
    assert!(log.certified_at > floor);
    assert_eq!(source.count("pause"), 1);
    let asked: Vec<u32> = source
        .query_cache
        .borrow()
        .as_ref()
        .unwrap()
        .keys()
        .map(|(_, length)| *length)
        .collect();
    assert!(asked.contains(&u32::MAX) && asked.contains(&(u32::MAX - 1)));

    // The same requests every time would get the cached page every time.
    assert_eq!(page_length(0), u32::MAX);
    assert_ne!(page_length(1), page_length(0));
    assert_ne!(page_length(STALE_TRIES), page_length(STALE_TRIES - 1));
}

#[test]
fn nodes_that_stay_behind_stop_the_download() {
    let source = FakeSource::session();
    let known = run(download(&source, None, DEFAULT_MAX_EVENTS, CertTime(0))).unwrap();
    source.behind.set(u32::MAX);
    let error = run(download(
        &source,
        Some(known),
        DEFAULT_MAX_EVENTS,
        CertTime(0),
    ))
    .unwrap_err();
    assert_eq!(
        error,
        LogError::Stale {
            tries: STALE_TRIES + 1
        }
    );
    assert_eq!(source.count("pause"), usize::try_from(STALE_TRIES).unwrap());
    assert_eq!(
        error.to_string(),
        "the nodes answered 11 times in a row with a state older than one the tool had already read; run the command again"
    );
    assert_eq!(crate::command::CommandError::from(error).exit_code(), 2);
}

#[test]
fn a_shorter_log_certified_later_fails() {
    let source = FakeSource::session();
    let known = run(download(&source, None, DEFAULT_MAX_EVENTS, CertTime(0))).unwrap();
    let held = known.event_count();
    // The DEX now certifies a log without its last event, at a later time.
    let blocks = source.dex.borrow().blocks.clone();
    let tip = events::hash(&blocks[blocks.len() - 2]);
    edit_pages(&source, move |page| {
        page.log_length = held - 1;
        page.blocks.clear();
        page.tip_hash = tip.to_vec();
        page.certificate = Some(fake_certificate(&tip, u64::MAX));
    });
    let failure = match run(download(
        &source,
        Some(known),
        DEFAULT_MAX_EVENTS,
        CertTime(0),
    )) {
        Err(LogError::Failed(failure)) => failure,
        other => panic!("expected a failed log, got {other:?}"),
    };
    assert_eq!(
        failure,
        LogFailure::Shrank {
            held,
            log_length: held - 1
        }
    );
    assert_eq!(
        failure.to_string(),
        format!(
            "the DEX certified a log of {} events after it had certified one of {held}: events it had certified are gone",
            held - 1
        )
    );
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
        page.certificate = Some(fake_certificate(&tip_bytes, 1));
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
        run(download(&source, None, DEFAULT_MAX_EVENTS, CertTime(0))),
        Err(LogError::Source(SourceError::Call { .. }))
    ));

    let source = FakeSource::session();
    source.failing.set(Some("certified_data"));
    let error = run(download(&source, None, DEFAULT_MAX_EVENTS, CertTime(0))).unwrap_err();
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
    assert!(run(download(&source, None, length, CertTime(0))).is_ok());
    assert_eq!(
        run(download(&source, None, length - 1, CertTime(0))),
        Err(LogError::TooLong {
            log_length: length,
            max_events: length - 1
        })
    );
    // A DEX that claims an endless log is stopped at its first page.
    edit_pages(&source, |page| page.log_length = u64::MAX);
    let error = run(download(&source, None, DEFAULT_MAX_EVENTS, CertTime(0))).unwrap_err();
    assert_eq!(
        error.to_string(),
        format!(
            "the DEX states a log of {} events, more than --max-events 1000000, so the tool stopped reading; run it again with a larger --max-events",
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

#[test]
fn a_shorter_page_is_asked_again_only_from_a_node_behind() {
    // A node that is behind in the middle of the first download.
    let source = FakeSource::session();
    let full = source.dex.borrow().blocks.clone();
    let pages = std::rc::Rc::new(std::cell::Cell::new(0_u32));
    let counter = std::rc::Rc::clone(&pages);
    edit_pages(&source, move |page| {
        counter.set(counter.get() + 1);
        if counter.get() == 2 {
            page.log_length = 1;
            page.blocks.clear();
        }
    });
    let log = run(download(&source, None, DEFAULT_MAX_EVENTS, CertTime(0))).unwrap();
    assert_eq!(log.blocks, full);
    assert_eq!(source.count("pause"), 1);

    // Behind the new events read so far, though not behind the log held before.
    let source = FakeSource::session();
    let known = run(download(&source, None, DEFAULT_MAX_EVENTS, CertTime(0))).unwrap();
    let held = known.event_count();
    for _ in 0..4 {
        source
            .dex
            .borrow_mut()
            .deposit(TokenId(0), account(1, None), 1);
    }
    let pages = std::rc::Rc::new(std::cell::Cell::new(0_u32));
    let counter = std::rc::Rc::clone(&pages);
    edit_pages(&source, move |page| {
        counter.set(counter.get() + 1);
        if counter.get() == 2 {
            page.log_length = held + 1;
            page.blocks.clear();
        }
    });
    let log = run(download(
        &source,
        Some(known),
        DEFAULT_MAX_EVENTS,
        CertTime(0),
    ))
    .unwrap();
    assert_eq!(log.blocks, source.dex.borrow().blocks);
    assert_eq!(source.count("pause"), 1);

    // Shorter than the log held, with no certificate: an answer the tool cannot trust is
    // never taken for a node that is behind, so the download stops.
    let source = FakeSource::session();
    let known = run(download(&source, None, DEFAULT_MAX_EVENTS, CertTime(0))).unwrap();
    let held = known.event_count();
    let pages = std::rc::Rc::new(std::cell::Cell::new(0_u32));
    let counter = std::rc::Rc::clone(&pages);
    edit_pages(&source, move |page| {
        counter.set(counter.get() + 1);
        if counter.get() == 1 {
            page.log_length = held - 1;
            page.blocks.clear();
            page.certificate = None;
        }
    });
    let error = run(download(
        &source,
        Some(known.clone()),
        DEFAULT_MAX_EVENTS,
        CertTime(0),
    ))
    .unwrap_err();
    assert_eq!(error, LogError::Failed(LogFailure::NoCertificate));
    assert_eq!(source.count("pause"), 0);
}

#[test]
fn review_a_shorter_page_whose_certificate_fails_stops_the_download() {
    // Each answer shortens the log held to one event less, with a certificate that fails in
    // its own way: the download stops with that failure, never as a node that is behind.
    let shorter = |edit: fn(&mut GetEventBytesResult), knob: fn(&FakeSource)| {
        let source = FakeSource::session();
        let known = run(download(&source, None, DEFAULT_MAX_EVENTS, CertTime(0))).unwrap();
        let held = known.event_count();
        edit_pages(&source, move |page| {
            page.log_length = held - 1;
            page.blocks.clear();
            edit(page);
        });
        knob(&source);
        let error = run(download(
            &source,
            Some(known),
            DEFAULT_MAX_EVENTS,
            CertTime(0),
        ));
        assert_eq!(source.count("pause"), 0);
        error.unwrap_err()
    };
    assert_eq!(
        shorter(|page| page.certificate = None, |_| ()),
        LogError::Failed(LogFailure::NoCertificate)
    );
    // The certificate certifies another tip than the page states.
    let error = shorter(
        |_| (),
        |source| {
            *source.certified.borrow_mut() = Some(vec![7; 32]);
        },
    );
    assert!(
        matches!(error, LogError::Failed(LogFailure::NotCertified { .. })),
        "{error:?}"
    );
    // The certificate does not verify.
    let error = shorter(
        |_| (),
        |source| {
            source.untrusted.set(Some("certified_data"));
        },
    );
    assert!(
        matches!(error, LogError::Source(SourceError::Untrusted { .. })),
        "{error:?}"
    );
    // A tip hash of the wrong length.
    assert_eq!(
        shorter(|page| page.tip_hash = vec![1; 3], |_| ()),
        LogError::Failed(LogFailure::TipLength { len: 3 })
    );
}

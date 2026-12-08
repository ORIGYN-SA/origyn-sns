use ic_stable_structures::memory_manager::MemoryManager;
use ic_stable_structures::VectorMemory;

use super::*;
use crate::testing::CappedMemory;

fn log_on(memory: &VectorMemory) -> EventLog<VectorMemory> {
    EventLog::init(&MemoryManager::init(memory.clone()))
}

/// A log holding events of 10, 20, 30 and 40 bytes.
fn sample_log() -> EventLog<VectorMemory> {
    let mut log = log_on(&VectorMemory::default());
    for size in [10, 20, 30, 40] {
        log.append(&vec![size as u8; size]).unwrap();
    }
    log
}

fn ids(page: &[(EventId, Vec<u8>)]) -> Vec<u64> {
    page.iter().map(|(id, _)| id.0).collect()
}

#[test]
fn a_new_log_is_empty() {
    let log = log_on(&VectorMemory::default());
    assert_eq!(log.len(), 0);
    assert!(log.is_empty());
    assert_eq!(log.get(EventId(0)), None);
    assert!(log.page(0, 10, PAGE_BYTE_CAP).is_empty());
}

#[test]
fn appended_events_read_back_with_their_ids_in_order() {
    let mut log = log_on(&VectorMemory::default());
    assert_eq!(log.append(&vec![1, 2, 3]), Ok(EventId(0)));
    assert_eq!(log.append(&Vec::new()), Ok(EventId(1)));
    assert_eq!(log.append(&vec![4]), Ok(EventId(2)));
    assert_eq!(log.len(), 3);
    assert!(!log.is_empty());
    assert_eq!(log.get(EventId(0)), Some(vec![1, 2, 3]));
    assert_eq!(log.get(EventId(1)), Some(Vec::new()));
    assert_eq!(log.get(EventId(2)), Some(vec![4]));
    assert_eq!(log.get(EventId(3)), None);
}

#[test]
fn a_reopened_log_keeps_its_events() {
    let memory = VectorMemory::default();
    let mut log = log_on(&memory);
    log.append(&vec![7; 5]).unwrap();
    log.append(&vec![8; 6]).unwrap();
    let reopened = log_on(&memory);
    assert_eq!(reopened.len(), 2);
    assert_eq!(reopened.get(EventId(1)), Some(vec![8; 6]));
}

#[test]
fn a_page_stops_at_its_length() {
    let log = sample_log();
    assert_eq!(ids(&log.page(0, 2, PAGE_BYTE_CAP)), [0, 1]);
    assert_eq!(ids(&log.page(1, 2, PAGE_BYTE_CAP)), [1, 2]);
    assert_eq!(ids(&log.page(0, 10, PAGE_BYTE_CAP)), [0, 1, 2, 3]);
}

#[test]
fn a_page_returns_the_stored_bytes() {
    let page = sample_log().page(2, 1, PAGE_BYTE_CAP);
    assert_eq!(page, [(EventId(2), vec![30; 30])]);
}

#[test]
fn a_page_never_passes_its_byte_cap() {
    let log = sample_log();
    assert_eq!(ids(&log.page(0, 10, 59)), [0, 1]);
    assert_eq!(ids(&log.page(0, 10, 60)), [0, 1, 2]);
    assert_eq!(ids(&log.page(1, 10, 49)), [1]);
    assert_eq!(ids(&log.page(1, 10, 50)), [1, 2]);
}

#[test]
fn a_page_holds_its_first_event_whatever_its_size() {
    let log = sample_log();
    assert_eq!(ids(&log.page(3, 10, 1)), [3]);
    assert_eq!(ids(&log.page(2, 10, 0)), [2]);
}

#[test]
fn a_page_from_past_the_end_or_of_no_length_is_empty() {
    let log = sample_log();
    assert!(log.page(4, 10, PAGE_BYTE_CAP).is_empty());
    assert!(log.page(u64::MAX, 10, PAGE_BYTE_CAP).is_empty());
    assert!(log.page(0, 0, PAGE_BYTE_CAP).is_empty());
}

/// When stable memory cannot grow, the memory manager traps, and the IC rolls back the whole
/// message: a commit whose event does not fit writes nothing.
#[test]
#[should_panic(expected = "grow failed")]
fn an_append_the_stable_memory_cannot_hold_traps() {
    let memory = CappedMemory::default();
    let manager = MemoryManager::init_with_bucket_size(memory.clone(), 1);
    let mut log = EventLog::init(&manager);
    log.append(&vec![1; 10]).unwrap();
    memory.freeze();
    let _ = log.append(&vec![2; 200_000]);
}

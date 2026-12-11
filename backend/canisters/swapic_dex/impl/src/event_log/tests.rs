use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use ic_stable_structures::memory_manager::{MemoryId, MemoryManager};
use ic_stable_structures::VectorMemory;
use swapic_dex_api_canister::UpgradeArgs;
use swapic_dex_core::events::{self, EventKind};
use swapic_dex_core::store::{Changes, Store};

use super::*;
use crate::lifecycle::{install, upgrade, Args};
use crate::state::{CommitError, State};
use crate::testing::{init_args, CappedMemory, TestEnv};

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

/// Stable memory as large as the memory manager can address, that keeps only the pages
/// written: the manager's own cap of 32,768 buckets is reached without 256 GiB of bytes.
#[derive(Clone, Default)]
struct SparseMemory {
    pages: Rc<RefCell<BTreeMap<u64, Vec<u8>>>>,
    size: Rc<Cell<u64>>,
}

const PAGE: usize = 65_536;

impl Memory for SparseMemory {
    fn size(&self) -> u64 {
        self.size.get()
    }

    fn grow(&self, pages: u64) -> i64 {
        let old = self.size.get();
        self.size.set(old + pages);
        i64::try_from(old).unwrap()
    }

    fn read(&self, offset: u64, dst: &mut [u8]) {
        let pages = self.pages.borrow();
        let mut at = usize::try_from(offset).unwrap();
        for byte in dst.iter_mut() {
            *byte = pages
                .get(&((at / PAGE) as u64))
                .map_or(0, |page| page[at % PAGE]);
            at += 1;
        }
    }

    fn write(&self, offset: u64, src: &[u8]) {
        let mut pages = self.pages.borrow_mut();
        let mut at = usize::try_from(offset).unwrap();
        for byte in src {
            let page = pages
                .entry((at / PAGE) as u64)
                .or_insert_with(|| vec![0; PAGE]);
            page[at % PAGE] = *byte;
            at += 1;
        }
    }
}

fn upgrade_args(patch: u32) -> Args {
    Args::Upgrade(UpgradeArgs {
        version: bity_ic_types::BuildVersion {
            major: 0,
            minor: 1,
            patch,
        },
        commit_hash: format!("commit-{patch}"),
        resolve_transfers: None,
    })
}

/// Cheap events fill the log after every bucket the memory manager had left went to other
/// memories. From then on every event but `Upgraded` is refused, and an upgrade still lands,
/// again and again: its event uses the room the other events left.
#[test]
fn fix_upgrade_lands_on_a_full_log() {
    let env = TestEnv::new();
    let memory = SparseMemory::default();
    let manager = MemoryManager::init(memory.clone());
    let mut state = State::init(&manager);
    install(&mut state, &env, Args::Init(init_args())).unwrap();
    upgrade(&mut state, &env, upgrade_args(1)).unwrap();
    let other = manager.get(MemoryId::new(254));
    while other.grow(128) >= 0 {}

    let config = state.store.config();
    let large = || EventKind::Installed {
        config: config.clone(),
    };
    let small = || EventKind::ProtocolFeeSet { divisor: 0 };
    let mut committed = 0u32;
    let kinds: [&dyn Fn() -> EventKind; 2] = [&large, &small];
    for kind in kinds {
        while state.commit(&env, kind(), Changes::default()).is_ok() {
            committed += 1;
        }
    }
    assert!(committed > 1_000, "{committed}");
    assert_eq!(
        state.commit(&env, small(), Changes::default()),
        Err(CommitError::LogFull)
    );

    let full = state.log.len();
    for patch in 2..=4 {
        let upgraded = upgrade(&mut state, &env, upgrade_args(patch)).unwrap();
        assert_eq!(upgraded.event, EventId(full + u64::from(patch) - 2));
        assert_eq!(state.store.config().commit_hash, format!("commit-{patch}"));
    }
    assert_eq!(
        state.commit(&env, small(), Changes::default()),
        Err(CommitError::LogFull)
    );
    let last = events::decode(&state.log.get(EventId(full + 2)).unwrap()).unwrap();
    assert!(matches!(last.kind, EventKind::Upgraded { .. }), "{last:?}");
}

/// An event other than `Upgraded` leaves `UPGRADE_ROOM_BYTES` free in both memories of the
/// log; an `Upgraded` event may use that room.
#[test]
fn an_ordinary_event_leaves_the_room_for_upgrades() {
    let memory = VectorMemory::default();
    let mut log = log_on(&memory);
    log.append(&vec![1; 100]).unwrap();
    let free =
        |memory: &VirtualMemory<VectorMemory>, used: u64| memory.size() * WASM_PAGE_BYTES - used;
    assert!(free(&log.data, log.log.data_size_bytes()) >= UPGRADE_ROOM_BYTES);
    assert!(free(&log.index, log.log.index_size_bytes()) >= UPGRADE_ROOM_BYTES);
    log.append_upgraded(&vec![2; 100]).unwrap();
    assert_eq!(log.get(EventId(1)), Some(vec![2; 100]));
}

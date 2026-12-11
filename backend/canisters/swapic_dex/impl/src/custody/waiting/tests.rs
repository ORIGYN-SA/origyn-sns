use std::num::NonZeroU128;

use ic_stable_structures::memory_manager::MemoryManager;
use ic_stable_structures::VectorMemory;
use swapic_dex_core::journal::{deposit_memo, Purpose};
use swapic_dex_core::types::{Account, TokenId};

use super::*;
use crate::testing::{user, START};

fn request(amount: u128) -> DepositRequest {
    DepositRequest {
        token: TokenId(2),
        from: Account::new(user(1), Some([7; 32])),
        amount: NonZeroU128::new(amount).unwrap(),
        purpose: Purpose::Swap,
    }
}

fn list_on(memory: &VectorMemory) -> WaitingList<VectorMemory> {
    WaitingList::init(&MemoryManager::init(memory.clone()))
}

#[test]
fn each_call_gets_the_next_attempt_number_and_its_memo() {
    let mut list = list_on(&VectorMemory::default());
    assert!(list.is_empty());
    let (first, call) = list.add(&request(500), None, START).unwrap();
    assert_eq!(first, 0);
    assert_eq!(call.memo, deposit_memo(0));
    assert_eq!(call.created_at_time, START);
    assert_eq!((call.token, call.amount), (TokenId(2), 500));
    assert_eq!(call.from, request(500).from);
    assert_eq!(call.purpose, Purpose::Swap);
    let (second, call) = list.add(&request(7), None, START + 1).unwrap();
    assert_eq!((second, call.memo), (1, deposit_memo(1)));
    assert_eq!(list.next_attempt(), 2);
    assert_eq!(
        list.get(first).map(|entry| entry.sent_at),
        Some(START),
        "the entry keeps when it was sent"
    );
    let attempts: Vec<u64> = list.entries().iter().map(|(attempt, _)| *attempt).collect();
    assert_eq!(attempts, vec![0, 1]);
}

#[test]
fn a_number_is_never_reused_after_its_entry_goes() {
    let mut list = list_on(&VectorMemory::default());
    let (attempt, call) = list.add(&request(500), None, START).unwrap();
    let removed = list.remove(attempt).unwrap();
    assert_eq!(removed.call, call);
    assert!(list.is_empty());
    assert_eq!(list.remove(attempt), None);
    let (next, call) = list.add(&request(500), None, START).unwrap();
    assert_eq!(next, attempt + 1);
    assert_ne!(call.memo, removed.call.memo);
}

#[test]
fn a_resend_replaces_the_entry_under_the_same_number() {
    let mut list = list_on(&VectorMemory::default());
    let (attempt, call) = list.add(&request(500), None, START).unwrap();
    let resent = WaitingDeposit {
        call: DepositCall {
            created_at_time: START + 9,
            ..call
        },
        sent_at: START + 9,
        fee: None,
    };
    assert!(list.replace(attempt, &resent));
    assert_eq!(list.get(attempt), Some(resent));
    assert_eq!(list.entries().len(), 1);
    // A call that no longer waits is not written back.
    list.remove(attempt).unwrap();
    assert!(!list.replace(attempt, &resent));
    assert!(list.is_empty());
}

#[test]
fn the_numbers_end_without_a_wrap() {
    let mut list = list_on(&VectorMemory::default());
    list.set_next_attempt(u64::MAX - 1);
    let (last, call) = list.add(&request(1), None, START).unwrap();
    assert_eq!(
        (last, call.memo),
        (u64::MAX - 1, deposit_memo(u64::MAX - 1))
    );
    assert_eq!(list.add(&request(1), None, START), None);
    assert_eq!(list.next_attempt(), u64::MAX);
}

#[test]
fn entries_and_numbers_survive_reopening() {
    let memory = VectorMemory::default();
    let mut list = list_on(&memory);
    let (attempt, call) = list.add(&request(u128::MAX), None, START).unwrap();
    drop(list);
    let reopened = list_on(&memory);
    assert_eq!(reopened.get(attempt).map(|entry| entry.call), Some(call));
    assert_eq!(reopened.next_attempt(), attempt + 1);
}

#[test]
fn damaged_bytes_read_as_no_entry() {
    let mut list = list_on(&VectorMemory::default());
    list.add(&request(3), None, START).unwrap();
    list.put_damaged(9);
    assert_eq!(list.get(9), None);
    assert_eq!(list.entries().len(), 1);
    assert!(!list.is_empty());
    assert_eq!(list.remove(9), None);
    // A damaged entry still waits: only its bytes are lost.
    list.put_damaged(9);
    list.put_damaged(12);
    assert!(list.contains(9) && !list.contains(10));
    assert_eq!(list.damaged_count(), 2);
    assert!(list.has_entries());
    list.remove(0).unwrap();
    assert!(!list.has_entries() && !list.is_empty());
    assert_eq!(list.damaged_count(), 2);
    list.remove(9);
    list.remove(12);
    assert!(list.is_empty());
    assert_eq!(list.damaged_count(), 0);
}

#[test]
fn stored_entries_keep_their_bytes() {
    let entry = WaitingDeposit {
        call: DepositCall {
            token: TokenId(1),
            from: Account::new(user(3), None),
            amount: 42,
            purpose: Purpose::Deposit,
            memo: deposit_memo(5),
            created_at_time: START,
        },
        sent_at: START + 1,
        fee: Some(DepositFee(u128::MAX)),
    };
    let stored = StoredEntry::new(&entry);
    let bytes = stored.to_bytes().into_owned();
    assert_eq!(
        StoredEntry::from_bytes(Cow::Owned(bytes.clone())).entry(),
        Some(entry)
    );
    assert_eq!(stored.into_bytes(), bytes);
}

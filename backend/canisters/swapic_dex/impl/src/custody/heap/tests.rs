use std::collections::BTreeMap;

use swapic_dex_core::types::{TokenId, TransferId};

use super::*;

const NOW: u64 = 1_000;
const BACKSTOP: u64 = 100;

#[test]
fn a_held_key_refuses_a_second_hold_until_the_first_drops() {
    let key = Held::Transfer(TransferId(4));
    let first = hold(key, NOW, BACKSTOP).unwrap();
    assert!(is_held(key, NOW, BACKSTOP));
    assert!(hold(key, NOW + BACKSTOP, BACKSTOP).is_none());
    // Other keys are free.
    assert!(hold(Held::Waiting(4), NOW, BACKSTOP).is_some());
    drop(first);
    assert!(!is_held(key, NOW, BACKSTOP));
    assert!(hold(key, NOW, BACKSTOP).is_some());
}

#[test]
fn a_hold_older_than_the_backstop_no_longer_counts() {
    let key = Held::Waiting(1);
    let old = hold(key, NOW, BACKSTOP).unwrap();
    assert!(!is_held(key, NOW + BACKSTOP + 1, BACKSTOP));
    let new = hold(key, NOW + BACKSTOP + 1, BACKSTOP).unwrap();
    // The old guard no longer owns the key: dropping it leaves the new hold.
    drop(old);
    assert!(is_held(key, NOW + BACKSTOP + 1, BACKSTOP));
    drop(new);
    assert!(!is_held(key, NOW + BACKSTOP + 1, BACKSTOP));
}

#[test]
fn renewing_moves_the_backstop_of_the_holder_only() {
    let key = Held::Transfer(TransferId(9));
    let mut guard = hold(key, NOW, BACKSTOP).unwrap();
    guard.renew(NOW + 90);
    assert!(is_held(key, NOW + 150, BACKSTOP));
    // A hold taken over after the backstop is not renewed by the old guard.
    let mut old = guard;
    let new = hold(key, NOW + 300, BACKSTOP).unwrap();
    old.renew(NOW + 301);
    assert!(!is_held(key, NOW + 401, BACKSTOP));
    drop(new);
    drop(old);
}

#[test]
fn open_counts_follow_opens_and_closes() {
    let token = TokenId(3);
    assert_eq!(open_count(token), 0);
    opened(token);
    opened(token);
    assert_eq!(open_count(token), 2);
    closed(token);
    assert_eq!(open_count(token), 1);
    closed(token);
    closed(token);
    assert_eq!(open_count(token), 0);
    assert!(open_counts().is_empty());
    set_open_counts(BTreeMap::from([(TokenId(1), 5), (token, 1)]));
    assert_eq!(open_count(TokenId(1)), 5);
    assert_eq!(open_counts().len(), 2);
}

#[test]
fn the_timer_state_starts_empty_and_resets() {
    assert_eq!((timer_at(), cursor()), (None, None));
    set_timer_at(Some(7));
    set_cursor(Some(TransferId(2)));
    opened(TokenId(0));
    let guard = hold(Held::Waiting(0), NOW, BACKSTOP).unwrap();
    assert_eq!((timer_at(), cursor()), (Some(7), Some(TransferId(2))));
    reset();
    assert_eq!((timer_at(), cursor()), (None, None));
    assert!(open_counts().is_empty());
    assert!(!is_held(Held::Waiting(0), NOW, BACKSTOP));
    drop(guard);
}

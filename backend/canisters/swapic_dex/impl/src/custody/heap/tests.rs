use swapic_dex_core::journal::{deposit_memo, DepositCall, Purpose};
use swapic_dex_core::types::{Account, EventId, TokenId, TransferId};

use super::*;

const NOW: u64 = 1_000;
const TIMEOUT: CallTimeout = CallTimeout { seconds: 40 };
/// How long a hold taken with `TIMEOUT` counts: its 40 s and 60 s more.
const WINDOW: u64 = 100_000_000_000;

#[test]
fn a_held_key_refuses_a_second_hold_until_the_first_drops() {
    let key = Held::Transfer(TransferId(4));
    let first = hold(key, NOW, TIMEOUT).unwrap();
    assert!(is_held(key, NOW));
    assert!(hold(key, NOW + WINDOW, TIMEOUT).is_none());
    // Other keys are free.
    assert!(hold(Held::Waiting(4), NOW, TIMEOUT).is_some());
    drop(first);
    assert!(!is_held(key, NOW));
    assert!(hold(key, NOW, TIMEOUT).is_some());
}

#[test]
fn a_hold_counts_until_its_wait_and_a_minute_more_have_passed() {
    let key = Held::Waiting(1);
    let old = hold(key, NOW, TIMEOUT).unwrap();
    assert!(is_held(key, NOW + WINDOW));
    assert!(!is_held(key, NOW + WINDOW + 1));
    let new = hold(key, NOW + WINDOW + 1, TIMEOUT).unwrap();
    // The old guard no longer owns the key: dropping it leaves the new hold.
    drop(old);
    assert!(is_held(key, NOW + WINDOW + 1));
    drop(new);
    assert!(!is_held(key, NOW + WINDOW + 1));
}

#[test]
fn a_hold_keeps_the_wait_its_calls_were_sent_with() {
    // A hold keeps the bounded wait its calls were sent with: one taken at 50 s counts for
    // 110 s, though the limit is 10 s now and a new hold counts for 70 s.
    let long = Held::Transfer(TransferId(1));
    let short = Held::Transfer(TransferId(2));
    let guard = hold(long, NOW, CallTimeout { seconds: 50 }).unwrap();
    let lowered = hold(short, NOW, CallTimeout { seconds: 10 }).unwrap();
    assert_eq!(guard.timeout(), CallTimeout { seconds: 50 });
    assert_eq!(lowered.timeout(), CallTimeout { seconds: 10 });
    assert!(is_held(long, NOW + 110_000_000_000));
    assert!(!is_held(long, NOW + 110_000_000_001));
    assert!(is_held(short, NOW + 70_000_000_000));
    assert!(!is_held(short, NOW + 70_000_000_001));
    assert!(hold(long, NOW + 80_000_000_000, CallTimeout { seconds: 10 }).is_none());
    // A renewal moves the start, never the wait.
    guard.renew(NOW + 100_000_000_000);
    assert!(is_held(long, NOW + 210_000_000_000));
    assert_eq!(guard.timeout(), CallTimeout { seconds: 50 });
}

#[test]
fn renewing_moves_the_window_of_the_holder_only() {
    let key = Held::Transfer(TransferId(9));
    let guard = hold(key, NOW, TIMEOUT).unwrap();
    guard.renew(NOW + 90);
    assert!(is_held(key, NOW + 90 + WINDOW));
    // A hold taken over after its window is not renewed by the old guard.
    let old = guard;
    let new = hold(key, NOW + 91 + WINDOW, TIMEOUT).unwrap();
    old.renew(NOW + 2 * WINDOW);
    assert!(!is_held(key, NOW + 92 + 2 * WINDOW));
    drop(new);
    drop(old);
}

#[test]
fn only_the_latest_hold_on_a_key_is_current() {
    let key = Held::Transfer(TransferId(5));
    let first = hold(key, NOW, TIMEOUT).unwrap();
    assert!(first.is_current());
    // A hold whose window passed is still the current one until another call takes over.
    assert!(!is_held(key, NOW + WINDOW + 1));
    assert!(first.is_current());
    let second = hold(key, NOW + WINDOW + 1, TIMEOUT).unwrap();
    assert!(!first.is_current() && second.is_current());
    // The key stays the second call's after the first guard drops, and no one's after both.
    drop(second);
    assert!(!first.is_current());
    let third = hold(key, NOW + WINDOW + 2, TIMEOUT).unwrap();
    assert!(!first.is_current() && third.is_current());
    drop(first);
    assert!(third.is_current());
}

#[test]
fn open_counts_follow_opens_and_closes() {
    let token = TokenId(3);
    let payer = candid::Principal::anonymous();
    assert_eq!(open_count(token), 0);
    opened(Counted::withdrawal(token));
    opened(Counted::deposit(token, payer));
    assert_eq!(open_count(token), 2);
    assert_eq!(open_deposits(payer, token), 1);
    closed(Counted::deposit(token, payer));
    assert_eq!((open_count(token), open_deposits(payer, token)), (1, 0));
    closed(Counted::withdrawal(token));
    closed(Counted::withdrawal(token));
    assert_eq!(open_count(token), 0);
    assert!(open_counts().is_empty());
    let mut counts = Counts {
        damaged: 2,
        ..Counts::default()
    };
    for _ in 0..5 {
        counts.add(Counted::deposit(TokenId(1), payer));
    }
    counts.add(Counted::withdrawal(token));
    set_counts(counts);
    assert_eq!(open_count(TokenId(1)), 5);
    assert_eq!(open_deposits(payer, TokenId(1)), 5);
    assert_eq!(open_counts().len(), 2);
    assert_eq!(damaged(), 2);
}

/// A reservation counts in its token's room, and a deposit's in its payer's open deposits too,
/// until it drops; a landed deposit leaves only the room withdrawals see, until its guard
/// drops: entries still count it.
#[test]
fn reservations_and_landed_deposits_move_the_room_until_they_drop() {
    let token = TokenId(4);
    let payer = candid::Principal::anonymous();
    let rooms = || (used_room(token), used_room_for_exits(token));
    opened(Counted::deposit(token, payer));
    assert_eq!((rooms(), open_deposits(payer, token)), ((1, 1), 1));
    let output = reserve(Counted::withdrawal(token));
    let deposit = reserve(Counted::deposit(token, payer));
    assert_eq!((rooms(), open_deposits(payer, token)), ((3, 3), 2));
    assert_eq!(open_count(token), 1, "reservations are not open transfers");
    let landed = landed(token);
    assert_eq!(rooms(), (3, 2));
    drop((output, deposit));
    assert_eq!((rooms(), open_deposits(payer, token)), ((1, 0), 1));
    drop(landed);
    assert_eq!(rooms(), (1, 1));
    // A recount after an upgrade replaces the open counts and leaves reservations alone.
    let kept = reserve(Counted::withdrawal(token));
    set_counts(Counts::default());
    assert_eq!(used_room(token), 1);
    drop(kept);
    assert_eq!(used_room(token), 0);
}

#[test]
fn the_timer_state_starts_empty_and_resets() {
    assert_eq!((timer_at(), cursor()), (None, None));
    set_timer_at(Some(7));
    set_cursor(Some(TransferId(2)));
    opened(Counted::withdrawal(TokenId(0)));
    let guard = hold(Held::Waiting(0), NOW, TIMEOUT).unwrap();
    assert_eq!((timer_at(), cursor()), (Some(7), Some(TransferId(2))));
    reset();
    assert_eq!((timer_at(), cursor()), (None, None));
    assert!(open_counts().is_empty());
    assert!(!is_held(Held::Waiting(0), NOW));
    drop(guard);
}

/// The record the settle timer saves a waiting deposit as.
fn saved(id: u64) -> TransferRecord {
    let call = DepositCall {
        token: TokenId(0),
        from: Account::new(candid::Principal::anonymous(), None),
        amount: 5,
        purpose: Purpose::Deposit,
        memo: deposit_memo(id),
        created_at_time: NOW,
    };
    call.record(TransferId(id), EventId(0))
}

#[test]
fn a_takeover_is_noted_only_for_a_held_call_and_only_while_it_holds() {
    // No call holds the attempt: it ended, so no one asks.
    note_taken(1, saved(10));
    assert_eq!(taken(1), None);
    let guard = hold(Held::Waiting(1), NOW, TIMEOUT).unwrap();
    // A hold past its window still belongs to a running call.
    assert!(!is_held(Held::Waiting(1), NOW + WINDOW + 1));
    note_taken(1, saved(10));
    let noted = Taken {
        transfer: TransferId(10),
        unsent: Some(saved(10)),
    };
    assert_eq!(taken(1), Some(noted));
    // Once the timer sends the call again, the record is no longer the only call.
    note_resend(TransferId(11));
    assert!(taken(1).unwrap().unsent.is_some());
    note_resend(TransferId(10));
    let resent = Taken {
        transfer: TransferId(10),
        unsent: None,
    };
    assert_eq!(taken(1), Some(resent));
    drop(guard);
    assert_eq!(taken(1), None);
}

/// A record holds a place in its token's room until it is Stuck; a Stuck record counts only
/// against its user: the payer of a deposit, the owner of a withdrawal, never its recipient.
/// A Stuck collection of protocol fees counts against no user. Every Stuck record counts among
/// its token's Stuck records in all, the collection's included.
#[test]
fn fix_review_stuck_records_count_against_their_user_only() {
    let deposit = saved(1);
    let payer = candid::Principal::anonymous();
    let owner = Account::new(candid::Principal::from_slice(&[4; 29]), None);
    let recipient = Account::new(candid::Principal::from_slice(&[5; 29]), None);
    let withdrawal = TransferRecord {
        kind: TransferKind::Withdrawal { to: recipient },
        owner: Owner::Account(owner),
        ..deposit.clone()
    };
    let protocol = TransferRecord {
        owner: Owner::Protocol,
        ..withdrawal.clone()
    };
    let token = TokenId(0);
    let made_stuck = |record: &TransferRecord| RecordCount::of(&record.after_stuck(None, NOW));
    assert_eq!(
        RecordCount::of(&deposit),
        RecordCount::Open(Counted::deposit(token, payer))
    );
    assert_eq!(
        RecordCount::of(&withdrawal),
        RecordCount::Open(Counted::withdrawal(token))
    );
    let counts = [
        (made_stuck(&deposit), Some(payer)),
        (made_stuck(&withdrawal), Some(owner.owner)),
        (made_stuck(&protocol), None),
    ];
    for (count, user) in counts {
        assert_eq!(count, RecordCount::Stuck { token, user });
        record_opened(count);
    }
    let mut rebuilt = Counts::default();
    counts
        .iter()
        .for_each(|(count, _)| rebuilt.add_record(*count));
    assert_eq!(open_count(token), 0);
    assert!(rebuilt.open.is_empty());
    for user in [payer, owner.owner] {
        assert_eq!(stuck(user, token), 1);
        assert_eq!(rebuilt.stuck.get(&(user, token)), Some(&1));
    }
    assert_eq!(stuck(recipient.owner, token), 0);
    assert_eq!(rebuilt.stuck.len(), 2);
    assert_eq!(stuck_in_token(token), 3);
    assert_eq!(rebuilt.stuck_tokens, BTreeMap::from([(token, 3)]));
    assert_eq!(stuck_in_token(TokenId(1)), 0);
    counts.iter().for_each(|(count, _)| record_closed(*count));
    assert_eq!((stuck(payer, token), stuck(owner.owner, token)), (0, 0));
    assert_eq!(stuck_in_token(token), 0);
    reset();
}

/// A ledger's switch closes and reopens, and one fee read of it runs at a time.
#[test]
fn fix_review_a_switch_closes_reopens_and_pings_once_at_a_time() {
    let (token, ledger) = (TokenId(3), candid::Principal::from_slice(&[3; 10]));
    assert!(!is_down(token));
    close_switch(token, ledger);
    assert!(is_down(token));
    assert_eq!(down_ledgers(), vec![(token, ledger)]);
    let first = ping(token);
    assert!(first.is_some());
    assert_eq!(ping(token), None, "one read at a time");
    drop(first);
    assert!(ping(token).is_some());
    reopen_switch(token);
    assert!(!is_down(token) && down_ledgers().is_empty());
    reset();
}

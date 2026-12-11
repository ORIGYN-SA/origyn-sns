use candid::Principal;
use swapic_dex_api_canister::{CommonError, GuardianError};
use swapic_dex_core::types::{Config, Limits};

use super::*;
use crate::state::config::default_limits;
use crate::testing::{user, GOVERNANCE, GUARDIANS};

fn config() -> Config {
    Config {
        sns_governance: GOVERNANCE,
        guardians: GUARDIANS.to_vec(),
        ..Config::default()
    }
}

fn limits(per_caller: u32, total: u32) -> Limits {
    Limits {
        max_in_flight_per_caller: per_caller,
        max_in_flight_total: total,
        ..default_limits()
    }
}

#[test]
fn the_anonymous_principal_is_refused() {
    assert_eq!(
        reject_anonymous(Principal::anonymous()),
        Err(CommonError::AnonymousCaller)
    );
    assert_eq!(reject_anonymous(user(1)), Ok(()));
}

#[test]
fn only_sns_governance_passes_the_governance_check() {
    assert_eq!(check_sns_governance(GOVERNANCE, &config()), Ok(()));
    for caller in [user(1), GUARDIANS[0], Principal::anonymous()] {
        let error = check_sns_governance(caller, &config()).unwrap_err();
        assert!(error.contains(&GOVERNANCE.to_text()), "{error}");
    }
}

#[test]
fn only_a_guardian_key_passes_the_guardian_check() {
    for guardian in GUARDIANS {
        assert_eq!(check_guardian(guardian, &config()), Ok(()));
    }
    for caller in [user(1), GOVERNANCE, Principal::anonymous()] {
        assert_eq!(
            check_guardian(caller, &config()),
            Err(GuardianError::NotGuardian)
        );
    }
    let no_guardians = Config {
        guardians: Vec::new(),
        ..config()
    };
    assert_eq!(
        check_guardian(GUARDIANS[0], &no_guardians),
        Err(GuardianError::NotGuardian)
    );
}

#[test]
fn a_caller_has_at_most_its_cap_of_calls_in_flight() {
    let limits = limits(2, 100);
    let first = InFlightGuard::new(user(1), &limits).unwrap();
    let second = InFlightGuard::new(user(1), &limits).unwrap();
    assert_eq!(in_flight(&user(1)), (2, 2));
    assert_eq!(
        InFlightGuard::new(user(1), &limits).unwrap_err(),
        CommonError::TooManyInFlight
    );
    // Another caller is not held back by the first one's cap.
    let other = InFlightGuard::new(user(2), &limits).unwrap();
    assert_eq!(in_flight(&user(2)), (1, 3));
    drop(first);
    assert_eq!(in_flight(&user(1)), (1, 2));
    let third = InFlightGuard::new(user(1), &limits).unwrap();
    drop((second, third, other));
    assert_eq!(in_flight(&user(1)), (0, 0));
}

#[test]
fn the_whole_dex_has_at_most_its_cap_of_calls_in_flight() {
    let limits = limits(10, 3);
    let guards: Vec<InFlightGuard> = (1..=3)
        .map(|byte| InFlightGuard::new(user(byte), &limits).unwrap())
        .collect();
    assert_eq!(
        InFlightGuard::new(user(4), &limits).unwrap_err(),
        CommonError::TooManyInFlight
    );
    assert_eq!(in_flight(&user(4)), (0, 3));
    drop(guards);
    assert!(InFlightGuard::new(user(4), &limits).is_ok());
    assert_eq!(in_flight(&user(4)), (0, 0));
}

/// A counted call is never refused, even past both caps, and other callers' caps see it in
/// the total.
#[test]
fn a_counted_call_is_never_refused_and_counts_toward_the_total() {
    let limits = limits(1, 1);
    let user_call = InFlightGuard::new(user(1), &limits).unwrap();
    let first = InFlightGuard::counted(GOVERNANCE);
    let second = InFlightGuard::counted(GOVERNANCE);
    assert_eq!(in_flight(&GOVERNANCE), (2, 3));
    drop(user_call);
    assert_eq!(
        InFlightGuard::new(user(2), &limits).unwrap_err(),
        CommonError::TooManyInFlight
    );
    drop(first);
    assert_eq!(in_flight(&GOVERNANCE), (1, 1));
    drop(second);
    assert_eq!(in_flight(&GOVERNANCE), (0, 0));
    assert!(InFlightGuard::new(user(2), &limits).is_ok());
}

#[test]
fn a_refused_call_counts_nothing() {
    let limits = limits(1, 10);
    let _held = InFlightGuard::new(user(1), &limits).unwrap();
    for _ in 0..5 {
        assert!(InFlightGuard::new(user(1), &limits).is_err());
    }
    assert_eq!(in_flight(&user(1)), (1, 1));
}

#[test]
fn lowered_caps_refuse_new_calls_until_the_count_drops_below_them() {
    let high = limits(5, 5);
    let guards: Vec<InFlightGuard> = (0..3)
        .map(|_| InFlightGuard::new(user(1), &high).unwrap())
        .collect();
    let low = limits(2, 5);
    assert!(InFlightGuard::new(user(1), &low).is_err());
    drop(guards);
    assert!(InFlightGuard::new(user(1), &low).is_ok());
}

/// Each room keeps a quarter for exits, rounded down: a pool of 4,000 keeps 1,000, and a room
/// of 3 or less keeps nothing, so entries are never shut out of a room of 1.
#[test]
fn entry_room_keeps_a_quarter_of_each_room_for_exits() {
    assert_eq!(entry_room(4_000), 3_000);
    assert_eq!(entry_room(2_000), 1_500);
    assert_eq!(entry_room(1_000), 750);
    assert_eq!(entry_room(8), 6);
    assert_eq!(entry_room(4), 3);
    for small in 0..4 {
        assert_eq!(entry_room(small), small);
    }
    assert_eq!(entry_room(u32::MAX), 3_221_225_472);
}

/// Entry calls stop at the entry part of the pool, 3 of 4 here; exit calls may fill all of it.
/// The per-caller cap holds for both.
#[test]
fn entry_calls_fill_only_the_entry_part_of_the_pool() {
    let limits = limits(2, 4);
    let entries: Vec<InFlightGuard> = (1..=3)
        .map(|byte| InFlightGuard::entry(user(byte), &limits).unwrap())
        .collect();
    assert_eq!(
        InFlightGuard::entry(user(4), &limits).unwrap_err(),
        CommonError::TooManyInFlight
    );
    let exit = InFlightGuard::new(user(4), &limits).unwrap();
    assert_eq!(in_flight(&user(4)), (1, 4));
    assert_eq!(
        InFlightGuard::new(user(5), &limits).unwrap_err(),
        CommonError::TooManyInFlight
    );
    drop((entries, exit));
    let first = InFlightGuard::entry(user(1), &limits).unwrap();
    let second = InFlightGuard::new(user(1), &limits).unwrap();
    assert_eq!(
        InFlightGuard::entry(user(1), &limits).unwrap_err(),
        CommonError::TooManyInFlight
    );
    drop((first, second));
    assert_eq!(in_flight(&user(1)), (0, 0));
}

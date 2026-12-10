use alloy_primitives::aliases::U160;
use alloy_primitives::U256;
use candid::{Nat, Principal};
use swapic_dex_api_canister as api;
use swapic_dex_core::events::EventKind;
use swapic_dex_core::math::tick_math::{get_tick_at_sqrt_price, MAX_SQRT_PRICE, MIN_SQRT_PRICE};
use swapic_dex_core::store::Store;
use swapic_dex_core::types::{PauseSwitch, PoolId};

use super::*;
use crate::custody::fail_commits;
use crate::flows::testkit::*;
use crate::testing::{ledger, TestEnv};
use crate::wire::nat_from_u256;

fn create(custody: &TestCustody, pool: api::PoolKey, sqrt_price_x96: Nat) -> CreatePoolResponse {
    super::create_pool(
        custody,
        &CreatePoolArgs {
            pool,
            sqrt_price_x96,
        },
    )
}

fn price_one() -> Nat {
    nat_from_u256(PRICE_ONE)
}

/// Custody with `ledger(1)` to `ledger(3)` approved.
fn three_tokens() -> (TestCustody, TestEnv) {
    let (custody, env, _) = setup();
    for byte in 1..=3 {
        approve(&env, byte);
    }
    (custody, env)
}

#[test]
fn hardening_31_a_new_pool_records_its_creator() {
    let (custody, env, icrc) = setup();
    for byte in 1..=2 {
        approve(&env, byte);
    }
    env.set_caller(bob().owner);
    let start = log_len();
    let view = create(&custody, key(1, 2), price_one()).unwrap();
    assert_eq!(
        (view.pool_id, view.pool, view.tick_spacing, view.tick),
        (0, key(1, 2), 60, 0)
    );
    assert_eq!(view.sqrt_price_x96, price_one());
    assert_eq!(
        (view.liquidity, view.created_event),
        (Nat::from(0u8), start)
    );
    let [EventKind::PoolCreated { pool, .. }] = &events_since(start)[..] else {
        panic!("one PoolCreated event");
    };
    assert_eq!(*pool, PoolId(0));
    assert_eq!(caller_of(start), bob().owner);
    assert!(icrc.calls().is_empty(), "no other canister is called");
    assert_books();
}

#[test]
fn hardening_33_create_pool_never_sorts_the_key() {
    let (custody, _env) = three_tokens();
    let start = log_len();
    for (a, b) in [(2, 1), (1, 1)] {
        assert_eq!(
            create(&custody, key(a, b), price_one()),
            Err(CreatePoolError::TokensOutOfOrderOrEqual {
                token0: ledger(a),
                token1: ledger(b),
            })
        );
    }
    assert_eq!(log_len(), start, "nothing was created");
}

#[test]
fn a_pool_needs_two_approved_tokens_and_a_tier() {
    let (custody, _env) = three_tokens();
    assert_eq!(
        create(&custody, key(1, 7), price_one()),
        Err(CreatePoolError::TokenNotApproved { token: ledger(7) })
    );
    let unknown_tier = api::PoolKey {
        fee: 42,
        ..key(1, 2)
    };
    assert_eq!(
        create(&custody, unknown_tier, price_one()),
        Err(CreatePoolError::FeeTierNotFound { fee: 42 })
    );
}

#[test]
fn a_pool_is_created_once_per_tier() {
    let (custody, _env) = three_tokens();
    create(&custody, key(1, 2), price_one()).unwrap();
    assert_eq!(
        create(&custody, key(1, 2), price_one()),
        Err(CreatePoolError::PoolAlreadyInitialized { pool_id: 0 })
    );
    let other_tier = api::PoolKey {
        fee: 500,
        ..key(1, 2)
    };
    let view = create(&custody, other_tier, price_one()).unwrap();
    assert_eq!((view.pool_id, view.tick_spacing), (1, 10));
    assert_books();
}

#[test]
fn a_price_outside_the_tick_range_is_refused() {
    let (custody, _env) = three_tokens();
    let min = Nat::from(4_295_128_739u64);
    let max = Nat::parse(b"1461446703485210103287273052203988822378723970342").unwrap();
    for price in [Nat::from(0u8), min.clone() - 1u8, max.clone()] {
        assert_eq!(
            create(&custody, key(1, 2), price.clone()),
            Err(CreatePoolError::InvalidSqrtPrice {
                sqrt_price_x96: price,
            })
        );
    }
    create(&custody, key(1, 2), min).unwrap();
    create(&custody, key(1, 3), max - 1u8).unwrap();
    assert_books();
}

#[test]
fn a_pool_waits_while_adding_liquidity_or_one_of_its_tokens_is_paused() {
    let (custody, env) = three_tokens();
    set_paused(&env, PauseSwitch::AddLiquidity, true);
    assert_eq!(
        create(&custody, key(1, 2), price_one()),
        Err(CreatePoolError::Paused(api::PauseSwitch::AddLiquidity))
    );
    set_paused(&env, PauseSwitch::AddLiquidity, false);
    let token2 = read_state(|state| state.store.token_by_ledger(&ledger(2))).unwrap();
    pause_token(&env, token2, true);
    assert_eq!(
        create(&custody, key(1, 2), price_one()),
        Err(CreatePoolError::TokenPaused { token: ledger(2) })
    );
    assert!(create(&custody, key(1, 3), price_one()).is_ok());
}

#[test]
fn the_anonymous_caller_cannot_create_a_pool() {
    let (custody, env) = three_tokens();
    env.set_caller(Principal::anonymous());
    assert_eq!(
        create(&custody, key(1, 2), price_one()),
        Err(CreatePoolError::AnonymousCaller)
    );
}

#[test]
fn a_pool_whose_commit_fails_is_not_created() {
    let (custody, _env) = three_tokens();
    fail_commits(0, 1);
    let start = log_len();
    let reply = create(&custody, key(1, 2), price_one());
    assert!(
        matches!(reply, Err(CreatePoolError::InternalError { .. })),
        "{reply:?}"
    );
    assert_eq!(log_len(), start);
    assert!(create(&custody, key(1, 2), price_one()).is_ok());
    assert_books();
}

/// v4-periphery's `test_fuzz_initialize` over a table of prices from the lowest to the
/// highest: each pool starts at its price, at the tick of that price.
#[test]
fn fuzz_initialize() {
    let (custody, env, _) = setup();
    for byte in 1..=5 {
        approve(&env, byte);
    }
    let pairs = [
        (1, 2),
        (1, 3),
        (1, 4),
        (1, 5),
        (2, 3),
        (2, 4),
        (2, 5),
        (3, 4),
        (3, 5),
        (4, 5),
    ];
    let prices = [
        MIN_SQRT_PRICE,
        MIN_SQRT_PRICE + U160::from(1u8),
        U160::from(1u128 << 64),
        U160::from(79_228_162_514_264_337_593u128),
        U160::from(1u128) << 96,
        U160::from(1u128 << 96) + U160::from(1u8),
        U160::from(u128::MAX) * U160::from(3_000_000u32),
        MAX_SQRT_PRICE >> 1,
        MAX_SQRT_PRICE - U160::from(2u8),
        MAX_SQRT_PRICE - U160::from(1u8),
    ];
    for ((a, b), price) in pairs.into_iter().zip(prices) {
        let view = create(&custody, key(a, b), nat_from_u256(U256::from(price))).unwrap();
        assert_eq!(view.sqrt_price_x96, nat_from_u256(U256::from(price)));
        assert_eq!(view.tick, get_tick_at_sqrt_price(price).unwrap(), "{price}");
    }
    assert_books();
}

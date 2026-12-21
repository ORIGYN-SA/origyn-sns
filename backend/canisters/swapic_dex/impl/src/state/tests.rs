use alloy_primitives::U256;
use candid::Principal;
use swapic_dex_core::events::{self, EventKind, GENESIS_PARENT};
use swapic_dex_core::journal::{Owner, Purpose, TransferKind, TransferRecord, TransferState};
use swapic_dex_core::store::{
    apply, ApplyError, Changes, MemStore, Overlay, Snapshot, Store, StoreMut,
};
use swapic_dex_core::types::{
    Account, EventId, Fee, IdKind, PoolId, PoolState, PositionId, PositionState, TickInfo,
    TickSpacing, TokenId, TransferId,
};

use super::*;
use crate::testing::{
    add_pool, add_token, fresh_state, ledger, token_info, user, TestEnv, TestState, START,
};

fn token_changes(state: &TestState, ledger: Principal) -> (TokenId, Changes) {
    let mut overlay = Overlay::new(&state.store);
    let id = overlay.alloc_token_id().unwrap();
    overlay.set_token(id, token_info(ledger));
    (id, overlay.into_changes())
}

fn stored_event(state: &TestState, id: u64) -> events::Event {
    events::decode(&state.log.get(EventId(id)).unwrap()).unwrap()
}

#[test]
fn a_commit_writes_the_rows_and_appends_one_chained_certified_event() {
    let env = TestEnv::new();
    env.set_caller(user(9));
    let mut state = fresh_state();
    let (token, changes) = token_changes(&state, ledger(1));
    let kind = EventKind::ProtocolFeeSet { divisor: 4 };

    assert_eq!(
        state.commit(&env, kind.clone(), changes.clone()),
        Ok(EventId(0))
    );

    assert_eq!(state.store.token(token), Some(token_info(ledger(1))));
    assert_eq!(state.store.token_by_ledger(&ledger(1)), Some(token));
    assert_eq!(state.log.len(), 1);
    let bytes = state.log.get(EventId(0)).unwrap();
    let event = events::decode(&bytes).unwrap();
    assert_eq!(event.time, START);
    assert_eq!(event.caller, user(9));
    assert_eq!(event.kind, kind);
    assert_eq!(event.changes, changes);
    assert_eq!(event.parent_hash, GENESIS_PARENT);
    let tip = events::hash(&bytes);
    assert_eq!(state.store.tip(), tip);
    assert_eq!(env.certified_data(), Some(tip));
}

#[test]
fn each_event_names_the_hash_of_the_one_before() {
    let env = TestEnv::new();
    let mut state = fresh_state();
    add_token(&mut state, &env, ledger(1));
    env.advance(std::time::Duration::from_secs(5));
    add_token(&mut state, &env, ledger(2));
    let first = state.log.get(EventId(0)).unwrap();
    let second = state.log.get(EventId(1)).unwrap();
    let event = events::decode(&second).unwrap();
    assert_eq!(event.parent_hash, events::hash(&first));
    assert_eq!(event.time, START + 5_000_000_000);
    assert_eq!(state.store.tip(), events::hash(&second));
    assert_eq!(env.certified_data(), Some(events::hash(&second)));
}

#[test]
fn a_commit_with_no_changes_still_logs_its_event() {
    let env = TestEnv::new();
    let mut state = fresh_state();
    let id = state.commit(
        &env,
        EventKind::ProtocolFeeSet { divisor: 1 },
        Changes::default(),
    );
    assert_eq!(id, Ok(EventId(0)));
    assert_eq!(stored_event(&state, 0).changes, Changes::default());
}

#[test]
fn a_refused_commit_writes_nothing() {
    let env = TestEnv::new();
    let mut state = fresh_state();
    add_token(&mut state, &env, ledger(1));
    let tip = state.store.tip();
    // A token row whose id was never allocated.
    let changes = Changes {
        tokens: vec![(TokenId(5), token_info(ledger(2)))],
        ..Changes::default()
    };
    let result = state.commit(&env, EventKind::ProtocolFeeSet { divisor: 1 }, changes);
    assert_eq!(
        result,
        Err(CommitError::Refused(ApplyError::IdNotAllocated {
            kind: IdKind::Token,
            id: 5
        }))
    );
    assert_eq!(state.log.len(), 1);
    assert_eq!(state.store.tip(), tip);
    assert_eq!(env.certified_data(), Some(tip));
    assert_eq!(state.store.token(TokenId(5)), None);
    assert_eq!(state.store.token_by_ledger(&ledger(2)), None);
}

#[test]
fn a_pool_price_wider_than_160_bits_is_refused_before_anything_is_written() {
    let env = TestEnv::new();
    let mut state = fresh_state();
    let token0 = add_token(&mut state, &env, ledger(1));
    let token1 = add_token(&mut state, &env, ledger(2));
    let counters = state.store.counters();
    let tip = state.store.tip();
    let mut overlay = Overlay::new(&state.store);
    let pool = overlay.alloc_pool_id().unwrap();
    overlay.set_pool(
        pool,
        PoolState {
            token0,
            token1,
            fee: Fee::new(3_000).unwrap(),
            tick_spacing: TickSpacing::new(60).unwrap(),
            sqrt_price_x96: U256::ONE << 160,
            tick: 0,
            liquidity: 0,
            fee_growth_global0_x128: U256::ZERO,
            fee_growth_global1_x128: U256::ZERO,
            reserve0: 0,
            reserve1: 0,
            created_event: EventId(2),
        },
    );
    let changes = overlay.into_changes();
    let result = state.commit(&env, EventKind::ProtocolFeeSet { divisor: 1 }, changes);
    assert_eq!(result, Err(CommitError::PriceTooLarge(pool)));
    assert_eq!(state.log.len(), 2);
    assert_eq!(state.store.pool(pool), None);
    assert_eq!(state.store.counters(), counters);
    assert_eq!(state.store.tip(), tip);
    assert_eq!(env.certified_data(), Some(tip));
}

/// A state with two tokens, a pool, ticks in three bitmap words, a position, balances,
/// protocol fees and two transfers.
fn busy_store() -> MemStore {
    let env = TestEnv::new();
    let mut state = fresh_state();
    let token0 = add_token(&mut state, &env, ledger(1));
    let token1 = add_token(&mut state, &env, ledger(2));
    let pool = add_pool(&mut state, &env, (token0, token1), 3_000, 60);
    let mut store = MemStore::default();
    for (_, bytes) in state.log.page(0, 10, usize::MAX) {
        apply(&mut store, &events::decode(&bytes).unwrap().changes).unwrap();
    }
    let mut overlay = Overlay::new(&store);
    for tick in [-15_360, -60, 0, 60, 15_360] {
        overlay.set_tick(pool, tick, Some(tick_info(7)));
    }
    let owner = Account::new(user(3), None);
    let position = overlay.alloc_position_id().unwrap();
    overlay.set_position(position, Some(position_row(owner, pool)));
    overlay.add_balance(&owner, token0, 100).unwrap();
    overlay.add_protocol_fees(token1, 5).unwrap();
    for owner in [Owner::Account(owner), Owner::Protocol] {
        let id = overlay.alloc_transfer_id().unwrap();
        overlay.set_transfer(id, Some(transfer_row(id, token0, owner)));
    }
    let changes = overlay.into_changes();
    apply(&mut store, &changes).unwrap();
    store
}

fn tick_info(liquidity: u128) -> TickInfo {
    TickInfo {
        liquidity_gross: liquidity,
        liquidity_net: 0,
        fee_growth_outside0_x128: U256::ZERO,
        fee_growth_outside1_x128: U256::ZERO,
    }
}

fn position_row(owner: Account, pool: PoolId) -> PositionState {
    PositionState {
        owner,
        pool,
        tick_lower: -60,
        tick_upper: 60,
        liquidity: 9,
        fee_growth_inside0_last_x128: U256::ZERO,
        fee_growth_inside1_last_x128: U256::ZERO,
        tokens_owed0: 0,
        tokens_owed1: 0,
    }
}

fn transfer_row(id: TransferId, token: TokenId, owner: Owner) -> TransferRecord {
    TransferRecord {
        id,
        token,
        kind: TransferKind::Withdrawal {
            to: Account::new(user(3), None),
        },
        owner,
        amount: 10,
        fee: Some(10),
        memo: [1; 16],
        created_at_time: START,
        purpose: Purpose::Withdraw,
        event: swapic_dex_core::types::EventId(1),
        state: TransferState::InFlight { since: START },
        attempts: 0,
        any_unknown: false,
        last_error: None,
    }
}

#[test]
fn recorded_writes_equal_a_direct_apply() {
    let base = busy_store();
    let owner = Account::new(user(3), None);
    let mut overlay = Overlay::new(&base);
    // Ticks that appear and disappear in words that already hold bits and in new words,
    // two of them in one word, so the derived bitmap words must merge.
    overlay.set_tick(PoolId(0), -60, None);
    overlay.set_tick(PoolId(0), 120, Some(tick_info(1)));
    overlay.set_tick(PoolId(0), 180, Some(tick_info(1)));
    overlay.set_tick(PoolId(0), -30_720, Some(tick_info(2)));
    overlay.set_position(PositionId(0), None);
    overlay.sub_balance(&owner, TokenId(0), 100).unwrap();
    overlay.add_balance(&owner, TokenId(1), 3).unwrap();
    overlay.sub_protocol_fees(TokenId(1), 5).unwrap();
    overlay.set_transfer(TransferId(0), None);
    let id = overlay.alloc_transfer_id().unwrap();
    overlay.set_transfer(
        id,
        Some(transfer_row(id, TokenId(1), Owner::Account(owner))),
    );
    let changes = overlay.into_changes();

    let writes = Recorder::record(&base, &changes).unwrap();
    let mut recorded = base.clone();
    recorder::write_all(&mut recorded, writes);
    let mut applied = base.clone();
    apply(&mut applied, &changes).unwrap();

    assert_eq!(Snapshot::of(&recorded), Snapshot::of(&applied));
    assert_ne!(Snapshot::of(&recorded), Snapshot::of(&base));
}

#[test]
fn recording_reads_the_base_and_writes_nothing_to_it() {
    let base = busy_store();
    let before = base.clone();
    let changes = Changes {
        balances: vec![(Account::new(user(4), None), TokenId(0), 1)],
        ..Changes::default()
    };
    let writes = Recorder::record(&base, &changes).unwrap();
    assert_eq!(
        writes,
        [Write::Balance(Account::new(user(4), None), TokenId(0), 1)]
    );
    assert_eq!(base, before);
}

#[test]
fn a_refused_recording_reports_what_apply_reports() {
    let base = busy_store();
    let changes = Changes {
        ticks: vec![(PoolId(0), 61, Some(tick_info(1)))],
        ..Changes::default()
    };
    let mut copy = base.clone();
    let expected = apply(&mut copy, &changes).unwrap_err();
    assert_eq!(Recorder::record(&base, &changes), Err(expected));
    assert_eq!(
        expected,
        ApplyError::TickNotAligned {
            pool: PoolId(0),
            tick: 61
        }
    );
}

/// Each `Store` read of the recorder is the base store's.
#[test]
fn the_recorder_reads_every_row_through_to_its_base() {
    let base = busy_store();
    let recorder = Recorder::new(&base);
    let owner = Account::new(user(3), None);
    assert_eq!(recorder.config(), base.config());
    assert_eq!(recorder.counters(), base.counters());
    assert_eq!(recorder.token(TokenId(1)), base.token(TokenId(1)));
    assert_eq!(recorder.token_by_ledger(&ledger(2)), Some(TokenId(1)));
    assert_eq!(recorder.pool(PoolId(0)), base.pool(PoolId(0)));
    let key = base.pool(PoolId(0)).unwrap().key();
    assert_eq!(recorder.pool_by_key(&key), Some(PoolId(0)));
    assert_eq!(recorder.tick(PoolId(0), 60), Some(tick_info(7)));
    assert_eq!(
        recorder.bitmap_word(PoolId(0), 0),
        base.bitmap_word(PoolId(0), 0)
    );
    assert_eq!(
        recorder.position(PositionId(0)),
        base.position(PositionId(0))
    );
    assert_eq!(recorder.balance(&owner, TokenId(0)), 100);
    assert_eq!(recorder.protocol_fees(TokenId(1)), 5);
    assert_eq!(
        recorder.transfer(TransferId(1)),
        base.transfer(TransferId(1))
    );
}

#[test]
fn every_kind_of_write_is_recorded_and_replayed_in_order() {
    let base = MemStore::default();
    let mut recorder = Recorder::new(&base);
    let owner = Account::new(user(3), None);
    let pool = PoolState {
        token0: TokenId(0),
        token1: TokenId(1),
        fee: Fee::new(500).unwrap(),
        tick_spacing: TickSpacing::new(10).unwrap(),
        sqrt_price_x96: U256::ONE << 96,
        tick: 0,
        liquidity: 0,
        fee_growth_global0_x128: U256::ZERO,
        fee_growth_global1_x128: U256::ZERO,
        reserve0: 0,
        reserve1: 0,
        created_event: EventId(0),
    };
    let config = swapic_dex_core::types::Config {
        protocol_fee_divisor: 6,
        ..Default::default()
    };
    let counters = swapic_dex_core::types::IdCounters {
        next_token_id: TokenId(2),
        ..Default::default()
    };
    recorder.write_config(config.clone());
    recorder.write_counters(counters);
    recorder.write_token(TokenId(0), token_info(ledger(1)));
    recorder.write_pool(PoolId(0), pool);
    recorder.write_tick(PoolId(0), 10, Some(tick_info(1)));
    recorder.write_word(PoolId(0), 0, U256::from(2u8));
    recorder.write_position(PositionId(0), Some(position_row(owner, PoolId(0))));
    recorder.write_balance(owner, TokenId(0), 4);
    recorder.write_protocol_fees(TokenId(0), 3);
    let transfer = transfer_row(TransferId(0), TokenId(0), Owner::Protocol);
    recorder.write_transfer(TransferId(0), Some(transfer.clone()));
    let writes = recorder.into_writes();
    assert_eq!(
        writes,
        [
            Write::Config(config.clone()),
            Write::Counters(counters),
            Write::Token(TokenId(0), token_info(ledger(1))),
            Write::Pool(PoolId(0), pool),
            Write::Tick(PoolId(0), 10, Some(tick_info(1))),
            Write::Word(PoolId(0), 0, U256::from(2u8)),
            Write::Position(PositionId(0), Some(position_row(owner, PoolId(0)))),
            Write::Balance(owner, TokenId(0), 4),
            Write::ProtocolFees(TokenId(0), 3),
            Write::Transfer(TransferId(0), Some(transfer.clone())),
        ]
    );
    let mut store = MemStore::default();
    recorder::write_all(&mut store, writes);
    assert_eq!(store.config(), config);
    assert_eq!(store.counters(), counters);
    assert_eq!(store.token(TokenId(0)), Some(token_info(ledger(1))));
    assert_eq!(store.pool(PoolId(0)), Some(pool));
    assert_eq!(store.tick(PoolId(0), 10), Some(tick_info(1)));
    assert_eq!(store.bitmap_word(PoolId(0), 0), U256::from(2u8));
    assert_eq!(
        store.position(PositionId(0)),
        Some(position_row(owner, PoolId(0)))
    );
    assert_eq!(store.balance(&owner, TokenId(0)), 4);
    assert_eq!(store.protocol_fees(TokenId(0)), 3);
    assert_eq!(store.transfer(TransferId(0)), Some(transfer));
}

#[test]
fn the_first_pool_too_wide_to_store_is_named() {
    let pool = |id: u32, price: U256| {
        Write::Pool(
            PoolId(id),
            PoolState {
                sqrt_price_x96: price,
                ..busy_store().pool(PoolId(0)).unwrap()
            },
        )
    };
    let fits = U256::ONE << 159;
    let wide = U256::ONE << 160;
    assert_eq!(recorder::pool_price_too_large(&[]), None);
    assert_eq!(
        recorder::pool_price_too_large(&[
            pool(0, fits),
            Write::Balance(Account::new(user(1), None), TokenId(0), 1)
        ]),
        None
    );
    assert_eq!(
        recorder::pool_price_too_large(&[pool(0, fits), pool(3, wide), pool(5, wide)]),
        Some(PoolId(3))
    );
}

#[test]
fn the_canister_state_commits_through_its_thread_local() {
    let env = TestEnv::new();
    let changes = read_state(|state| {
        let mut overlay = Overlay::new(&state.store);
        let id = overlay.alloc_token_id().unwrap();
        overlay.set_token(id, token_info(ledger(4)));
        overlay.into_changes()
    });
    assert_eq!(
        commit(&env, EventKind::ProtocolFeeSet { divisor: 2 }, changes),
        Ok(EventId(0))
    );
    read_state(|state| {
        assert_eq!(state.log.len(), 1);
        assert_eq!(state.store.token_by_ledger(&ledger(4)), Some(TokenId(0)));
        assert_eq!(env.certified_data(), Some(state.store.tip()));
    });
    mutate_state(|state| add_token(state_as_test(state), &env, ledger(5)));
    read_state(|state| assert_eq!(state.log.len(), 2));
}

/// The canister state natively is a `State<VectorMemory>`, the same type as `TestState`.
fn state_as_test(state: &mut State<ic_stable_structures::DefaultMemoryImpl>) -> &mut TestState {
    state
}

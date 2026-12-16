use std::collections::BTreeSet;

use alloy_primitives::U256;
use candid::Principal;
use ic_stable_structures::memory_manager::{MemoryId, MemoryManager};
use ic_stable_structures::VectorMemory;
use swapic_dex_core::journal::{Owner, Purpose, TransferKind, TransferRecord, TransferState};
use swapic_dex_core::store::{Store, StoreMut};
use swapic_dex_core::types::{
    Account, EventId, Fee, IdCounters, LedgerKind, PoolId, PoolState, PositionId, PositionState,
    TickInfo, TickSpacing, TokenId, TokenInfo, TransferId,
};

use super::*;

fn store_on(memory: &VectorMemory) -> StableStore<VectorMemory> {
    StableStore::init(&MemoryManager::init(memory.clone()))
}

fn fresh() -> StableStore<VectorMemory> {
    store_on(&VectorMemory::default())
}

fn token(ledger: Principal) -> TokenInfo {
    TokenInfo {
        ledger,
        symbol: "TKN".to_string(),
        decimals: 8,
        fee: 10,
        minting_account: None,
        approved_event: EventId(0),
        paused: false,
        ledger_kind: LedgerKind::Dfinity,
        ledger_module_hash: None,
        ledger_controllers: Vec::new(),
        paused_by: None,
    }
}

fn pool(token0: u32, token1: u32) -> PoolState {
    PoolState {
        token0: TokenId(token0),
        token1: TokenId(token1),
        fee: Fee::new(3_000).unwrap(),
        tick_spacing: TickSpacing::new(60).unwrap(),
        sqrt_price_x96: U256::from(1u8) << 96,
        tick: 0,
        liquidity: 0,
        fee_growth_global0_x128: U256::ZERO,
        fee_growth_global1_x128: U256::ZERO,
        reserve0: 0,
        reserve1: 0,
        created_event: EventId(1),
    }
}

fn tick_info(liquidity: u128) -> TickInfo {
    TickInfo {
        liquidity_gross: liquidity,
        liquidity_net: 0,
        fee_growth_outside0_x128: U256::ZERO,
        fee_growth_outside1_x128: U256::ZERO,
    }
}

fn position(owner: Account) -> PositionState {
    PositionState {
        owner,
        pool: PoolId(0),
        tick_lower: -60,
        tick_upper: 60,
        liquidity: 1,
        fee_growth_inside0_last_x128: U256::ZERO,
        fee_growth_inside1_last_x128: U256::ZERO,
        tokens_owed0: 0,
        tokens_owed1: 0,
    }
}

fn transfer(id: u64, owner: Owner) -> TransferRecord {
    TransferRecord {
        id: TransferId(id),
        token: TokenId(0),
        kind: TransferKind::Deposit {
            from: Account::new(Principal::anonymous(), None),
        },
        owner,
        amount: 5,
        fee: None,
        memo: [0; 16],
        created_at_time: 0,
        purpose: Purpose::Deposit,
        event: swapic_dex_core::types::EventId(0),
        state: TransferState::InFlight { since: 0 },
        attempts: 0,
        any_unknown: false,
        last_error: None,
    }
}

fn account(owner: Principal, subaccount: u8) -> Account {
    Account::new(owner, (subaccount != 0).then_some([subaccount; 32]))
}

/// Principals whose keys sit next to each other, in key order: shorter, the same length with
/// the last byte one lower, the owner of the tests, the last byte one higher, longer.
fn neighbours() -> [Principal; 5] {
    [
        Principal::from_slice(&[7; 9]),
        Principal::from_slice(&[7, 7, 7, 7, 7, 7, 7, 7, 7, 6]),
        Principal::from_slice(&[7; 10]),
        Principal::from_slice(&[7, 7, 7, 7, 7, 7, 7, 7, 7, 8]),
        Principal::from_slice(&[7; 11]),
    ]
}

#[test]
fn the_stable_store_passes_the_core_store_suite() {
    let result = swapic_dex_core::store::suite::run(fresh);
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn a_fresh_store_has_a_zero_tip_and_no_transfers() {
    let store = fresh();
    assert_eq!(store.tip(), [0; 32]);
    assert_eq!(store.transfer_count(), 0);
}

#[test]
fn the_tip_and_the_ids_share_a_cell_without_overwriting_each_other() {
    let mut store = fresh();
    let ids = IdCounters {
        next_token_id: TokenId(3),
        next_pool_id: PoolId(2),
        next_position_id: PositionId(9),
        next_transfer_id: TransferId(4),
    };
    store.write_counters(ids);
    store.set_tip([5; 32]);
    assert_eq!(store.counters(), ids);
    assert_eq!(store.tip(), [5; 32]);
    let more = IdCounters {
        next_token_id: TokenId(4),
        ..ids
    };
    store.write_counters(more);
    assert_eq!(store.tip(), [5; 32]);
    assert_eq!(store.counters(), more);
}

#[test]
fn a_reopened_store_keeps_every_row() {
    let memory = VectorMemory::default();
    let mut store = store_on(&memory);
    let owner = account(neighbours()[2], 0);
    store.write_token(TokenId(0), token(neighbours()[0]));
    store.write_pool(PoolId(0), pool(0, 1));
    store.write_tick(PoolId(0), 60, Some(tick_info(4)));
    store.write_word(PoolId(0), 0, U256::from(2u8));
    store.write_position(PositionId(0), Some(position(owner)));
    store.write_balance(owner, TokenId(0), 77);
    store.write_protocol_fees(TokenId(0), 3);
    store.write_transfer(TransferId(0), Some(transfer(0, Owner::Account(owner))));
    store.set_tip([9; 32]);

    let reopened = store_on(&memory);
    assert_eq!(reopened.tip(), [9; 32]);
    assert_eq!(reopened.token(TokenId(0)), Some(token(neighbours()[0])));
    assert_eq!(reopened.token_by_ledger(&neighbours()[0]), Some(TokenId(0)));
    assert_eq!(reopened.pool(PoolId(0)), Some(pool(0, 1)));
    assert_eq!(reopened.tick(PoolId(0), 60), Some(tick_info(4)));
    assert_eq!(reopened.bitmap_word(PoolId(0), 0), U256::from(2u8));
    assert_eq!(reopened.position(PositionId(0)), Some(position(owner)));
    assert_eq!(reopened.balance(&owner, TokenId(0)), 77);
    assert_eq!(reopened.protocol_fees(TokenId(0)), 3);
    assert_eq!(reopened.transfer_count(), 1);
    assert_eq!(reopened.transfer_ids_of(&owner.owner), [TransferId(0)]);
}

#[test]
fn tokens_list_in_ledger_order_from_after_a_cursor() {
    let mut store = fresh();
    // Ids in another order than the ledgers, to show the listing follows the ledgers.
    for (id, ledger) in [(0, 4), (1, 0), (2, 3), (3, 1), (4, 2)] {
        store.write_token(TokenId(id), token(neighbours()[ledger]));
    }
    let ledgers = |page: Vec<(TokenId, TokenInfo)>| -> Vec<Principal> {
        page.into_iter().map(|(_, token)| token.ledger).collect()
    };
    assert_eq!(ledgers(store.tokens_after(None, 10)), neighbours());
    assert_eq!(ledgers(store.tokens_after(None, 2)), neighbours()[..2]);
    assert_eq!(
        ledgers(store.tokens_after(Some(&neighbours()[1]), 2)),
        neighbours()[2..4]
    );
    assert!(store.tokens_after(Some(&neighbours()[4]), 10).is_empty());
    assert_eq!(
        store.tokens_after(None, 1),
        [(TokenId(1), token(neighbours()[0]))]
    );
    // A cursor that names no token still starts after its place in the order.
    let between = Principal::from_slice(&[7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 0]);
    assert_eq!(
        ledgers(store.tokens_after(Some(&between), 10)),
        neighbours()[4..]
    );
}

#[test]
fn pools_list_in_id_order_from_after_a_cursor() {
    let mut store = fresh();
    for id in 0..4 {
        store.write_pool(PoolId(id), pool(id, id + 1));
    }
    let ids = |page: Vec<(PoolId, PoolState)>| -> Vec<u32> {
        page.into_iter().map(|(id, _)| id.0).collect()
    };
    assert_eq!(ids(store.pools_after(None, 10)), [0, 1, 2, 3]);
    assert_eq!(ids(store.pools_after(None, 2)), [0, 1]);
    assert_eq!(ids(store.pools_after(Some(PoolId(1)), 10)), [2, 3]);
    assert!(store.pools_after(Some(PoolId(3)), 10).is_empty());
    assert_eq!(
        store.pools_after(Some(PoolId(2)), 1),
        [(PoolId(3), pool(3, 4))]
    );
}

#[test]
fn ticks_list_one_pool_lowest_first() {
    let mut store = fresh();
    for (pool, tick) in [
        (1, i32::MIN),
        (1, -60),
        (1, 0),
        (1, i32::MAX),
        (0, 5),
        (2, i32::MIN),
    ] {
        store.write_tick(
            PoolId(pool),
            tick,
            Some(tick_info(tick.unsigned_abs().into())),
        );
    }
    let ticks = |page: Vec<(i32, TickInfo)>| -> Vec<i32> {
        page.into_iter().map(|(tick, _)| tick).collect()
    };
    assert_eq!(
        ticks(store.ticks_after(PoolId(1), None, 10)),
        [i32::MIN, -60, 0, i32::MAX]
    );
    assert_eq!(
        ticks(store.ticks_after(PoolId(1), None, 2)),
        [i32::MIN, -60]
    );
    assert_eq!(
        ticks(store.ticks_after(PoolId(1), Some(-60), 10)),
        [0, i32::MAX]
    );
    assert_eq!(
        ticks(store.ticks_after(PoolId(1), Some(-1), 10)),
        [0, i32::MAX]
    );
    assert!(store.ticks_after(PoolId(1), Some(i32::MAX), 10).is_empty());
    assert!(store.ticks_after(PoolId(3), None, 10).is_empty());
    assert_eq!(store.ticks_after(PoolId(0), None, 10), [(5, tick_info(5))]);
}

#[test]
fn balances_list_one_principal_by_subaccount_then_token() {
    let mut store = fresh();
    let [shorter, lower, owner, higher, longer] = neighbours();
    for other in [shorter, lower, higher, longer] {
        store.write_balance(account(other, 0), TokenId(0), 1);
        store.write_balance(account(other, 0xFF), TokenId(u32::MAX), 1);
    }
    let rows = [
        (account(owner, 0), TokenId(0), 10),
        (account(owner, 0), TokenId(u32::MAX), 11),
        (account(owner, 1), TokenId(2), 12),
        (account(owner, 0xFF), TokenId(0), 13),
        (account(owner, 0xFF), TokenId(u32::MAX), 14),
    ];
    for (account, token, amount) in rows {
        store.write_balance(account, token, amount);
    }
    assert_eq!(store.balances_after(&owner, None, 10), rows);
    assert_eq!(store.balances_after(&owner, None, 2), rows[..2]);
    let (cursor_account, cursor_token, _) = rows[1];
    assert_eq!(
        store.balances_after(&owner, Some((&cursor_account, cursor_token)), 10),
        rows[2..]
    );
    let (last_account, last_token, _) = rows[4];
    assert!(store
        .balances_after(&owner, Some((&last_account, last_token)), 10)
        .is_empty());
    assert!(store
        .balances_after(&user_without_rows(), None, 10)
        .is_empty());
}

fn user_without_rows() -> Principal {
    Principal::from_slice(&[0x42; 29])
}

#[test]
fn transfers_list_in_id_order_from_after_a_cursor() {
    let mut store = fresh();
    let owner = account(neighbours()[2], 0);
    for id in [3, 0, 2, 1] {
        store.write_transfer(TransferId(id), Some(transfer(id, Owner::Account(owner))));
    }
    let ids =
        |page: Vec<TransferRecord>| -> Vec<u64> { page.into_iter().map(|r| r.id.0).collect() };
    assert_eq!(ids(store.transfers_after(None, 10)), [0, 1, 2, 3]);
    assert_eq!(ids(store.transfers_after(None, 3)), [0, 1, 2]);
    assert_eq!(ids(store.transfers_after(Some(TransferId(1)), 10)), [2, 3]);
    assert!(store.transfers_after(Some(TransferId(3)), 10).is_empty());
    assert_eq!(store.transfer_count(), 4);
}

#[test]
fn the_transfers_of_a_principal_cover_all_its_subaccounts_and_nothing_else() {
    let mut store = fresh();
    let [shorter, lower, owner, higher, longer] = neighbours();
    let rows = [
        (0, Owner::Account(account(owner, 0xFF))),
        (1, Owner::Account(account(shorter, 0))),
        (2, Owner::Account(account(owner, 0))),
        (3, Owner::Protocol),
        (4, Owner::Account(account(longer, 0))),
        (5, Owner::Account(account(owner, 1))),
        (6, Owner::Account(account(lower, 0xFF))),
        (7, Owner::Account(account(higher, 0))),
    ];
    for (id, owner) in rows {
        store.write_transfer(TransferId(id), Some(transfer(id, owner)));
    }
    // By subaccount, then id.
    assert_eq!(
        store.transfer_ids_of(&owner),
        [TransferId(2), TransferId(5), TransferId(0)]
    );
    assert!(store.transfer_ids_of(&user_without_rows()).is_empty());
    store.write_transfer(TransferId(5), None);
    assert_eq!(
        store.transfer_ids_of(&owner),
        [TransferId(2), TransferId(0)]
    );
}

#[test]
fn the_positions_of_an_account_list_in_opening_order() {
    let mut store = fresh();
    let [_, lower, owner, higher, _] = neighbours();
    let mine = account(owner, 0);
    let rows = [
        (0, account(lower, 0xFF)),
        (1, mine),
        (2, account(owner, 1)),
        (3, mine),
        (4, account(higher, 0)),
        (u64::MAX, mine),
    ];
    for (id, owner) in rows {
        store.write_position(PositionId(id), Some(position(owner)));
    }
    let ids = |page: Vec<PositionId>| -> Vec<u64> { page.into_iter().map(|id| id.0).collect() };
    assert_eq!(
        ids(store.position_ids_of(&mine, None, 10)),
        [1, 3, u64::MAX]
    );
    assert_eq!(ids(store.position_ids_of(&mine, None, 2)), [1, 3]);
    assert_eq!(
        ids(store.position_ids_of(&mine, Some(PositionId(1)), 10)),
        [3, u64::MAX]
    );
    assert_eq!(
        ids(store.position_ids_of(&mine, Some(PositionId(2)), 10)),
        [3, u64::MAX]
    );
    assert!(store
        .position_ids_of(&mine, Some(PositionId(u64::MAX)), 10)
        .is_empty());
    assert_eq!(
        ids(store.position_ids_of(&account(owner, 1), None, 10)),
        [2]
    );
    assert!(store
        .position_ids_of(&account(owner, 2), None, 10)
        .is_empty());
}

/// Every memory id the DEX has ever used, with the structure it holds. An id is never reused:
/// a retired structure keeps its row here, and a new structure takes the next free id.
fn memory_ids() -> [(MemoryId, u8, &'static str); 16] {
    [
        (memory::CONFIG, 0, "config"),
        (memory::COUNTERS, 1, "counters"),
        (memory::TOKENS, 2, "tokens"),
        (memory::TOKEN_BY_LEDGER, 3, "token by ledger"),
        (memory::POOLS, 4, "pools"),
        (memory::POOL_BY_KEY, 5, "pool by key"),
        (memory::TICKS, 6, "ticks"),
        (memory::BITMAP, 7, "bitmap"),
        (memory::POSITIONS, 8, "positions"),
        (memory::BALANCES, 9, "balances"),
        (memory::PROTOCOL_FEES, 10, "protocol fees"),
        (memory::TRANSFERS, 11, "transfers"),
        (memory::TRANSFERS_BY_OWNER, 12, "transfers by owner"),
        (memory::EVENTS_INDEX, 13, "event log"),
        (memory::EVENTS_DATA, 14, "event log"),
        (memory::POSITIONS_BY_OWNER, 15, "positions by owner"),
    ]
}

/// The bytes of every memory the manager hands out, by id.
fn memory_contents(manager: &MemoryManager<VectorMemory>) -> Vec<Vec<u8>> {
    (0..u8::MAX)
        .map(|id| {
            let memory = manager.get(MemoryId::new(id));
            let mut bytes = vec![0; memory.size() as usize * 65_536];
            memory.read(0, &mut bytes);
            bytes
        })
        .collect()
}

#[test]
fn hardening_48_each_memory_id_holds_one_structure_and_none_is_reused() {
    let listed = memory_ids();
    for (id, number, name) in listed {
        assert_eq!(id, MemoryId::new(number), "{name}");
    }
    let numbers: BTreeSet<u8> = listed.iter().map(|(_, number, _)| *number).collect();
    assert_eq!(numbers.len(), listed.len(), "an id is listed twice");

    // Opening the state sets up exactly the listed memories.
    let manager = MemoryManager::init(VectorMemory::default());
    let mut store = StableStore::init(&manager);
    let mut log = crate::event_log::EventLog::init(&manager);
    let opened: BTreeSet<u8> = (0..u8::MAX)
        .filter(|id| manager.get(MemoryId::new(*id)).size() > 0)
        .collect();
    assert_eq!(opened, numbers);

    // A row written into one structure changes only that structure's memories.
    let mut owners: Vec<(u8, &str)> = Vec::new();
    let mut before = memory_contents(&manager);
    let mut changed = |name: &'static str| {
        let after = memory_contents(&manager);
        for (id, (old, new)) in before.iter().zip(&after).enumerate() {
            if old != new {
                owners.push((u8::try_from(id).unwrap(), name));
            }
        }
        before = after;
    };
    let owner = account(Principal::from_slice(&[7; 10]), 0);
    store.config.set(CellRow::new(Config {
        layout_version: 9,
        ..Config::default()
    }));
    changed("config");
    store.counters.set(CellRow::new(StoredCounters {
        tip: [9; 32],
        ..StoredCounters::default()
    }));
    changed("counters");
    store.tokens.insert(0, StoredToken(token(owner.owner)));
    changed("tokens");
    store.token_by_ledger.insert([1; 30], 0);
    changed("token by ledger");
    store.pools.insert(0, StoredPool(pool(0, 1)));
    changed("pools");
    store.pool_by_key.insert([1; 12], 0);
    changed("pool by key");
    store.ticks.insert([1; 8], StoredTick(tick_info(5)));
    changed("ticks");
    store.bitmap.insert([1; 6], [1; 32]);
    changed("bitmap");
    store.positions.insert(0, StoredPosition(position(owner)));
    changed("positions");
    store.balances.insert([1; 66], 5);
    changed("balances");
    store.protocol_fees.insert(0, 5);
    changed("protocol fees");
    store
        .transfers
        .insert(0, StoredTransfer(transfer(0, Owner::Protocol)));
    changed("transfers");
    store.transfers_by_owner.insert([1; 70], ());
    changed("transfers by owner");
    log.append(&vec![1, 2, 3]).unwrap();
    changed("event log");
    store.positions_by_owner.insert([1; 70], ());
    changed("positions by owner");

    owners.sort();
    let expected: Vec<(u8, &str)> = listed
        .iter()
        .map(|(_, number, name)| (*number, *name))
        .collect();
    assert_eq!(owners, expected);
}

/// A pool's key never changes once written, so a write of the same pool rewrites no index:
/// an index entry taken away by hand stays away. The same holds for the owner of a position
/// and of a transfer.
#[test]
fn eff_index_rewrite_skipped_when_key_unchanged() {
    let mut store = fresh();
    let [_, _, owner, _, _] = neighbours();
    let mine = account(owner, 0);
    store.write_pool(PoolId(3), pool(0, 1));
    let key = PoolKeyBytes::new(&pool(0, 1).key()).0;
    assert_eq!(store.pool_by_key.remove(&key), Some(3));
    let mut moved = pool(0, 1);
    moved.tick = 60;
    store.write_pool(PoolId(3), moved);
    assert_eq!(store.pool(PoolId(3)), Some(moved));
    assert!(store.pool_by_key.is_empty());

    store.write_position(PositionId(4), Some(position(mine)));
    let key = PositionOwnerKey::new(&mine, PositionId(4)).0;
    assert!(store.positions_by_owner.remove(&key).is_some());
    let mut grown = position(mine);
    grown.liquidity = 9;
    store.write_position(PositionId(4), Some(grown));
    assert_eq!(store.position(PositionId(4)), Some(grown));
    assert!(store.positions_by_owner.is_empty());

    store.write_transfer(TransferId(5), Some(transfer(5, Owner::Account(mine))));
    let key = TransferOwnerKey::new(&mine, TransferId(5)).0;
    assert!(store.transfers_by_owner.remove(&key).is_some());
    let mut done = transfer(5, Owner::Account(mine));
    done.attempts = 2;
    store.write_transfer(TransferId(5), Some(done.clone()));
    assert_eq!(store.transfer(TransferId(5)), Some(done));
    assert!(store.transfers_by_owner.is_empty());
}

/// A write that changes a row's index key moves its index entry, and a delete takes it away;
/// a protocol-owned transfer has no entry.
#[test]
fn eff_index_moves_when_key_changes() {
    let mut store = fresh();
    let [_, lower, owner, _, _] = neighbours();
    let (mine, theirs) = (account(owner, 0), account(lower, 1));
    store.write_pool(PoolId(3), pool(0, 1));
    store.write_pool(PoolId(3), pool(1, 2));
    assert_eq!(store.pool_by_key(&pool(0, 1).key()), None);
    assert_eq!(store.pool_by_key(&pool(1, 2).key()), Some(PoolId(3)));
    assert_eq!(store.pool_by_key.len(), 1);

    store.write_position(PositionId(4), Some(position(mine)));
    store.write_position(PositionId(4), Some(position(theirs)));
    assert!(store.position_ids_of(&mine, None, 10).is_empty());
    assert_eq!(store.position_ids_of(&theirs, None, 10), [PositionId(4)]);
    store.write_position(PositionId(4), None);
    assert!(store.positions_by_owner.is_empty());
    store.write_position(PositionId(4), None);
    assert!(store.positions_by_owner.is_empty());

    let ids = |store: &StableStore<VectorMemory>, owner: Principal| -> Vec<u64> {
        store
            .transfer_ids_of(&owner)
            .into_iter()
            .map(|id| id.0)
            .collect()
    };
    store.write_transfer(TransferId(5), Some(transfer(5, Owner::Account(mine))));
    store.write_transfer(TransferId(5), Some(transfer(5, Owner::Account(theirs))));
    assert!(ids(&store, owner).is_empty());
    assert_eq!(ids(&store, lower), [5]);
    store.write_transfer(TransferId(5), Some(transfer(5, Owner::Protocol)));
    assert!(store.transfers_by_owner.is_empty());
    store.write_transfer(TransferId(5), Some(transfer(5, Owner::Account(mine))));
    assert_eq!(ids(&store, owner), [5]);
    store.write_transfer(TransferId(5), None);
    assert!(store.transfers_by_owner.is_empty());
    assert_eq!(store.transfer(TransferId(5)), None);
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(256))]

    /// A range read of the stable tick map gives, in walking order, exactly the rows reads by
    /// key give: random rows in three pools, both directions, empty ranges and the edges of
    /// i32 and of the tick range included.
    #[test]
    fn speed_range_read_matches_by_key(
        rows in proptest::collection::vec((0..3u32, edge_or_near_zero()), 0..60),
        pool in 0..4u32,
        from in edge_or_near_zero(),
        to in edge_or_near_zero(),
    ) {
        // One store for every case, emptied after each: opening a store costs more than a case.
        RANGE_STORE.with_borrow_mut(|store| {
            let store = store.get_or_insert_with(fresh);
            for (at, tick) in &rows {
                let row = tick_info(u128::from(at.wrapping_add(1)));
                store.write_tick(PoolId(*at), *tick, Some(row));
            }
            let pool = PoolId(pool);
            let mut expected: Vec<(i32, TickInfo)> = rows
                .iter()
                .map(|(_, tick)| *tick)
                .filter(|tick| (from.min(to)..=from.max(to)).contains(tick))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .filter_map(|tick| store.tick(pool, tick).map(|row| (tick, row)))
                .collect();
            if from > to {
                expected.reverse();
            }
            let read: Vec<(i32, TickInfo)> = store.tick_rows(pool, from, to).unwrap().collect();
            for (at, tick) in &rows {
                store.write_tick(PoolId(*at), *tick, None);
            }
            proptest::prop_assert_eq!(read, expected);
            proptest::prop_assert!(store.ticks.is_empty());
            Ok(())
        })?;
    }
}

thread_local! {
    static RANGE_STORE: std::cell::RefCell<Option<StableStore<VectorMemory>>> =
        const { std::cell::RefCell::new(None) };
}

/// Ticks at the edges of i32 and of the tick range, and near zero.
fn edge_or_near_zero() -> impl proptest::strategy::Strategy<Value = i32> {
    use proptest::prelude::*;
    prop_oneof![
        1 => prop::sample::select(vec![
            i32::MIN,
            i32::MIN + 1,
            -887_272,
            -1,
            0,
            1,
            887_272,
            i32::MAX - 1,
            i32::MAX,
        ]),
        3 => -30..30i32,
    ]
}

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

/// The stored format of every stable structure `memory` lists, pinned byte for byte.
mod stored_format {
    use std::num::NonZeroU128;

    use alloy_primitives::U256;
    use candid::Principal;
    use ic_stable_structures::memory_manager::MemoryManager;
    use ic_stable_structures::{Memory, StableBTreeMap, Storable, VectorMemory};
    use swapic_dex_core::events::{
        Delivery, DepositReceipt, DesiredAmounts, EventKind, FeesCollected, HopRecord,
        LiquidityAdded, LiquidityRemoved, Minimums, PauseBy, RefundReason, Source, Swapped,
        TokenFeeBy,
    };
    use swapic_dex_core::journal::{
        DepositFee, ErrorText, FailCause, LedgerError, LedgerReply, Owner, Purpose, RetryReason,
        TransferKind, TransferRecord, TransferState,
    };
    use swapic_dex_core::route::SwapMode;
    use swapic_dex_core::store::Changes;
    use swapic_dex_core::types::{
        Account, BuildVersion, Config, EventId, Fee, FeeTier, IdCounters, LedgerKind, Limits,
        PauseState, PoolId, PoolState, PositionId, PositionState, TickInfo, TickSpacing, TokenId,
        TokenInfo, TokenPauseBy, TransferId,
    };

    use crate::custody::{DepositRequest, WaitingList};
    use crate::state::config::LAYOUT_VERSION;
    use crate::testing::{fresh_state, TestEnv};

    /// The layout version whose stored formats `PINNED` holds.
    const PINNED_LAYOUT: u32 = 1;

    /// The time of every sample, in nanoseconds since the Unix epoch.
    const NOW: u64 = 1_700_000_000_000_000_000;

    /// What the test tells whoever breaks it.
    const FORMAT_CHANGED: &str =
        "a stored format changed; bump LAYOUT_VERSION and add the migration, or undo the change";

    fn alice() -> Account {
        Account::new(Principal::from_slice(&[1; 10]), None)
    }

    fn bob() -> Account {
        Account::new(Principal::from_slice(&[2; 29]), Some([3; 32]))
    }

    fn version() -> BuildVersion {
        BuildVersion {
            major: 1,
            minor: 2,
            patch: 3,
        }
    }

    fn config() -> Config {
        Config {
            layout_version: LAYOUT_VERSION,
            version: version(),
            commit_hash: "c0ffee".to_owned(),
            test_mode: true,
            sns_governance: Principal::from_slice(&[7; 10]),
            guardians: vec![Principal::from_slice(&[8; 29]), Principal::anonymous()],
            paused: PauseState {
                deposits: true,
                ..PauseState::default()
            },
            protocol_fee_divisor: 4,
            fee_tiers: vec![FeeTier {
                fee: Fee::new(3_000).unwrap(),
                tick_spacing: TickSpacing::new(60).unwrap(),
            }],
            limits: Limits {
                max_swap_steps: 5_000,
                ..Limits::default()
            },
        }
    }

    fn token(n: u8) -> TokenInfo {
        let first = n == 0;
        TokenInfo {
            ledger: Principal::from_slice(&[0, 0, 0, 0, 0, 0, 0, n, 1, 1]),
            symbol: if first { "ICP" } else { "ckBTC" }.to_owned(),
            decimals: 8,
            fee: 10_000 + u128::from(n),
            minting_account: first.then(|| Account::new(Principal::from_slice(&[4; 29]), None)),
            approved_event: EventId(0),
            paused: !first,
            ledger_kind: if first {
                LedgerKind::Dfinity
            } else {
                LedgerKind::Other
            },
            ledger_module_hash: first.then_some([0xAB; 32]),
            ledger_controllers: vec![Principal::from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 1, 1])],
            paused_by: (!first).then_some(TokenPauseBy::Dex {
                transfer: TransferId(2),
            }),
        }
    }

    fn pool() -> PoolState {
        PoolState {
            token0: TokenId(0),
            token1: TokenId(1),
            fee: Fee::new(3_000).unwrap(),
            tick_spacing: TickSpacing::new(60).unwrap(),
            sqrt_price_x96: U256::from(79_228_162_514_264_337_593_543_950_337u128),
            tick: -1,
            liquidity: 123_456_789,
            fee_growth_global0_x128: U256::MAX - U256::from(5),
            fee_growth_global1_x128: U256::from(7) << 128,
            reserve0: 1_000_000,
            reserve1: u128::MAX,
            created_event: EventId(0),
        }
    }

    fn tick(liquidity_net: i128) -> TickInfo {
        TickInfo {
            liquidity_gross: 123_456_789,
            liquidity_net,
            fee_growth_outside0_x128: U256::from(3) << 200,
            fee_growth_outside1_x128: U256::from(9),
        }
    }

    fn position() -> PositionState {
        PositionState {
            owner: bob(),
            pool: PoolId(0),
            tick_lower: -60,
            tick_upper: 60,
            liquidity: 123_456_789,
            fee_growth_inside0_last_x128: U256::from(11) << 128,
            fee_growth_inside1_last_x128: U256::MAX,
            tokens_owed0: 12,
            tokens_owed1: 0,
        }
    }

    /// One record of each kind, owner and state.
    fn transfers() -> [TransferRecord; 3] {
        let record = |id: u64| TransferRecord {
            id: TransferId(id),
            token: TokenId(0),
            kind: TransferKind::Deposit { from: alice() },
            owner: Owner::Account(alice()),
            amount: 5_000,
            fee: Some(10_000),
            memo: *b"SWAPICDP\0\0\0\0\0\0\0\x07",
            created_at_time: NOW,
            purpose: Purpose::Swap,
            event: EventId(0),
            state: TransferState::InFlight { since: NOW },
            attempts: 1,
            any_unknown: false,
            last_error: None,
        };
        [
            record(0),
            TransferRecord {
                kind: TransferKind::Withdrawal { to: bob() },
                fee: None,
                memo: *b"SWAPICDX\0\0\0\0\0\0\0\x01",
                purpose: Purpose::RemoveLiquidity,
                state: TransferState::Unknown { since: NOW + 1 },
                attempts: 2,
                any_unknown: true,
                last_error: Some(ErrorText::new("SysTransient")),
                ..record(1)
            },
            TransferRecord {
                token: TokenId(1),
                kind: TransferKind::Withdrawal { to: bob() },
                owner: Owner::Protocol,
                purpose: Purpose::ProtocolFees,
                state: TransferState::Stuck { since: u64::MAX },
                ..record(2)
            },
        ]
    }

    /// One row of every kind, as an install that wrote them all would.
    fn every_row() -> Changes {
        let [deposit, withdrawal, protocol] = transfers();
        Changes {
            config: Some(config()),
            counters: Some(IdCounters {
                next_token_id: TokenId(2),
                next_pool_id: PoolId(1),
                next_position_id: PositionId(1),
                next_transfer_id: TransferId(3),
            }),
            tokens: vec![(TokenId(0), token(0)), (TokenId(1), token(1))],
            pools: vec![(PoolId(0), pool())],
            ticks: vec![
                (PoolId(0), -60, Some(tick(123_456_789))),
                (PoolId(0), 60, Some(tick(-123_456_789))),
            ],
            positions: vec![(PositionId(0), Some(position()))],
            balances: vec![
                (alice(), TokenId(0), 1_000_000),
                (bob(), TokenId(1), u128::MAX),
            ],
            protocol_fees: vec![(TokenId(1), 750)],
            transfers: vec![
                (TransferId(0), Some(deposit)),
                (TransferId(1), Some(withdrawal)),
                (TransferId(2), Some(protocol)),
            ],
        }
    }

    /// What a swap that crosses tick 60 writes: its event stores all but the tick row.
    fn swap_rows() -> Changes {
        Changes {
            pools: vec![(PoolId(0), PoolState { tick: 61, ..pool() })],
            ticks: vec![(PoolId(0), 60, Some(tick(-123_456_789)))],
            balances: vec![(alice(), TokenId(0), 999_000)],
            ..Changes::default()
        }
    }

    fn wallet(transfer: u64) -> Delivery {
        Delivery::Wallet {
            transfer: TransferId(transfer),
            to: bob(),
            token: TokenId(1),
            amount: 1_000,
            fee: 10,
        }
    }

    fn credit(amount: u128) -> Delivery {
        Delivery::DexBalance {
            account: alice(),
            token: TokenId(0),
            amount,
        }
    }

    fn receipt(token: u32) -> DepositReceipt {
        DepositReceipt {
            token: TokenId(token),
            from: alice(),
            amount: 1_100_000,
            memo: [0xEF; 16],
            block_index: 77,
        }
    }

    fn hop(pool: u32) -> HopRecord {
        HopRecord {
            pool: PoolId(pool),
            zero_for_one: pool.is_multiple_of(2),
            amount_in: 1_000_000,
            amount_out: 990_000,
            lp_fee: 2_250,
            protocol_fee: 750,
            sqrt_price_after: U256::from(79_228_162_514_264_337_593_543_950_336u128),
            tick_after: -887_272,
            liquidity_after: u128::MAX,
            steps: 3,
            initialized_ticks_crossed: 2,
        }
    }

    /// One sample of every kind, in kind-number order, each with the rows its event writes.
    fn every_kind() -> Vec<(EventKind, Changes)> {
        let kinds = vec![
            EventKind::Installed { config: config() },
            EventKind::Upgraded {
                version: version(),
                commit_hash: "abc".to_owned(),
            },
            EventKind::TokenApproved {
                token: TokenId(0),
                ledger: token(0).ledger,
                symbol: "ICP".to_owned(),
                decimals: 8,
                fee: 10_000,
                minting_account: token(0).minting_account,
                ledger_kind: LedgerKind::Dfinity,
                ledger_controllers: token(0).ledger_controllers,
                ledger_module_hash: Some([0xAB; 32]),
            },
            EventKind::FeeTierAdded {
                fee: Fee::new(10_000).unwrap(),
                tick_spacing: TickSpacing::new(200).unwrap(),
            },
            EventKind::LimitsSet {
                limits: Limits::default(),
            },
            EventKind::PauseChanged {
                by: PauseBy::Guardian,
                paused: PauseState {
                    withdrawals: true,
                    ..PauseState::default()
                },
            },
            EventKind::GuardiansChanged {
                guardians: vec![Principal::anonymous(), Principal::management_canister()],
            },
            EventKind::ProtocolFeeSet { divisor: 4 },
            EventKind::PoolCreated {
                pool: PoolId(0),
                token0: TokenId(0),
                token1: TokenId(1),
                fee: Fee::new(3_000).unwrap(),
                tick_spacing: TickSpacing::new(60).unwrap(),
                sqrt_price_x96: U256::ONE << 96,
                tick: 0,
            },
            EventKind::DepositStarted {
                transfer: TransferId(0),
                token: TokenId(0),
                from: alice(),
                amount: 5_000,
                purpose: Purpose::Swap,
                memo: *b"SWAPICDP\0\0\0\0\0\0\0\x07",
                created_at_time: NOW,
                reply: LedgerReply::Unknown {
                    message: ErrorText::new("SysUnknown"),
                },
            },
            EventKind::WithdrawStarted {
                transfer: TransferId(1),
                token: TokenId(1),
                from: alice(),
                to: bob(),
                amount: 990,
                fee: 10,
            },
            EventKind::Swapped(Box::new(Swapped {
                from: alice(),
                source: Source::Wallet,
                mode: SwapMode::ExactOutput,
                token_in: TokenId(0),
                token_out: TokenId(1),
                amount_in: 1_000_000,
                amount_out: 900_000,
                amount_limit: 1_100_000,
                hops: vec![hop(0), hop(1)],
                delivery: wallet(5),
                leftover: Some(credit(1)),
                deposit: Some(receipt(0)),
            })),
            EventKind::LiquidityAdded(Box::new(LiquidityAdded {
                position: PositionId(0),
                opened: true,
                owner: bob(),
                from: alice(),
                source: Source::DexBalance,
                pool: PoolId(0),
                tick_lower: -60,
                tick_upper: 60,
                liquidity_added: 123_456_789,
                liquidity_after: 123_456_789,
                amount0: 10,
                amount1: 100,
                fees_owed0: 0,
                fees_owed1: 0,
                minimums: Minimums {
                    amount0: 9,
                    amount1: 99,
                },
                returned: vec![credit(2)],
                deposits: vec![receipt(1)],
                desired: DesiredAmounts {
                    amount0: 11,
                    amount1: 102,
                },
            })),
            EventKind::LiquidityRemoved(Box::new(LiquidityRemoved {
                position: PositionId(0),
                owner: bob(),
                pool: PoolId(0),
                tick_lower: -60,
                tick_upper: 60,
                liquidity_removed: 5,
                liquidity_after: 0,
                closed: true,
                amount0: 1,
                amount1: 2,
                fees0: 3,
                fees1: 4,
                minimums: Minimums::default(),
                deliveries: vec![wallet(6), credit(7)],
            })),
            EventKind::FeesCollected(Box::new(FeesCollected {
                position: PositionId(0),
                owner: bob(),
                pool: PoolId(0),
                tick_lower: -60,
                tick_upper: 60,
                fees0: 3,
                fees1: 4,
                deliveries: vec![wallet(8)],
            })),
            EventKind::TransferSettled {
                transfer: TransferId(5),
                block_index: 812_345,
                duplicate: true,
            },
            EventKind::TransferFailed {
                transfer: TransferId(6),
                cause: FailCause::Reply(LedgerReply::Refused(LedgerError::InsufficientFunds {
                    balance: 0,
                })),
            },
            EventKind::TransferPending {
                transfer: TransferId(7),
                attempt: 2,
                reply: LedgerReply::Executed { block_index: 9 },
            },
            EventKind::TransferRetried {
                transfer: TransferId(8),
                reason: RetryReason::TooOld,
                created_at_time: NOW,
            },
            EventKind::TransferStuck {
                transfer: TransferId(9),
            },
            EventKind::TransferResolved {
                transfer: TransferId(9),
                executed: true,
                block_index: Some(77),
                version: version(),
            },
            EventKind::TokenFeeUpdated {
                token: TokenId(1),
                old_fee: 10,
                new_fee: 20,
                by: TokenFeeBy::Sns,
            },
            EventKind::ProtocolFeesCollected {
                token: TokenId(1),
                amount: u128::MAX,
                to: bob(),
                transfer: TransferId(2),
                fee: 10,
            },
            EventKind::TokenPauseChanged {
                token: TokenId(1),
                paused: true,
                by: TokenPauseBy::Guardian,
            },
            EventKind::DepositRefunded {
                purpose: Purpose::AddLiquidity,
                reason: RefundReason::OtherDepositFailed {
                    token: TokenId(1),
                    transfer: Some(TransferId(4)),
                },
                refunds: vec![wallet(12), credit(3)],
                deposits: vec![receipt(1)],
            },
            EventKind::Deposited {
                token: TokenId(1),
                from: bob(),
                amount: u128::MAX,
                memo: [0xAB; 16],
                block_index: 812_345,
            },
        ];
        kinds
            .into_iter()
            .map(|kind| {
                let changes = match kind {
                    EventKind::Installed { .. } => every_row(),
                    EventKind::Swapped(_) => swap_rows(),
                    _ => Changes::default(),
                };
                (kind, changes)
            })
            .collect()
    }

    /// Whether `every_kind` holds a sample of `kind`. A new kind does not compile here until
    /// its sample is added.
    fn sampled(kind: &EventKind) -> bool {
        match kind {
            EventKind::Installed { .. }
            | EventKind::Upgraded { .. }
            | EventKind::TokenApproved { .. }
            | EventKind::FeeTierAdded { .. }
            | EventKind::LimitsSet { .. }
            | EventKind::PauseChanged { .. }
            | EventKind::GuardiansChanged { .. }
            | EventKind::ProtocolFeeSet { .. }
            | EventKind::PoolCreated { .. }
            | EventKind::DepositStarted { .. }
            | EventKind::WithdrawStarted { .. }
            | EventKind::Swapped(_)
            | EventKind::LiquidityAdded(_)
            | EventKind::LiquidityRemoved(_)
            | EventKind::FeesCollected(_)
            | EventKind::TransferSettled { .. }
            | EventKind::TransferFailed { .. }
            | EventKind::TransferPending { .. }
            | EventKind::TransferRetried { .. }
            | EventKind::TransferStuck { .. }
            | EventKind::TransferResolved { .. }
            | EventKind::TokenFeeUpdated { .. }
            | EventKind::ProtocolFeesCollected { .. }
            | EventKind::TokenPauseChanged { .. }
            | EventKind::DepositRefunded { .. }
            | EventKind::Deposited { .. } => true,
        }
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// Every entry of `map` as its stored key and value in hex, in key order.
    fn entries<K, V, M>(map: &StableBTreeMap<K, V, M>) -> Vec<String>
    where
        K: Storable + Ord + Clone,
        V: Storable,
        M: Memory,
    {
        map.iter()
            .map(|entry| {
                let key = hex(&entry.key().to_bytes());
                format!("{key} {}", hex(&entry.value().to_bytes()))
            })
            .collect()
    }

    /// The stored bytes of every structure, by name: every row the store writes, its derived
    /// indexes, the event of every kind as the log stores it, and the waiting deposits.
    fn stored() -> Vec<(&'static str, Vec<String>)> {
        let env = TestEnv::new();
        env.set_now(NOW);
        env.set_caller(Principal::from_slice(&[9; 10]));
        let mut state = fresh_state();
        let kinds = every_kind();
        let numbers: Vec<u8> = kinds.iter().map(|(kind, _)| kind.number()).collect();
        assert!(kinds.iter().all(|(kind, _)| sampled(kind)));
        assert_eq!(numbers, (0..=26).filter(|n| *n != 11).collect::<Vec<u8>>());
        for (kind, changes) in kinds {
            state.commit(&env, kind, changes).unwrap();
        }
        let events = (0..state.log.len())
            .map(|id| hex(&state.log.get(EventId(id)).unwrap()))
            .collect();

        let manager = MemoryManager::init(VectorMemory::default());
        let mut waiting = WaitingList::init(&manager);
        let request = DepositRequest {
            token: TokenId(1),
            from: bob(),
            amount: NonZeroU128::new(5_000).unwrap(),
            purpose: Purpose::AddLiquidity,
        };
        waiting.add(&request, Some(DepositFee(10)), NOW).unwrap();
        waiting.add(&request, None, NOW + 1).unwrap();
        // The waiting list stores an entry's CBOR as is.
        let waiting_entries = waiting
            .entries()
            .iter()
            .map(|(attempt, entry)| {
                let bytes = minicbor::to_vec(entry).unwrap();
                format!("{} {}", hex(&attempt.to_bytes()), hex(&bytes))
            })
            .collect();

        let store = &state.store;
        vec![
            ("config", vec![hex(&store.config.get().to_bytes())]),
            ("counters", vec![hex(&store.counters.get().to_bytes())]),
            ("tokens", entries(&store.tokens)),
            ("token by ledger", entries(&store.token_by_ledger)),
            ("pools", entries(&store.pools)),
            ("pool by key", entries(&store.pool_by_key)),
            ("ticks", entries(&store.ticks)),
            ("bitmap", entries(&store.bitmap)),
            ("positions", entries(&store.positions)),
            ("balances", entries(&store.balances)),
            ("protocol fees", entries(&store.protocol_fees)),
            ("transfers", entries(&store.transfers)),
            ("transfers by owner", entries(&store.transfers_by_owner)),
            ("positions by owner", entries(&store.positions_by_owner)),
            ("events", events),
            ("waiting deposits", waiting_entries),
            (
                "deposit attempts",
                vec![hex(&waiting.next_attempt().to_bytes())],
            ),
        ]
    }

    /// The stored bytes of layout `PINNED_LAYOUT`.
    const PINNED: [(&str, &[&str]); 17] = [
        (
            "config",
            &[
                concat!(
                    "8a018301020366633066666565f54a0707070707070707070782581d080808080808080808080808",
                    "0808080808080808080808080808080808410485f4f4f4f5f4048182190bb8183c8b191388000000",
                    "00000000000000",
                ),
            ],
        ),
        (
            "counters",
            &[
                concat!(
                    "010000000200000001000000000000000100000000000000031c75d8f79ba36a239c3ec21a98a040",
                    "56fb3c69f23e2bec0a08b0726e1e419560",
                ),
            ],
        ),
        (
            "tokens",
            &[
                concat!(
                    "00000000 8a4a00000000000000000101634943500819271082581d0404040404040404040404040",
                    "4040404040404040404040404040404044000f48200805820abababababababababababababababa",
                    "babababababababababababababababab814a00000000000000000101",
                ),
                concat!(
                    "00000001 8b4a0000000000000001010165636b42544308192711f600f5820180f6814a000000000",
                    "0000000010182028102",
                ),
            ],
        ),
        (
            "token by ledger",
            &[
                "0a0000000000000000010100000000000000000000000000000000000000 00000000",
                "0a0000000000000001010100000000000000000000000000000000000000 00000001",
            ],
        ),
        (
            "pools",
            &[
                concat!(
                    "00000000 01000000000000000100000bb80000003c0000000000000001000000000000000000000",
                    "0010000003d000000000000000000000000075bcd15fffffffffffffffffffffffffffffffffffff",
                    "ffffffffffffffffffffffffffa00000000000000000000000000000007000000000000000000000",
                    "00000000000000000000000000000000000000f4240ffffffffffffffffffffffffffffffff00000",
                    "00000000000",
                ),
            ],
        ),
        (
            "pool by key",
            &[
                "000000000000000100000bb8 00000000",
            ],
        ),
        (
            "ticks",
            &[
                concat!(
                    "000000007fffffc4 01000000000000000000000000075bcd15000000000000000000000000075bc",
                    "d1500000000000003000000000000000000000000000000000000000000000000000000000000000",
                    "000000000000000000000000000000000000000000000000009",
                ),
                concat!(
                    "000000008000003c 01000000000000000000000000075bcd15fffffffffffffffffffffffff8a43",
                    "2eb00000000000003000000000000000000000000000000000000000000000000000000000000000",
                    "000000000000000000000000000000000000000000000000009",
                ),
            ],
        ),
        (
            "bitmap",
            &[
                "000000007fff 8000000000000000000000000000000000000000000000000000000000000000",
                "000000008000 0000000000000000000000000000000000000000000000000000000000000002",
            ],
        ),
        (
            "positions",
            &[
                concat!(
                    "0000000000000000 011d02020202020202020202020202020202020202020202020202020202020",
                    "30303030303030303030303030303030303030303030303030303030303030300000000ffffffc40",
                    "000003c000000000000000000000000075bcd150000000000000000000000000000000b000000000",
                    "00000000000000000000000fffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
                    "fffffff0000000000000000000000000000000c00000000000000000000000000000000",
                ),
            ],
        ),
        (
            "balances",
            &[
                concat!(
                    "0a010101010101010101010000000000000000000000000000000000000000000000000000000000",
                    "0000000000000000000000000000000000000000000000000000 000000000000000000000000000",
                    "f3e58",
                ),
                concat!(
                    "1d020202020202020202020202020202020202020202020202020202020203030303030303030303",
                    "0303030303030303030303030303030303030303030300000001 fffffffffffffffffffffffffff",
                    "fffff",
                ),
            ],
        ),
        (
            "protocol fees",
            &[
                "00000001 000000000000000000000000000002ee",
            ],
        ),
        (
            "transfers",
            &[
                concat!(
                    "0000000000000000 8d0000820081824a0101010101010101010140820081824a010101010101010",
                    "101014019138819271050535741504943445000000000000000071b17979cfe362a0000820280008",
                    "200811b17979cfe362a000001f4",
                ),
                concat!(
                    "0000000000000001 8e010082018182581d020202020202020202020202020202020202020202020",
                    "20202020202025820030303030303030303030303030303030303030303030303030303030303030",
                    "3820081824a0101010101010101010140191388f650535741504943445800000000000000011b179",
                    "79cfe362a0000820480008201811b17979cfe362a000102f56c5379735472616e7369656e74",
                ),
                concat!(
                    "0000000000000002 8d020182018182581d020202020202020202020202020202020202020202020",
                    "20202020202025820030303030303030303030303030303030303030303030303030303030303030",
                    "382018019138819271050535741504943445000000000000000071b17979cfe362a0000820780008",
                    "202811bffffffffffffffff01f4",
                ),
            ],
        ),
        (
            "transfers by owner",
            &[
                concat!(
                    "0a010101010101010101010000000000000000000000000000000000000000000000000000000000",
                    "000000000000000000000000000000000000000000000000000000000000 ",
                ),
                concat!(
                    "0a010101010101010101010000000000000000000000000000000000000000000000000000000000",
                    "000000000000000000000000000000000000000000000000000000000001 ",
                ),
            ],
        ),
        (
            "positions by owner",
            &[
                concat!(
                    "1d020202020202020202020202020202020202020202020202020202020203030303030303030303",
                    "030303030303030303030303030303030303030303030000000000000000 ",
                ),
            ],
        ),
        (
            "events",
            &[
                concat!(
                    "851b17979cfe362a00004a090909090909090909098200818a018301020366633066666565f54a07",
                    "07070707070707070782581d08080808080808080808080808080808080808080808080808080808",
                    "08410485f4f4f4f5f4048182190bb8183c8b19138800000000000000000000898a01830102036663",
                    "3066666565f54a0707070707070707070782581d0808080808080808080808080808080808080808",
                    "080808080808080808410485f4f4f4f5f4048182190bb8183c8b1913880000000000000000000084",
                    "020101038282008a4a00000000000000000101634943500819271082581d04040404040404040404",
                    "040404040404040404040404040404040404044000f48200805820ababababababababababababab",
                    "ababababababababababababababababababab814a0000000000000000010182018b4a0000000000",
                    "000001010165636b42544308192711f600f5820180f6814a00000000000000000101820281028182",
                    "008c0001190bb8183cc24d01000000000000000000000001201a075bcd15c25820ffffffffffffff",
                    "fffffffffffffffffffffffffffffffffffffffffffffffffac25107000000000000000000000000",
                    "000000001a000f4240c250ffffffffffffffffffffffffffffffff00828300383b841a075bcd151a",
                    "075bcd15c2581a0300000000000000000000000000000000000000000000000000098300183c841a",
                    "075bcd153a075bcd14c2581a03000000000000000000000000000000000000000000000000000981",
                    "82008982581d02020202020202020202020202020202020202020202020202020202025820030303",
                    "030303030303030303030303030303030303030303030303030303030300383b183c1a075bcd15c2",
                    "510b00000000000000000000000000000000c25820ffffffffffffffffffffffffffffffffffffff",
                    "ffffffffffffffffffffffffff0c008283824a0101010101010101010140001a000f42408382581d",
                    "02020202020202020202020202020202020202020202020202020202025820030303030303030303",
                    "030303030303030303030303030303030303030303030301c250ffffffffffffffffffffffffffff",
                    "ffff8182011902ee8382008d0000820081824a0101010101010101010140820081824a0101010101",
                    "01010101014019138819271050535741504943445000000000000000071b17979cfe362a00008202",
                    "80008200811b17979cfe362a000001f482018e010082018182581d02020202020202020202020202",
                    "02020202020202020202020202020202582003030303030303030303030303030303030303030303",
                    "03030303030303030303820081824a0101010101010101010140191388f650535741504943445800",
                    "000000000000011b17979cfe362a0000820480008201811b17979cfe362a000102f56c5379735472",
                    "616e7369656e7482028d020182018182581d02020202020202020202020202020202020202020202",
                    "02020202020202582003030303030303030303030303030303030303030303030303030303030303",
                    "0382018019138819271050535741504943445000000000000000071b17979cfe362a000082078000",
                    "8202811bffffffffffffffff01f45820000000000000000000000000000000000000000000000000",
                    "0000000000000000",
                ),
                concat!(
                    "851b17979cfe362a00004a09090909090909090909820182830102036361626389f6f68080808080",
                    "808058202f3e2f1768f605625adfeffe84087efcb24a267da26ee4ec69bce6d214a1ff25",
                ),
                concat!(
                    "851b17979cfe362a00004a09090909090909090909820289004a0000000000000000010163494350",
                    "0819271082581d040404040404040404040404040404040404040404040404040404040440820080",
                    "814a000000000000000001015820abababababababababababababababababababababababababab",
                    "abababababab89f6f6808080808080805820c5bc1e68910544782abb9cf35637737bf28a457d8e9a",
                    "562804401d7377d18a5f",
                ),
                concat!(
                    "851b17979cfe362a00004a0909090909090909090982038219271018c889f6f68080808080808058",
                    "20dc84e5346ca7c924ce06fd8b57d9464b83a8d9be6ec6322becc3672d15e75125",
                ),
                concat!(
                    "851b17979cfe362a00004a090909090909090909098204818b000000000000000000000089f6f680",
                    "80808080808058201b1728e1fbe54dc98a80058fd1e99fd1992af709db6ce7d505273af4cd7a7b59",
                ),
                concat!(
                    "851b17979cfe362a00004a0909090909090909090982058282018085f4f4f4f4f589f6f680808080",
                    "8080805820fd25bb819fbefe5ac3dd5898a01bc4169448d45a511c12e0090f51db05105915",
                ),
                concat!(
                    "851b17979cfe362a00004a090909090909090909098206818241044089f6f6808080808080805820",
                    "30f2af16eb964dfb03e795866bfd8d40724fcb237321ea950028123130bc3346",
                ),
                concat!(
                    "851b17979cfe362a00004a090909090909090909098207810489f6f680808080808080582003e585",
                    "2cb5817a2dcb20125cf6b74c0a41f8d911e4d0d1639a193352e358d3c4",
                ),
                concat!(
                    "851b17979cfe362a00004a09090909090909090909820887000001190bb8183cc24d010000000000",
                    "000000000000000089f6f68080808080808058202d24535a4671a1d2d8579b50840ceb102894e1b3",
                    "621684c3d7b1bdf47195303d",
                ),
                concat!(
                    "851b17979cfe362a00004a090909090909090909098209880000824a010101010101010101014019",
                    "138882028050535741504943445000000000000000071b17979cfe362a00008203816a537973556e",
                    "6b6e6f776e89f6f68080808080808058204b2311bf4b16b3af6acd177c779bde90f2575e1c1c8811",
                    "50b304ea2098818882",
                ),
                concat!(
                    "851b17979cfe362a00004a09090909090909090909820a860101824a010101010101010101014082",
                    "581d0202020202020202020202020202020202020202020202020202020202582003030303030303",
                    "030303030303030303030303030303030303030303030303031903de0a89f6f68080808080808058",
                    "209a9ae8c0fa6c4f821c15ed81d6121a13e363110d46ef5c3fe16468be5cff27f1",
                ),
                concat!(
                    "851b17979cfe362a00004a09090909090909090909820c818c824a01010101010101010101408201",
                    "8082018000011a000f42401a000dbba01a0010c8e0828b00f51a000f42401a000f1b301908ca1902",
                    "eec24d010000000000000000000000003a000d89e7c250ffffffffffffffffffffffffffffffff03",
                    "028b01f41a000f42401a000f1b301908ca1902eec24d010000000000000000000000003a000d89e7",
                    "c250ffffffffffffffffffffffffffffffff03028201850582581d02020202020202020202020202",
                    "02020202020202020202020202020202582003030303030303030303030303030303030303030303",
                    "03030303030303030303011903e80a820083824a010101010101010101014000018500824a010101",
                    "01010101010101401a0010c8e050efefefefefefefefefefefefefefefef184d89f6f6808182008c",
                    "0001190bb8183cc24d01000000000000000000000001183d1a075bcd15c25820ffffffffffffffff",
                    "fffffffffffffffffffffffffffffffffffffffffffffffac2510700000000000000000000000000",
                    "0000001a000f4240c250ffffffffffffffffffffffffffffffff0080808183824a01010101010101",
                    "01010140001a000f3e58808058201a24fa5002e0c4f3a949cd560cd7888f05797cf0af3b943a35aa",
                    "7ebfd8f8bb70",
                ),
                concat!(
                    "851b17979cfe362a00004a09090909090909090909820d819200f582581d02020202020202020202",
                    "02020202020202020202020202020202020202582003030303030303030303030303030303030303",
                    "03030303030303030303030303824a010101010101010101014082008000383b183c1a075bcd151a",
                    "075bcd150a186400008209186381820083824a01010101010101010101400002818501824a010101",
                    "01010101010101401a0010c8e050efefefefefefefefefefefefefefefef184d820b186689f6f680",
                    "80808080808058209e08d143cbfea474e1dd98dafc661b84d4f4c7f43f0677bdfde7170638ef969c",
                ),
                concat!(
                    "851b17979cfe362a00004a09090909090909090909820e818e0082581d0202020202020202020202",
                    "02020202020202020202020202020202020258200303030303030303030303030303030303030303",
                    "03030303030303030303030300383b183c0500f501020304820000828201850682581d0202020202",
                    "02020202020202020202020202020202020202020202020258200303030303030303030303030303",
                    "030303030303030303030303030303030303011903e80a820083824a010101010101010101014000",
                    "0789f6f6808080808080805820393c60310d996de3552ef0e663e8c20b4004fdc62cafeeec2898a2",
                    "ca42096a98",
                ),
                concat!(
                    "851b17979cfe362a00004a09090909090909090909820f81880082581d0202020202020202020202",
                    "02020202020202020202020202020202020258200303030303030303030303030303030303030303",
                    "03030303030303030303030300383b183c0304818201850882581d02020202020202020202020202",
                    "02020202020202020202020202020202582003030303030303030303030303030303030303030303",
                    "03030303030303030303011903e80a89f6f6808080808080805820ee3d51cba38d76f535f9dc063a",
                    "22603ecad727f58628acffcdfe409e30371764",
                ),
                concat!(
                    "851b17979cfe362a00004a09090909090909090909821083051a000c6539f589f6f6808080808080",
                    "805820ea683b318c77f71c16c72a33d94f413593c86f1ea1d857775cc37411069803d7",
                ),
                concat!(
                    "851b17979cfe362a00004a09090909090909090909821182068200818201818202810089f6f68080",
                    "80808080805820fe600a981fa7cf95a2d3709f9410e01b187a4b4f2f681db3b459a6c87ea132cd",
                ),
                concat!(
                    "851b17979cfe362a00004a0909090909090909090982128307028200810989f6f680808080808080",
                    "58205ff1d22b541a5ad47f3ff3b72902d77171c9f211f513ecf0157e03579d6ac6ab",
                ),
                concat!(
                    "851b17979cfe362a00004a09090909090909090909821383088201801b17979cfe362a000089f6f6",
                    "80808080808080582096b0dfc5761168763d5a21326e8ad32457a3f7194144e1d9f40bcf35519632",
                    "25",
                ),
                concat!(
                    "851b17979cfe362a00004a090909090909090909098214810989f6f68080808080808058209b8209",
                    "6f76bf819a398dc98ff78cfea01f0c0beae664aa87fd8af970a8325125",
                ),
                concat!(
                    "851b17979cfe362a00004a0909090909090909090982158409f5184d8301020389f6f68080808080",
                    "808058205781805f92e9631c3116a0d3615a15fc0dd1d76cc029d2546f0e853493f8fb67",
                ),
                concat!(
                    "851b17979cfe362a00004a09090909090909090909821684010a1482018089f6f680808080808080",
                    "582051cdb4f18713558385eb9e0b142e0f682272b779511097827cb22885ca92971d",
                ),
                concat!(
                    "851b17979cfe362a00004a0909090909090909090982178501c250ffffffffffffffffffffffffff",
                    "ffffff82581d02020202020202020202020202020202020202020202020202020202025820030303",
                    "0303030303030303030303030303030303030303030303030303030303020a89f6f6808080808080",
                    "80582083bbb3476670c3f01498fdf0ff5fd2cc3e7a4877c15122d0b9df67fc53a31dd3",
                ),
                concat!(
                    "851b17979cfe362a00004a090909090909090909098218188301f582018089f6f680808080808080",
                    "582033c7cf92a6f6add4e5b52f376dfd9f3ed8a224eec33a606c166f5ad4b4d947f4",
                ),
                concat!(
                    "851b17979cfe362a00004a09090909090909090909821819848203808201820104828201850c8258",
                    "1d020202020202020202020202020202020202020202020202020202020258200303030303030303",
                    "030303030303030303030303030303030303030303030303011903e80a820083824a010101010101",
                    "01010101400003818501824a01010101010101010101401a0010c8e050efefefefefefefefefefef",
                    "efefefefef184d89f6f6808080808080805820eb103961b51d9d61bd430f2b53973837222ddc12a2",
                    "4dc2cac208b7a3bb97083c",
                ),
                concat!(
                    "851b17979cfe362a00004a0909090909090909090982181a850182581d0202020202020202020202",
                    "02020202020202020202020202020202020258200303030303030303030303030303030303030303",
                    "030303030303030303030303c250ffffffffffffffffffffffffffffffff50ababababababababab",
                    "ababababababab1a000c653989f6f6808080808080805820e4d33674b165eb614cc5a5cd2395149f",
                    "f1db5e9bde4ad4cf3dd7cdc07c582552",
                ),
            ],
        ),
        (
            "waiting deposits",
            &[
                concat!(
                    "0000000000000000 83860182581d020202020202020202020202020202020202020202020202020",
                    "20202025820030303030303030303030303030303030303030303030303030303030303030319138",
                    "882038050535741504943445000000000000000001b17979cfe362a00001b17979cfe362a00000a",
                ),
                concat!(
                    "0000000000000001 82860182581d020202020202020202020202020202020202020202020202020",
                    "20202025820030303030303030303030303030303030303030303030303030303030303030319138",
                    "882038050535741504943445000000000000000011b17979cfe362a00011b17979cfe362a0001",
                ),
            ],
        ),
        (
            "deposit attempts",
            &[
                "0000000000000002",
            ],
        ),
    ];

    /// A fixed sample of every stored type, written by the code that stores it, gives the
    /// pinned bytes. A canister upgraded to code that stores another format reads the old
    /// rows wrongly unless the layout version is bumped and a migration rewrites them.
    #[test]
    fn every_stored_format_is_pinned() {
        assert_eq!(
            LAYOUT_VERSION, PINNED_LAYOUT,
            "the pins hold the formats of layout {PINNED_LAYOUT}: pin the new layout's formats"
        );
        let stored = stored();
        let pinned: Vec<(&str, Vec<String>)> = PINNED
            .iter()
            .map(|(name, rows)| (*name, rows.iter().map(|row| (*row).to_owned()).collect()))
            .collect();
        let changed: Vec<String> = stored
            .iter()
            .filter(|structure| !pinned.contains(structure))
            .map(|(name, rows)| format!("{name}: {rows:#?}"))
            .collect();
        assert!(
            changed.is_empty(),
            "{FORMAT_CHANGED}\n{}",
            changed.join("\n")
        );
        assert_eq!(stored.len(), pinned.len(), "{FORMAT_CHANGED}");
    }
}

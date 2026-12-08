use alloy_primitives::U256;
use candid::Principal;
use ic_stable_structures::memory_manager::MemoryManager;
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
        kind: TransferKind::Pull {
            from: Account::new(Principal::anonymous(), None),
        },
        owner,
        gross: 5,
        amount: 5,
        fee: None,
        memo: [0; 16],
        created_at_time: 0,
        purpose: Purpose::Deposit,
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

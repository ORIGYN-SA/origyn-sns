//! The public surface used the way the canister uses it. Every call writes through an
//! overlay, its changes go into an event, the event is encoded and chained, and only then is
//! the state changed. The stored log then rebuilds the same state, row for row.

use alloy_primitives::U256;
use candid::Principal;
use swapic_dex_core::events::{
    self, DesiredAmounts, Event, EventKind, LiquidityAdded, Minimums, Source, GENESIS_PARENT,
};
use swapic_dex_core::invariants;
use swapic_dex_core::journal::{
    on_reply, LedgerReply, Owner, Purpose, RecordStart, Settlement, TransferRecord,
};
use swapic_dex_core::replay::{self, ChainError};
use swapic_dex_core::route::{self, PathKey, RouteRequest};
use swapic_dex_core::store::{apply, MemStore, Overlay, Snapshot, Store};
use swapic_dex_core::types::{
    Account, BuildVersion, Config, EventId, Fee, FeeTier, LedgerKind, PoolId, PoolKey, PoolState,
    PositionState, TickInfo, TickSpacing, TokenId, TokenInfo,
};

const START: u64 = 1_700_000_000_000_000_000;

/// The live state and its stored log.
#[derive(Default)]
struct Dex {
    live: MemStore,
    blocks: Vec<Vec<u8>>,
    tip: [u8; 32],
}

impl Dex {
    /// One call: write through an overlay, record the changes in an event, store the event,
    /// then apply the changes.
    fn call(&mut self, kind: EventKind, write: impl FnOnce(&mut Overlay<'_, MemStore>)) {
        let mut overlay = Overlay::new(&self.live);
        write(&mut overlay);
        let event = Event {
            time: START + u64::try_from(self.blocks.len()).unwrap(),
            caller: Principal::from_slice(&[7; 29]),
            kind,
            changes: overlay.into_changes(),
            parent_hash: self.tip,
        };
        let bytes = events::encode(&event).unwrap();
        apply(&mut self.live, &event.changes).unwrap();
        self.tip = events::hash(&bytes);
        self.blocks.push(bytes);
    }
}

fn ledger(byte: u8) -> Principal {
    Principal::from_slice(&[byte; 10])
}

fn token(ledger: Principal, approved_event: u64) -> TokenInfo {
    TokenInfo {
        ledger,
        symbol: "TKN".to_owned(),
        decimals: 8,
        fee: 10,
        minting_account: None,
        approved_event: EventId(approved_event),
        paused: false,
        ledger_kind: LedgerKind::Dfinity,
        ledger_module_hash: None,
        ledger_controllers: Vec::new(),
        paused_by: None,
    }
}

fn tick_info(net: i128) -> TickInfo {
    TickInfo {
        liquidity_gross: net.unsigned_abs(),
        liquidity_net: net,
        fee_growth_outside0_x128: U256::ZERO,
        fee_growth_outside1_x128: U256::ZERO,
    }
}

/// Installs the DEX, approves two tokens, creates a pool, takes a deposit and opens a
/// position, each as one event.
fn scenario() -> (Dex, Account) {
    let mut dex = Dex::default();
    let fee = Fee::new(3_000).unwrap();
    let spacing = TickSpacing::new(60).unwrap();
    let config = Config {
        version: BuildVersion {
            major: 1,
            minor: 0,
            patch: 0,
        },
        fee_tiers: vec![FeeTier {
            fee,
            tick_spacing: spacing,
        }],
        ..Config::default()
    };
    dex.call(
        EventKind::Installed {
            config: config.clone(),
        },
        |o| o.set_config(config),
    );
    for (byte, event) in [(1, 1), (2, 2)] {
        let info = token(ledger(byte), event);
        let kind = EventKind::TokenApproved {
            token: TokenId(u32::from(byte) - 1),
            ledger: info.ledger,
            symbol: info.symbol.clone(),
            decimals: info.decimals,
            fee: info.fee,
            minting_account: None,
            ledger_kind: info.ledger_kind,
            ledger_controllers: Vec::new(),
            ledger_module_hash: None,
        };
        dex.call(kind, |o| {
            let id = o.alloc_token_id().unwrap();
            o.set_token(id, info);
        });
    }
    let key = PoolKey::sorted((TokenId(0), ledger(1)), (TokenId(1), ledger(2)), fee).unwrap();
    let pool = PoolState {
        token0: key.token0,
        token1: key.token1,
        fee,
        tick_spacing: spacing,
        sqrt_price_x96: U256::ONE << 96,
        tick: 0,
        liquidity: 0,
        fee_growth_global0_x128: U256::ZERO,
        fee_growth_global1_x128: U256::ZERO,
        reserve0: 0,
        reserve1: 0,
        created_event: EventId(3),
    };
    let created = EventKind::PoolCreated {
        pool: PoolId(0),
        token0: pool.token0,
        token1: pool.token1,
        fee,
        tick_spacing: spacing,
        sqrt_price_x96: pool.sqrt_price_x96,
        tick: 0,
    };
    dex.call(created, |o| {
        let id = o.alloc_pool_id().unwrap();
        o.set_pool(id, pool);
    });
    let alice = Account::new(Principal::from_slice(&[9; 29]), Some([1; 32]));
    let mut record = None;
    let lost = LedgerReply::Unknown {
        message: swapic_dex_core::journal::ErrorText::new("SysUnknown"),
    };
    let started = EventKind::DepositStarted {
        transfer: swapic_dex_core::types::TransferId(0),
        token: TokenId(0),
        from: alice,
        amount: 1_000,
        purpose: Purpose::Deposit,
        memo: swapic_dex_core::journal::memo(swapic_dex_core::types::TransferId(0)),
        created_at_time: START,
        reply: lost,
    };
    dex.call(started, |o| {
        let id = o.alloc_transfer_id().unwrap();
        let start = RecordStart {
            purpose: Purpose::Deposit,
            event: swapic_dex_core::types::EventId(0),
            now: START,
        };
        let deposit = TransferRecord::deposit(id, TokenId(0), alice, 1_000, start).unwrap();
        o.set_transfer(id, Some(deposit.clone()));
        record = Some(deposit);
    });
    let record = record.unwrap();
    let reply = LedgerReply::Executed { block_index: 42 };
    let Settlement::Settled {
        block_index,
        duplicate,
    } = on_reply(&record, LedgerKind::Dfinity, &reply, START)
    else {
        panic!("an executed deposit settles");
    };
    let credit = record.closing_credit(true).unwrap().unwrap();
    let settled = EventKind::TransferSettled {
        transfer: record.id,
        block_index,
        duplicate,
    };
    dex.call(settled, |o| {
        o.set_transfer(record.id, None);
        assert_eq!(credit.owner, Owner::Account(alice));
        o.add_balance(&alice, credit.token, credit.amount).unwrap();
    });
    let added = LiquidityAdded {
        position: swapic_dex_core::types::PositionId(0),
        opened: true,
        owner: alice,
        from: alice,
        source: Source::DexBalance,
        pool: PoolId(0),
        tick_lower: -60,
        tick_upper: 60,
        liquidity_added: 7,
        liquidity_after: 7,
        amount0: 400,
        amount1: 0,
        fees_owed0: 0,
        fees_owed1: 0,
        minimums: Minimums::default(),
        returned: Vec::new(),
        deposits: Vec::new(),
        desired: DesiredAmounts::default(),
    };
    dex.call(EventKind::LiquidityAdded(Box::new(added)), |o| {
        o.sub_balance(&alice, TokenId(0), 400).unwrap();
        o.set_tick(PoolId(0), -60, Some(tick_info(7)));
        o.set_tick(PoolId(0), 60, Some(tick_info(-7)));
        let id = o.alloc_position_id().unwrap();
        let position = PositionState {
            owner: alice,
            pool: PoolId(0),
            tick_lower: -60,
            tick_upper: 60,
            liquidity: 7,
            fee_growth_inside0_last_x128: U256::ZERO,
            fee_growth_inside1_last_x128: U256::ZERO,
            tokens_owed0: 0,
            tokens_owed1: 0,
        };
        o.set_position(id, Some(position));
        let pool = PoolState {
            liquidity: 7,
            reserve0: 400,
            ..o.pool(PoolId(0)).unwrap()
        };
        o.set_pool(PoolId(0), pool);
    });
    (dex, alice)
}

#[test]
fn the_log_rebuilds_the_live_state() {
    let (dex, alice) = scenario();
    assert_eq!(dex.live.balance(&alice, TokenId(0)), 600);
    assert_eq!(dex.live.bitmap_word(PoolId(0), -1), U256::ONE << 255);
    assert_eq!(invariants::check(&dex.live), Vec::new());
    replay::verify_chain(&dex.blocks, GENESIS_PARENT, dex.tip).unwrap();
    let events: Vec<Event> = dex
        .blocks
        .iter()
        .map(|bytes| events::decode(bytes).unwrap())
        .collect();
    let rebuilt = replay::rebuild(events).unwrap();
    assert!(replay::diff(&rebuilt, &dex.live).is_empty());
    assert_eq!(rebuilt, dex.live);
}

/// What the canister's test-only state dump returns, decoded the way its tests decode it:
/// the dump equals the state the log rebuilds and keeps every invariant.
#[test]
fn a_state_dump_matches_the_rebuilt_state() {
    let (dex, _) = scenario();
    let dump = Snapshot::of(&dex.live).encode();
    let snapshot = Snapshot::decode(&dump).unwrap();
    let events: Vec<Event> = dex
        .blocks
        .iter()
        .map(|bytes| events::decode(bytes).unwrap())
        .collect();
    let rebuilt = replay::rebuild(events).unwrap();
    assert!(replay::diff(&snapshot, &rebuilt).is_empty());
    assert_eq!(invariants::check(&snapshot), Vec::new());
}

#[test]
fn a_changed_stored_event_is_found() {
    let (dex, _) = scenario();
    // Event 5 credits the deposit. A changed time still decodes, but event 6 no longer links
    // to it. The time is the 8 bytes after `85 1b`.
    let mut blocks = dex.blocks.clone();
    blocks[5][9] ^= 0x01;
    assert!(events::decode(&blocks[5]).is_ok());
    assert_eq!(
        replay::verify_chain(&blocks, GENESIS_PARENT, dex.tip),
        Err(ChainError::BrokenLink { index: 6 })
    );
    // A changed parent hash (the last field) breaks the link of event 5 itself.
    let mut blocks = dex.blocks.clone();
    let last = blocks[5].len() - 1;
    blocks[5][last] ^= 0x01;
    assert_eq!(
        replay::verify_chain(&blocks, GENESIS_PARENT, dex.tip),
        Err(ChainError::BrokenLink { index: 5 })
    );
}

#[test]
fn a_route_is_checked_against_the_live_state() {
    let (dex, _) = scenario();
    let request = RouteRequest::ExactInput {
        token_in: ledger(2),
        path: vec![PathKey {
            intermediary_token: ledger(1),
            fee: 3_000,
        }],
    };
    let route = route::validate(&request, &dex.live).unwrap();
    assert_eq!(
        (route.token_in(), route.token_out()),
        (TokenId(1), TokenId(0))
    );
    assert_eq!(route.hops()[0].pool, PoolId(0));
    assert!(!route.hops()[0].zero_for_one);
}

#[cfg(feature = "store-suite")]
#[test]
fn mem_store_passes_the_exported_suite() {
    assert_eq!(
        swapic_dex_core::store::suite::run(MemStore::default),
        Ok(())
    );
}

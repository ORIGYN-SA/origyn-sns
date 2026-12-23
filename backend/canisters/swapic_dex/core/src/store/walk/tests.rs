use std::cell::RefCell;
use std::collections::BTreeSet;

use alloy_primitives::U256;
use candid::Principal;
use proptest::prelude::*;

use super::*;
use crate::events::{DepositReceipt, Source};
use crate::journal::TransferRecord;
use crate::math::tick_math::{MAX_TICK, MIN_TICK};
use crate::ops::{self, Commit, CreatePoolArgs, Destination, SwapArgs};
use crate::pool;
use crate::route::{self, PathKey, RouteRequest, ValidatedRoute};
use crate::store::testing::{account, fee, ledger, spacing, tick_info, token_info, NOW};
use crate::store::{apply, tick_bit, Changes, MemStore, Overlay, StoreMut};
use crate::types::{
    Account, Config, EventId, FeeTier, IdCounters, Limits, PoolKey, PoolState, PositionId,
    PositionState, TokenId, TokenInfo, TransferId,
};

/// How `Counting` answers `tick_rows`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ranges {
    /// Reads by key only, as the trait's default.
    Off,
    /// The rows the range asks for.
    On,
    /// A wrong store: every range starts at the pool's lowest row, whatever it asks.
    FromPoolStart,
}

/// A store that names every read it serves: `tick_rows` for a range opened, `range row` for
/// each row a range reads.
struct Counting {
    inner: MemStore,
    ranges: Ranges,
    reads: RefCell<Vec<&'static str>>,
}

impl Counting {
    fn new(inner: MemStore, ranges: Ranges) -> Self {
        Self {
            inner,
            ranges,
            reads: RefCell::default(),
        }
    }

    fn read(&self, name: &'static str) {
        self.reads.borrow_mut().push(name);
    }

    /// The reads since the last call.
    fn take(&self) -> Vec<&'static str> {
        self.reads.take()
    }

    /// The reads of tick rows since the last call: by key, ranges opened, rows of ranges.
    fn tick_reads(&self) -> [usize; 3] {
        let reads = self.take();
        ["tick", "tick_rows", "range row"]
            .map(|name| reads.iter().filter(|read| **read == name).count())
    }
}

impl Store for Counting {
    fn config(&self) -> Config {
        self.read("config");
        self.inner.config()
    }
    fn counters(&self) -> IdCounters {
        self.read("counters");
        self.inner.counters()
    }
    fn token(&self, id: TokenId) -> Option<TokenInfo> {
        self.read("token");
        self.inner.token(id)
    }
    fn token_by_ledger(&self, ledger: &Principal) -> Option<TokenId> {
        self.read("token_by_ledger");
        self.inner.token_by_ledger(ledger)
    }
    fn pool(&self, id: PoolId) -> Option<PoolState> {
        self.read("pool");
        self.inner.pool(id)
    }
    fn pool_by_key(&self, key: &PoolKey) -> Option<PoolId> {
        self.read("pool_by_key");
        self.inner.pool_by_key(key)
    }
    fn tick(&self, pool: PoolId, tick: i32) -> Option<TickInfo> {
        self.read("tick");
        self.inner.tick(pool, tick)
    }
    fn bitmap_word(&self, pool: PoolId, word: i16) -> U256 {
        self.read("bitmap_word");
        self.inner.bitmap_word(pool, word)
    }
    fn position(&self, id: PositionId) -> Option<PositionState> {
        self.read("position");
        self.inner.position(id)
    }
    fn balance(&self, account: &Account, token: TokenId) -> u128 {
        self.read("balance");
        self.inner.balance(account, token)
    }
    fn protocol_fees(&self, token: TokenId) -> u128 {
        self.read("protocol_fees");
        self.inner.protocol_fees(token)
    }
    fn transfer(&self, id: TransferId) -> Option<TransferRecord> {
        self.read("transfer");
        self.inner.transfer(id)
    }
    fn tick_rows(&self, pool: PoolId, from: i32, to: i32) -> Option<TickRows<'_>> {
        let from = match self.ranges {
            Ranges::Off => return None,
            Ranges::On => from,
            Ranges::FromPoolStart => i32::MIN,
        };
        self.read("tick_rows");
        let rows = self.inner.tick_rows(pool, from, to)?;
        Some(Box::new(rows.inspect(move |_| self.read("range row"))))
    }
}

impl StoreMut for Counting {
    fn write_config(&mut self, config: Config) {
        self.inner.write_config(config);
    }
    fn write_counters(&mut self, counters: IdCounters) {
        self.inner.write_counters(counters);
    }
    fn write_token(&mut self, id: TokenId, token: TokenInfo) {
        self.inner.write_token(id, token);
    }
    fn write_pool(&mut self, id: PoolId, pool: PoolState) {
        self.inner.write_pool(id, pool);
    }
    fn write_tick(&mut self, pool: PoolId, tick: i32, info: Option<TickInfo>) {
        self.inner.write_tick(pool, tick, info);
    }
    fn write_word(&mut self, pool: PoolId, word: i16, value: U256) {
        self.inner.write_word(pool, word, value);
    }
    fn write_position(&mut self, id: PositionId, position: Option<PositionState>) {
        self.inner.write_position(id, position);
    }
    fn write_balance(&mut self, account: Account, token: TokenId, amount: u128) {
        self.inner.write_balance(account, token, amount);
    }
    fn write_protocol_fees(&mut self, token: TokenId, amount: u128) {
        self.inner.write_protocol_fees(token, amount);
    }
    fn write_transfer(&mut self, id: TransferId, record: Option<TransferRecord>) {
        self.inner.write_transfer(id, record);
    }
}

/// A store holding tick rows at `ticks` of `pool`, and no pool rows: walks read only ticks.
fn rows_at(rows: impl IntoIterator<Item = (u32, i32)>) -> MemStore {
    let mut store = MemStore::default();
    for (pool, tick) in rows {
        store.write_tick(PoolId(pool), tick, Some(tick_info(tick.to_le_bytes()[0])));
    }
    store
}

/// Ticks at the edges of the stored range and of i32, and near zero.
fn walk_tick() -> impl Strategy<Value = i32> {
    prop_oneof![
        1 => prop::sample::select(vec![
            i32::MIN,
            i32::MIN + 1,
            MIN_TICK,
            MIN_TICK + 1,
            -1,
            0,
            1,
            MAX_TICK - 1,
            MAX_TICK,
            i32::MAX - 1,
            i32::MAX,
        ]),
        3 => -40..40i32,
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// A walk answers every ask, in any order and in either direction, with the row a read by
    /// key gives, also next to the rows of the pools on either side. Asks that only move in
    /// the walk's direction never read by key.
    #[test]
    fn a_walk_answers_every_ask_as_a_read_by_key(
        rows in prop::collection::vec((0..3u32, walk_tick()), 0..40),
        asks in prop::collection::vec(walk_tick(), 0..40),
        pool in 0..3u32,
        upward in any::<bool>(),
    ) {
        let store = Counting::new(rows_at(rows), Ranges::On);
        let pool = PoolId(pool);
        let mut walk = TickWalk::new(&store, pool, upward);
        for tick in &asks {
            prop_assert_eq!(walk.read(*tick), store.inner.tick(pool, *tick), "tick {}", tick);
        }
        let mut in_order: Vec<i32> = asks.iter().copied().collect::<BTreeSet<_>>().into_iter().collect();
        if !upward {
            in_order.reverse();
        }
        let mut walk = TickWalk::new(&store, pool, upward);
        store.take();
        for tick in &in_order {
            prop_assert_eq!(walk.read(*tick), store.inner.tick(pool, *tick), "tick {}", tick);
        }
        prop_assert_eq!(store.tick_reads()[0], 0);
    }

    /// `MemStore` reads a range in either direction as the rows of the pool between its two
    /// ends, both included, in walking order.
    #[test]
    fn a_mem_store_range_holds_the_rows_between_its_ends(
        rows in prop::collection::vec((0..3u32, walk_tick()), 0..40),
        pool in 0..3u32,
        from in walk_tick(),
        to in walk_tick(),
    ) {
        let store = rows_at(rows.iter().copied());
        let mut expected: Vec<i32> = rows
            .iter()
            .filter(|(at, tick)| *at == pool && *tick >= from.min(to) && *tick <= from.max(to))
            .map(|(_, tick)| *tick)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if from > to {
            expected.reverse();
        }
        let read: Vec<(i32, TickInfo)> = store.tick_rows(PoolId(pool), from, to).unwrap().collect();
        let by_key: Vec<(i32, TickInfo)> = expected
            .iter()
            .map(|tick| (*tick, store.tick(PoolId(pool), *tick).unwrap()))
            .collect();
        prop_assert_eq!(read, by_key);
    }
}

/// A store without range reads answers every ask by key; the walk asks it for a range once.
#[test]
fn a_walk_reads_by_key_from_a_store_without_ranges() {
    let store = Counting::new(rows_at([(0, 1), (0, 2)]), Ranges::Off);
    let mut walk = TickWalk::new(&store, PoolId(0), true);
    assert_eq!(walk.read(1), store.inner.tick(PoolId(0), 1));
    assert_eq!(walk.read(2), store.inner.tick(PoolId(0), 2));
    assert_eq!(walk.read(3), None);
    assert_eq!(store.tick_reads(), [3, 0, 0]);
}

/// To reach an ask the range skips at most eight rows, then opens a new range at the ask.
#[test]
fn a_walk_skips_at_most_eight_rows_then_opens_a_new_range() {
    let store = Counting::new(rows_at((0..100).map(|tick| (0, tick))), Ranges::On);
    let mut walk = TickWalk::new(&store, PoolId(0), true);
    assert_eq!(walk.read(0), store.inner.tick(PoolId(0), 0));
    assert_eq!(store.tick_reads(), [0, 1, 1]);
    // Rows 1 to 8 skipped, row 9 seen, then a new range from 50.
    assert_eq!(walk.read(50), store.inner.tick(PoolId(0), 50));
    assert_eq!(store.tick_reads(), [0, 1, 10]);
    // Within eight rows: the same range.
    assert_eq!(walk.read(55), store.inner.tick(PoolId(0), 55));
    assert_eq!(store.tick_reads(), [0, 0, 5]);
}

/// An ask the range has passed, the last ask again included, is read by key; the range goes
/// on from where it was.
#[test]
fn a_walk_reads_asks_behind_its_range_by_key() {
    let store = Counting::new(rows_at((0..20).map(|tick| (0, tick))), Ranges::On);
    let mut walk = TickWalk::new(&store, PoolId(0), false);
    assert_eq!(walk.read(10), store.inner.tick(PoolId(0), 10));
    assert_eq!(store.tick_reads(), [0, 1, 1]);
    for behind in [15, 10] {
        assert_eq!(walk.read(behind), store.inner.tick(PoolId(0), behind));
        assert_eq!(store.tick_reads(), [1, 0, 0]);
    }
    assert_eq!(walk.read(7), store.inner.tick(PoolId(0), 7));
    assert_eq!(store.tick_reads(), [0, 0, 3]);
}

/// A range that gives rows before the tick it starts at cannot answer: the walk reads by key.
#[test]
fn a_walk_reads_by_key_when_a_range_gives_rows_before_its_start() {
    let store = Counting::new(
        rows_at((0..100).map(|tick| (0, tick))),
        Ranges::FromPoolStart,
    );
    let mut walk = TickWalk::new(&store, PoolId(0), true);
    assert_eq!(walk.read(50), store.inner.tick(PoolId(0), 50));
    // Eight rows skipped and one seen in the first range, one seen in the second, then the
    // read by key.
    assert_eq!(store.tick_reads(), [1, 2, 10]);
}

/// A pool of spacing 1 at tick 0 between tokens 0 and 1 (ledgers 1 and 2), with the
/// positions `[k, k + half]` for `k` in `0..half`, so every tick from 0 to `2 * half - 1` has a
/// row; `account(1)` holds token 1 in its DEX balance.
fn ladder(half: i32) -> (MemStore, ValidatedRoute) {
    let mut store = MemStore::default();
    let mut ov = Overlay::new(&store);
    ov.set_config(Config {
        fee_tiers: vec![FeeTier {
            fee: fee(500),
            tick_spacing: spacing(1),
        }],
        limits: Limits {
            max_swap_steps: 5_000,
            ..Limits::default()
        },
        ..Config::default()
    });
    for index in 1..=2 {
        let id = ov.alloc_token_id().unwrap();
        ov.set_token(id, token_info(ledger(index)));
    }
    let args = CreatePoolArgs {
        token0: ledger(1),
        token1: ledger(2),
        fee: 500,
        sqrt_price_x96: U256::ONE << 96,
    };
    let pool = ops::create_pool(&mut ov, &args, commit()).unwrap().pool;
    for k in 0..half {
        pool::open_position(&mut ov, account(0), pool, k, k + half, 1_000_000_000).unwrap();
    }
    ov.add_balance(&account(1), TokenId(1), 1 << 100).unwrap();
    let changes = ov.into_changes();
    apply(&mut store, &changes).unwrap();
    // Token 1 in, token 0 out: the price rises up the ladder.
    let request = RouteRequest::ExactInput {
        token_in: ledger(2),
        path: vec![PathKey {
            intermediary_token: ledger(1),
            fee: 500,
        }],
    };
    let route = route::validate(&request, &store).unwrap();
    (store, route)
}

fn commit() -> Commit {
    Commit {
        now: NOW,
        event: EventId(0),
    }
}

/// The ladder swap of `amount`, from `account(1)`'s DEX balance or wallet.
fn swap_args(source: Source, amount: u128) -> SwapArgs {
    let deposit = (source == Source::Wallet).then_some(DepositReceipt {
        token: TokenId(1),
        from: account(1),
        amount,
        memo: [0; 16],
        block_index: 0,
    });
    SwapArgs {
        from: account(1),
        source,
        to: Destination::DexBalance(account(1)),
        amount,
        limit: 0,
        deadline: None,
        deposit,
    }
}

/// What a swap up the ladder crosses: 2,000,000 of token 1 crosses a few ticks.
const AMOUNT: u128 = 2_000_000;

/// One build of a swap, as the swap flow builds it: the core swap on an overlay, then its
/// changes. Returns the changes and the reads of tick rows it made.
fn build(store: &Counting, route: &ValidatedRoute, args: &SwapArgs) -> (Changes, [usize; 3]) {
    store.take();
    let mut ov = Overlay::new(store);
    ops::swap(&mut ov, route, args, commit()).unwrap();
    let changes = ov.into_changes();
    (changes, store.tick_reads())
}

/// Each crossed tick's row is read once per build, through the build's range, and once more
/// by the commit's check, through its range; no tick row is read by key.
///
/// Before the overlay kept the rows it read and read them through a range, a swap read each
/// crossed tick's row by key three times a build (to cross it, to know whether the base had
/// it when the crossing wrote it, and to compare it in `into_changes`) and once in the
/// commit's check: four reads by key a crossed tick from the DEX balance, seven from a wallet,
/// whose swap then built twice (a dry run before the deposit and the build after it). Now a
/// build reads each crossed tick once, as one row of a range, and no row by key. A wallet
/// swap now deposits before any math and builds once, like a DEX balance swap; its case here
/// still builds twice, to show that a second build on the same store reads the same.
#[test]
fn eff_crossed_tick_reads_each_row_once() {
    let (base, route) = ladder(50);
    for (source, builds) in [(Source::DexBalance, 1), (Source::Wallet, 2)] {
        let mut store = Counting::new(base.clone(), Ranges::On);
        let args = swap_args(source, AMOUNT);
        let mut changes = Changes::default();
        for _ in 0..builds {
            let (built, reads) = build(&store, &route, &args);
            let crossed = built.ticks.len();
            assert!(crossed >= 5, "{crossed} ticks crossed");
            // By key, ranges opened, rows of ranges.
            assert_eq!(reads, [0, 1, crossed], "{source:?}");
            changes = built;
        }
        store.take();
        apply(&mut store, &changes).unwrap();
        assert_eq!(
            store.tick_reads(),
            [0, 1, changes.ticks.len()],
            "{source:?}"
        );
    }
}

/// In two builds of a wallet swap on the same store, a read of a tick after the overlay wrote
/// it gives the written row, never the base row the overlay kept: every crossed tick reads
/// its crossed row, a later write reads back, and a deleted tick reads as absent with its
/// bitmap bit off, though the base word was read before.
#[test]
fn eff_overlay_reads_its_own_write() {
    let (base, route) = ladder(50);
    let store = Counting::new(base, Ranges::On);
    let args = swap_args(Source::Wallet, AMOUNT);
    let pool = route.hops()[0].pool;
    for _ in 0..2 {
        let mut ov = Overlay::new(&store);
        ops::swap(&mut ov, &route, &args, commit()).unwrap();
        let crossed: Vec<i32> = (0..100)
            .filter(|tick| ov.tick(pool, *tick) != store.inner.tick(pool, *tick))
            .collect();
        let tick_after = ov.pool(pool).unwrap().tick;
        assert_eq!(crossed, (1..=tick_after).collect::<Vec<_>>());
        for tick in &crossed {
            // The crossed row: the base row with the input token's outside growth flipped.
            let row = ov.tick(pool, *tick).unwrap();
            let before = store.inner.tick(pool, *tick).unwrap();
            assert_eq!(row.liquidity_net, before.liquidity_net);
            assert_ne!(
                row.fee_growth_outside1_x128,
                before.fee_growth_outside1_x128
            );
        }
        let tick = crossed[0];
        ov.set_tick(pool, tick, Some(tick_info(9)));
        assert_eq!(ov.tick(pool, tick), Some(tick_info(9)));
        let (word, bit) = tick_bit(tick, spacing(1)).unwrap();
        assert!(ov.bitmap_word(pool, word).bit(bit));
        ov.set_tick(pool, tick, None);
        assert_eq!(ov.tick(pool, tick), None);
        assert!(!ov.bitmap_word(pool, word).bit(bit));
        assert!(store.inner.bitmap_word(pool, word).bit(bit));
        let changes = ov.into_changes();
        assert!(changes.ticks.contains(&(pool, tick, None)));
    }
}

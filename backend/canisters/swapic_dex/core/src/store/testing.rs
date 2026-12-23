//! Random operations for tests. Each one writes rows through an overlay the way the engine
//! does, so `apply` accepts every `Changes` they produce.

use alloy_primitives::U256;
use candid::Principal;
use proptest::prelude::*;

use crate::journal::{
    ErrorText, LedgerReply, Owner, Purpose, RecordStart, TransferRecord, WithdrawalAmounts,
};
use crate::types::{
    Account, Config, EventId, Fee, IdCounters, LedgerKind, PauseSwitch, PoolId, PoolKey, PoolState,
    PositionId, PositionState, TickInfo, TickSpacing, TokenId, TokenInfo, TransferId,
};

use super::{apply, Changes, MemStore, Overlay, Snapshot, Store, StoreMut, StoreScan};
use crate::invariants::Scan;

pub(crate) const NOW: u64 = 1_700_000_000_000_000_000;

/// Ledger `0` has the longest principal; the others are ten bytes.
pub(crate) const LEDGERS: u8 = 5;

/// Tick indexes, times the pool's spacing. They cover several bitmap words on both sides
/// of zero and both edges of a word.
pub(crate) const TICK_INDEXES: [i32; 11] = [-600, -257, -256, -255, -1, 0, 1, 255, 256, 511, 600];

pub(crate) const TIERS: [(u32, i32); 2] = [(500, 1), (3_000, 60)];

const SWITCHES: [PauseSwitch; 5] = [
    PauseSwitch::Swaps,
    PauseSwitch::AddLiquidity,
    PauseSwitch::RemoveLiquidity,
    PauseSwitch::Deposits,
    PauseSwitch::Withdrawals,
];

pub(crate) fn ledger(index: u8) -> Principal {
    if index == 0 {
        Principal::from_slice(&[0xFF; 29])
    } else {
        Principal::from_slice(&[index; 10])
    }
}

pub(crate) fn accounts() -> [Account; 4] {
    [
        Account::new(Principal::from_slice(&[1; 10]), None),
        Account::new(Principal::from_slice(&[1; 10]), Some([1; 32])),
        Account::new(Principal::from_slice(&[0xEE; 29]), None),
        Account::new(Principal::anonymous(), Some([0xFF; 32])),
    ]
}

pub(crate) fn account(index: u8) -> Account {
    accounts()[usize::from(index) % 4]
}

pub(crate) fn fee(pips: u32) -> Fee {
    Fee::new(pips).unwrap()
}

pub(crate) fn spacing(value: i32) -> TickSpacing {
    TickSpacing::new(value).unwrap()
}

pub(crate) fn token_info(ledger: Principal) -> TokenInfo {
    TokenInfo {
        ledger,
        symbol: "TKN".to_owned(),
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

pub(crate) fn tick_info(seed: u8) -> TickInfo {
    TickInfo {
        liquidity_gross: u128::from(seed) + 1,
        liquidity_net: i128::from(seed) - 100,
        fee_growth_outside0_x128: U256::from(seed) << 200,
        fee_growth_outside1_x128: U256::from(seed),
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Op {
    ApproveToken {
        ledger: u8,
    },
    CreatePool {
        a: u8,
        b: u8,
        tier: u8,
    },
    SetTick {
        pool: u8,
        index: u8,
        info: Option<u8>,
    },
    MovePool {
        pool: u8,
        seed: u64,
    },
    OpenPosition {
        owner: u8,
        pool: u8,
        liquidity: u64,
    },
    ChangePosition {
        position: u8,
        liquidity: Option<u64>,
    },
    Credit {
        account: u8,
        token: u8,
        amount: u64,
    },
    Debit {
        account: u8,
        token: u8,
        amount: u64,
    },
    AddProtocolFees {
        token: u8,
        amount: u64,
    },
    SubProtocolFees {
        token: u8,
        amount: u64,
    },
    StartTransfer {
        owner: Option<u8>,
        token: u8,
        amount: u64,
        withdrawal: bool,
    },
    ChangeTransfer {
        transfer: u8,
        close: bool,
    },
    Pause {
        switch: u8,
    },
}

pub(crate) fn any_op() -> impl Strategy<Value = Op> {
    prop_oneof![
        2 => (0..LEDGERS).prop_map(|ledger| Op::ApproveToken { ledger }),
        2 => any::<(u8, u8, u8)>().prop_map(|(a, b, tier)| Op::CreatePool { a, b, tier }),
        6 => any::<(u8, u8, Option<u8>)>().prop_map(|(pool, index, info)| Op::SetTick { pool, index, info }),
        1 => any::<(u8, u64)>().prop_map(|(pool, seed)| Op::MovePool { pool, seed }),
        2 => any::<(u8, u8, u64)>().prop_map(|(owner, pool, liquidity)| Op::OpenPosition { owner, pool, liquidity }),
        2 => any::<(u8, Option<u64>)>().prop_map(|(position, liquidity)| Op::ChangePosition { position, liquidity }),
        3 => any::<(u8, u8, u64)>().prop_map(|(account, token, amount)| Op::Credit { account, token, amount }),
        3 => any::<(u8, u8, u64)>().prop_map(|(account, token, amount)| Op::Debit { account, token, amount }),
        1 => any::<(u8, u64)>().prop_map(|(token, amount)| Op::AddProtocolFees { token, amount }),
        1 => any::<(u8, u64)>().prop_map(|(token, amount)| Op::SubProtocolFees { token, amount }),
        2 => any::<(Option<u8>, u8, u64, bool)>()
            .prop_map(|(owner, token, amount, withdrawal)| Op::StartTransfer { owner, token, amount, withdrawal }),
        2 => any::<(u8, bool)>().prop_map(|(transfer, close)| Op::ChangeTransfer { transfer, close }),
        1 => any::<u8>().prop_map(|switch| Op::Pause { switch }),
    ]
}

fn pick_token<S: Store>(ov: &Overlay<'_, S>, token: u8) -> Option<TokenId> {
    let count = ov.counters().next_token_id.0;
    (count > 0).then(|| TokenId(u32::from(token) % count))
}

fn pick_pool<S: Store>(ov: &Overlay<'_, S>, pool: u8) -> Option<(PoolId, PoolState)> {
    let count = ov.counters().next_pool_id.0;
    let id = PoolId(u32::from(pool) % count.max(1));
    ov.pool(id).map(|state| (id, state))
}

fn pick_position<S: Store>(
    ov: &Overlay<'_, S>,
    position: u8,
) -> Option<(PositionId, PositionState)> {
    let count = ov.counters().next_position_id.0;
    let id = PositionId(u64::from(position) % count.max(1));
    ov.position(id).map(|state| (id, state))
}

fn pick_transfer<S: Store>(
    ov: &Overlay<'_, S>,
    transfer: u8,
) -> Option<(TransferId, TransferRecord)> {
    let count = ov.counters().next_transfer_id.0;
    let id = TransferId(u64::from(transfer) % count.max(1));
    ov.transfer(id).map(|record| (id, record))
}

/// Runs `op` on the overlay. Operations that do not fit the state (a debit above the
/// balance, a pool of an unknown token) write nothing.
pub(crate) fn run_op<S: Store>(ov: &mut Overlay<'_, S>, op: &Op) {
    match *op {
        Op::ApproveToken { ledger: index } => {
            let ledger = ledger(index);
            if ov.token_by_ledger(&ledger).is_none() {
                let id = ov.alloc_token_id().unwrap();
                ov.set_token(id, token_info(ledger));
            }
        }
        Op::CreatePool { a, b, tier } => create_pool(ov, a, b, tier),
        Op::SetTick { pool, index, info } => {
            if let Some((id, state)) = pick_pool(ov, pool) {
                let tick = TICK_INDEXES[usize::from(index) % TICK_INDEXES.len()]
                    * state.tick_spacing.get();
                ov.set_tick(id, tick, info.map(tick_info));
            }
        }
        Op::MovePool { pool, seed } => {
            if let Some((id, state)) = pick_pool(ov, pool) {
                ov.set_pool(
                    id,
                    PoolState {
                        sqrt_price_x96: U256::from(seed) << 64,
                        tick: i32::try_from(seed % 1_000).unwrap() - 500,
                        liquidity: u128::from(seed),
                        fee_growth_global0_x128: state.fee_growth_global0_x128 + U256::from(seed),
                        reserve0: u128::from(seed) * 3,
                        ..state
                    },
                );
            }
        }
        Op::OpenPosition {
            owner,
            pool,
            liquidity,
        } => {
            if let Some((pool_id, state)) = pick_pool(ov, pool) {
                let id = ov.alloc_position_id().unwrap();
                let position = PositionState {
                    owner: account(owner),
                    pool: pool_id,
                    tick_lower: -state.tick_spacing.get(),
                    tick_upper: state.tick_spacing.get(),
                    liquidity: u128::from(liquidity),
                    fee_growth_inside0_last_x128: U256::ZERO,
                    fee_growth_inside1_last_x128: U256::MAX,
                    tokens_owed0: 0,
                    tokens_owed1: u128::from(liquidity),
                };
                ov.set_position(id, Some(position));
            }
        }
        Op::ChangePosition {
            position,
            liquidity,
        } => {
            if let Some((id, state)) = pick_position(ov, position) {
                let changed = liquidity.map(|liquidity| PositionState {
                    liquidity: u128::from(liquidity),
                    tokens_owed0: state.tokens_owed0 + 1,
                    ..state
                });
                ov.set_position(id, changed);
            }
        }
        Op::Credit {
            account: who,
            token,
            amount,
        } => {
            if let Some(token) = pick_token(ov, token) {
                ov.add_balance(&account(who), token, u128::from(amount))
                    .unwrap();
            }
        }
        Op::Debit {
            account: who,
            token,
            amount,
        } => {
            if let Some(token) = pick_token(ov, token) {
                let _ = ov.sub_balance(&account(who), token, u128::from(amount % 1_000));
            }
        }
        Op::AddProtocolFees { token, amount } => {
            if let Some(token) = pick_token(ov, token) {
                ov.add_protocol_fees(token, u128::from(amount)).unwrap();
            }
        }
        Op::SubProtocolFees { token, amount } => {
            if let Some(token) = pick_token(ov, token) {
                let _ = ov.sub_protocol_fees(token, u128::from(amount % 1_000));
            }
        }
        Op::StartTransfer {
            owner,
            token,
            amount,
            withdrawal,
        } => start_transfer(ov, owner, token, amount, withdrawal),
        Op::ChangeTransfer { transfer, close } => {
            if let Some((id, record)) = pick_transfer(ov, transfer) {
                let lost = LedgerReply::Unknown {
                    message: ErrorText::new("lost"),
                };
                let changed = (!close).then(|| record.after_unknown(&lost, NOW));
                ov.set_transfer(id, changed);
            }
        }
        Op::Pause { switch } => {
            let mut config = ov.config();
            let switch = SWITCHES[usize::from(switch) % SWITCHES.len()];
            config.paused.set(switch, !config.paused.is_paused(switch));
            ov.set_config(config);
        }
    }
}

fn create_pool<S: Store>(ov: &mut Overlay<'_, S>, a: u8, b: u8, tier: u8) {
    let (Some(a), Some(b)) = (pick_token(ov, a), pick_token(ov, b)) else {
        return;
    };
    let (ledger_a, ledger_b) = (ov.token(a).unwrap().ledger, ov.token(b).unwrap().ledger);
    let (pips, tick_spacing) = TIERS[usize::from(tier) % TIERS.len()];
    let Ok(key) = PoolKey::sorted((a, ledger_a), (b, ledger_b), fee(pips)) else {
        return;
    };
    if ov.pool_by_key(&key).is_some() {
        return;
    }
    let id = ov.alloc_pool_id().unwrap();
    let pool = PoolState {
        token0: key.token0,
        token1: key.token1,
        fee: key.fee,
        tick_spacing: spacing(tick_spacing),
        sqrt_price_x96: U256::ONE << 96,
        tick: 0,
        liquidity: 0,
        fee_growth_global0_x128: U256::ZERO,
        fee_growth_global1_x128: U256::ZERO,
        reserve0: 0,
        reserve1: 0,
        created_event: EventId(7),
    };
    ov.set_pool(id, pool);
}

fn start_transfer<S: Store>(
    ov: &mut Overlay<'_, S>,
    owner: Option<u8>,
    token: u8,
    amount: u64,
    withdrawal: bool,
) {
    let Some(token) = pick_token(ov, token) else {
        return;
    };
    let id = ov.alloc_transfer_id().unwrap();
    let amount = u128::from(amount) + 1;
    let start = |purpose| RecordStart {
        purpose,
        event: EventId(3),
        now: NOW,
    };
    let record = match owner {
        Some(owner) if !withdrawal => {
            TransferRecord::deposit(id, token, account(owner), amount, start(Purpose::Deposit))
        }
        _ => {
            let owner = owner.map_or(Owner::Protocol, |owner| Owner::Account(account(owner)));
            let to = account(owner_index(owner).wrapping_add(1));
            let amounts = WithdrawalAmounts { amount, fee: 1 };
            TransferRecord::withdrawal(id, token, to, owner, amounts, start(Purpose::Swap))
        }
    };
    ov.set_transfer(id, Some(record.unwrap()));
}

fn owner_index(owner: Owner) -> u8 {
    match owner {
        Owner::Account(account) => {
            u8::try_from(accounts().iter().position(|a| *a == account).unwrap()).unwrap()
        }
        Owner::Protocol => 0,
    }
}

/// Runs `op` in its own overlay and applies the result: one committed operation.
pub(crate) fn commit(store: &mut MemStore, op: &Op) -> Changes {
    let mut ov = Overlay::new(&*store);
    run_op(&mut ov, op);
    let changes = ov.into_changes();
    apply(store, &changes).unwrap();
    changes
}

/// The state after committing `ops` one by one, and the changes of each.
pub(crate) fn build(ops: &[Op]) -> (MemStore, Vec<Changes>) {
    let mut store = MemStore::default();
    let changes = ops.iter().map(|op| commit(&mut store, op)).collect();
    (store, changes)
}

/// Every read the operations can affect, plus some they cannot.
#[derive(Debug, PartialEq)]
pub(crate) struct View {
    config: Config,
    counters: IdCounters,
    tokens: Vec<Option<TokenInfo>>,
    by_ledger: Vec<Option<TokenId>>,
    pools: Vec<Option<PoolState>>,
    by_key: Vec<Option<PoolId>>,
    ticks: Vec<Option<TickInfo>>,
    words: Vec<U256>,
    positions: Vec<Option<PositionState>>,
    balances: Vec<u128>,
    protocol_fees: Vec<u128>,
    transfers: Vec<Option<TransferRecord>>,
}

pub(crate) fn view<S: Store>(store: &S) -> View {
    let token_ids = || (0..8).map(TokenId);
    let pool_ids = || (0..12).map(PoolId);
    let keys = token_ids().flat_map(|a| {
        token_ids().flat_map(move |b| {
            TIERS.iter().map(move |(pips, _)| PoolKey {
                token0: a,
                token1: b,
                fee: fee(*pips),
            })
        })
    });
    let ticks = pool_ids().flat_map(|pool| {
        TICK_INDEXES.iter().flat_map(move |index| {
            TIERS
                .iter()
                .map(move |(_, spacing)| (pool, index * spacing))
        })
    });
    View {
        config: store.config(),
        counters: store.counters(),
        tokens: token_ids().map(|id| store.token(id)).collect(),
        by_ledger: (0..=LEDGERS)
            .map(|i| store.token_by_ledger(&ledger(i)))
            .collect(),
        pools: pool_ids().map(|id| store.pool(id)).collect(),
        by_key: keys.map(|key| store.pool_by_key(&key)).collect(),
        ticks: ticks.map(|(pool, tick)| store.tick(pool, tick)).collect(),
        words: pool_ids()
            .flat_map(|pool| (-4i16..=3).map(move |word| (pool, word)))
            .map(|(pool, word)| store.bitmap_word(pool, word))
            .collect(),
        positions: (0..64).map(|id| store.position(PositionId(id))).collect(),
        balances: accounts()
            .iter()
            .flat_map(|account| token_ids().map(move |token| (*account, token)))
            .map(|(account, token)| store.balance(&account, token))
            .collect(),
        protocol_fees: token_ids()
            .map(|token| store.protocol_fees(token))
            .collect(),
        transfers: (0..64).map(|id| store.transfer(TransferId(id))).collect(),
    }
}

/// Up to seven random edits for `mutate`: a position, a byte and what to do there.
pub(crate) fn edits() -> impl Strategy<Value = Vec<(usize, u8, u8)>> {
    prop::collection::vec((any::<usize>(), any::<u8>(), 0u8..3), 1..8)
}

/// `bytes` with each edit applied in turn: replace, insert or remove one byte.
pub(crate) fn mutate(mut bytes: Vec<u8>, edits: &[(usize, u8, u8)]) -> Vec<u8> {
    for &(at, byte, how) in edits {
        let at = at % (bytes.len() + 1);
        match how {
            0 if at < bytes.len() => bytes[at] = byte,
            1 => bytes.insert(at, byte),
            _ if at < bytes.len() => {
                bytes.remove(at);
            }
            _ => bytes.push(byte),
        }
    }
    bytes
}

pub(crate) fn ops(max: usize) -> impl Strategy<Value = Vec<Op>> {
    prop::collection::vec(any_op(), 0..max)
}

/// A store that reads like `inner`, except that a field set below replaces a scan: for tests
/// of checks that must notice a store keeping its rows wrong.
#[derive(Clone, Debug, Default)]
pub(crate) struct Tampered {
    pub(crate) inner: MemStore,
    /// Every scan comes back in reverse order.
    pub(crate) reverse_scans: bool,
    /// The ledger index cannot find this principal.
    pub(crate) forget_ledger: Option<Principal>,
    pub(crate) token_index: Option<Vec<(Principal, TokenId)>>,
    pub(crate) pool_index: Option<Vec<(PoolKey, PoolId)>>,
    pub(crate) position_index: Option<Vec<(Account, PositionId)>>,
    pub(crate) transfer_index: Option<Vec<(Account, TransferId)>>,
    pub(crate) words: Option<Vec<(PoolId, i16, U256)>>,
    pub(crate) balances: Option<Vec<(Account, TokenId, u128)>>,
    pub(crate) protocol_fees: Option<Vec<(TokenId, u128)>>,
}

impl Store for Tampered {
    fn config(&self) -> Config {
        self.inner.config()
    }
    fn counters(&self) -> IdCounters {
        self.inner.counters()
    }
    fn token(&self, id: TokenId) -> Option<TokenInfo> {
        self.inner.token(id)
    }
    fn token_by_ledger(&self, ledger: &Principal) -> Option<TokenId> {
        if self.forget_ledger == Some(*ledger) {
            return None;
        }
        self.inner.token_by_ledger(ledger)
    }
    fn pool(&self, id: PoolId) -> Option<PoolState> {
        self.inner.pool(id)
    }
    fn pool_by_key(&self, key: &PoolKey) -> Option<PoolId> {
        self.inner.pool_by_key(key)
    }
    fn tick(&self, pool: PoolId, tick: i32) -> Option<TickInfo> {
        self.inner.tick(pool, tick)
    }
    fn bitmap_word(&self, pool: PoolId, word: i16) -> U256 {
        self.inner.bitmap_word(pool, word)
    }
    fn position(&self, id: PositionId) -> Option<PositionState> {
        self.inner.position(id)
    }
    fn balance(&self, account: &Account, token: TokenId) -> u128 {
        self.inner.balance(account, token)
    }
    fn protocol_fees(&self, token: TokenId) -> u128 {
        self.inner.protocol_fees(token)
    }
    fn transfer(&self, id: TransferId) -> Option<TransferRecord> {
        self.inner.transfer(id)
    }
}

impl StoreMut for Tampered {
    fn write_config(&mut self, config: Config) {
        self.inner.write_config(config)
    }
    fn write_counters(&mut self, counters: IdCounters) {
        self.inner.write_counters(counters)
    }
    fn write_token(&mut self, id: TokenId, token: TokenInfo) {
        self.inner.write_token(id, token)
    }
    fn write_pool(&mut self, id: PoolId, pool: PoolState) {
        self.inner.write_pool(id, pool)
    }
    fn write_tick(&mut self, pool: PoolId, tick: i32, info: Option<TickInfo>) {
        self.inner.write_tick(pool, tick, info)
    }
    fn write_word(&mut self, pool: PoolId, word: i16, value: U256) {
        self.inner.write_word(pool, word, value)
    }
    fn write_position(&mut self, id: PositionId, position: Option<PositionState>) {
        self.inner.write_position(id, position)
    }
    fn write_balance(&mut self, account: Account, token: TokenId, amount: u128) {
        self.inner.write_balance(account, token, amount)
    }
    fn write_protocol_fees(&mut self, token: TokenId, amount: u128) {
        self.inner.write_protocol_fees(token, amount)
    }
    fn write_transfer(&mut self, id: TransferId, record: Option<TransferRecord>) {
        self.inner.write_transfer(id, record)
    }
}

impl StoreScan for Tampered {
    fn scan_tokens(&self) -> Vec<(TokenId, TokenInfo)> {
        self.order(self.inner.scan_tokens())
    }
    fn scan_token_index(&self) -> Vec<(Principal, TokenId)> {
        self.order(
            self.token_index
                .clone()
                .unwrap_or_else(|| self.inner.scan_token_index()),
        )
    }
    fn scan_pools(&self) -> Vec<(PoolId, PoolState)> {
        self.order(self.inner.scan_pools())
    }
    fn scan_pool_index(&self) -> Vec<(PoolKey, PoolId)> {
        self.order(
            self.pool_index
                .clone()
                .unwrap_or_else(|| self.inner.scan_pool_index()),
        )
    }
    fn scan_ticks(&self) -> Vec<(PoolId, i32, TickInfo)> {
        self.order(self.inner.scan_ticks())
    }
    fn scan_words(&self) -> Vec<(PoolId, i16, U256)> {
        self.order(
            self.words
                .clone()
                .unwrap_or_else(|| self.inner.scan_words()),
        )
    }
    fn scan_positions(&self) -> Vec<(PositionId, PositionState)> {
        self.order(self.inner.scan_positions())
    }
    fn scan_position_index(&self) -> Vec<(Account, PositionId)> {
        self.order(
            self.position_index
                .clone()
                .unwrap_or_else(|| self.inner.scan_position_index()),
        )
    }
    fn scan_balances(&self) -> Vec<(Account, TokenId, u128)> {
        self.order(
            self.balances
                .clone()
                .unwrap_or_else(|| self.inner.scan_balances()),
        )
    }
    fn scan_protocol_fees(&self) -> Vec<(TokenId, u128)> {
        self.order(
            self.protocol_fees
                .clone()
                .unwrap_or_else(|| self.inner.scan_protocol_fees()),
        )
    }
    fn scan_transfers(&self) -> Vec<(TransferId, TransferRecord)> {
        self.order(self.inner.scan_transfers())
    }
    fn scan_transfer_index(&self) -> Vec<(Account, TransferId)> {
        self.order(
            self.transfer_index
                .clone()
                .unwrap_or_else(|| self.inner.scan_transfer_index()),
        )
    }
}

impl Tampered {
    fn order<T>(&self, mut rows: Vec<T>) -> Vec<T> {
        if self.reverse_scans {
            rows.reverse();
        }
        rows
    }
}

/// A sound store with two rows or more in every scan, so any scan can be put out of order.
pub(crate) fn two_of_each() -> MemStore {
    let ops = [
        Op::ApproveToken { ledger: 1 },
        Op::ApproveToken { ledger: 2 },
        Op::CreatePool {
            a: 0,
            b: 1,
            tier: 0,
        },
        Op::CreatePool {
            a: 0,
            b: 1,
            tier: 1,
        },
        Op::SetTick {
            pool: 0,
            index: 4,
            info: Some(1),
        },
        Op::SetTick {
            pool: 0,
            index: 8,
            info: Some(2),
        },
        Op::OpenPosition {
            owner: 0,
            pool: 0,
            liquidity: 1,
        },
        Op::OpenPosition {
            owner: 1,
            pool: 1,
            liquidity: 2,
        },
        Op::Credit {
            account: 0,
            token: 0,
            amount: 3,
        },
        Op::Credit {
            account: 1,
            token: 1,
            amount: 4,
        },
        Op::AddProtocolFees {
            token: 0,
            amount: 5,
        },
        Op::AddProtocolFees {
            token: 1,
            amount: 6,
        },
        Op::StartTransfer {
            owner: Some(0),
            token: 0,
            amount: 7,
            withdrawal: false,
        },
        Op::StartTransfer {
            owner: Some(2),
            token: 1,
            amount: 8,
            withdrawal: true,
        },
    ];
    build(&ops).0
}

/// How `spoiled` breaks one scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Spoil {
    /// The first row comes twice.
    Repeat,
    /// The first two rows trade places.
    Swap,
}

impl Spoil {
    fn rows<T: Clone>(self, rows: &mut Vec<T>) {
        match self {
            Spoil::Repeat => rows.insert(1, rows[0].clone()),
            Spoil::Swap => rows.swap(0, 1),
        }
    }
}

/// A snapshot of `store` with one scan broken by `how`: a `StoreScan` that reads like a
/// store with that one bug.
pub(crate) fn spoiled(store: &MemStore, scan: Scan, how: Spoil) -> Snapshot {
    let mut snapshot = Snapshot::of(store);
    match scan {
        Scan::Tokens => how.rows(&mut snapshot.tokens),
        Scan::TokenIndex => how.rows(&mut snapshot.token_index),
        Scan::Pools => how.rows(&mut snapshot.pools),
        Scan::PoolIndex => how.rows(&mut snapshot.pool_index),
        Scan::Ticks => how.rows(&mut snapshot.ticks),
        Scan::Words => how.rows(&mut snapshot.words),
        Scan::Positions => how.rows(&mut snapshot.positions),
        Scan::PositionIndex => how.rows(&mut snapshot.position_index),
        Scan::Balances => how.rows(&mut snapshot.balances),
        Scan::ProtocolFees => how.rows(&mut snapshot.protocol_fees),
        Scan::Transfers => how.rows(&mut snapshot.transfers),
        Scan::TransferIndex => how.rows(&mut snapshot.transfer_index),
    }
    snapshot
}

/// Decodes damaged copies of `value`'s bytes and checks that each one is refused: every copy
/// cut short, and for every array inside, a copy where that array holds one more item that
/// is not valid CBOR. The same array written with an indefinite length is cut short too. A
/// stored row or event that was cut or corrupted must never decode.
pub(crate) fn refuses_damaged_copies<T>(value: &T)
where
    T: minicbor::Encode<()> + for<'b> minicbor::Decode<'b, ()>,
{
    let bytes = minicbor::to_vec(value).unwrap();
    refuses_every_cut::<T>(&bytes);
    let mut arrays = Vec::new();
    find_arrays(&mut minicbor::Decoder::new(&bytes), &mut arrays);
    for at in arrays {
        let damaged = with_bad_item(&bytes, at);
        assert!(
            minicbor::decode::<T>(&damaged).is_err(),
            "bad item in the array at {at}"
        );
        refuses_every_cut::<T>(&as_indefinite(&bytes, at));
    }
}

fn refuses_every_cut<T>(bytes: &[u8])
where
    T: for<'b> minicbor::Decode<'b, ()>,
{
    for len in 0..bytes.len() {
        assert!(
            minicbor::decode::<T>(&bytes[..len]).is_err(),
            "cut at {len}"
        );
    }
}

/// Positions of the arrays with a one-byte header (fewer than 23 items).
fn find_arrays(d: &mut minicbor::Decoder<'_>, found: &mut Vec<usize>) {
    let at = d.position();
    match d.datatype().unwrap() {
        minicbor::data::Type::Array => {
            let len = d.array().unwrap().unwrap();
            if len < 23 {
                found.push(at);
            }
            for _ in 0..len {
                find_arrays(d, found);
            }
        }
        minicbor::data::Type::Tag => {
            d.tag().unwrap();
            find_arrays(d, found);
        }
        _ => d.skip().unwrap(),
    }
}

/// `bytes` with one more item, the reserved byte `1c`, at the end of the array at `at`.
fn with_bad_item(bytes: &[u8], at: usize) -> Vec<u8> {
    let end = array_end(bytes, at);
    let mut out = bytes[..at].to_vec();
    out.push(bytes[at] + 1);
    out.extend_from_slice(&bytes[at + 1..end]);
    out.push(0x1c);
    out.extend_from_slice(&bytes[end..]);
    out
}

/// `bytes` with the array at `at` written with an indefinite length: header `9f`, the same
/// items, then a break.
fn as_indefinite(bytes: &[u8], at: usize) -> Vec<u8> {
    let end = array_end(bytes, at);
    let mut out = bytes[..at].to_vec();
    out.push(0x9f);
    out.extend_from_slice(&bytes[at + 1..end]);
    out.push(0xff);
    out.extend_from_slice(&bytes[end..]);
    out
}

fn array_end(bytes: &[u8], at: usize) -> usize {
    let mut d = minicbor::Decoder::new(bytes);
    d.set_position(at);
    d.skip().unwrap();
    d.position()
}

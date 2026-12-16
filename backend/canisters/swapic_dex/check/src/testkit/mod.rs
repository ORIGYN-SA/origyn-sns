//! An in-memory DEX for the unit tests: an event log written the way the canister writes it
//! (through an overlay, chained, then applied), and a `Source` that answers the DEX's
//! queries from the state the log built, the way the canister's views do. Tests plant one
//! fault at a time through the source's knobs.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::str::FromStr;

use candid::{Int, Nat, Principal};
use swapic_dex_api_canister as api;
use swapic_dex_api_canister::get_balances::{BalanceView, GetBalancesArgs};
use swapic_dex_api_canister::get_pools::GetPoolsArgs;
use swapic_dex_api_canister::get_positions::GetPositionsArgs;
use swapic_dex_api_canister::get_ticks::GetTicksArgs;
use swapic_dex_api_canister::get_tokens::GetTokensArgs;
use swapic_dex_api_canister::get_transfers::GetTransfersArgs;
use swapic_dex_api_canister::{
    ConfigView, GetEventBytesResult, PoolView, PositionView, TickView, TokenView, TransferView,
};
use swapic_dex_core::events::{
    self, DepositReceipt, Event, EventKind, PauseBy, Source as PaidFrom,
};
use swapic_dex_core::invariants;
use swapic_dex_core::journal::{
    ErrorText, FailCause, LedgerError, LedgerReply, Owner, Purpose, RecordStart, TransferKind,
    TransferRecord, TransferState, WithdrawalAmounts,
};
use swapic_dex_core::math::constants::Q96;
use swapic_dex_core::math::liquidity_amounts::get_amounts_for_liquidity;
use swapic_dex_core::math::safe_cast::to_u160;
use swapic_dex_core::math::tick_math::get_sqrt_price_at_tick;
use swapic_dex_core::ops::{
    self, Commit, CreatePoolArgs, Destination, LiquidityAmounts, OpenPositionArgs,
    RemoveLiquidityArgs,
};
use swapic_dex_core::position::{update as update_position, PositionError};
use swapic_dex_core::store::{apply, MemStore, Overlay, Store, StoreScan};
use swapic_dex_core::tick::{fee_growth_inside, max_liquidity_per_tick, FeeGrowth};
use swapic_dex_core::types::{
    Account, BuildVersion, Config, EventId, Fee, FeeTier, LedgerKind, Limits, PauseState, PoolId,
    PoolKey, PoolState, PositionId, PositionState, TickSpacing, TokenId, TokenInfo, TokenPauseBy,
    TransferId,
};

use crate::agent::SNS_W;
use crate::hash::Hash256;
use crate::pins::{CodeCheck, Pins};
use crate::source::{
    CanisterInfo, CertTime, Certified, DeployedSns, RootKey, SnsVersion, Source, SourceError,
};

/// The time of the first event, in nanoseconds.
pub const START: u64 = 1_700_000_000_000_000_000;
/// One second in nanoseconds: the events are one second apart.
const SECOND: u64 = 1_000_000_000;
/// The fee tier of the test pools.
pub const POOL_FEE: u32 = 3_000;

pub fn dex_id() -> Principal {
    Principal::from_slice(&[0xDE, 1])
}

pub fn governance() -> Principal {
    Principal::from_slice(&[0x60, 1])
}

pub fn guardian() -> Principal {
    Principal::from_slice(&[0x47, 1])
}

pub fn user(n: u8) -> Principal {
    Principal::from_slice(&[0x55, n])
}

pub fn ledger(n: u8) -> Principal {
    Principal::from_slice(&[0x1E, n])
}

/// The account of user `n`: the default subaccount, or subaccount `[sub; 32]`.
pub fn account(n: u8, sub: Option<u8>) -> Account {
    Account::new(user(n), sub.map(|byte| [byte; 32]))
}

/// The DEX's own account on every ledger.
pub fn dex_account() -> api::Account {
    api::Account {
        owner: dex_id(),
        subaccount: None,
    }
}

pub fn hash(byte: u8) -> Hash256 {
    Hash256([byte; 32])
}

/// The module hash the fake DEX runs.
pub fn dex_hash() -> Hash256 {
    hash(0xDE)
}

/// The pins of a run with neither `--expect-module-hash` nor `--expect-tip`, on a DEX that
/// runs `dex_hash()`.
pub fn pins() -> Pins {
    Pins {
        code: code_check(),
        tip: None,
        read_at: CertTime(0),
    }
}

/// The code check of a DEX that runs `dex_hash()` with governance as its controller,
/// nothing expected.
pub fn code_check() -> CodeCheck {
    CodeCheck {
        found: Some(dex_hash()),
        expected: None,
        controllers: vec![governance()],
        expected_controllers: None,
        changed: None,
    }
}

/// The test install: one fee tier, small pages so every listing takes several.
pub fn config() -> Config {
    Config {
        layout_version: 1,
        version: BuildVersion {
            major: 1,
            minor: 2,
            patch: 3,
        },
        commit_hash: "abc123".to_owned(),
        test_mode: false,
        sns_governance: governance(),
        guardians: vec![guardian()],
        paused: PauseState::default(),
        protocol_fee_divisor: 0,
        fee_tiers: vec![FeeTier {
            fee: Fee::new(POOL_FEE).unwrap(),
            tick_spacing: TickSpacing::new(60).unwrap(),
        }],
        limits: Limits {
            max_swap_steps: 4_000,
            max_quote_routes: 10,
            max_quote_steps: 8_000,
            max_page_size: 2,
            max_events_per_page: 3,
            max_in_flight_per_caller: 32,
            max_in_flight_total: 2_000,
            max_open_transfers_per_token: 1_000,
            ledger_call_timeout_seconds: 120,
            settle_interval_seconds: 60,
            settle_batch: 20,
        },
    }
}

/// The limits of `config()` as candid text.
pub const TEST_LIMITS: &str = "opt record {
    max_swap_steps = 4000 : nat32; max_quote_routes = 10 : nat32; max_quote_steps = 8000 : nat32;
    max_page_size = 2 : nat32; max_events_per_page = 3 : nat32;
    max_in_flight_per_caller = 32 : nat32; max_in_flight_total = 2000 : nat32;
    max_open_transfers_per_token = 1000 : nat32; ledger_call_timeout_seconds = 120 : nat32;
    settle_interval_seconds = 60 : nat32; settle_batch = 20 : nat32 }";

/// The install argument of `config()` as a proposal gives it, with `limits` as candid text.
pub fn init_text(limits: &str) -> String {
    format!(
        r#"(variant {{ Init = record {{
            test_mode = false;
            version = record {{ major = 1 : nat32; minor = 2 : nat32; patch = 3 : nat32 }};
            commit_hash = "abc123";
            sns_governance = principal "{governance}";
            guardians = vec {{ principal "{guardian}" }};
            fee_tiers = vec {{ record {{ fee = 3000 : nat32; tick_spacing = 60 : int32 }} }};
            limits = {limits};
        }} }})"#,
        governance = governance(),
        guardian = guardian(),
    )
}

/// A DEX's live state and its stored log.
pub struct FakeDex {
    pub live: MemStore,
    pub blocks: Vec<Vec<u8>>,
    pub tip: [u8; 32],
    /// The time of every commit while set: the commits of one message share it.
    pub at: Option<u64>,
    /// The time of the last certificate the fake network handed out: a commit made after
    /// it is stamped later, as the IC's clock runs on.
    pub after: u64,
}

impl FakeDex {
    /// A DEX with no event at all.
    pub fn empty() -> Self {
        Self {
            live: MemStore::default(),
            blocks: Vec::new(),
            tip: events::GENESIS_PARENT,
            at: None,
            after: 0,
        }
    }

    /// The DEX right after its install: one `Installed` event.
    pub fn installed() -> Self {
        let mut dex = Self::empty();
        let config = config();
        dex.commit(governance(), |ov, _| {
            ov.set_config(config.clone());
            EventKind::Installed { config }
        });
        dex
    }

    /// Approvals, deposits, a settled withdrawal, a pool with a position, a guardian pause
    /// and its lifting: every query has rows to compare.
    pub fn session() -> Self {
        let mut dex = Self::installed();
        let a = dex.approve(1, LedgerKind::Dfinity);
        let b = dex.approve(2, LedgerKind::Other);
        dex.deposit(a, account(1, None), 1_000_000);
        dex.deposit(b, account(1, None), 1_000_000);
        dex.deposit(a, account(1, Some(7)), 5_000);
        dex.deposit(b, account(2, None), 3_000);
        let withdrawal = dex.withdraw(a, account(1, Some(7)), 2_000, 10);
        dex.settle(withdrawal);
        let pool = dex.create_pool(a, b);
        dex.open_position(account(1, None), pool, 100_000, 100_000);
        dex.pause_swaps(true);
        dex.pause_swaps(false);
        dex
    }

    /// The number the next event gets.
    pub fn next_event(&self) -> EventId {
        EventId(u64::try_from(self.blocks.len()).unwrap())
    }

    /// One commit: `write` changes the overlay and returns the event's payload; the event is
    /// stored and chained, then its changes are applied.
    pub fn commit(
        &mut self,
        caller: Principal,
        write: impl FnOnce(&mut Overlay<'_, MemStore>, Commit) -> EventKind,
    ) {
        let event = self.next_event();
        let now = self.at.unwrap_or_else(|| self.next_time());
        let mut overlay = Overlay::new(&self.live);
        let kind = write(&mut overlay, Commit { now, event });
        let event = Event {
            time: now,
            caller,
            kind,
            changes: overlay.into_changes(),
            parent_hash: self.tip,
        };
        self.store(&event);
    }

    /// The time of the next commit: a second per event since the install, and after the
    /// last certificate.
    fn next_time(&self) -> u64 {
        (START + self.next_event().0 * SECOND).max(self.after + 1)
    }

    /// The time of the last event, or 0 before the first.
    pub fn last_time(&self) -> u64 {
        self.blocks
            .last()
            .map_or(0, |block| events::decode(block).unwrap().time)
    }

    /// Commits what `write` commits as one message: every event gets the time of the first.
    pub fn message(&mut self, write: impl FnOnce(&mut Self)) {
        self.at = Some(self.next_time());
        write(self);
        self.at = None;
    }

    /// The ledger refused the withdrawal `transfer` for lack of funds, as custody handles
    /// it in one message: the record closes and gives `amount + fee` back, and the DEX
    /// pauses the token unless it is paused already.
    pub fn refuse_for_lack_of_funds(&mut self, transfer: TransferId) {
        let record = self.live.transfer(transfer).unwrap();
        self.message(|dex| {
            dex.commit(dex_id(), |ov, _| {
                ov.set_transfer(transfer, None);
                if let Some(credit) = record.closing_credit(false).unwrap() {
                    match credit.owner {
                        Owner::Account(owner) => {
                            ov.add_balance(&owner, credit.token, credit.amount).unwrap()
                        }
                        Owner::Protocol => {
                            ov.add_protocol_fees(credit.token, credit.amount).unwrap()
                        }
                    }
                }
                EventKind::TransferFailed {
                    transfer,
                    cause: FailCause::Reply(LedgerReply::Refused(LedgerError::InsufficientFunds {
                        balance: 0,
                    })),
                }
            });
            if !dex.live.token(record.token).unwrap().paused {
                dex.pause_token(record.token, TokenPauseBy::Dex { transfer });
            }
        });
    }

    /// Stores `event` as the next block and applies its changes.
    pub fn store(&mut self, event: &Event) {
        let bytes = events::encode(event).unwrap();
        apply(&mut self.live, &event.changes).unwrap();
        self.tip = events::hash(&bytes);
        self.blocks.push(bytes);
    }

    /// Approves ledger `n` with its module hash `[n; 32]` and controller `user(0xC0 + n)`.
    pub fn approve(&mut self, n: u8, ledger_kind: LedgerKind) -> TokenId {
        let id = TokenId(self.live.counters().next_token_id.0);
        let approved_event = self.next_event();
        let info = TokenInfo {
            ledger: ledger(n),
            symbol: format!("TOK{n}"),
            decimals: 8,
            fee: 10,
            minting_account: Some(account(0xF0, None)),
            approved_event,
            paused: false,
            ledger_kind,
            ledger_module_hash: Some([n; 32]),
            ledger_controllers: vec![user(0xC0 + n)],
            paused_by: None,
        };
        self.commit(governance(), |ov, _| {
            let token = ov.alloc_token_id().unwrap();
            ov.set_token(token, info.clone());
            EventKind::TokenApproved {
                token,
                ledger: info.ledger,
                symbol: info.symbol,
                decimals: info.decimals,
                fee: info.fee,
                minting_account: info.minting_account,
                ledger_kind: info.ledger_kind,
                ledger_controllers: info.ledger_controllers,
                ledger_module_hash: info.ledger_module_hash,
            }
        });
        id
    }

    /// A landed `deposit` call of `amount` into `from`'s DEX balance.
    pub fn deposit(&mut self, token: TokenId, from: Account, amount: u128) {
        let block_index = u128::from(self.next_event().0);
        self.commit(from.owner, |ov, _| {
            let receipt = DepositReceipt {
                token,
                from,
                amount,
                memo: [0; 16],
                block_index,
            };
            ops::deposit(ov, &receipt).unwrap()
        });
    }

    /// A `Deposited` event whose changes credit one unit more than its payload says: the
    /// re-run of it diverges.
    pub fn deposit_one_unit_too_many(&mut self, token: TokenId, from: Account, amount: u128) {
        self.commit(from.owner, |ov, _| {
            ov.add_balance(&from, token, amount + 1).unwrap();
            EventKind::Deposited {
                token,
                from,
                amount,
                memo: [0; 16],
                block_index: 0,
            }
        });
    }

    /// A withdrawal of `amount` to `from`'s own wallet, with `fee` on top, sent and waiting
    /// for the ledger's answer.
    pub fn withdraw(
        &mut self,
        token: TokenId,
        from: Account,
        amount: u128,
        fee: u128,
    ) -> TransferId {
        let transfer = TransferId(self.live.counters().next_transfer_id.0);
        self.commit(from.owner, |ov, commit| {
            let id = ov.alloc_transfer_id().unwrap();
            ov.sub_balance(&from, token, amount + fee).unwrap();
            let start = RecordStart {
                purpose: Purpose::Withdraw,
                event: commit.event,
                now: commit.now,
            };
            let amounts = WithdrawalAmounts { amount, fee };
            let record =
                TransferRecord::withdrawal(id, token, from, Owner::Account(from), amounts, start)
                    .unwrap();
            ov.set_transfer(id, Some(record));
            EventKind::WithdrawStarted {
                transfer: id,
                token,
                from,
                to: from,
                amount,
                fee,
            }
        });
        transfer
    }

    /// A deposit of `amount` from `from`'s wallet whose ledger answer was lost.
    pub fn deposit_lost(&mut self, token: TokenId, from: Account, amount: u128) -> TransferId {
        let transfer = TransferId(self.live.counters().next_transfer_id.0);
        self.commit(from.owner, |ov, commit| {
            let id = ov.alloc_transfer_id().unwrap();
            let start = RecordStart {
                purpose: Purpose::Deposit,
                event: commit.event,
                now: commit.now,
            };
            let mut record = TransferRecord::deposit(id, token, from, amount, start).unwrap();
            record.state = TransferState::Unknown { since: commit.now };
            record.any_unknown = true;
            record.last_error = Some(ErrorText::new("SysUnknown"));
            let memo = record.memo;
            ov.set_transfer(id, Some(record));
            EventKind::DepositStarted {
                transfer: id,
                token,
                from,
                amount,
                purpose: Purpose::Deposit,
                memo,
                created_at_time: commit.now,
                reply: LedgerReply::Unknown {
                    message: ErrorText::new("SysUnknown"),
                },
            }
        });
        transfer
    }

    /// The ledger executed the withdrawal `transfer`: its record closes.
    pub fn settle(&mut self, transfer: TransferId) {
        self.commit(dex_id(), |ov, _| {
            ov.set_transfer(transfer, None);
            EventKind::TransferSettled {
                transfer,
                block_index: 99,
                duplicate: false,
            }
        });
    }

    /// The record `transfer` turns Stuck.
    pub fn stick(&mut self, transfer: TransferId) {
        self.commit(dex_id(), |ov, commit| {
            let mut record = ov.transfer(transfer).unwrap();
            record.state = TransferState::Stuck { since: commit.now };
            ov.set_transfer(transfer, Some(record));
            EventKind::TransferStuck { transfer }
        });
    }

    /// A pool of two approved tokens at price 1, on the test fee tier.
    pub fn create_pool(&mut self, a: TokenId, b: TokenId) -> PoolId {
        let pool = PoolId(self.live.counters().next_pool_id.0);
        let ledger_a = self.live.token(a).unwrap().ledger;
        let ledger_b = self.live.token(b).unwrap().ledger;
        let (token0, token1) = (ledger_a.min(ledger_b), ledger_a.max(ledger_b));
        self.commit(user(1), |ov, commit| {
            let args = CreatePoolArgs {
                token0,
                token1,
                fee: POOL_FEE,
                sqrt_price_x96: Q96,
            };
            ops::create_pool(ov, &args, commit).unwrap().kind()
        });
        pool
    }

    /// A new position of `owner` from -60 to 60, paid from its DEX balance.
    pub fn open_position(&mut self, owner: Account, pool: PoolId, amount0: u128, amount1: u128) {
        self.commit(owner.owner, |ov, commit| {
            let args = OpenPositionArgs {
                owner,
                source: PaidFrom::DexBalance,
                pool,
                tick_lower: -60,
                tick_upper: 60,
                amounts: LiquidityAmounts {
                    amount0_desired: amount0,
                    amount1_desired: amount1,
                    amount0_min: 0,
                    amount1_min: 0,
                },
                deadline: None,
                deposits: [None, None],
            };
            let added = ops::open_position(ov, &args, commit).unwrap();
            EventKind::LiquidityAdded(Box::new(added))
        });
    }

    /// Removes all the liquidity of `position` to its owner's DEX balance, which closes it.
    pub fn close_position(&mut self, position: PositionId) {
        let owner = self.live.position(position).unwrap().owner;
        self.commit(owner.owner, |ov, commit| {
            let args = RemoveLiquidityArgs {
                caller: owner.owner,
                position,
                liquidity: None,
                amount0_min: 0,
                amount1_min: 0,
                to: Destination::DexBalance(owner),
                deadline: None,
            };
            let removed = ops::remove_liquidity(ov, &args, commit).unwrap();
            EventKind::LiquidityRemoved(Box::new(removed))
        });
    }

    /// A guardian pauses swaps, or the SNS lifts the pause.
    pub fn pause_swaps(&mut self, paused: bool) {
        let (caller, by) = if paused {
            (guardian(), PauseBy::Guardian)
        } else {
            (governance(), PauseBy::Sns)
        };
        self.commit(caller, |ov, _| {
            let mut config = ov.config();
            config.paused.swaps = paused;
            ov.set_config(config.clone());
            EventKind::PauseChanged {
                by,
                paused: config.paused,
            }
        });
    }

    /// Governance upgrades the DEX to `version`.
    pub fn upgrade(&mut self, version: BuildVersion, commit_hash: &str) {
        self.commit(governance(), |ov, _| {
            let mut config = ov.config();
            config.version = version;
            config.commit_hash = commit_hash.to_owned();
            ov.set_config(config);
            EventKind::Upgraded {
                version,
                commit_hash: commit_hash.to_owned(),
            }
        });
    }

    /// Governance sets the guardians.
    pub fn set_guardians(&mut self, guardians: Vec<Principal>) {
        self.commit(governance(), |ov, _| {
            let mut config = ov.config();
            config.guardians = guardians.clone();
            ov.set_config(config);
            EventKind::GuardiansChanged { guardians }
        });
    }

    /// `by` pauses `token`, sent by the principal `by` names: SNS governance, a guardian or
    /// the DEX itself.
    pub fn pause_token(&mut self, token: TokenId, by: TokenPauseBy) {
        let caller = match by {
            TokenPauseBy::Sns => governance(),
            TokenPauseBy::Guardian => guardian(),
            TokenPauseBy::Dex { .. } => dex_id(),
        };
        self.commit(caller, |ov, _| {
            let mut info = ov.token(token).unwrap();
            info.paused = true;
            info.paused_by = Some(by);
            ov.set_token(token, info);
            EventKind::TokenPauseChanged {
                token,
                paused: true,
                by,
            }
        });
    }

    /// The DEX's books of `token`: what it owes, in transit withdrawals included.
    pub fn books(&self, token: TokenId) -> u128 {
        invariants::holdings(&self.live)
            .unwrap()
            .get(&token)
            .copied()
            .unwrap_or(0)
    }
}

/// Changes a view of one query before the source answers it.
type Edit<T> = Option<Box<dyn Fn(&mut T)>>;

/// Changes a page of `get_transfers`, knowing what it was asked.
type TransfersEdit = Option<Box<dyn Fn(&GetTransfersArgs, &mut Vec<TransferView>)>>;

/// Changes a page of `get_positions`, knowing what it was asked.
type PositionsEdit = Option<Box<dyn Fn(&GetPositionsArgs, &mut Vec<PositionView>)>>;

/// Faults planted in the answers.
#[derive(Default)]
pub struct Edits {
    pub event_page: Edit<GetEventBytesResult>,
    pub config: Edit<ConfigView>,
    pub tokens: Edit<Vec<TokenView>>,
    pub ticks: Edit<Vec<TickView>>,
    pub pool: Edit<Option<PoolView>>,
    pub pools: Edit<Vec<PoolView>>,
    pub position: Edit<Option<PositionView>>,
    pub positions: PositionsEdit,
    pub balances: Edit<Vec<BalanceView>>,
    pub transfer: Edit<Option<TransferView>>,
    pub transfers: TransfersEdit,
}

/// The fake network: the DEX's queries answered from `dex`, ledgers that hold exactly the
/// books unless told otherwise, and an SNS-W with no SNS.
pub struct FakeSource {
    pub dex: RefCell<FakeDex>,
    pub edits: RefCell<Edits>,
    pub root_key: RefCell<RootKey>,
    /// Replaces the data the certificate certifies.
    pub certified: RefCell<Option<Vec<u8>>>,
    /// Ledger balances of the DEX's account, by ledger; a ledger not named holds the books.
    pub ledger_balances: RefCell<BTreeMap<Principal, Nat>>,
    /// State tree answers, by canister, `None` for a canister that does not exist; an
    /// approved ledger not named answers its approved values, and the DEX answers
    /// `dex_hash()`.
    pub canisters: RefCell<BTreeMap<Principal, Option<CanisterInfo>>>,
    pub snses: RefCell<Result<Vec<DeployedSns>, SourceError>>,
    /// SNS-W's upgrade paths, in order, by governance canister; `None` is the main path,
    /// which an SNS without a path of its own follows.
    pub upgrade_paths: RefCell<BTreeMap<Option<Principal>, Vec<SnsVersion>>>,
    pub upgrade_steps_error: RefCell<Option<SourceError>>,
    /// The method that fails, with a call error.
    pub failing: Cell<Option<&'static str>>,
    /// The method whose answer does not verify.
    pub untrusted: Cell<Option<&'static str>>,
    /// The pages asked from the end of the log that see a new event first: each one stores
    /// a deposit of one unit of token 0 to account 9.
    pub grow: Cell<u32>,
    /// Every call, by method name; `pause` for every pause.
    pub calls: RefCell<Vec<&'static str>>,
    /// The IC's time: each certificate the fake hands out states one second later.
    pub clock: Cell<u64>,
    /// The pages still to come from a node one event behind: its log lacks the last event,
    /// and its certificate is a minute older than the clock.
    pub behind: Cell<u32>,
    /// A node's query cache, when set: a page asked with the arguments of an earlier
    /// request is that request's answer again, with its old certificate.
    pub query_cache: RefCell<Option<BTreeMap<(u64, u32), GetEventBytesResult>>>,
    /// Runs at the start of every call with the method's name, before any knob: a test
    /// writes events, or turns knobs, in the middle of a run with it.
    pub on_call: RefCell<Option<CallHook>>,
}

/// What a test does at the start of a call, knowing the method.
pub type CallHook = Box<dyn FnMut(&FakeSource, &'static str)>;

/// A fake certificate: the certified data, then the time as 8 big-endian bytes.
pub fn fake_certificate(data: &[u8], time: u64) -> Vec<u8> {
    let mut certificate = data.to_vec();
    certificate.extend(time.to_be_bytes());
    certificate
}

impl FakeSource {
    pub fn new(dex: FakeDex) -> Self {
        Self {
            dex: RefCell::new(dex),
            edits: RefCell::new(Edits::default()),
            root_key: RefCell::new(RootKey::Mainnet),
            certified: RefCell::new(None),
            ledger_balances: RefCell::new(BTreeMap::new()),
            canisters: RefCell::new(BTreeMap::new()),
            snses: RefCell::new(Ok(Vec::new())),
            upgrade_paths: RefCell::new(BTreeMap::new()),
            upgrade_steps_error: RefCell::new(None),
            failing: Cell::new(None),
            untrusted: Cell::new(None),
            grow: Cell::new(0),
            calls: RefCell::new(Vec::new()),
            clock: Cell::new(START),
            behind: Cell::new(0),
            query_cache: RefCell::new(None),
            on_call: RefCell::new(None),
        }
    }

    /// Runs `hook` at the start of every call from now on.
    pub fn on_call(&self, hook: impl FnMut(&FakeSource, &'static str) + 'static) {
        *self.on_call.borrow_mut() = Some(Box::new(hook));
    }

    /// The time the next certificate states: one second after the last.
    /// The time of the next certificate: a second after the last one and after every event
    /// the DEX wrote so far.
    fn tick(&self) -> u64 {
        let mut dex = self.dex.borrow_mut();
        let now = self.clock.get().max(dex.last_time()) + SECOND;
        self.clock.set(now);
        dex.after = now;
        now
    }

    /// How many times `method` was called.
    pub fn count(&self, method: &'static str) -> usize {
        self.calls
            .borrow()
            .iter()
            .filter(|called| **called == method)
            .count()
    }

    pub fn session() -> Self {
        Self::new(FakeDex::session())
    }

    pub fn called(&self, method: &'static str) -> bool {
        self.calls.borrow().contains(&method)
    }

    fn enter(&self, method: &'static str, canister: Principal) -> Result<(), SourceError> {
        self.calls.borrow_mut().push(method);
        if let Some(hook) = self.on_call.borrow_mut().as_mut() {
            hook(self, method);
        }
        if self.failing.get() == Some(method) {
            return Err(SourceError::Call {
                canister,
                method: method.to_owned(),
                message: "the fake network refused".to_owned(),
            });
        }
        if self.untrusted.get() == Some(method) {
            return Err(SourceError::Untrusted {
                answer: format!("the reply of {method} from {canister}"),
                reason: "its certificate is more than 300s old: check this computer's clock"
                    .to_owned(),
            });
        }
        Ok(())
    }

    fn page_limit(&self, limit: Option<u32>) -> usize {
        let max = self.dex.borrow().live.config().limits.max_page_size;
        usize::try_from(limit.unwrap_or(100).min(max)).unwrap()
    }
}

fn nat_u256(value: impl ToString) -> Nat {
    Nat::from_str(&value.to_string()).unwrap()
}

pub fn wire_account(account: &Account) -> api::Account {
    api::Account {
        owner: account.owner,
        subaccount: account.wire_subaccount().map(|bytes| bytes.to_vec()),
    }
}

fn token_view(store: &MemStore, id: TokenId, info: TokenInfo) -> TokenView {
    TokenView {
        ledger: info.ledger,
        symbol: info.symbol,
        decimals: info.decimals,
        fee: Nat::from(info.fee),
        minting_account: info.minting_account.as_ref().map(wire_account),
        protocol_fees: Nat::from(store.protocol_fees(id)),
        approved_event: info.approved_event.0,
        paused: info.paused,
        paused_by: info.paused_by.map(|by| match by {
            TokenPauseBy::Sns => api::TokenPauseBy::Sns,
            TokenPauseBy::Guardian => api::TokenPauseBy::Guardian,
            TokenPauseBy::Dex { transfer } => api::TokenPauseBy::Dex {
                transfer: transfer.0,
            },
        }),
        ledger_kind: match info.ledger_kind {
            LedgerKind::Dfinity => api::LedgerKind::Dfinity,
            LedgerKind::Other => api::LedgerKind::Other,
        },
        ledger_module_hash: info.ledger_module_hash.map(|hash| hash.to_vec()),
        ledger_controllers: info.ledger_controllers,
    }
}

/// The wire key of a pool, as the DEX shows it.
fn wire_pool_key(store: &MemStore, pool: &PoolState) -> Option<api::PoolKey> {
    Some(api::PoolKey {
        token0: store.token(pool.token0)?.ledger,
        token1: store.token(pool.token1)?.ledger,
        fee: pool.fee.pips(),
    })
}

/// The stored pool a wire key names, as `get_pool` and `get_ticks` find it.
fn pool_by_wire_key(store: &MemStore, key: &api::PoolKey) -> Option<PoolId> {
    let token0 = store.token_by_ledger(&key.token0)?;
    let token1 = store.token_by_ledger(&key.token1)?;
    let fee = Fee::new(key.fee).ok()?;
    store.pool_by_key(&PoolKey {
        token0,
        token1,
        fee,
    })
}

/// A pool as the canister's views show it; `None` when a token row it names is missing.
fn pool_view(store: &MemStore, id: PoolId, pool: &PoolState) -> Option<PoolView> {
    let spacing = pool.tick_spacing.get();
    Some(PoolView {
        pool_id: id.0,
        pool: wire_pool_key(store, pool)?,
        tick_spacing: spacing,
        sqrt_price_x96: nat_u256(pool.sqrt_price_x96),
        tick: pool.tick,
        liquidity: Nat::from(pool.liquidity),
        fee_growth_global0_x128: nat_u256(pool.fee_growth_global0_x128),
        fee_growth_global1_x128: nat_u256(pool.fee_growth_global1_x128),
        reserve0: Nat::from(pool.reserve0),
        reserve1: Nat::from(pool.reserve1),
        max_liquidity_per_tick: Nat::from(max_liquidity_per_tick(spacing).ok()?),
        created_event: pool.created_event.0,
    })
}

/// A position as the canister's views show it, its fees and amounts computed now.
fn position_view(
    store: &MemStore,
    id: PositionId,
    position: &PositionState,
) -> Option<PositionView> {
    let pool = store.pool(position.pool)?;
    let (lower, upper) = (position.tick_lower, position.tick_upper);
    let global = FeeGrowth {
        token0: pool.fee_growth_global0_x128,
        token1: pool.fee_growth_global1_x128,
    };
    let inside = fee_growth_inside(
        store.tick(position.pool, lower).as_ref(),
        store.tick(position.pool, upper).as_ref(),
        lower,
        upper,
        pool.tick,
        global,
    );
    let owed = match update_position(position, 0, inside) {
        Ok((updated, _)) => updated,
        Err(PositionError::EmptyPosition) => *position,
        Err(_) => return None,
    };
    let (amount0, amount1) = get_amounts_for_liquidity(
        to_u160(pool.sqrt_price_x96).ok()?,
        get_sqrt_price_at_tick(lower).ok()?,
        get_sqrt_price_at_tick(upper).ok()?,
        position.liquidity,
    )
    .ok()?;
    Some(PositionView {
        position_id: id.0,
        owner: wire_account(&position.owner),
        pool: wire_pool_key(store, &pool)?,
        tick_lower: lower,
        tick_upper: upper,
        liquidity: Nat::from(position.liquidity),
        fee_growth_inside0_last_x128: nat_u256(position.fee_growth_inside0_last_x128),
        fee_growth_inside1_last_x128: nat_u256(position.fee_growth_inside1_last_x128),
        tokens_owed0: Nat::from(owed.tokens_owed0),
        tokens_owed1: Nat::from(owed.tokens_owed1),
        amount0: nat_u256(amount0),
        amount1: nat_u256(amount1),
    })
}

fn transfer_view(store: &MemStore, record: &TransferRecord) -> TransferView {
    TransferView {
        id: record.id.0,
        token: store.token(record.token).unwrap().ledger,
        kind: match &record.kind {
            TransferKind::Deposit { from } => api::TransferKind::Deposit {
                from: wire_account(from),
            },
            TransferKind::Withdrawal { to } => api::TransferKind::Withdrawal {
                to: wire_account(to),
            },
        },
        owner: match &record.owner {
            Owner::Account(account) => api::TransferOwner::Account(wire_account(account)),
            Owner::Protocol => api::TransferOwner::Protocol,
        },
        amount: Nat::from(record.amount),
        fee: record.fee.map(Nat::from),
        memo: record.memo.to_vec(),
        created_at_time: record.created_at_time,
        purpose: match record.purpose {
            Purpose::Deposit => api::TransferPurpose::Deposit,
            Purpose::Withdraw => api::TransferPurpose::Withdraw,
            Purpose::Swap => api::TransferPurpose::Swap,
            Purpose::AddLiquidity => api::TransferPurpose::AddLiquidity,
            Purpose::RemoveLiquidity => api::TransferPurpose::RemoveLiquidity,
            Purpose::CollectFees => api::TransferPurpose::CollectFees,
            Purpose::Refund => api::TransferPurpose::Refund,
            Purpose::ProtocolFees => api::TransferPurpose::ProtocolFees,
        },
        event_id: record.event.0,
        status: match record.state {
            TransferState::InFlight { since } => api::OpenTransferStatus::InFlight { since },
            TransferState::Unknown { since } => api::OpenTransferStatus::Pending { since },
            TransferState::Stuck { since } => api::OpenTransferStatus::Stuck { since },
        },
        attempts: record.attempts,
        last_error: record
            .last_error
            .as_ref()
            .map(|text| text.as_str().to_owned()),
    }
}

fn config_view(dex: &FakeDex) -> ConfigView {
    let config = dex.live.config();
    let counters = dex.live.counters();
    let limits = config.limits;
    let mut view = ConfigView {
        version: Default::default(),
        commit_hash: config.commit_hash,
        sns_governance: config.sns_governance,
        guardians: config.guardians,
        paused: api::PauseState {
            swaps: config.paused.swaps,
            add_liquidity: config.paused.add_liquidity,
            remove_liquidity: config.paused.remove_liquidity,
            deposits: config.paused.deposits,
            withdrawals: config.paused.withdrawals,
        },
        protocol_fee_divisor: config.protocol_fee_divisor,
        fee_tiers: config
            .fee_tiers
            .iter()
            .map(|tier| api::FeeTier {
                fee: tier.fee.pips(),
                tick_spacing: tier.tick_spacing.get(),
            })
            .collect(),
        limits: api::Limits {
            max_swap_steps: limits.max_swap_steps,
            max_quote_routes: limits.max_quote_routes,
            max_quote_steps: limits.max_quote_steps,
            max_page_size: limits.max_page_size,
            max_events_per_page: limits.max_events_per_page,
            max_in_flight_per_caller: limits.max_in_flight_per_caller,
            max_in_flight_total: limits.max_in_flight_total,
            max_open_transfers_per_token: limits.max_open_transfers_per_token,
            ledger_call_timeout_seconds: limits.ledger_call_timeout_seconds,
            settle_interval_seconds: limits.settle_interval_seconds,
            settle_batch: limits.settle_batch,
        },
        token_count: counters.next_token_id.0,
        pool_count: counters.next_pool_id.0,
        event_count: u64::try_from(dex.blocks.len()).unwrap(),
        open_transfers: u64::try_from(dex.live.scan_transfers().len()).unwrap(),
    };
    view.version.major = config.version.major;
    view.version.minor = config.version.minor;
    view.version.patch = config.version.patch;
    view
}

impl Source for FakeSource {
    fn dex(&self) -> Principal {
        dex_id()
    }

    fn root_key(&self) -> RootKey {
        self.root_key.borrow().clone()
    }

    async fn event_page(
        &self,
        start: u64,
        length: u32,
    ) -> Result<GetEventBytesResult, SourceError> {
        self.enter("get_event_bytes", dex_id())?;
        let cached = self
            .query_cache
            .borrow()
            .as_ref()
            .and_then(|cache| cache.get(&(start, length)).cloned());
        if let Some(page) = cached {
            return Ok(page);
        }
        let at_end = usize::try_from(start).unwrap() >= self.dex.borrow().blocks.len();
        if at_end && self.grow.get() > 0 {
            self.grow.set(self.grow.get() - 1);
            self.dex
                .borrow_mut()
                .deposit(TokenId(0), account(9, None), 1);
        }
        let mut time = self.tick();
        let dex = self.dex.borrow();
        let mut length_held = dex.blocks.len();
        let mut tip = dex.tip;
        if self.behind.get() > 0 && length_held > 0 {
            self.behind.set(self.behind.get() - 1);
            length_held -= 1;
            tip = match length_held.checked_sub(1) {
                Some(last) => events::hash(&dex.blocks[last]),
                None => events::GENESIS_PARENT,
            };
            time -= 60 * SECOND;
        }
        let max = dex.live.config().limits.max_events_per_page;
        let first = usize::try_from(start).unwrap().min(length_held);
        let blocks: Vec<Vec<u8>> = dex.blocks[first..length_held]
            .iter()
            .take(usize::try_from(length.min(max)).unwrap())
            .cloned()
            .collect();
        let mut page = GetEventBytesResult {
            start,
            blocks,
            log_length: u64::try_from(length_held).unwrap(),
            tip_hash: tip.to_vec(),
            certificate: Some(fake_certificate(&tip, time)),
        };
        if let Some(edit) = &self.edits.borrow().event_page {
            edit(&mut page);
        }
        if let Some(cache) = self.query_cache.borrow_mut().as_mut() {
            cache.insert((start, length), page.clone());
        }
        Ok(page)
    }

    /// The data and the time of a `fake_certificate`; a certificate too short to hold a
    /// time certifies all its bytes at time 0.
    fn certified_data(&self, certificate: &[u8]) -> Result<Certified<Vec<u8>>, SourceError> {
        self.enter("certified_data", dex_id())?;
        let (data, time) = match certificate.len().checked_sub(8) {
            Some(split) => (
                &certificate[..split],
                u64::from_be_bytes(certificate[split..].try_into().unwrap()),
            ),
            None => (certificate, 0),
        };
        Ok(Certified {
            value: self
                .certified
                .borrow()
                .clone()
                .unwrap_or_else(|| data.to_vec()),
            time: CertTime(time),
        })
    }

    async fn config(&self) -> Result<ConfigView, SourceError> {
        self.enter("get_config", dex_id())?;
        let mut view = config_view(&self.dex.borrow());
        if let Some(edit) = &self.edits.borrow().config {
            edit(&mut view);
        }
        Ok(view)
    }

    async fn tokens(&self, args: GetTokensArgs) -> Result<Vec<TokenView>, SourceError> {
        self.enter("get_tokens", dex_id())?;
        let limit = self.page_limit(args.limit);
        let dex = self.dex.borrow();
        let mut page: Vec<TokenView> = dex
            .live
            .scan_token_index()
            .into_iter()
            .filter(|(ledger, _)| args.start_after.is_none_or(|after| *ledger > after))
            .take(limit)
            .map(|(_, id)| token_view(&dex.live, id, dex.live.token(id).unwrap()))
            .collect();
        if let Some(edit) = &self.edits.borrow().tokens {
            edit(&mut page);
        }
        Ok(page)
    }

    async fn ticks(&self, args: GetTicksArgs) -> Result<Vec<TickView>, SourceError> {
        self.enter("get_ticks", dex_id())?;
        let limit = self.page_limit(args.limit);
        let dex = self.dex.borrow();
        let store = &dex.live;
        let pool = pool_by_wire_key(store, &args.pool);
        let mut page: Vec<TickView> = store
            .scan_ticks()
            .into_iter()
            .filter(|(id, tick, _)| {
                Some(*id) == pool && args.start_after.is_none_or(|after| *tick > after)
            })
            .take(limit)
            .map(|(_, tick, info)| TickView {
                tick,
                liquidity_gross: Nat::from(info.liquidity_gross),
                liquidity_net: Int::from(info.liquidity_net),
                fee_growth_outside0_x128: nat_u256(info.fee_growth_outside0_x128),
                fee_growth_outside1_x128: nat_u256(info.fee_growth_outside1_x128),
            })
            .collect();
        if let Some(edit) = &self.edits.borrow().ticks {
            edit(&mut page);
        }
        Ok(page)
    }

    async fn pool(&self, key: api::PoolKey) -> Result<Option<PoolView>, SourceError> {
        self.enter("get_pool", dex_id())?;
        let dex = self.dex.borrow();
        let store = &dex.live;
        let mut view =
            pool_by_wire_key(store, &key).and_then(|id| pool_view(store, id, &store.pool(id)?));
        if let Some(edit) = &self.edits.borrow().pool {
            edit(&mut view);
        }
        Ok(view)
    }

    async fn pools(&self, args: GetPoolsArgs) -> Result<Vec<PoolView>, SourceError> {
        self.enter("get_pools", dex_id())?;
        let limit = self.page_limit(args.limit);
        let dex = self.dex.borrow();
        let store = &dex.live;
        let mut page: Vec<PoolView> = store
            .scan_pools()
            .into_iter()
            .filter(|(id, _)| args.start_after.is_none_or(|after| id.0 > after))
            .take(limit)
            .filter_map(|(id, pool)| pool_view(store, id, &pool))
            .collect();
        if let Some(edit) = &self.edits.borrow().pools {
            edit(&mut page);
        }
        Ok(page)
    }

    async fn position(&self, id: u64) -> Result<Option<PositionView>, SourceError> {
        self.enter("get_position", dex_id())?;
        let dex = self.dex.borrow();
        let store = &dex.live;
        let id = PositionId(id);
        let mut view = store
            .position(id)
            .and_then(|position| position_view(store, id, &position));
        if let Some(edit) = &self.edits.borrow().position {
            edit(&mut view);
        }
        Ok(view)
    }

    async fn positions(&self, args: GetPositionsArgs) -> Result<Vec<PositionView>, SourceError> {
        self.enter("get_positions", dex_id())?;
        let limit = self.page_limit(args.limit);
        let dex = self.dex.borrow();
        let store = &dex.live;
        let Ok(owner) = Account::from_wire(args.owner.owner, args.owner.subaccount.as_deref())
        else {
            return Ok(Vec::new());
        };
        let mut page: Vec<PositionView> = store
            .scan_position_index()
            .into_iter()
            .filter(|(account, id)| {
                *account == owner && args.start_after.is_none_or(|after| id.0 > after)
            })
            .take(limit)
            .filter_map(|(_, id)| position_view(store, id, &store.position(id)?))
            .collect();
        if let Some(edit) = &self.edits.borrow().positions {
            edit(&args, &mut page);
        }
        Ok(page)
    }

    async fn balances(&self, args: GetBalancesArgs) -> Result<Vec<BalanceView>, SourceError> {
        self.enter("get_balances", dex_id())?;
        let limit = self.page_limit(args.limit);
        let dex = self.dex.borrow();
        let store = &dex.live;
        let after = args.start_after.as_ref().map(|cursor| {
            let account = Account::from_wire(args.owner, cursor.subaccount.as_deref()).unwrap();
            (account, store.token_by_ledger(&cursor.token).unwrap())
        });
        let mut page: Vec<BalanceView> = store
            .scan_balances()
            .into_iter()
            .filter(|(account, token, _)| {
                account.owner == args.owner
                    && after.is_none_or(|(after, after_token)| {
                        (*account, *token) > (after, after_token)
                    })
            })
            .take(limit)
            .map(|(account, token, amount)| BalanceView {
                account: wire_account(&account),
                token: store.token(token).unwrap().ledger,
                amount: Nat::from(amount),
            })
            .collect();
        if let Some(edit) = &self.edits.borrow().balances {
            edit(&mut page);
        }
        Ok(page)
    }

    async fn transfer(&self, id: u64) -> Result<Option<TransferView>, SourceError> {
        self.enter("get_transfer", dex_id())?;
        let dex = self.dex.borrow();
        let mut view = dex
            .live
            .transfer(TransferId(id))
            .map(|record| transfer_view(&dex.live, &record));
        if let Some(edit) = &self.edits.borrow().transfer {
            edit(&mut view);
        }
        Ok(view)
    }

    async fn transfers(&self, args: GetTransfersArgs) -> Result<Vec<TransferView>, SourceError> {
        self.enter("get_transfers", dex_id())?;
        let limit = self.page_limit(args.limit);
        let dex = self.dex.borrow();
        let mut page: Vec<TransferView> = dex
            .live
            .scan_transfers()
            .into_iter()
            .filter(|(id, record)| {
                let owned = match (&args.owner, &record.owner) {
                    (None, _) => true,
                    (Some(owner), Owner::Account(account)) => account.owner == *owner,
                    (Some(_), Owner::Protocol) => false,
                };
                owned && args.start_after.is_none_or(|after| id.0 > after)
            })
            .take(limit)
            .map(|(_, record)| transfer_view(&dex.live, &record))
            .collect();
        if let Some(edit) = &self.edits.borrow().transfers {
            edit(&args, &mut page);
        }
        Ok(page)
    }

    async fn ledger_balance(
        &self,
        ledger: Principal,
        account: api::Account,
    ) -> Result<Certified<Nat>, SourceError> {
        self.enter("icrc1_balance_of", ledger)?;
        assert_eq!(
            account,
            dex_account(),
            "only the DEX's own account is asked"
        );
        let time = CertTime(self.tick());
        if let Some(balance) = self.ledger_balances.borrow().get(&ledger) {
            return Ok(Certified {
                value: balance.clone(),
                time,
            });
        }
        let dex = self.dex.borrow();
        let token = dex.live.token_by_ledger(&ledger).unwrap();
        Ok(Certified {
            value: Nat::from(dex.books(token)),
            time,
        })
    }

    async fn canister_info(
        &self,
        canister: Principal,
    ) -> Result<Certified<Option<CanisterInfo>>, SourceError> {
        self.enter("read_state", canister)?;
        let time = CertTime(self.tick());
        let certified = |value| Ok(Certified { value, time });
        if let Some(info) = self.canisters.borrow().get(&canister) {
            return certified(info.clone());
        }
        if canister == dex_id() {
            return certified(Some(CanisterInfo {
                module_hash: Some(dex_hash()),
                controllers: vec![governance()],
            }));
        }
        let dex = self.dex.borrow();
        let Some(token) = dex.live.token_by_ledger(&canister) else {
            return certified(None);
        };
        let info = dex.live.token(token).unwrap();
        certified(Some(CanisterInfo {
            module_hash: info.ledger_module_hash.map(Hash256),
            controllers: info.ledger_controllers,
        }))
    }

    async fn pause(&self) {
        self.calls.borrow_mut().push("pause");
    }

    async fn deployed_snses(&self) -> Result<Vec<DeployedSns>, SourceError> {
        self.enter("list_deployed_snses", SNS_W)?;
        self.snses.borrow().clone()
    }

    /// Walks the path as SNS-W does: from the first version, or from `starting_at` with
    /// that version first, then at most `limit` steps.
    async fn upgrade_steps(
        &self,
        governance: Principal,
        starting_at: Option<SnsVersion>,
        limit: u32,
    ) -> Result<Vec<SnsVersion>, SourceError> {
        self.enter("list_upgrade_steps", SNS_W)?;
        if let Some(error) = self.upgrade_steps_error.borrow().clone() {
            return Err(error);
        }
        let paths = self.upgrade_paths.borrow();
        let path: &[SnsVersion] = paths
            .get(&Some(governance))
            .or_else(|| paths.get(&None))
            .map_or(&[], Vec::as_slice);
        let limit = usize::try_from(limit).unwrap();
        Ok(match starting_at {
            None => path.iter().take(limit).cloned().collect(),
            Some(start) => match path.iter().position(|version| *version == start) {
                Some(at) => path[at..].iter().take(limit + 1).cloned().collect(),
                None => vec![start],
            },
        })
    }
}

/// An SNS version whose every wasm hash is `[byte; 32]`.
pub fn sns_version(byte: u8) -> SnsVersion {
    SnsVersion {
        root_wasm_hash: vec![byte; 32],
        governance_wasm_hash: vec![byte; 32],
        ledger_wasm_hash: vec![byte; 32],
        swap_wasm_hash: vec![byte; 32],
        archive_wasm_hash: vec![byte; 32],
        index_wasm_hash: vec![byte; 32],
    }
}

/// A new empty folder for one test, removed with everything in it when dropped.
pub struct TempDir {
    pub path: std::path::PathBuf,
}

impl TempDir {
    pub fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "swapic_dex_check_test_{}_{name}",
            std::process::id()
        ));
        // A folder left by an earlier run with the same process id goes first.
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

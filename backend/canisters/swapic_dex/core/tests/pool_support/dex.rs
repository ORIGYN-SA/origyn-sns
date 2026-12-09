//! A DEX used the way the canister uses the core: every call runs one operation on an
//! overlay, its changes go into an event of the log, and only then does the state change.
//! `check` proves the state sound, the books exact, and the log able to rebuild the state
//! and re-run every engine event with the same results.

use std::collections::BTreeMap;

use alloy_primitives::U256;
use candid::Principal;
use swapic_dex_core::events::{
    self, Event, EventKind, FeesCollected, FundingOf, LiquidityAdded, LiquidityRemoved,
    RefundReason, Source, Swapped, GENESIS_PARENT,
};
use swapic_dex_core::invariants;
use swapic_dex_core::journal::{Owner, Purpose, PushAmounts, TransferRecord};
use swapic_dex_core::ops::{
    self, AddLiquidityArgs, CollectFeesArgs, Commit, CreatePoolArgs, CreatePoolFailure,
    Destination, FundingFailure, FundingRefund, LiquidityAmounts, LiquidityFailure,
    OpenPositionArgs, Pulled, Quote, RemoveLiquidityArgs, SwapArgs, SwapFailure,
};
use swapic_dex_core::pool::StepBudget;
use swapic_dex_core::replay;
use swapic_dex_core::route::{self, PathKey, RouteRequest, ValidatedRoute};
use swapic_dex_core::store::{apply, Changes, MemStore, Overlay, Store};
use swapic_dex_core::types::{
    Account, Config, EventId, Fee, FeeTier, Limits, PoolId, PoolState, PositionId, TokenId,
    TransferId,
};

use super::{ledger, token_info, START};

/// The ledger fee of every token of a `Dex`.
pub const TOKEN_FEE: u128 = 10;

/// Steps for one swap call, and for one quote.
pub const STEPS: u32 = 100_000;

#[derive(Clone)]
pub struct Dex {
    pub live: MemStore,
    pub events: Vec<Event>,
    tip: [u8; 32],
    /// Everything deposited, per token, less what withdrawals took out: the books must hold
    /// exactly this.
    deposited: BTreeMap<TokenId, u128>,
}

impl Dex {
    /// Installs the DEX with `tiers` (fee in pips, tick spacing) and approves `tokens` tokens,
    /// whose ledgers sort in the order of their ids.
    pub fn new(tiers: &[(u32, i32)], tokens: u8) -> Self {
        let mut dex = Self {
            live: MemStore::default(),
            events: Vec::new(),
            tip: GENESIS_PARENT,
            deposited: BTreeMap::new(),
        };
        let config = Config {
            fee_tiers: tiers
                .iter()
                .map(|(fee, spacing)| FeeTier {
                    fee: Fee::new(*fee).unwrap(),
                    tick_spacing: swapic_dex_core::types::TickSpacing::new(*spacing).unwrap(),
                })
                .collect(),
            limits: Limits {
                max_swap_steps: STEPS,
                max_quote_routes: 8,
                max_quote_steps: STEPS,
                ..Limits::default()
            },
            ..Config::default()
        };
        dex.record(
            governance(),
            EventKind::Installed {
                config: config.clone(),
            },
            |ov| ov.set_config(config),
        );
        for index in 1..=tokens {
            let info = token_info(ledger(index), TOKEN_FEE);
            let kind = EventKind::TokenApproved {
                token: TokenId(u32::from(index) - 1),
                ledger: info.ledger,
                symbol: info.symbol.clone(),
                decimals: info.decimals,
                fee: info.fee,
                minting_account: None,
                ledger_kind: info.ledger_kind,
                ledger_controllers: Vec::new(),
                ledger_module_hash: None,
            };
            dex.record(governance(), kind, |ov| {
                let id = ov.alloc_token_id().unwrap();
                ov.set_token(id, info);
            });
        }
        dex
    }

    /// The commit the next event runs in.
    pub fn next_commit(&self) -> Commit {
        let number = u64::try_from(self.events.len()).unwrap();
        Commit {
            now: START + number,
            event: EventId(number),
        }
    }

    /// Stores an event of `kind` with the rows `write` sets, then applies them.
    pub fn record(
        &mut self,
        caller: Principal,
        kind: EventKind,
        write: impl FnOnce(&mut Overlay<'_, MemStore>),
    ) {
        let mut ov = Overlay::new(&self.live);
        write(&mut ov);
        let changes = ov.into_changes();
        self.append(caller, kind, changes);
    }

    /// Stores an event with exactly `changes`, then applies them: for states no operation
    /// reaches in a test's time, such as a counter at its end.
    pub fn record_changes(&mut self, caller: Principal, kind: EventKind, changes: Changes) {
        self.append(caller, kind, changes);
    }

    /// One call: runs `op` at the next commit. On success the event is stored and its rows
    /// applied; on failure nothing changes.
    pub fn call<T, E>(
        &mut self,
        caller: Principal,
        op: impl FnOnce(&mut Overlay<'_, MemStore>, Commit) -> Result<(EventKind, T), E>,
    ) -> Result<T, E> {
        let commit = self.next_commit();
        let mut ov = Overlay::new(&self.live);
        let (kind, out) = op(&mut ov, commit)?;
        let changes = ov.into_changes();
        self.append(caller, kind, changes);
        Ok(out)
    }

    fn append(&mut self, caller: Principal, kind: EventKind, changes: Changes) {
        let commit = self.next_commit();
        let event = Event {
            time: commit.now,
            caller,
            kind,
            changes,
            parent_hash: self.tip,
        };
        let bytes = events::encode(&event).unwrap();
        assert_eq!(
            events::decode(&bytes).unwrap(),
            event,
            "an event must survive encoding"
        );
        apply(&mut self.live, &event.changes).unwrap();
        self.tip = events::hash(&bytes);
        self.events.push(event);
    }

    pub fn token(&self, index: u8) -> TokenId {
        self.live.token_by_ledger(&ledger(index)).unwrap()
    }

    pub fn pool(&self, id: PoolId) -> PoolState {
        self.live.pool(id).unwrap()
    }

    pub fn balance(&self, account: Account, token: TokenId) -> u128 {
        self.live.balance(&account, token)
    }

    pub fn set_config(&mut self, change: impl FnOnce(&mut Config)) {
        let mut config = self.live.config();
        change(&mut config);
        let kind = EventKind::ProtocolFeeSet {
            divisor: config.protocol_fee_divisor,
        };
        self.record(governance(), kind, |ov| ov.set_config(config));
    }

    pub fn create_pool(
        &mut self,
        token0: u8,
        token1: u8,
        fee: u32,
        sqrt_price_x96: U256,
    ) -> Result<PoolId, CreatePoolFailure> {
        let args = CreatePoolArgs {
            token0: ledger(token0),
            token1: ledger(token1),
            fee,
            sqrt_price_x96,
        };
        self.call(creator(), |ov, commit| {
            let created = ops::create_pool(ov, &args, commit)?;
            Ok((created.kind(), created.pool))
        })
    }

    /// A deposit: the transfer is recorded, then it settles and is credited.
    pub fn deposit(&mut self, account: Account, token: TokenId, amount: u128) {
        let commit = self.next_commit();
        let mut ov = Overlay::new(&self.live);
        let transfer = ov.alloc_transfer_id().unwrap();
        let record = TransferRecord::pull(
            transfer,
            token,
            account,
            amount,
            Purpose::Deposit,
            commit.now,
        )
        .unwrap();
        ov.set_transfer(transfer, Some(record));
        let changes = ov.into_changes();
        let kind = EventKind::DepositStarted {
            transfer,
            token,
            from: account,
            amount,
        };
        self.append(account.owner, kind, changes);
        self.settle(transfer).unwrap();
        *self.deposited.entry(token).or_default() += amount;
    }

    /// Deposits for one call: recorded together, then each settles. Returns the number of the
    /// event that started them and what each one credited.
    pub fn deposit_for_call(
        &mut self,
        account: Account,
        amounts: &[(TokenId, u128)],
        call: FundingOf,
    ) -> (EventId, Vec<Pulled>) {
        let commit = self.next_commit();
        let mut ov = Overlay::new(&self.live);
        let mut transfers = Vec::new();
        for (token, amount) in amounts {
            let id = ov.alloc_transfer_id().unwrap();
            let purpose = Purpose::Funding(commit.event);
            let record =
                TransferRecord::pull(id, *token, account, *amount, purpose, commit.now).unwrap();
            ov.set_transfer(id, Some(record));
            transfers.push(id);
        }
        let changes = ov.into_changes();
        let kind = EventKind::PullStarted {
            transfers: transfers.clone(),
            funding_of: call,
        };
        self.append(account.owner, kind, changes);
        let mut credited = Vec::new();
        for (transfer, (token, amount)) in transfers.into_iter().zip(amounts) {
            credited.push(self.settle(transfer).unwrap());
            *self.deposited.entry(*token).or_default() += amount;
        }
        (commit.event, credited)
    }

    /// Records a deposit for a call that ended before the deposit settled.
    pub fn start_late_deposit(
        &mut self,
        account: Account,
        token: TokenId,
        amount: u128,
        call: FundingOf,
    ) -> (EventId, TransferId) {
        let commit = self.next_commit();
        let mut ov = Overlay::new(&self.live);
        let id = ov.alloc_transfer_id().unwrap();
        let purpose = Purpose::Funding(commit.event);
        let record = TransferRecord::pull(id, token, account, amount, purpose, commit.now).unwrap();
        ov.set_transfer(id, Some(record));
        let changes = ov.into_changes();
        let kind = EventKind::PullStarted {
            transfers: vec![id],
            funding_of: call,
        };
        self.append(account.owner, kind, changes);
        *self.deposited.entry(token).or_default() += amount;
        (commit.event, id)
    }

    /// A settled deposit: credits it to the account it came from.
    pub fn settle(&mut self, transfer: TransferId) -> Result<Pulled, FundingFailure> {
        let block_index = u128::from(transfer.0) + 1_000;
        self.call(dex_principal(), |ov, _| {
            let credited = ops::credit(ov, transfer, block_index, false)?;
            Ok((credited.kind(), credited.pulled))
        })
    }

    /// A withdrawal of `amount` from the DEX balance of `account` to its own wallet, which
    /// gets `amount` less the fee: the balance is debited and the withdrawal recorded;
    /// `settle_withdrawal` closes it.
    pub fn withdraw(&mut self, account: Account, token: TokenId, amount: u128) -> TransferId {
        let commit = self.next_commit();
        let fee = self.live.token(token).unwrap().fee;
        let mut ov = Overlay::new(&self.live);
        ov.sub_balance(&account, token, amount).unwrap();
        let id = ov.alloc_transfer_id().unwrap();
        let amounts = PushAmounts { gross: amount, fee };
        let owner = Owner::Account(account);
        let record = TransferRecord::push(
            id,
            token,
            account,
            owner,
            amounts,
            Purpose::Withdraw,
            commit.now,
        )
        .unwrap();
        ov.set_transfer(id, Some(record));
        let changes = ov.into_changes();
        let kind = EventKind::WithdrawStarted {
            transfer: id,
            token,
            from: account,
            to: account,
            gross: amount,
            fee,
        };
        self.append(account.owner, kind, changes);
        id
    }

    /// A withdrawal the ledger executed: its record closes and its whole amount, fee
    /// included, has left the DEX.
    pub fn settle_withdrawal(&mut self, transfer: TransferId) {
        let record = self.live.transfer(transfer).unwrap();
        assert!(record.is_push());
        let kind = EventKind::TransferSettled {
            transfer,
            block_index: u128::from(transfer.0) + 1_000,
            duplicate: false,
        };
        self.record(dex_principal(), kind, |ov| ov.set_transfer(transfer, None));
        *self.deposited.get_mut(&record.token).unwrap() -= record.gross;
    }

    pub fn refund(
        &mut self,
        deposit_event: EventId,
        call: FundingOf,
        reason: RefundReason,
        credited: &[Pulled],
    ) -> Result<FundingRefund, FundingFailure> {
        self.call(dex_principal(), |ov, commit| {
            let refund = ops::refund_funding(ov, deposit_event, call, reason, credited, commit)?;
            Ok((refund.kind(), refund))
        })
    }

    pub fn open(
        &mut self,
        owner: Account,
        pool: PoolId,
        range: (i32, i32),
        amounts: LiquidityAmounts,
        source: Source,
    ) -> Result<LiquidityAdded, LiquidityFailure> {
        let args = OpenPositionArgs {
            owner,
            source,
            pool,
            tick_lower: range.0,
            tick_upper: range.1,
            amounts,
            deadline: None,
        };
        self.call(owner.owner, |ov, commit| {
            let added = ops::open_position(ov, &args, commit)?;
            Ok((EventKind::LiquidityAdded(Box::new(added.clone())), added))
        })
    }

    /// Opens a position with both desired amounts, no minimums, from the DEX balance.
    pub fn open_with(
        &mut self,
        owner: Account,
        pool: PoolId,
        range: (i32, i32),
        amount0: u128,
        amount1: u128,
    ) -> LiquidityAdded {
        self.open(
            owner,
            pool,
            range,
            desired(amount0, amount1),
            Source::DexBalance,
        )
        .unwrap()
    }

    pub fn add(
        &mut self,
        from: Account,
        position: PositionId,
        amounts: LiquidityAmounts,
        source: Source,
    ) -> Result<LiquidityAdded, LiquidityFailure> {
        let args = AddLiquidityArgs {
            from,
            source,
            position,
            amounts,
            deadline: None,
        };
        self.call(from.owner, |ov, commit| {
            let added = ops::add_liquidity(ov, &args, commit)?;
            Ok((EventKind::LiquidityAdded(Box::new(added.clone())), added))
        })
    }

    pub fn remove(
        &mut self,
        args: RemoveLiquidityArgs,
    ) -> Result<LiquidityRemoved, LiquidityFailure> {
        self.call(args.caller, |ov, commit| {
            let removed = ops::remove_liquidity(ov, &args, commit)?;
            Ok((
                EventKind::LiquidityRemoved(Box::new(removed.clone())),
                removed,
            ))
        })
    }

    /// Removes `liquidity` (all when `None`) to the owner's DEX balance, no minimums.
    pub fn remove_to_balance(
        &mut self,
        owner: Account,
        position: PositionId,
        liquidity: Option<u128>,
    ) -> LiquidityRemoved {
        self.remove(RemoveLiquidityArgs {
            caller: owner.owner,
            position,
            liquidity,
            amount0_min: 0,
            amount1_min: 0,
            to: Destination::DexBalance(owner),
            deadline: None,
        })
        .unwrap()
    }

    pub fn collect(&mut self, args: CollectFeesArgs) -> Result<FeesCollected, LiquidityFailure> {
        self.call(args.caller, |ov, commit| {
            let collected = ops::collect_fees(ov, &args, commit)?;
            Ok((
                EventKind::FeesCollected(Box::new(collected.clone())),
                collected,
            ))
        })
    }

    pub fn route(&self, request: &RouteRequest) -> ValidatedRoute {
        route::validate(request, &self.live).unwrap()
    }

    pub fn swap(&mut self, request: &RouteRequest, args: SwapArgs) -> Result<Swapped, SwapFailure> {
        let route = self.route(request);
        self.call(args.from.owner, |ov, commit| {
            let swapped = ops::swap(ov, &route, &args, commit)?;
            Ok((EventKind::Swapped(Box::new(swapped.clone())), swapped))
        })
    }

    pub fn quote(&self, request: &RouteRequest, amount: u128) -> Result<Quote, SwapFailure> {
        let route = self.route(request);
        ops::quote(&self.live, &route, amount, &mut StepBudget::new(STEPS))
    }

    /// Every check on the state and the log: the invariants, books that hold exactly what came
    /// in, a rebuild equal to the live state, and a re-run with no divergence.
    pub fn check(&self) {
        self.check_state();
        let rebuilt = replay::rebuild(self.events.iter().cloned()).unwrap();
        assert!(replay::diff(&rebuilt, &self.live).is_empty());
        let report = replay::rerun(&self.events).unwrap();
        assert_eq!(report.events, self.events.len());
        assert_eq!(report.divergences, Vec::new());
    }

    /// The checks on the state alone: the invariants, and books that hold exactly what came
    /// in.
    pub fn check_state(&self) {
        assert_eq!(invariants::check(&self.live), Vec::new());
        assert_eq!(invariants::check_pools(&self.live), Vec::new());
        let holdings = invariants::holdings(&self.live).unwrap();
        let expected: BTreeMap<TokenId, u128> = self
            .deposited
            .iter()
            .filter(|(_, amount)| **amount > 0)
            .map(|(token, amount)| (*token, *amount))
            .collect();
        let held: BTreeMap<TokenId, u128> = holdings
            .into_iter()
            .filter(|(_, amount)| *amount > 0)
            .collect();
        assert_eq!(held, expected, "the books must hold exactly what came in");
    }
}

/// Desired amounts without minimums.
pub fn desired(amount0: u128, amount1: u128) -> LiquidityAmounts {
    LiquidityAmounts {
        amount0_desired: amount0,
        amount1_desired: amount1,
        amount0_min: 0,
        amount1_min: 0,
    }
}

/// An exact input route through the pools of `fees`, starting at token `first` and naming
/// each next token by its index.
pub fn exact_input(first: u8, hops: &[(u8, u32)]) -> RouteRequest {
    RouteRequest::ExactInput {
        token_in: ledger(first),
        path: hops
            .iter()
            .map(|(token, fee)| PathKey {
                intermediary_token: ledger(*token),
                fee: *fee,
            })
            .collect(),
    }
}

/// An exact output route: `hops` name each hop's input token in swap order, then `last` is
/// the output.
pub fn exact_output(hops: &[(u8, u32)], last: u8) -> RouteRequest {
    RouteRequest::ExactOutput {
        token_out: ledger(last),
        path: hops
            .iter()
            .map(|(token, fee)| PathKey {
                intermediary_token: ledger(*token),
                fee: *fee,
            })
            .collect(),
    }
}

/// Swap arguments from and to the DEX balance of `account`.
pub fn balance_swap(account: Account, amount: u128, limit: u128) -> SwapArgs {
    SwapArgs {
        from: account,
        source: Source::DexBalance,
        to: Destination::DexBalance(account),
        amount,
        limit,
        deadline: None,
    }
}

pub fn governance() -> Principal {
    Principal::from_slice(&[0x60; 29])
}

pub fn creator() -> Principal {
    Principal::from_slice(&[0x61; 29])
}

pub fn dex_principal() -> Principal {
    Principal::from_slice(&[0x62; 10])
}

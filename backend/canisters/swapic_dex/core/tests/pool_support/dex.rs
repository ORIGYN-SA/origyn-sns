//! A DEX used the way the canister uses the core: every call runs one operation on an
//! overlay, its changes go into an event of the log, and only then does the state change.
//! `check` proves the state sound, the books exact, and the log able to rebuild the state
//! and re-run every engine event with the same results.

use std::collections::BTreeMap;

use alloy_primitives::U256;
use candid::Principal;
use swapic_dex_core::events::{
    self, DepositReceipt, Event, EventKind, FeesCollected, LiquidityAdded, LiquidityRemoved,
    RefundReason, Source, Swapped, GENESIS_PARENT,
};
use swapic_dex_core::invariants;
use swapic_dex_core::journal::{
    deposit_memo, DepositCall, ErrorText, LedgerReply, Owner, Purpose, RecordStart, TransferRecord,
    WithdrawalAmounts,
};
use swapic_dex_core::ops::{
    self, AddLiquidityArgs, CollectFeesArgs, Commit, CreatePoolArgs, CreatePoolFailure,
    DepositFailure, DepositRefund, Destination, LiquidityAmounts, LiquidityFailure,
    OpenPositionArgs, Quote, RemoveLiquidityArgs, SettledDeposit, SwapArgs, SwapFailure,
};
use swapic_dex_core::pool::StepBudget;
use swapic_dex_core::replay;
use swapic_dex_core::route::{self, PathKey, RouteRequest, SwapMode, ValidatedRoute};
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
    /// Deposits made so far: each one's memo and block index.
    receipts: u64,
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
            receipts: 0,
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
            // The principal every governance event here is recorded as sent by: the re-run
            // holds each one to the SNS governance the install names.
            sns_governance: governance(),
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
        let stored = events::decode(&bytes).unwrap();
        let recorded = Event {
            changes: events::recorded_changes(&event.kind, &event.changes).into_owned(),
            ..event.clone()
        };
        assert_eq!(stored, recorded, "an event must store its recorded form");
        // The state gets every row, as the canister's commit writes them; the log keeps the
        // stored form, a swap's crossed tick rows left out.
        apply(&mut self.live, &event.changes).unwrap();
        self.tip = events::hash(&bytes);
        self.events.push(stored);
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

    /// A deposit that landed for a call, with a memo and a block index of its own: its
    /// receipt. The call's operation credits it, or `refund_deposits` sends it back; either
    /// counts it in what came in.
    pub fn receipt(&mut self, from: Account, token: TokenId, amount: u128) -> DepositReceipt {
        self.receipts += 1;
        DepositReceipt {
            token,
            from,
            amount,
            memo: deposit_memo(self.receipts),
            block_index: u128::from(self.receipts),
        }
    }

    /// Counts landed deposits in what came in.
    fn came_in<'a>(&mut self, deposits: impl IntoIterator<Item = &'a DepositReceipt>) {
        for deposit in deposits {
            *self.deposited.entry(deposit.token).or_default() += deposit.amount;
        }
    }

    /// A `deposit` call that landed: credited to `account` in one commit.
    pub fn deposit(&mut self, account: Account, token: TokenId, amount: u128) {
        let receipt = self.receipt(account, token, amount);
        self.call(account.owner, |ov, _| {
            Ok::<_, DepositFailure>((ops::deposit(ov, &receipt)?, ()))
        })
        .unwrap();
        self.came_in([&receipt]);
    }

    /// The landed deposits that pay for the desired `amounts` of `pool`'s tokens from the
    /// wallet of `from`: one per token above zero. None for a DEX balance source.
    pub fn wallet_deposits(
        &mut self,
        from: Account,
        pool: PoolId,
        amounts: &LiquidityAmounts,
        source: Source,
    ) -> [Option<DepositReceipt>; 2] {
        if source == Source::DexBalance {
            return [None, None];
        }
        let state = self.pool(pool);
        let pays = [
            (state.token0, amounts.amount0_desired),
            (state.token1, amounts.amount1_desired),
        ];
        pays.map(|(token, amount)| (amount > 0).then(|| self.receipt(from, token, amount)))
    }

    /// A deposit for a call whose ledger answer was lost: saved as its journal record, which
    /// the settle timer settles later (`settle`). Returns the record's id.
    pub fn lose_deposit(
        &mut self,
        account: Account,
        token: TokenId,
        amount: u128,
        purpose: Purpose,
    ) -> TransferId {
        self.receipts += 1;
        let memo = deposit_memo(self.receipts);
        self.call(account.owner, |ov, commit| {
            let call = DepositCall {
                token,
                from: account,
                amount,
                purpose,
                memo,
                created_at_time: commit.now,
            };
            let id = ov.alloc_transfer_id().unwrap();
            ov.set_transfer(id, Some(call.record(id, commit.event)));
            let kind = EventKind::DepositStarted {
                transfer: id,
                token,
                from: account,
                amount,
                purpose,
                memo,
                created_at_time: commit.now,
                reply: LedgerReply::Unknown {
                    message: ErrorText::new("lost"),
                },
            };
            Ok::<_, DepositFailure>((kind, id))
        })
        .unwrap()
    }

    /// The settle timer found the deposit `transfer` executed: it is closed by the core rule,
    /// credited, or sent back when its call has ended.
    pub fn settle(&mut self, transfer: TransferId) -> Result<SettledDeposit, DepositFailure> {
        let record = self.live.transfer(transfer);
        let block_index = u128::from(transfer.0) + 1_000;
        let settled = self.call(dex_principal(), |ov, commit| {
            let settled = ops::settle_deposit(ov, transfer, block_index, false, commit)?;
            Ok::<_, DepositFailure>((settled.kind(), settled))
        })?;
        if let Some(record) = record {
            *self.deposited.entry(record.token).or_default() += record.amount;
        }
        Ok(settled)
    }

    /// A withdrawal from the DEX balance of `account` to its own wallet that takes `total` from
    /// the balance: the wallet gets `total` less the fee. `settle_withdrawal` closes it.
    pub fn withdraw(&mut self, account: Account, token: TokenId, total: u128) -> TransferId {
        let fee = self.live.token(token).unwrap().fee;
        let amounts = WithdrawalAmounts {
            amount: total - fee,
            fee,
        };
        self.call(account.owner, |ov, commit| {
            ov.sub_balance(&account, token, total).unwrap();
            let id = ov.alloc_transfer_id().unwrap();
            let start = RecordStart {
                purpose: Purpose::Withdraw,
                event: commit.event,
                now: commit.now,
            };
            let owner = Owner::Account(account);
            let record =
                TransferRecord::withdrawal(id, token, account, owner, amounts, start).unwrap();
            ov.set_transfer(id, Some(record));
            let kind = EventKind::WithdrawStarted {
                transfer: id,
                token,
                from: account,
                to: account,
                amount: amounts.amount,
                fee,
            };
            Ok::<_, DepositFailure>((kind, id))
        })
        .unwrap()
    }

    /// A withdrawal the ledger executed: its record closes and its whole amount, fee
    /// included, has left the DEX.
    pub fn settle_withdrawal(&mut self, transfer: TransferId) {
        let record = self.live.transfer(transfer).unwrap();
        assert!(record.is_withdrawal());
        let kind = EventKind::TransferSettled {
            transfer,
            block_index: u128::from(transfer.0) + 1_000,
            duplicate: false,
        };
        self.record(dex_principal(), kind, |ov| ov.set_transfer(transfer, None));
        *self.deposited.get_mut(&record.token).unwrap() -= record.in_transit().unwrap();
    }

    /// Sends back `deposits`, the landed deposits of a call for `purpose` that could not use
    /// them.
    pub fn refund_deposits(
        &mut self,
        purpose: Purpose,
        reason: RefundReason,
        deposits: &[DepositReceipt],
    ) -> Result<DepositRefund, DepositFailure> {
        let refund = self.call(dex_principal(), |ov, commit| {
            let refund = ops::refund_deposits(ov, purpose, reason, deposits, commit)?;
            Ok::<_, DepositFailure>((refund.kind(), refund))
        })?;
        self.came_in(deposits);
        Ok(refund)
    }

    /// Opens a position. From the wallet, landed deposits of the desired amounts pay for it.
    pub fn open(
        &mut self,
        owner: Account,
        pool: PoolId,
        range: (i32, i32),
        amounts: LiquidityAmounts,
        source: Source,
    ) -> Result<LiquidityAdded, LiquidityFailure> {
        let deposits = self.wallet_deposits(owner, pool, &amounts, source);
        self.open_paid(owner, pool, range, amounts, source, deposits)
    }

    /// Opens a position paid by `deposits`: landed deposits for a wallet source.
    pub fn open_paid(
        &mut self,
        owner: Account,
        pool: PoolId,
        range: (i32, i32),
        amounts: LiquidityAmounts,
        source: Source,
        deposits: [Option<DepositReceipt>; 2],
    ) -> Result<LiquidityAdded, LiquidityFailure> {
        let args = OpenPositionArgs {
            owner,
            source,
            pool,
            tick_lower: range.0,
            tick_upper: range.1,
            amounts,
            deadline: None,
            deposits,
        };
        let added = self.call(owner.owner, |ov, commit| {
            let added = ops::open_position(ov, &args, commit)?;
            let kind = EventKind::LiquidityAdded(Box::new(added.clone()));
            Ok::<_, LiquidityFailure>((kind, added))
        })?;
        self.came_in(deposits.iter().flatten());
        Ok(added)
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

    /// Adds to a position. From the wallet, landed deposits of the desired amounts pay for it.
    pub fn add(
        &mut self,
        from: Account,
        position: PositionId,
        amounts: LiquidityAmounts,
        source: Source,
    ) -> Result<LiquidityAdded, LiquidityFailure> {
        let deposits = match self.live.position(position) {
            Some(held) => self.wallet_deposits(from, held.pool, &amounts, source),
            None => [None, None],
        };
        self.add_paid(from, position, amounts, source, deposits)
    }

    /// Adds to a position, paid by `deposits`: landed deposits for a wallet source.
    pub fn add_paid(
        &mut self,
        from: Account,
        position: PositionId,
        amounts: LiquidityAmounts,
        source: Source,
        deposits: [Option<DepositReceipt>; 2],
    ) -> Result<LiquidityAdded, LiquidityFailure> {
        let args = AddLiquidityArgs {
            from,
            source,
            position,
            amounts,
            deadline: None,
            deposits,
        };
        let added = self.call(from.owner, |ov, commit| {
            let added = ops::add_liquidity(ov, &args, commit)?;
            let kind = EventKind::LiquidityAdded(Box::new(added.clone()));
            Ok::<_, LiquidityFailure>((kind, added))
        })?;
        self.came_in(deposits.iter().flatten());
        Ok(added)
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

    /// A swap. From the wallet without a deposit given, a landed deposit pays for it: the
    /// input (exact input) or the most the route may take (exact output).
    pub fn swap(&mut self, request: &RouteRequest, args: SwapArgs) -> Result<Swapped, SwapFailure> {
        let route = self.route(request);
        let args = match (args.source, args.deposit) {
            (Source::Wallet, None) => {
                let deposited = match route.mode() {
                    SwapMode::ExactInput => args.amount,
                    SwapMode::ExactOutput => args.limit,
                };
                let deposit = self.receipt(args.from, route.token_in(), deposited);
                SwapArgs {
                    deposit: Some(deposit),
                    ..args
                }
            }
            _ => args,
        };
        let swapped = self.call(args.from.owner, |ov, commit| {
            let swapped = ops::swap(ov, &route, &args, commit)?;
            let kind = EventKind::Swapped(Box::new(swapped.clone()));
            Ok::<_, SwapFailure>((kind, swapped))
        })?;
        self.came_in(args.deposit.iter());
        Ok(swapped)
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
        deposit: None,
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

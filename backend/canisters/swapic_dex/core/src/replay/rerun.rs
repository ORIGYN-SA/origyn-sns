//! Re-running the events of the log against the state rebuilt just before each one.
//!
//! Rebuilding applies recorded changes, so it proves the log and the state agree. Re-running
//! goes further: it executes each event again from its recorded intent and time and checks
//! that today's code writes the same rows and produces the same payload. A code change that
//! alters any result of the past shows up as a divergence, per account, token and pool.
//!
//! `rerun` runs the engine events again. `rerun_all` also runs every other kind, by the rule
//! of the code that writes it: user withdrawals through the same `ops::start_withdrawal`
//! the canister uses, settings and token rows through the governance rules, transfer
//! outcomes through the record's closing credit, and the journal events by what their
//! payload and the record before them allow.
//!
//! Both also hold every event to the authority of its recorded caller under the config just
//! before it, so an event that the canister's own checks would have refused to that caller
//! is a divergence even when its rows add up.
//!
//! A swap's event stores no crossed tick rows. Its re-run is compared with the stored rows
//! in that same form, and the state goes on with the stored rows plus the tick rows the
//! re-run wrote. A swap whose re-run is refused stops the re-run, as nothing else can write
//! those rows.

use candid::Principal;

use super::{apply_completed, diff, ReplayError, StateDiff, TickRows};
use crate::events::{
    self, Delivery, DepositReceipt, Event, EventKind, FeesCollected, LiquidityAdded,
    LiquidityRemoved, PauseBy, RefundReason, Swapped, TokenFeeBy,
};
use crate::governance::{self, ActionError, Approval, Change, LedgerFacts, REQUIRED_STANDARDS};
use crate::journal::{
    DepositCall, DepositFee, FailCause, LedgerError, LedgerReply, Owner, Purpose, TransferRecord,
    TransferState,
};
use crate::ops::{
    self, AddLiquidityArgs, CollectFeesArgs, Commit, CreatePoolArgs, CreatePoolFailure,
    DepositFailure, Destination, LiquidityAmounts, LiquidityFailure, OpenPositionArgs,
    RemoveLiquidityArgs, SwapArgs, SwapFailure, Unexpected, WithdrawStart, WithdrawStartFailure,
};
use crate::route::{self, PathKey, RouteError, RouteRequest, SwapMode};
use crate::store::{apply, ApplyError, Changes, MemStore, Overlay, Store};
use crate::types::{
    Account, BuildVersion, Config, EventId, FeeTier, PauseState, PoolId, PoolState, TokenId,
    TokenPauseBy, TransferId,
};

/// Why the recorded intent of an event no longer runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RerunFailure {
    /// The event names a token or a pool the state before it does not hold.
    MissingToken(TokenId),
    MissingPool(PoolId),
    Route(RouteError),
    CreatePool(CreatePoolFailure),
    Liquidity(LiquidityFailure),
    Swap(SwapFailure),
    Deposit(DepositFailure),
    /// The re-run's changes do not apply to the state before the event.
    Apply(ApplyError),
    /// A user withdrawal no longer starts from its payload.
    Withdraw(WithdrawStartFailure),
    /// A change of the settings or of a token row, or a collection of protocol fees, that
    /// the rule of its SNS, guardian or DEX action refuses.
    Change(ActionError),
    /// The event names a transfer record the state before it does not hold.
    MissingTransfer(TransferId),
    /// A resolution names a record that is not Stuck: only Stuck records are resolved.
    NotStuck(TransferId),
    /// The event writes the record in a way its payload, or the record before it, does not
    /// allow, or names an outcome its record cannot have.
    Record(TransferId),
    /// `Installed` after the first event.
    InstalledAgain,
    /// A row the re-run writes is missing or refused.
    Unexpected(Box<Unexpected>),
    /// The event's recorded caller lacks the authority its kind needs under the config of
    /// the state before it.
    Unauthorized {
        caller: Principal,
    },
}

impl From<Unexpected> for RerunFailure {
    fn from(error: Unexpected) -> Self {
        Self::Unexpected(Box::new(error))
    }
}

/// One event whose re-run does not match its record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Divergence {
    pub event: EventId,
    /// The re-run refused the recorded intent.
    pub refused: Option<RerunFailure>,
    /// The recorded payload and the re-run's, when they differ.
    pub payload: Option<(EventKind, EventKind)>,
    /// The state after the recorded changes (left) against the state after the re-run's
    /// (right): every account, token, pool and row that differs.
    pub state: StateDiff,
}

/// The result of a re-run of a whole log.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RerunReport {
    /// Events applied.
    pub events: usize,
    /// Engine events executed again.
    pub rerun: usize,
    /// Events of every other kind run again by their rule (`rerun_all` only).
    pub checked: usize,
    pub divergences: Vec<Divergence>,
}

/// A re-run's result before it is compared with the record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Rerun {
    pub(crate) kind: EventKind,
    pub(crate) changes: Changes,
}

/// Re-runs every engine event of `events` (the whole log, from event 0) against the state
/// rebuilt just before it: `PoolCreated`, `Swapped`, `LiquidityAdded`, `LiquidityRemoved`,
/// `FeesCollected`, `Deposited`, `TransferSettled` of a deposit, and `DepositRefunded`. Every
/// other event's recorded changes are applied as recorded. Errors only when the recorded
/// changes themselves do not apply, or when a swap's re-run is refused (`SwapRefused`): its
/// crossed tick rows are then unknown.
pub fn rerun(events: &[Event]) -> Result<RerunReport, ReplayError> {
    rerun_with(events, None, &mut |_, _| {})
}

/// Re-runs every event of `events`, the log of the DEX canister `dex`: the engine events as
/// `rerun` does, and every other kind by its rule (`run` has one arm per kind), so no event's
/// rows are applied unchecked. A withdrawal to `dex` itself is refused, as the canister
/// refuses one.
pub fn rerun_all(events: &[Event], dex: &Principal) -> Result<RerunReport, ReplayError> {
    rerun_with(events, Some(dex), &mut |_, _| {})
}

/// `rerun`, or `rerun_all` with `dex`, with a hook that may change each re-run's result
/// before it is compared, so tests can prove that one changed result gives exactly that
/// divergence.
pub(crate) fn rerun_with(
    events: &[Event],
    dex: Option<&Principal>,
    hook: &mut dyn FnMut(EventId, &mut Rerun),
) -> Result<RerunReport, ReplayError> {
    let mut store = MemStore::default();
    let mut report = RerunReport::default();
    let mut before = Before::default();
    for (event, number) in events.iter().zip(0u64..) {
        let id = EventId(number);
        if let Some(failure) = unauthorized(&store, event, &before) {
            report.divergences.push(Divergence {
                event: id,
                refused: Some(failure),
                payload: None,
                state: StateDiff::default(),
            });
        }
        // The tick rows a swap's re-run wrote, which its event leaves out.
        let mut derived = None;
        if let Some((arm, result)) = execute(&store, event, id, dex) {
            match arm {
                Arm::Engine => report.rerun = report.rerun.saturating_add(1),
                Arm::Rule => report.checked = report.checked.saturating_add(1),
            }
            let divergence = match result {
                Ok(mut rerun) => {
                    hook(id, &mut rerun);
                    let divergence = compare(&store, event, id, &rerun)?;
                    derived = swapped(event).then_some(rerun.changes.ticks);
                    divergence
                }
                Err(failure) if swapped(event) => {
                    return Err(ReplayError::SwapRefused {
                        event: id,
                        failure: Box::new(failure),
                    })
                }
                Err(failure) => Some(Divergence {
                    event: id,
                    refused: Some(failure),
                    payload: None,
                    state: StateDiff::default(),
                }),
            };
            report.divergences.extend(divergence);
        }
        before.pass(&store, event);
        apply_completed(&mut store, event, id, derived)?;
        report.events = report.events.saturating_add(1);
    }
    Ok(report)
}

/// Whether `event` is a swap, whose event leaves out the crossed tick rows.
fn swapped(event: &Event) -> bool {
    matches!(event.kind, EventKind::Swapped(_))
}

/// The tick rows a swap's event leaves out: the rows the swap writes when it runs again on
/// `store`, the state just before event `id`, or why it does not run. `None` for every other
/// kind, which stores all its rows.
pub(super) fn swap_ticks(
    store: &MemStore,
    event: &Event,
    id: EventId,
) -> Option<Result<TickRows, RerunFailure>> {
    let EventKind::Swapped(swapped) = &event.kind else {
        return None;
    };
    let mut ov = Overlay::new(store);
    let commit = Commit {
        now: event.time,
        event: id,
    };
    Some(swap(&mut ov, swapped, commit).map(|_| ov.into_changes().ticks))
}

/// Who sent an event and when: every event one message writes has both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Message {
    caller: Principal,
    time: u64,
}

impl Message {
    fn of(event: &Event) -> Self {
        Self {
            caller: event.caller,
            time: event.time,
        }
    }
}

/// What the events before one allow it, for the kinds the DEX writes only right after
/// another event of the same message: the upgrade whose message is still writing, with the
/// version it installs (only an upgrade resolves a transfer), and the withdrawal that the
/// event just before failed for lack of funds, with its token (only then does the DEX pause
/// a token itself).
#[derive(Debug, Default)]
struct Before {
    upgrade: Option<(Message, BuildVersion)>,
    refused: Option<(Message, TransferId, TokenId)>,
}

impl Before {
    /// Moves past `event`, with `store` the state just before it.
    fn pass(&mut self, store: &MemStore, event: &Event) {
        let message = Message::of(event);
        // An upgrade's message ends at the first event of another message.
        if self.upgrade.is_some_and(|(upgrade, _)| upgrade != message) {
            self.upgrade = None;
        }
        if let EventKind::Upgraded { version, .. } = event.kind {
            self.upgrade = Some((message, version));
        }
        self.refused = match &event.kind {
            EventKind::TransferFailed {
                transfer,
                cause: FailCause::Reply(LedgerReply::Refused(LedgerError::InsufficientFunds { .. })),
            } => store
                .transfer(*transfer)
                .filter(TransferRecord::is_withdrawal)
                .map(|record| (message, *transfer, record.token)),
            _ => None,
        };
    }
}

/// The failure of an event whose recorded caller lacks the authority of its kind, under the
/// config of the state just before it. SNS governance alone changes the settings, approves
/// tokens and collects protocol fees; a guardian may only pause; a user moves only its own
/// balances and opens positions only for itself. A remove or a collect is checked by the
/// engine itself, which gets the recorded caller. The DEX pauses a token itself only in the
/// message that failed a withdrawal of that token for lack of funds, right after that
/// failure, and never resumes one; only the message of an upgrade resolves a transfer, with
/// that upgrade's version. The other kinds the DEX writes for itself keep their own rules.
fn unauthorized(store: &MemStore, event: &Event, before: &Before) -> Option<RerunFailure> {
    let config = store.config();
    let caller = event.caller;
    let message = Message::of(event);
    let governance = caller == config.sns_governance;
    let guardian = config.guardians.contains(&caller);
    let allowed = match &event.kind {
        EventKind::TokenApproved { .. }
        | EventKind::FeeTierAdded { .. }
        | EventKind::LimitsSet { .. }
        | EventKind::GuardiansChanged { .. }
        | EventKind::ProtocolFeeSet { .. }
        | EventKind::ProtocolFeesCollected { .. }
        | EventKind::PauseChanged {
            by: PauseBy::Sns, ..
        }
        | EventKind::TokenPauseChanged {
            by: TokenPauseBy::Sns,
            ..
        }
        | EventKind::TokenFeeUpdated {
            by: TokenFeeBy::Sns,
            ..
        } => governance,
        EventKind::PauseChanged {
            by: PauseBy::Guardian,
            paused,
        } => guardian && only_pauses(&config.paused, paused),
        EventKind::TokenPauseChanged {
            by: TokenPauseBy::Guardian,
            paused,
            ..
        } => guardian && *paused,
        EventKind::TokenPauseChanged {
            by: TokenPauseBy::Dex { transfer },
            paused,
            token,
        } => *paused && before.refused == Some((message, *transfer, *token)),
        EventKind::TransferResolved { version, .. } => before.upgrade == Some((message, *version)),
        EventKind::WithdrawStarted { from, .. } => from.owner == caller,
        EventKind::Swapped(swapped) => swapped.from.owner == caller,
        EventKind::LiquidityAdded(added) => {
            added.from.owner == caller && added.owner.owner == caller
        }
        _ => true,
    };
    (!allowed).then_some(RerunFailure::Unauthorized { caller })
}

/// Whether every switch that was on stays on: a guardian may pause, never resume.
fn only_pauses(before: &PauseState, after: &PauseState) -> bool {
    // Every field by name: a new kind of pause does not compile until it is checked here.
    let PauseState {
        swaps,
        add_liquidity,
        remove_liquidity,
        deposits,
        withdrawals,
    } = *before;
    [
        (swaps, after.swaps),
        (add_liquidity, after.add_liquidity),
        (remove_liquidity, after.remove_liquidity),
        (deposits, after.deposits),
        (withdrawals, after.withdrawals),
    ]
    .iter()
    .all(|(was, now)| !was || *now)
}

/// The divergence between a re-run and its record, if any. The re-run's changes are
/// compared in the form the event stores them (`events::recorded_changes`): a swap's
/// crossed tick rows are left out of both sides, so a swap whose event stores any differs.
fn compare(
    store: &MemStore,
    event: &Event,
    id: EventId,
    rerun: &Rerun,
) -> Result<Option<Divergence>, ReplayError> {
    let payload = (rerun.kind != event.kind).then(|| (event.kind.clone(), rerun.kind.clone()));
    let stored = events::recorded_changes(&event.kind, &rerun.changes);
    if payload.is_none() && *stored == event.changes {
        return Ok(None);
    }
    let mut recorded = store.clone();
    apply(&mut recorded, &event.changes)
        .map_err(|error| ReplayError::Apply { event: id, error })?;
    let mut again = store.clone();
    let (refused, state) = match apply(&mut again, &stored) {
        Ok(()) => (None, diff(&recorded, &again)),
        Err(error) => (Some(RerunFailure::Apply(error)), StateDiff::default()),
    };
    let diverged = refused.is_some() || payload.is_some() || !state.is_empty();
    Ok(diverged.then_some(Divergence {
        event: id,
        refused,
        payload,
        state,
    }))
}

/// How an event is run again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arm {
    /// Through the engine operation that wrote it.
    Engine,
    /// By the rule of the code that wrote it (`rerun_all` only).
    Rule,
}

/// The arm an event ran in and the payload it gave, or `None` when it is not run again.
type Ran = Option<(Arm, Result<EventKind, RerunFailure>)>;

/// Executes one event again on an overlay of the state before it; `None` for a kind that is
/// not run again (without `dex`, every kind but the engine events).
fn execute(
    store: &MemStore,
    event: &Event,
    id: EventId,
    dex: Option<&Principal>,
) -> Option<(Arm, Result<Rerun, RerunFailure>)> {
    let commit = Commit {
        now: event.time,
        event: id,
    };
    let mut ov = Overlay::new(store);
    let (arm, kind) = run(&mut ov, event, commit, dex)?;
    let rerun = kind.map(|kind| Rerun {
        kind,
        changes: ov.into_changes(),
    });
    Some((arm, rerun))
}

/// An engine event's arm.
fn engine(kind: Result<EventKind, RerunFailure>) -> Ran {
    Some((Arm::Engine, kind))
}

/// The arm of a kind run by its rule: it runs only when the DEX is known.
fn rule<'a>(
    dex: Option<&'a Principal>,
    run: impl FnOnce(&'a Principal) -> Result<EventKind, RerunFailure>,
) -> Ran {
    dex.map(|dex| (Arm::Rule, run(dex)))
}

/// Runs `event` again on `ov`, one arm per kind. Where a rule cannot derive the payload
/// again, it keeps the recorded one, so `compare` checks the rows alone.
fn run<S: Store>(
    ov: &mut Overlay<'_, S>,
    event: &Event,
    commit: Commit,
    dex: Option<&Principal>,
) -> Ran {
    let recorded = || Ok(event.kind.clone());
    match &event.kind {
        EventKind::PoolCreated {
            token0,
            token1,
            fee,
            sqrt_price_x96,
            ..
        } => engine(pool_created(
            ov,
            [*token0, *token1],
            fee.pips(),
            *sqrt_price_x96,
            commit,
        )),
        EventKind::Swapped(swapped) => engine(swap(ov, swapped, commit)),
        EventKind::LiquidityAdded(added) => engine(liquidity_added(ov, added, commit)),
        EventKind::LiquidityRemoved(removed) => {
            engine(liquidity_removed(ov, removed, event.caller, commit))
        }
        EventKind::FeesCollected(collected) => {
            engine(fees_collected(ov, collected, event.caller, commit))
        }
        EventKind::Deposited {
            token,
            from,
            amount,
            memo,
            block_index,
        } => {
            let deposit = DepositReceipt {
                token: *token,
                from: *from,
                amount: *amount,
                memo: *memo,
                block_index: *block_index,
            };
            engine(ops::deposit(ov, &deposit).map_err(RerunFailure::Deposit))
        }
        EventKind::DepositRefunded {
            purpose,
            reason,
            deposits,
            ..
        } => engine(deposit_refunded(ov, *purpose, reason, deposits, commit)),
        EventKind::TransferSettled {
            transfer,
            block_index,
            duplicate,
        } => match ov.transfer(*transfer) {
            // A deposit goes through the engine; a settled withdrawal only closes its record.
            Some(record) if !record.is_withdrawal() => engine(
                ops::settle_deposit(ov, *transfer, *block_index, *duplicate, commit)
                    .map(|settled| settled.kind())
                    .map_err(RerunFailure::Deposit),
            ),
            _ => rule(dex, |_| {
                close(ov, *transfer, true).and_then(|()| recorded())
            }),
        },
        EventKind::Installed { config } => rule(dex, |_| installed(ov, config, commit)),
        EventKind::Upgraded {
            version,
            commit_hash,
        } => rule(dex, |_| Ok(upgraded(ov, *version, commit_hash))),
        EventKind::TokenApproved {
            ledger,
            symbol,
            decimals,
            fee,
            minting_account,
            ledger_kind,
            ledger_controllers,
            ledger_module_hash,
            ..
        } => {
            let approval = Approval {
                ledger: *ledger,
                symbol: symbol.clone(),
                decimals: *decimals,
                fee: *fee,
                ledger_kind: *ledger_kind,
            };
            // The event keeps what the ledger answered but its standards, which the approval
            // checked: the required ones were listed.
            let facts = LedgerFacts {
                symbol: symbol.clone(),
                decimals: *decimals,
                fee: *fee,
                minting_account: *minting_account,
                standards: REQUIRED_STANDARDS.map(String::from).to_vec(),
                controllers: ledger_controllers.clone(),
                module_hash: *ledger_module_hash,
            };
            let facts = Box::new(facts);
            rule(dex, |_| {
                settings(ov, &Change::ApproveToken { approval, facts }, commit)
            })
        }
        EventKind::FeeTierAdded { fee, tick_spacing } => {
            let tier = FeeTier {
                fee: *fee,
                tick_spacing: *tick_spacing,
            };
            rule(dex, |_| settings(ov, &Change::AddFeeTier(tier), commit))
        }
        EventKind::LimitsSet { limits } => {
            rule(dex, |_| settings(ov, &Change::SetLimits(*limits), commit))
        }
        EventKind::PauseChanged { by, paused } => {
            let change = Change::SetPaused {
                paused: *paused,
                by: *by,
            };
            rule(dex, |_| settings(ov, &change, commit))
        }
        EventKind::GuardiansChanged { guardians } => {
            let change = Change::SetGuardians(guardians.clone());
            rule(dex, |_| settings(ov, &change, commit))
        }
        EventKind::ProtocolFeeSet { divisor } => {
            let change = Change::SetProtocolFee { divisor: *divisor };
            rule(dex, |_| settings(ov, &change, commit))
        }
        EventKind::TokenPauseChanged { token, paused, by } => {
            let change = Change::SetTokenPaused {
                token: *token,
                paused: *paused,
                by: *by,
            };
            rule(dex, |_| settings(ov, &change, commit))
        }
        EventKind::TokenFeeUpdated {
            token, new_fee, by, ..
        } => {
            let change = Change::UpdateTokenFee {
                token: *token,
                fee: *new_fee,
                by: *by,
            };
            rule(dex, |_| settings(ov, &change, commit))
        }
        EventKind::ProtocolFeesCollected {
            token, amount, to, ..
        } => rule(dex, |dex| {
            protocol_fees_collected(ov, (*token, *amount, *to), dex, commit)
        }),
        EventKind::WithdrawStarted {
            token,
            from,
            to,
            amount,
            ..
        } => {
            let start = WithdrawStart {
                token: *token,
                from: *from,
                to: *to,
                amount: *amount,
            };
            rule(dex, |dex| {
                ops::start_withdrawal(ov, &start, dex, commit)
                    .map(|started| started.kind())
                    .map_err(RerunFailure::Withdraw)
            })
        }
        EventKind::DepositStarted {
            transfer,
            token,
            from,
            amount,
            purpose,
            memo,
            created_at_time,
            ..
        } => {
            let call = DepositCall {
                token: *token,
                from: *from,
                amount: *amount,
                purpose: *purpose,
                memo: *memo,
                created_at_time: *created_at_time,
            };
            rule(dex, |_| {
                deposit_started(ov, event, (*transfer, &call), commit).and_then(|()| recorded())
            })
        }
        EventKind::TransferPending {
            transfer, attempt, ..
        } => rule(dex, |_| {
            answered(ov, event, (*transfer, None), |record| {
                record.attempts == *attempt
            })
            .and_then(|()| recorded())
        }),
        EventKind::TransferRetried {
            transfer,
            created_at_time,
            ..
        } => rule(dex, |_| {
            answered(ov, event, (*transfer, Some(*created_at_time)), |_| true)
                .and_then(|()| recorded())
        }),
        EventKind::TransferStuck { transfer } => rule(dex, |_| {
            stuck(ov, event, *transfer).and_then(|()| recorded())
        }),
        EventKind::TransferFailed { transfer, .. } => rule(dex, |_| {
            close(ov, *transfer, false).and_then(|()| recorded())
        }),
        EventKind::TransferResolved {
            transfer,
            executed,
            block_index,
            ..
        } => rule(dex, |_| {
            resolved(ov, *transfer, *executed, *block_index).and_then(|()| recorded())
        }),
    }
}

/// A recorded refund of landed deposits, or of a late deposit, rebuilt from its journal
/// record alone.
fn deposit_refunded<S: Store>(
    ov: &mut Overlay<'_, S>,
    purpose: Purpose,
    reason: &RefundReason,
    deposits: &[DepositReceipt],
    commit: Commit,
) -> Result<EventKind, RerunFailure> {
    match *reason {
        // A late deposit's refund is rebuilt from its journal record alone.
        RefundReason::LateSettle {
            transfer,
            block_index,
            duplicate,
        } => ops::settle_deposit(ov, transfer, block_index, duplicate, commit)
            .map(|settled| settled.kind()),
        _ => ops::refund_deposits(ov, purpose, reason.clone(), deposits, commit)
            .map(|refund| refund.kind()),
    }
    .map_err(RerunFailure::Deposit)
}

/// `Installed`: the first event, which writes its config and nothing else.
fn installed<S: Store>(
    ov: &mut Overlay<'_, S>,
    config: &Config,
    commit: Commit,
) -> Result<EventKind, RerunFailure> {
    if commit.event != EventId(0) {
        return Err(RerunFailure::InstalledAgain);
    }
    ov.set_config(config.clone());
    Ok(EventKind::Installed {
        config: config.clone(),
    })
}

/// `Upgraded`: the config keeps everything but the new version and commit hash.
fn upgraded<S: Store>(
    ov: &mut Overlay<'_, S>,
    version: BuildVersion,
    commit_hash: &str,
) -> EventKind {
    let config = ov.config();
    ov.set_config(Config {
        version,
        commit_hash: commit_hash.to_owned(),
        ..config
    });
    EventKind::Upgraded {
        version,
        commit_hash: commit_hash.to_owned(),
    }
}

/// A change of the settings or of a token row by the rule of its SNS, guardian or DEX action,
/// the one the canister applies (`governance::apply_change`).
fn settings<S: Store>(
    ov: &mut Overlay<'_, S>,
    change: &Change,
    commit: Commit,
) -> Result<EventKind, RerunFailure> {
    governance::apply_change(ov, change, commit.event).map_err(RerunFailure::Change)
}

/// A collection of protocol fees: `amount + fee` out of the token's protocol fees, and the
/// withdrawal record that sends `amount` to `to`, as the SNS action writes them.
fn protocol_fees_collected<S: Store>(
    ov: &mut Overlay<'_, S>,
    (token, amount, to): (TokenId, u128, Account),
    dex: &Principal,
    commit: Commit,
) -> Result<EventKind, RerunFailure> {
    let amounts = governance::take_protocol_fees(ov, token, Some(amount), &to, dex)
        .map_err(RerunFailure::Change)?;
    let owner = Owner::Protocol;
    let record = ops::add_withdrawal_record(
        ov,
        (token, to, owner),
        amounts,
        Purpose::ProtocolFees,
        commit,
    )?;
    Ok(EventKind::ProtocolFeesCollected {
        token,
        amount: amounts.amount,
        to,
        transfer: record.id,
        fee: amounts.fee,
    })
}

/// The record `transfer` as `event` writes it, if it does: its last row in the event's
/// changes. A deletion is no write.
fn written(event: &Event, transfer: TransferId) -> Option<&TransferRecord> {
    event
        .changes
        .transfers
        .iter()
        .rev()
        .find(|(id, _)| *id == transfer)
        .and_then(|(_, record)| record.as_ref())
}

/// `record` with what a ledger answer changes taken from `answered`: the state, the
/// attempts, whether an answer was lost, and the last error. Everything else is the
/// record's own.
fn with_answers(record: &TransferRecord, answered: &TransferRecord) -> TransferRecord {
    TransferRecord {
        state: answered.state,
        attempts: answered.attempts,
        any_unknown: answered.any_unknown,
        last_error: answered.last_error.clone(),
        ..record.clone()
    }
}

/// `DepositStarted`: a new record numbered by the next transfer id, for the deposit call the
/// payload names (the fee its call named and the answers aside).
fn deposit_started<S: Store>(
    ov: &mut Overlay<'_, S>,
    event: &Event,
    (transfer, call): (TransferId, &DepositCall),
    commit: Commit,
) -> Result<(), RerunFailure> {
    let id = ov.alloc_transfer_id().map_err(Unexpected::Overlay)?;
    let saved = written(event, transfer).ok_or(RerunFailure::Record(transfer))?;
    let expected = call.record_with(transfer, commit.event, saved.fee.map(DepositFee));
    if id != transfer || with_answers(&expected, saved) != *saved {
        return Err(RerunFailure::Record(transfer));
    }
    ov.set_transfer(id, Some(saved.clone()));
    Ok(())
}

/// `TransferPending` and `TransferRetried`: the record `transfer` held before the event is
/// written back with an answer, and with the new time a retry names. `check` holds for it.
fn answered<S: Store>(
    ov: &mut Overlay<'_, S>,
    event: &Event,
    (transfer, created_at_time): (TransferId, Option<u64>),
    check: impl FnOnce(&TransferRecord) -> bool,
) -> Result<(), RerunFailure> {
    let before = ov
        .transfer(transfer)
        .ok_or(RerunFailure::MissingTransfer(transfer))?;
    let after = written(event, transfer).ok_or(RerunFailure::Record(transfer))?;
    let expected = TransferRecord {
        created_at_time: created_at_time.unwrap_or(before.created_at_time),
        ..with_answers(&before, after)
    };
    if expected != *after || !check(after) {
        return Err(RerunFailure::Record(transfer));
    }
    ov.set_transfer(transfer, Some(after.clone()));
    Ok(())
}

/// `TransferStuck`: the record `transfer` is Stuck after the event, written by it with its
/// last answer or already Stuck when it was saved.
fn stuck<S: Store>(
    ov: &mut Overlay<'_, S>,
    event: &Event,
    transfer: TransferId,
) -> Result<(), RerunFailure> {
    let before = ov
        .transfer(transfer)
        .ok_or(RerunFailure::MissingTransfer(transfer))?;
    let after = written(event, transfer).unwrap_or(&before).clone();
    let is_stuck = matches!(after.state, TransferState::Stuck { .. });
    if with_answers(&before, &after) != after || !is_stuck {
        return Err(RerunFailure::Record(transfer));
    }
    ov.set_transfer(transfer, Some(after));
    Ok(())
}

/// `TransferResolved`: an upgrade settles a Stuck record. A withdrawal, or a deposit that did
/// not execute, closes; an executed deposit's resolution writes no rows, as its own
/// `TransferSettled` or `DepositRefunded` follows and the engine runs that one again.
fn resolved<S: Store>(
    ov: &mut Overlay<'_, S>,
    transfer: TransferId,
    executed: bool,
    block_index: Option<u128>,
) -> Result<(), RerunFailure> {
    let record = ov
        .transfer(transfer)
        .ok_or(RerunFailure::MissingTransfer(transfer))?;
    if !matches!(record.state, TransferState::Stuck { .. }) {
        return Err(RerunFailure::NotStuck(transfer));
    }
    // An executed transfer names its ledger block, and only an executed one does.
    if executed != block_index.is_some() {
        return Err(RerunFailure::Record(transfer));
    }
    if executed && !record.is_withdrawal() {
        return Ok(());
    }
    close(ov, transfer, executed)
}

/// Deletes the record `transfer` and pays its closing credit, as custody closes a record: an
/// executed deposit credits its payer, and a withdrawal that did not execute gives `amount +
/// fee` back to its owner.
fn close<S: Store>(
    ov: &mut Overlay<'_, S>,
    transfer: TransferId,
    executed: bool,
) -> Result<(), RerunFailure> {
    let record = ov
        .transfer(transfer)
        .ok_or(RerunFailure::MissingTransfer(transfer))?;
    let credit = record
        .closing_credit(executed)
        .map_err(|_| RerunFailure::Record(transfer))?;
    ov.set_transfer(transfer, None);
    let Some(credit) = credit else {
        return Ok(());
    };
    match credit.owner {
        Owner::Account(account) => ov.add_balance(&account, credit.token, credit.amount),
        Owner::Protocol => ov.add_protocol_fees(credit.token, credit.amount),
    }
    .map_err(Unexpected::Overlay)?;
    Ok(())
}

fn ledger<S: Store>(store: &S, token: TokenId) -> Result<Principal, RerunFailure> {
    store
        .token(token)
        .map(|info| info.ledger)
        .ok_or(RerunFailure::MissingToken(token))
}

fn pool_created<S: Store>(
    ov: &mut Overlay<'_, S>,
    tokens: [TokenId; 2],
    fee: u32,
    sqrt_price_x96: alloy_primitives::U256,
    commit: Commit,
) -> Result<EventKind, RerunFailure> {
    let args = CreatePoolArgs {
        token0: ledger(ov, tokens[0])?,
        token1: ledger(ov, tokens[1])?,
        fee,
        sqrt_price_x96,
    };
    ops::create_pool(ov, &args, commit)
        .map(|created| created.kind())
        .map_err(RerunFailure::CreatePool)
}

/// The route of a recorded swap, validated again on the state before it.
fn route_of<S: Store>(store: &S, swapped: &Swapped) -> Result<route::ValidatedRoute, RerunFailure> {
    let mut path = Vec::with_capacity(swapped.hops.len());
    for hop in &swapped.hops {
        let pool = store
            .pool(hop.pool)
            .ok_or(RerunFailure::MissingPool(hop.pool))?;
        let (token_in, token_out) = if hop.zero_for_one {
            (pool.token0, pool.token1)
        } else {
            (pool.token1, pool.token0)
        };
        let named = match swapped.mode {
            SwapMode::ExactInput => token_out,
            SwapMode::ExactOutput => token_in,
        };
        path.push(PathKey {
            intermediary_token: ledger(store, named)?,
            fee: pool.fee.pips(),
        });
    }
    let request = match swapped.mode {
        SwapMode::ExactInput => RouteRequest::ExactInput {
            token_in: ledger(store, swapped.token_in)?,
            path,
        },
        SwapMode::ExactOutput => RouteRequest::ExactOutput {
            token_out: ledger(store, swapped.token_out)?,
            path,
        },
    };
    route::validate(&request, store).map_err(RerunFailure::Route)
}

fn swap<S: Store>(
    ov: &mut Overlay<'_, S>,
    swapped: &Swapped,
    commit: Commit,
) -> Result<EventKind, RerunFailure> {
    let route = route_of(ov, swapped)?;
    let to = match swapped.delivery {
        Delivery::DexBalance { account, .. } => Destination::DexBalance(account),
        Delivery::Wallet { to, .. } => Destination::Wallet(to),
    };
    let args = SwapArgs {
        from: swapped.from,
        source: swapped.source,
        to,
        amount: match swapped.mode {
            SwapMode::ExactInput => swapped.amount_in,
            SwapMode::ExactOutput => swapped.amount_out,
        },
        limit: swapped.amount_limit,
        deadline: None,
        deposit: swapped.deposit,
    };
    ops::swap(ov, &route, &args, commit)
        .map(|payload| EventKind::Swapped(Box::new(payload)))
        .map_err(RerunFailure::Swap)
}

/// The recorded wallet deposits of an add, per pool token.
fn deposit_pair(deposits: &[DepositReceipt], pool: &PoolState) -> [Option<DepositReceipt>; 2] {
    [pool.token0, pool.token1].map(|token| {
        deposits
            .iter()
            .find(|deposit| deposit.token == token)
            .copied()
    })
}

/// A recorded add, run again from its request: the desired amounts and the minimums. The
/// liquidity is computed again at the price before the event, never taken from the record, so
/// a recorded liquidity the request does not give is a divergence.
fn liquidity_added<S: Store>(
    ov: &mut Overlay<'_, S>,
    added: &LiquidityAdded,
    commit: Commit,
) -> Result<EventKind, RerunFailure> {
    let pool = ov
        .pool(added.pool)
        .ok_or(RerunFailure::MissingPool(added.pool))?;
    let amounts = LiquidityAmounts {
        amount0_desired: added.desired.amount0,
        amount1_desired: added.desired.amount1,
        amount0_min: added.minimums.amount0,
        amount1_min: added.minimums.amount1,
    };
    let deposits = deposit_pair(&added.deposits, &pool);
    let result = if added.opened {
        let args = OpenPositionArgs {
            owner: added.owner,
            source: added.source,
            pool: added.pool,
            tick_lower: added.tick_lower,
            tick_upper: added.tick_upper,
            amounts,
            deadline: None,
            deposits,
        };
        ops::open_position(ov, &args, commit)
    } else {
        let args = AddLiquidityArgs {
            from: added.from,
            source: added.source,
            position: added.position,
            amounts,
            deadline: None,
            deposits,
        };
        ops::add_liquidity(ov, &args, commit)
    };
    result
        .map(|payload| EventKind::LiquidityAdded(Box::new(payload)))
        .map_err(RerunFailure::Liquidity)
}

/// The destination of a recorded remove or collect: the wallet a withdrawal went to, else
/// the account credited. A total for a wallet at or below the fee went to the owner's DEX
/// balance, and running it again with that balance as the destination writes the same rows.
fn destination(deliveries: &[Delivery], owner: Account) -> Destination {
    let wallet = deliveries.iter().find_map(|delivery| match delivery {
        Delivery::Wallet { to, .. } => Some(*to),
        Delivery::DexBalance { .. } => None,
    });
    let credited = deliveries.iter().find_map(|delivery| match delivery {
        Delivery::DexBalance { account, .. } => Some(*account),
        Delivery::Wallet { .. } => None,
    });
    match (wallet, credited) {
        (Some(to), _) => Destination::Wallet(to),
        (None, credited) => Destination::DexBalance(credited.unwrap_or(owner)),
    }
}

/// A recorded remove, sent by `caller`: the engine checks again that `caller` owns the
/// position.
fn liquidity_removed<S: Store>(
    ov: &mut Overlay<'_, S>,
    removed: &LiquidityRemoved,
    caller: Principal,
    commit: Commit,
) -> Result<EventKind, RerunFailure> {
    let args = RemoveLiquidityArgs {
        caller,
        position: removed.position,
        liquidity: Some(removed.liquidity_removed),
        amount0_min: removed.minimums.amount0,
        amount1_min: removed.minimums.amount1,
        to: destination(&removed.deliveries, removed.owner),
        deadline: None,
    };
    ops::remove_liquidity(ov, &args, commit)
        .map(|payload| EventKind::LiquidityRemoved(Box::new(payload)))
        .map_err(RerunFailure::Liquidity)
}

/// A recorded collect, sent by `caller`: the engine checks again that `caller` owns the
/// position.
fn fees_collected<S: Store>(
    ov: &mut Overlay<'_, S>,
    collected: &FeesCollected,
    caller: Principal,
    commit: Commit,
) -> Result<EventKind, RerunFailure> {
    let args = CollectFeesArgs {
        caller,
        position: collected.position,
        to: destination(&collected.deliveries, collected.owner),
    };
    ops::collect_fees(ov, &args, commit)
        .map(|payload| EventKind::FeesCollected(Box::new(payload)))
        .map_err(RerunFailure::Liquidity)
}

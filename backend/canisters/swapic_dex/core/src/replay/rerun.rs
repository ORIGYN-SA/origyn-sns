//! Re-running the engine events of the log against the state rebuilt just before each one.
//!
//! Rebuilding applies recorded changes, so it proves the log and the state agree. Re-running
//! goes further: it executes each engine event again from its recorded intent and time and
//! checks that today's code writes the same rows and produces the same payload. A code
//! change that alters any result of the past shows up as a divergence, per account, token
//! and pool.

use candid::Principal;

use super::{diff, ReplayError, StateDiff};
use crate::events::{
    Delivery, DepositReceipt, Event, EventKind, FeesCollected, LiquidityAdded, LiquidityRemoved,
    RefundReason, Source, Swapped,
};
use crate::ops::{
    self, AddLiquidityArgs, AddRequest, CollectFeesArgs, Commit, CreatePoolArgs, CreatePoolFailure,
    DepositFailure, Destination, LiquidityAmounts, LiquidityFailure, OpenPositionArgs,
    RemoveLiquidityArgs, SwapArgs, SwapFailure,
};
use crate::route::{self, PathKey, RouteError, RouteRequest, SwapMode};
use crate::store::{apply, ApplyError, Changes, MemStore, Overlay, Store};
use crate::types::{Account, EventId, PoolId, PoolState, TokenId};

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
/// changes themselves do not apply.
pub fn rerun(events: &[Event]) -> Result<RerunReport, ReplayError> {
    rerun_with(events, &mut |_, _| {})
}

/// `rerun` with a hook that may change each re-run's result before it is compared, so tests
/// can prove that one changed result gives exactly that divergence.
pub(crate) fn rerun_with(
    events: &[Event],
    hook: &mut dyn FnMut(EventId, &mut Rerun),
) -> Result<RerunReport, ReplayError> {
    let mut store = MemStore::default();
    let mut report = RerunReport::default();
    for (event, number) in events.iter().zip(0u64..) {
        let id = EventId(number);
        if let Some(result) = execute(&store, event, id) {
            report.rerun = report.rerun.saturating_add(1);
            let divergence = match result {
                Ok(mut rerun) => {
                    hook(id, &mut rerun);
                    compare(&store, event, id, rerun)?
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
        apply(&mut store, &event.changes)
            .map_err(|error| ReplayError::Apply { event: id, error })?;
        report.events = report.events.saturating_add(1);
    }
    Ok(report)
}

/// The divergence between a re-run and its record, if any.
fn compare(
    store: &MemStore,
    event: &Event,
    id: EventId,
    rerun: Rerun,
) -> Result<Option<Divergence>, ReplayError> {
    let payload = (rerun.kind != event.kind).then(|| (event.kind.clone(), rerun.kind));
    if payload.is_none() && rerun.changes == event.changes {
        return Ok(None);
    }
    let mut recorded = store.clone();
    apply(&mut recorded, &event.changes)
        .map_err(|error| ReplayError::Apply { event: id, error })?;
    let mut again = store.clone();
    let (refused, state) = match apply(&mut again, &rerun.changes) {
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

/// Executes one event again on an overlay of the state before it; `None` for events the
/// engine does not produce.
fn execute(store: &MemStore, event: &Event, id: EventId) -> Option<Result<Rerun, RerunFailure>> {
    let commit = Commit {
        now: event.time,
        event: id,
    };
    let mut ov = Overlay::new(store);
    let kind = match &event.kind {
        EventKind::PoolCreated {
            token0,
            token1,
            fee,
            sqrt_price_x96,
            ..
        } => pool_created(
            &mut ov,
            [*token0, *token1],
            fee.pips(),
            *sqrt_price_x96,
            commit,
        ),
        EventKind::Swapped(swapped) => swap(&mut ov, swapped, commit),
        EventKind::LiquidityAdded(added) => liquidity_added(&mut ov, added, commit),
        EventKind::LiquidityRemoved(removed) => liquidity_removed(&mut ov, removed, commit),
        EventKind::FeesCollected(collected) => fees_collected(&mut ov, collected, commit),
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
            ops::deposit(&mut ov, &deposit).map_err(RerunFailure::Deposit)
        }
        EventKind::TransferSettled {
            transfer,
            block_index,
            duplicate,
        } => {
            // A settled withdrawal only closes its record; a deposit goes through the engine.
            if store
                .transfer(*transfer)
                .is_none_or(|record| record.is_withdrawal())
            {
                return None;
            }
            ops::settle_deposit(&mut ov, *transfer, *block_index, *duplicate, commit)
                .map(|settled| settled.kind())
                .map_err(RerunFailure::Deposit)
        }
        EventKind::DepositRefunded {
            purpose,
            reason,
            deposits,
            ..
        } => match *reason {
            // A late deposit's refund is rebuilt from its journal record alone.
            RefundReason::LateSettle {
                transfer,
                block_index,
                duplicate,
            } => ops::settle_deposit(&mut ov, transfer, block_index, duplicate, commit)
                .map(|settled| settled.kind()),
            _ => ops::refund_deposits(&mut ov, *purpose, reason.clone(), deposits, commit)
                .map(|refund| refund.kind()),
        }
        .map_err(RerunFailure::Deposit),
        _ => return None,
    };
    Some(kind.map(|kind| Rerun {
        kind,
        changes: ov.into_changes(),
    }))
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

/// The amount of `token` that left the books in `deliveries`: a credit in full, a
/// withdrawal's amount with its fee.
fn delivered(deliveries: &[Delivery], token: TokenId) -> u128 {
    deliveries
        .iter()
        .map(|delivery| match *delivery {
            Delivery::DexBalance {
                token: sent,
                amount,
                ..
            } if sent == token => amount,
            Delivery::Wallet {
                token: sent,
                amount,
                fee,
                ..
            } if sent == token => amount.saturating_add(fee),
            _ => 0,
        })
        .fold(0, u128::saturating_add)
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

/// A recorded add. A wallet add records what went back, so its desired amounts are known
/// and the whole operation runs again; an add from a DEX balance moves only what entered the
/// pool, so it runs again with the recorded liquidity.
fn liquidity_added<S: Store>(
    ov: &mut Overlay<'_, S>,
    added: &LiquidityAdded,
    commit: Commit,
) -> Result<EventKind, RerunFailure> {
    let pool = ov
        .pool(added.pool)
        .ok_or(RerunFailure::MissingPool(added.pool))?;
    let amounts = LiquidityAmounts {
        amount0_desired: added
            .amount0
            .saturating_add(delivered(&added.returned, pool.token0)),
        amount1_desired: added
            .amount1
            .saturating_add(delivered(&added.returned, pool.token1)),
        amount0_min: added.minimums.amount0,
        amount1_min: added.minimums.amount1,
    };
    let deposits = deposit_pair(&added.deposits, &pool);
    let open = OpenPositionArgs {
        owner: added.owner,
        source: added.source,
        pool: added.pool,
        tick_lower: added.tick_lower,
        tick_upper: added.tick_upper,
        amounts,
        deadline: None,
        deposits,
    };
    let add = AddLiquidityArgs {
        from: added.from,
        source: added.source,
        position: added.position,
        amounts,
        deadline: None,
        deposits,
    };
    let liquidity = added.liquidity_added;
    let result = match (added.source, added.opened) {
        (Source::Wallet, true) => ops::open_position(ov, &open, commit),
        (Source::Wallet, false) => ops::add_liquidity(ov, &add, commit),
        (Source::DexBalance, true) => {
            ops::add_exact(ov, AddRequest::Open(&open), liquidity, commit)
        }
        (Source::DexBalance, false) => ops::add_exact(ov, AddRequest::Add(&add), liquidity, commit),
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

fn liquidity_removed<S: Store>(
    ov: &mut Overlay<'_, S>,
    removed: &LiquidityRemoved,
    commit: Commit,
) -> Result<EventKind, RerunFailure> {
    let args = RemoveLiquidityArgs {
        caller: removed.owner.owner,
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

fn fees_collected<S: Store>(
    ov: &mut Overlay<'_, S>,
    collected: &FeesCollected,
    commit: Commit,
) -> Result<EventKind, RerunFailure> {
    let args = CollectFeesArgs {
        caller: collected.owner.owner,
        position: collected.position,
        to: destination(&collected.deliveries, collected.owner),
    };
    ops::collect_fees(ov, &args, commit)
        .map(|payload| EventKind::FeesCollected(Box::new(payload)))
        .map_err(RerunFailure::Liquidity)
}

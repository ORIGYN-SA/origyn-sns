//! The liquidity calls. `open_position` and `add_liquidity` run their checks and the core add
//! on a throwaway overlay, then the caps, then both wallet deposits together; the core add
//! runs again on fresh state in one commit that also credits the deposits, and the unused
//! amounts go back. `remove_liquidity` and `collect_fees` deliver each token on its own:
//! one commit, then the withdrawals, sent together. While the event log keeps its last room
//! for exits, adds and removes that leave liquidity in their position are refused; removes of
//! a whole position and collects go on.

use candid::Principal;
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
use swapic_dex_api_canister::add_liquidity::AddLiquidityArgs;
use swapic_dex_api_canister::collect_fees::{
    CollectFeesArgs, CollectFeesOk, Response as CollectFeesResponse,
};
use swapic_dex_api_canister::open_position::{
    AddLiquidityError, AddLiquidityOk, DepositBlock, OpenPositionArgs,
    Response as AddLiquidityResponse,
};
use swapic_dex_api_canister::remove_liquidity::{
    RemoveLiquidityArgs, RemoveLiquidityOk, Response as RemoveLiquidityResponse,
};
use swapic_dex_api_canister::{CommonError, Delivery as WireDelivery, LiquidityFailure};
use swapic_dex_core::events::{
    Delivery, DepositReceipt, EventKind, LiquidityAdded, RefundReason, Source,
};
use swapic_dex_core::journal::Purpose;
use swapic_dex_core::ops::{self, Commit};
use swapic_dex_core::store::{Changes, Overlay, Store};
use swapic_dex_core::types::{EventId, TokenId, TransferId};
use tracing::error;

use super::checks::{
    check_add_liquidity, check_collect_fees, check_open_position, check_remove_liquidity,
    provisional_receipt, CheckedAdd, CheckedLiquidity, Refusal,
};
use super::deliveries::{self, Slot};
use super::{
    admit, check_entry_room, commit_failure, deposit_blocks, deposit_requests, give_back,
    next_commit, operation_failed, unsaved_failure, GivenBack,
};
use crate::custody::{check_ledgers_up, Custody, DepositOutcome, LandedDeposit, Opening, Unsaved};
use crate::env::Env;
use crate::guards::reject_anonymous;
use crate::ledger::LedgerClient;
use crate::state::read_state;
use crate::wire::{internal_error, liquidity_failure, nat_from_u128};

/// The `open_position` method.
pub async fn open_position<E, L>(
    custody: &Custody<E, L>,
    args: &OpenPositionArgs,
) -> AddLiquidityResponse
where
    E: Env + Clone + 'static,
    L: LedgerClient + Clone + 'static,
{
    add(custody, AddCall::Open(args)).await
}

/// The `add_liquidity` method.
pub async fn add_liquidity<E, L>(
    custody: &Custody<E, L>,
    args: &AddLiquidityArgs,
) -> AddLiquidityResponse
where
    E: Env + Clone + 'static,
    L: LedgerClient + Clone + 'static,
{
    add(custody, AddCall::Add(args)).await
}

/// The `remove_liquidity` method.
pub async fn remove_liquidity<E, L>(
    custody: &Custody<E, L>,
    args: &RemoveLiquidityArgs,
) -> RemoveLiquidityResponse
where
    E: Env + Clone + 'static,
    L: LedgerClient + Clone + 'static,
{
    let caller = custody.env().caller();
    reject_anonymous(caller)?;
    let dex = custody.env().canister_id();
    let commit = next_commit(custody);
    let (removed, built) = read_state(|state| {
        let store = &state.store;
        let checked = check_remove_liquidity(store, caller, dex, commit.now, args)
            .map_err(Refusal::into_failure)?;
        let mut overlay = Overlay::new(store);
        let removed = ops::remove_liquidity(&mut overlay, &checked, commit)
            .map_err(|failure| liquidity_failure(failure, store, checked.liquidity))?;
        // A remove that leaves liquidity in its position starts something new: while the log
        // keeps its last room for exits, only a remove of the whole position runs.
        if !removed.closed && !state.has_entry_room() {
            return Err(CommonError::EventLogNearlyFull.into());
        }
        let built = Delivering::of(&removed.deliveries, overlay)?;
        Ok::<_, LiquidityFailure>((removed, built))
    })?;
    let kind = EventKind::LiquidityRemoved(Box::new(removed.clone()));
    let (event_id, deliveries) = deliver(custody, caller, kind, built).await?;
    Ok(RemoveLiquidityOk {
        position_id: removed.position.0,
        liquidity_removed: nat_from_u128(removed.liquidity_removed),
        liquidity: nat_from_u128(removed.liquidity_after),
        closed: removed.closed,
        amount0: nat_from_u128(removed.amount0),
        amount1: nat_from_u128(removed.amount1),
        fees0: nat_from_u128(removed.fees0),
        fees1: nat_from_u128(removed.fees1),
        deliveries,
        event_id: event_id.0,
    })
}

/// The `collect_fees` method.
pub async fn collect_fees<E, L>(
    custody: &Custody<E, L>,
    args: &CollectFeesArgs,
) -> CollectFeesResponse
where
    E: Env + Clone + 'static,
    L: LedgerClient + Clone + 'static,
{
    let caller = custody.env().caller();
    reject_anonymous(caller)?;
    let dex = custody.env().canister_id();
    let commit = next_commit(custody);
    let (collected, built) = read_state(|state| {
        let store = &state.store;
        let checked =
            check_collect_fees(store, caller, dex, args).map_err(Refusal::into_failure)?;
        let mut overlay = Overlay::new(store);
        let collected = ops::collect_fees(&mut overlay, &checked, commit)
            .map_err(|failure| liquidity_failure(failure, store, None))?;
        // Uniswap's collect moves nothing when no fee is owed. The DEX refuses that call
        // before any commit, so a call that moves nothing adds no event to the log (f06).
        if collected.fees0 == 0 && collected.fees1 == 0 {
            return Err(LiquidityFailure::NothingToCollect {
                position_id: collected.position.0,
            });
        }
        let built = Delivering::of(&collected.deliveries, overlay)?;
        Ok::<_, LiquidityFailure>((collected, built))
    })?;
    let kind = EventKind::FeesCollected(Box::new(collected.clone()));
    let (event_id, deliveries) = deliver(custody, caller, kind, built).await?;
    Ok(CollectFeesOk {
        position_id: collected.position.0,
        fees0: nat_from_u128(collected.fees0),
        fees1: nat_from_u128(collected.fees1),
        deliveries,
        event_id: event_id.0,
    })
}

/// A removal or a collection ready to commit: its deliveries and its changes.
struct Delivering {
    slots: Vec<Slot>,
    changes: Changes,
}

impl Delivering {
    fn of<S: Store>(
        deliveries: &[Delivery],
        overlay: Overlay<'_, S>,
    ) -> Result<Self, LiquidityFailure> {
        let slots = deliveries::slots(deliveries, &overlay)
            .ok_or_else(|| internal_error::<LiquidityFailure>(&("no row", deliveries)))?;
        Ok(Self {
            slots,
            changes: overlay.into_changes(),
        })
    }
}

/// Commits a removal or a collection, then sends its withdrawals together; the event and the
/// views of its deliveries.
async fn deliver<E, L>(
    custody: &Custody<E, L>,
    caller: Principal,
    kind: EventKind,
    built: Delivering,
) -> Result<(EventId, Vec<WireDelivery>), LiquidityFailure>
where
    E: Env + Clone + 'static,
    L: LedgerClient + Clone + 'static,
{
    let _guard = admit(custody, caller, &deliveries::withdrawn(&built.slots))?;
    let event = custody
        .commit(kind, built.changes)
        .map_err(|error| commit_failure::<LiquidityFailure>(&error))?;
    let mut sent = deliveries::send(custody, &built.slots).await;
    Ok((event, sent.views(built.slots)))
}

/// An `open_position` or an `add_liquidity` call.
#[derive(Clone, Copy, Debug)]
enum AddCall<'a> {
    Open(&'a OpenPositionArgs),
    Add(&'a AddLiquidityArgs),
}

impl AddCall<'_> {
    fn check(
        self,
        store: &impl Store,
        caller: Principal,
        now: u64,
    ) -> Result<CheckedLiquidity, Refusal<LiquidityFailure>> {
        match self {
            Self::Open(args) => check_open_position(store, caller, now, args),
            Self::Add(args) => check_add_liquidity(store, caller, now, args),
        }
    }
}

/// How a build pays for a wallet source, per pool token.
#[derive(Clone, Debug)]
enum Paying {
    /// The dry run before the deposits: stand-in receipts for them.
    Provisional,
    /// The landed deposits.
    Landed(Box<[Option<DepositReceipt>; 2]>),
}

/// An add ready to commit: its checks, its event payload, its returns and its changes.
#[derive(Debug)]
struct Built {
    checked: CheckedLiquidity,
    added: LiquidityAdded,
    returned: Vec<Slot>,
    changes: Changes,
}

async fn add<E, L>(custody: &Custody<E, L>, call: AddCall<'_>) -> AddLiquidityResponse
where
    E: Env + Clone + 'static,
    L: LedgerClient + Clone + 'static,
{
    let caller = custody.env().caller();
    reject_anonymous(caller).map_err(|error| AddLiquidityError::Rejected(error.into()))?;
    let build_now = |paying| {
        let commit = next_commit(custody);
        read_state(|state| build(&state.store, caller, commit, call, paying))
    };
    let dry = build_now(Paying::Provisional).map_err(AddLiquidityError::Rejected)?;
    check_entry_room().map_err(AddLiquidityError::Rejected)?;
    let checked = dry.checked;
    let _guard = admit(custody, caller, &reached(&checked))
        .map_err(|error| AddLiquidityError::Rejected(error.into()))?;
    if checked.add.source() == Source::DexBalance {
        // Nothing was awaited since the build, so it commits as it is.
        return finish(custody, dry, Vec::new(), Vec::new()).await;
    }
    let requests = deposit_requests(checked.add.from(), Purpose::AddLiquidity, wallet(&checked));
    let tokens: Vec<TokenId> = requests.iter().map(|request| request.token).collect();
    // A deposit that awaits an allowance read runs the add's checks again before it is sent,
    // the log's exit share, and whether the ledgers of the add are still up: no leg is sent
    // to a ledger that went down meanwhile.
    let still_admitted = || {
        read_state(|state| call.check(&state.store, caller, custody.env().now()))
            .map(drop)
            .map_err(Refusal::into_failure)
            .and_then(|()| check_entry_room())
            .and_then(|()| check_ledgers_up(&reached(&checked)).map_err(LiquidityFailure::from))
    };
    let outcomes = custody.deposit_all(requests, &still_admitted).await;
    let Deposits { landed, failed } = sort(&checked, tokens.into_iter().zip(outcomes));
    let blocks = deposit_blocks(&landed, &checked.tokens);
    if let Some(failed) = failed {
        return Err(deposit_failed(custody, failed, landed, blocks).await);
    }
    let receipts = checked.tokens.map(|(token, _)| {
        landed
            .iter()
            .find(|deposit| deposit.call().token == token)
            .map(LandedDeposit::receipt)
    });
    match build_now(Paying::Landed(Box::new(receipts))) {
        Ok(built) => finish(custody, built, landed, blocks).await,
        Err(failure) => Err(refund(custody, failure, landed, blocks).await),
    }
}

/// The checks, then the core add on an overlay of `store`, and the returns the reply shows,
/// read before the commit.
fn build(
    store: &impl Store,
    caller: Principal,
    commit: Commit,
    call: AddCall<'_>,
    paying: Paying,
) -> Result<Built, LiquidityFailure> {
    let checked = call
        .check(store, caller, commit.now)
        .map_err(Refusal::into_failure)?;
    let deposits = match (checked.add.source(), paying) {
        (Source::DexBalance, _) => [None, None],
        (Source::Wallet, Paying::Provisional) => wallet(&checked).map(|(token, amount)| {
            (amount > 0).then(|| provisional_receipt(token, checked.add.from(), amount))
        }),
        (Source::Wallet, Paying::Landed(receipts)) => *receipts,
    };
    let mut overlay = Overlay::new(store);
    let added = match checked.add.with_deposits(deposits) {
        CheckedAdd::Open(args) => ops::open_position(&mut overlay, &args, commit),
        CheckedAdd::Add(args) => ops::add_liquidity(&mut overlay, &args, commit),
    }
    .map_err(|failure| liquidity_failure(failure, store, None))?;
    let returned = deliveries::slots(&added.returned, &overlay)
        .ok_or_else(|| internal_error::<LiquidityFailure>(&("no row", &added)))?;
    Ok(Built {
        checked,
        added,
        returned,
        changes: overlay.into_changes(),
    })
}

/// What a wallet source deposits, per pool token: the desired amounts.
fn wallet(checked: &CheckedLiquidity) -> [(TokenId, u128); 2] {
    let amounts = checked.add.amounts();
    let [(token0, _), (token1, _)] = checked.tokens;
    [
        (token0, amounts.amount0_desired),
        (token1, amounts.amount1_desired),
    ]
}

/// The transfers an add opens: a wallet source deposits its desired amounts, and the unused
/// parts go back in the commit that closes those deposits, so they need no room of their own;
/// a DEX balance source reaches no ledger.
fn reached(checked: &CheckedLiquidity) -> Vec<Opening> {
    if checked.add.source() == Source::DexBalance {
        return Vec::new();
    }
    let [desired0, desired1] = wallet(checked).map(|(_, amount)| amount);
    let [token0, token1] = checked.tokens;
    [(token0, desired0), (token1, desired1)]
        .into_iter()
        .filter(|(_, amount)| *amount > 0)
        .map(|((token, ledger), _)| Opening::Deposit { token, ledger })
        .collect()
}

/// Commits a built add with the landed deposits' credits, then sends the returns and
/// replies. A commit that saved nothing gives the deposits back.
async fn finish<E, L>(
    custody: &Custody<E, L>,
    built: Built,
    landed: Vec<LandedDeposit>,
    blocks: Vec<DepositBlock>,
) -> AddLiquidityResponse
where
    E: Env + Clone + 'static,
    L: LedgerClient + Clone + 'static,
{
    let added = built.added;
    let reply = AddLiquidityOk {
        position_id: added.position.0,
        liquidity_added: nat_from_u128(added.liquidity_added),
        liquidity: nat_from_u128(added.liquidity_after),
        amount0: nat_from_u128(added.amount0),
        amount1: nat_from_u128(added.amount1),
        tokens_owed0: nat_from_u128(added.fees_owed0),
        tokens_owed1: nat_from_u128(added.fees_owed1),
        refunds: Vec::new(),
        event_id: 0,
    };
    let kind = EventKind::LiquidityAdded(Box::new(added));
    let event = match custody.commit_operation(kind, built.changes, landed) {
        Ok(event) => event,
        Err(unsaved) => {
            let Unsaved { error, landed } = *unsaved;
            let failure = unsaved_failure(&error);
            return Err(if landed.is_empty() {
                AddLiquidityError::Rejected(failure)
            } else {
                refund(custody, failure, landed, blocks).await
            });
        }
    };
    let mut sent = deliveries::send(custody, &built.returned).await;
    Ok(AddLiquidityOk {
        refunds: sent.views(built.returned),
        event_id: event.0,
        ..reply
    })
}

/// An add that cannot run after its deposits landed: the deposits go back.
async fn refund<E, L>(
    custody: &Custody<E, L>,
    failure: LiquidityFailure,
    landed: Vec<LandedDeposit>,
    blocks: Vec<DepositBlock>,
) -> AddLiquidityError
where
    E: Env + Clone + 'static,
    L: LedgerClient + Clone + 'static,
{
    let reason = operation_failed(&failure);
    let given = give_back(custody, Purpose::AddLiquidity, reason, landed, &blocks).await;
    match given {
        GivenBack::Refunded(refunds) => AddLiquidityError::Refunded {
            error: failure,
            refunds,
        },
        GivenBack::Pending {
            transfer_ids,
            refunds,
        } => AddLiquidityError::DepositPending {
            transfer_ids,
            refunds,
            error: Some(Box::new(failure)),
        },
        GivenBack::NotSaved(message) => AddLiquidityError::DepositNotSaved {
            landed: blocks,
            message,
            pending_transfer_ids: Vec::new(),
        },
    }
}

/// The deposits of an add, sorted by their outcomes.
struct Deposits {
    landed: Vec<LandedDeposit>,
    failed: Option<Unpaid>,
}

/// The deposit of an add that did not land, as the reply tells it. With two failures a lost
/// answer comes first (those tokens may still arrive), then a failure of the DEX itself (it is
/// always logged), then a refusal by the add's own checks, then a ledger's refusal, then a
/// failed call.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Unpaid {
    /// Answers lost: the journal records that settle them, the first one's token first, and
    /// what the DEX itself failed at meanwhile, for the canister log: a lost answer it could
    /// not save (the settle timer finds its call later; it has no record yet), or the other
    /// deposit's internal failure. Saved records come first.
    Pending {
        token: TokenId,
        transfers: Vec<TransferId>,
        internal: Vec<String>,
    },
    /// A failure of the DEX itself before any ledger call (`DepositOutcome::Internal`).
    Internal {
        token: (TokenId, Principal),
        message: String,
    },
    /// The add's checks, run again after the deposit's allowance read, refused it (a pause
    /// meanwhile, say): it was never sent.
    Rejected {
        token: (TokenId, Principal),
        failure: LiquidityFailure,
    },
    Refused {
        token: (TokenId, Principal),
        error: TransferFromError,
    },
    CallFailed {
        token: (TokenId, Principal),
        message: String,
    },
}

impl Unpaid {
    /// What the DEX itself failed at, for the canister log; `None` when only ledgers failed.
    fn internal(&self) -> Option<String> {
        match self {
            Unpaid::Pending { internal, .. } => (!internal.is_empty()).then(|| internal.join("; ")),
            Unpaid::Internal { token, message } => Some(failed_deposit(token.1, message)),
            Unpaid::Rejected { .. } | Unpaid::Refused { .. } | Unpaid::CallFailed { .. } => None,
        }
    }
}

/// The log text of a deposit into `ledger` that failed in the DEX itself.
fn failed_deposit(ledger: Principal, message: &str) -> String {
    format!("the deposit of {ledger} failed: {message}")
}

/// Sorts the outcomes of an add's deposits, each with its token: what became of each, or the
/// refusal of the add's checks run again after its allowance read.
fn sort(
    checked: &CheckedLiquidity,
    outcomes: impl IntoIterator<Item = (TokenId, Result<DepositOutcome, LiquidityFailure>)>,
) -> Deposits {
    let named = |token: TokenId| {
        let pair = checked.tokens.iter().find(|(id, _)| *id == token);
        (
            token,
            pair.map_or(Principal::anonymous(), |(_, ledger)| *ledger),
        )
    };
    let mut landed = Vec::new();
    // Lost answers in order, each with its record, `None` when it could not be saved.
    let mut lost: Vec<(TokenId, Option<TransferId>)> = Vec::new();
    let mut internal = Vec::new();
    let mut others = Vec::new();
    for (token, outcome) in outcomes {
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(failure) => {
                others.push(Unpaid::Rejected {
                    token: named(token),
                    failure,
                });
                continue;
            }
        };
        match outcome {
            DepositOutcome::Landed(deposit) => landed.push(deposit),
            DepositOutcome::Pending(transfer) => lost.push((token, Some(transfer))),
            DepositOutcome::LostNotSaved => lost.push((token, None)),
            DepositOutcome::Refused(error) => others.push(Unpaid::Refused {
                token: named(token),
                error,
            }),
            DepositOutcome::CallFailed { message } => others.push(Unpaid::CallFailed {
                token: named(token),
                message,
            }),
            DepositOutcome::Internal { message } => internal.push(Unpaid::Internal {
                token: named(token),
                message,
            }),
        }
    }
    others.sort_by_key(|failed| match failed {
        Unpaid::Rejected { .. } => 0,
        Unpaid::CallFailed { .. } => 2,
        _ => 1,
    });
    // A saved record first, so that the first token and the first record are one deposit's.
    lost.sort_by_key(|(_, transfer)| transfer.is_none());
    let pending = lost.first().map(|(token, _)| {
        let unsaved = lost.iter().filter(|(_, transfer)| transfer.is_none());
        Unpaid::Pending {
            token: *token,
            transfers: lost.iter().filter_map(|(_, transfer)| *transfer).collect(),
            internal: unsaved
                .map(|(token, _)| {
                    let ledger = named(*token).1;
                    format!("the answer of the deposit of {ledger} was lost and could not be saved")
                })
                .chain(internal.iter().filter_map(Unpaid::internal))
                .collect(),
        }
    });
    let failed = pending.or_else(|| internal.into_iter().next());
    Deposits {
        landed,
        failed: failed.or_else(|| others.into_iter().next()),
    }
}

/// An add whose deposits did not all land: the landed ones go back, and the reply names the
/// one that failed.
async fn deposit_failed<E, L>(
    custody: &Custody<E, L>,
    failed: Unpaid,
    landed: Vec<LandedDeposit>,
    blocks: Vec<DepositBlock>,
) -> AddLiquidityError
where
    E: Env + Clone + 'static,
    L: LedgerClient + Clone + 'static,
{
    let reason = match &failed {
        Unpaid::Pending {
            token, transfers, ..
        } => RefundReason::OtherDepositFailed {
            token: *token,
            transfer: transfers.first().copied(),
        },
        Unpaid::Rejected { token, .. }
        | Unpaid::Refused { token, .. }
        | Unpaid::CallFailed { token, .. }
        | Unpaid::Internal { token, .. } => RefundReason::OtherDepositFailed {
            token: token.0,
            transfer: None,
        },
    };
    let given = give_back(custody, Purpose::AddLiquidity, reason, landed, &blocks).await;
    failed_reply(failed, blocks, given)
}

/// The reply of an add whose deposit `failed`, once the landed ones were given back: the add
/// never ran. A deposit the settle timer took over is pending too, and every reply names the
/// records of the answers that were lost. A failure of the DEX itself is a logged
/// `InternalError`, whose log line names where the landed deposits went: the reply's error
/// when an answer was lost too (`DepositPending`), else the reply itself.
fn failed_reply(failed: Unpaid, blocks: Vec<DepositBlock>, given: GivenBack) -> AddLiquidityError {
    let lost: Vec<u64> = match &failed {
        Unpaid::Pending { transfers, .. } => transfers.iter().map(|id| id.0).collect(),
        Unpaid::Rejected { .. }
        | Unpaid::Refused { .. }
        | Unpaid::CallFailed { .. }
        | Unpaid::Internal { .. } => Vec::new(),
    };
    let internal = failed.internal();
    let (refunds, taken) = match given {
        GivenBack::Refunded(refunds) => (refunds, Vec::new()),
        GivenBack::Pending {
            transfer_ids,
            refunds,
        } => (refunds, transfer_ids),
        GivenBack::NotSaved(message) => {
            // The reply has no room for a failure of the DEX itself: the log has it.
            if let Some(internal) = internal {
                error!("{internal}; the add never ran");
            }
            return AddLiquidityError::DepositNotSaved {
                landed: blocks,
                message,
                pending_transfer_ids: lost,
            };
        }
    };
    let logged = |internal: String| -> LiquidityFailure {
        internal_error(&format_args!(
            "{internal}; the add never ran, the landed deposits went back as {refunds:?}, and \
             the settle timer settles the records {taken:?}"
        ))
    };
    match failed {
        Unpaid::Pending { .. } => AddLiquidityError::DepositPending {
            error: internal.map(|internal| Box::new(logged(internal))),
            transfer_ids: lost.into_iter().chain(taken).collect(),
            refunds,
        },
        Unpaid::Internal { token, message } => {
            AddLiquidityError::Rejected(logged(failed_deposit(token.1, &message)))
        }
        _ if !taken.is_empty() => AddLiquidityError::DepositPending {
            transfer_ids: taken,
            refunds,
            error: None,
        },
        // Nothing was sent for the refused deposit: with no other deposit landed, nothing
        // moved.
        Unpaid::Rejected { failure, .. } if refunds.is_empty() => {
            AddLiquidityError::Rejected(failure)
        }
        Unpaid::Rejected { failure, .. } => AddLiquidityError::Refunded {
            error: failure,
            refunds,
        },
        Unpaid::Refused { token, error } => AddLiquidityError::DepositFailed {
            token: token.1,
            error,
            refunds,
        },
        Unpaid::CallFailed { token, message } => AddLiquidityError::LedgerCallFailed {
            token: token.1,
            message,
            refunds,
        },
    }
}

#[cfg(test)]
mod tests;

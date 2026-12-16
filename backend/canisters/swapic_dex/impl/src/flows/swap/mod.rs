//! The `swap` call. A swap starts something new, so it is refused while the event log keeps
//! its last room for exits. Every swap runs its checks (pauses, route shape, amounts, limits)
//! and the caps before the route is walked. From DEX balances: then the core swap on an
//! overlay and the commit, with no await between them. From a wallet: the wallet deposit of
//! the route's input, then the checks and the core swap once, on fresh state, in one commit
//! that also credits the deposit, or the deposit's refund when the swap cannot run or its
//! wallet output's ledger went down meanwhile. Then the withdrawals of the output and of an
//! exact output's unused input, sent together.
//!
//! Once the swap is committed the reply is `Ok`, with each withdrawal's status, so a retry
//! never swaps twice.

use std::slice;

use candid::Principal;
use swapic_dex_api_canister::open_position::DepositBlock;
use swapic_dex_api_canister::swap::{Response as SwapResponse, SwapArgs, SwapError, SwapOk};
use swapic_dex_api_canister::{HopResult, SwapFailure};
use swapic_dex_core::events::{DepositReceipt, EventKind, Source, Swapped};
use swapic_dex_core::journal::Purpose;
use swapic_dex_core::ops::{self, Commit, Destination};
use swapic_dex_core::store::{Changes, Overlay, Store};
use swapic_dex_core::types::EventId;

use super::checks::{check_swap, CheckedSwap, Refusal};
use super::deliveries::{self, Slot};
use super::{
    admit, check_entry_room, deposit_requests, give_back, next_commit, operation_failed,
    unsaved_failure, GivenBack,
};
use crate::custody::{
    check_ledgers_up, Custody, DepositOutcome, LandedDeposit, Opening, Reservation, Unsaved,
    LOST_NOT_SAVED_MESSAGE,
};
use crate::env::Env;
use crate::guards::reject_anonymous;
use crate::ledger::LedgerClient;
use crate::state::read_state;
use crate::wire::{hop_results, internal_error, nat_from_u128, swap_failure};

/// The `swap` method.
pub async fn swap<E, L>(custody: &Custody<E, L>, args: &SwapArgs) -> SwapResponse
where
    E: Env + Clone + 'static,
    L: LedgerClient + Clone + 'static,
{
    let caller = custody.env().caller();
    reject_anonymous(caller).map_err(|error| SwapError::Rejected(error.into()))?;
    let dex = custody.env().canister_id();
    let build_now = |deposit| {
        let commit = next_commit(custody);
        read_state(|state| build(&state.store, caller, dex, commit, args, deposit))
    };
    let check_now = || {
        read_state(|state| check_swap(&state.store, caller, dex, custody.env().now(), args))
            .map_err(Refusal::into_failure)
    };
    let checked = check_now().map_err(SwapError::Rejected)?;
    check_entry_room().map_err(SwapError::Rejected)?;
    // Admitted before the route is walked, so a refusal of the caps costs no swap math.
    let _guard = admit(custody, caller, &reached(&checked))
        .map_err(|error| SwapError::Rejected(error.into()))?;
    if checked.args.source == Source::DexBalance {
        // Nothing awaits before the commit, so the swap is built at once, on the state it was
        // checked and admitted on.
        let built = build_now(None).map_err(SwapError::Rejected)?;
        return finish(custody, built, None, None).await;
    }
    // A wallet output opens its withdrawal only in finish's commit, after the deposit's await:
    // its room is held from admission, so calls admitted meanwhile count it.
    let output = matches!(checked.args.to, Destination::Wallet(_))
        .then(|| custody.reserve_withdrawal(checked.route.token_out()));
    // A deposit that awaits an allowance read runs the swap's checks again before it is sent,
    // the log's exit share, and whether the ledgers of the swap are still up.
    let still_admitted = || {
        check_now()
            .map(drop)
            .and_then(|()| check_entry_room())
            .and_then(|()| check_ledgers_up(&reached(&checked)).map_err(SwapFailure::from))
    };
    let landed = deposit(custody, &checked, &still_admitted).await?;
    let block = DepositBlock {
        token: checked.ledger_in,
        block_index: nat_from_u128(landed.block_index()),
    };
    let paid = Paid { landed, block };
    // The output's ledger may have closed while the deposit was on its way: a wallet output is
    // never sent to a ledger that is down, the deposit goes back instead.
    let built = output_up(&checked).and_then(|()| build_now(Some(paid.landed.receipt())));
    match built {
        Ok(built) => finish(custody, built, Some(paid), output).await,
        Err(failure) => {
            drop(output);
            Err(refund(custody, failure, paid).await)
        }
    }
}

/// The landed deposit of a wallet source, and how a reply names it.
struct Paid {
    landed: LandedDeposit,
    block: DepositBlock,
}

/// A swap ready to commit: its event payload, its reply's parts and its changes.
#[derive(Debug)]
struct Built {
    swapped: Swapped,
    hops: Vec<HopResult>,
    delivery: Slot,
    refund: Option<Slot>,
    changes: Changes,
}

/// The checks, then the core swap on an overlay of `store`, and everything the reply needs,
/// read before the commit. `deposit` is the landed deposit of a wallet source.
fn build(
    store: &impl Store,
    caller: Principal,
    dex: Principal,
    commit: Commit,
    args: &SwapArgs,
    deposit: Option<DepositReceipt>,
) -> Result<Built, SwapFailure> {
    let checked =
        check_swap(store, caller, dex, commit.now, args).map_err(Refusal::into_failure)?;
    let swap_args = ops::SwapArgs {
        deposit,
        ..checked.args
    };
    let mut overlay = Overlay::new(store);
    let swapped = ops::swap(&mut overlay, &checked.route, &swap_args, commit)
        .map_err(|failure| swap_failure(failure, store))?;
    let refund = match &swapped.leftover {
        None => Some(None),
        Some(leftover) => Slot::of(leftover, &overlay).map(Some),
    };
    let parts = hop_results(&swapped.hops, &overlay)
        .zip(Slot::of(&swapped.delivery, &overlay))
        .zip(refund);
    let ((hops, delivery), refund) =
        parts.ok_or_else(|| internal_error::<SwapFailure>(&("no row", &swapped)))?;
    Ok(Built {
        swapped,
        hops,
        delivery,
        refund,
        changes: overlay.into_changes(),
    })
}

/// The transfers the swap opens: the deposit of the input for a wallet source (an exact
/// output's unused input goes back in the commit that closes that deposit), and the
/// withdrawal of the output for a wallet destination.
fn reached(checked: &CheckedSwap) -> Vec<Opening> {
    let wallet_source = checked.args.source == Source::Wallet;
    let wallet_destination = matches!(checked.args.to, Destination::Wallet(_));
    let input = wallet_source.then_some(Opening::Deposit {
        token: checked.route.token_in(),
        ledger: checked.ledger_in,
    });
    let output = wallet_destination.then_some(Opening::Withdrawal {
        token: checked.route.token_out(),
        ledger: checked.ledger_out,
    });
    input.into_iter().chain(output).collect()
}

/// Refuses `LedgerDown` when the swap delivers to a wallet and the output's ledger is down.
/// Admission checked it, but a wallet source awaits its deposit after that.
fn output_up(checked: &CheckedSwap) -> Result<(), SwapFailure> {
    let output: Vec<Opening> = reached(checked)
        .into_iter()
        .filter(|opening| !opening.is_deposit())
        .collect();
    check_ledgers_up(&output).map_err(SwapFailure::from)
}

/// The wallet deposit of the route's input.
async fn deposit<E, L>(
    custody: &Custody<E, L>,
    checked: &CheckedSwap,
    still_admitted: &dyn Fn() -> Result<(), SwapFailure>,
) -> Result<LandedDeposit, SwapError>
where
    E: Env + Clone + 'static,
    L: LedgerClient + Clone + 'static,
{
    let amount = (checked.route.token_in(), checked.deposit_amount());
    let requests = deposit_requests(checked.args.from, Purpose::Swap, [amount]);
    let outcome = custody
        .deposit_all(requests, still_admitted)
        .await
        .pop()
        .transpose()
        .map_err(SwapError::Rejected)?;
    deposit_reply(outcome, checked.ledger_in)
}

/// What became of the swap's deposit into `ledger`, as the swap goes on or replies.
fn deposit_reply(
    outcome: Option<DepositOutcome>,
    ledger: Principal,
) -> Result<LandedDeposit, SwapError> {
    match outcome {
        Some(DepositOutcome::Landed(landed)) => Ok(landed),
        Some(DepositOutcome::Refused(error)) => Err(SwapError::DepositFailed(error)),
        Some(DepositOutcome::CallFailed { message }) => {
            Err(SwapError::LedgerCallFailed { message })
        }
        Some(DepositOutcome::Internal { message }) => Err(SwapError::Rejected(internal_error(
            &format_args!("{message}"),
        ))),
        Some(DepositOutcome::Pending(transfer)) => Err(SwapError::DepositPending {
            transfer_id: transfer.0,
            error: None,
        }),
        Some(DepositOutcome::LostNotSaved) => Err(SwapError::DepositNotSaved {
            token: ledger,
            block_index: None,
            message: LOST_NOT_SAVED_MESSAGE.to_string(),
        }),
        None => Err(SwapError::Rejected(internal_error(&"no deposit was sent"))),
    }
}

/// Commits a built swap with the landed deposit's credit, then sends its withdrawals and
/// replies. A commit that saved nothing gives the deposit back. `output` is the room held for
/// a wallet output since admission: the commit's withdrawal record takes its place.
async fn finish<E, L>(
    custody: &Custody<E, L>,
    built: Built,
    paid: Option<Paid>,
    output: Option<Reservation>,
) -> SwapResponse
where
    E: Env + Clone + 'static,
    L: LedgerClient + Clone + 'static,
{
    let (landed, block) = match paid {
        Some(Paid { landed, block }) => (vec![landed], Some(block)),
        None => (Vec::new(), None),
    };
    let (amount_in, amount_out) = (built.swapped.amount_in, built.swapped.amount_out);
    let kind = EventKind::Swapped(Box::new(built.swapped));
    let committed = custody.commit_operation(kind, built.changes, landed);
    // Committed, the output's withdrawal counts in place of its reservation; not committed,
    // it never opens.
    drop(output);
    let event = match committed {
        Ok(event) => event,
        Err(unsaved) => {
            let Unsaved { error, mut landed } = *unsaved;
            let failure = unsaved_failure(&error);
            return Err(match landed.pop().zip(block) {
                Some((landed, block)) => refund(custody, failure, Paid { landed, block }).await,
                None => SwapError::Rejected(failure),
            });
        }
    };
    let slots = std::iter::once(&built.delivery).chain(built.refund.as_ref());
    let mut sent = deliveries::send(custody, slots).await;
    Ok(SwapOk {
        amount_in: nat_from_u128(amount_in),
        amount_out: nat_from_u128(amount_out),
        hops: built.hops,
        delivery: sent.view(built.delivery),
        refund: built.refund.map(|slot| sent.view(slot)),
        event_id: event.0,
    })
}

/// A swap that cannot run after its deposit landed: the deposit goes back.
async fn refund<E, L>(custody: &Custody<E, L>, failure: SwapFailure, paid: Paid) -> SwapError
where
    E: Env + Clone + 'static,
    L: LedgerClient + Clone + 'static,
{
    let Paid { landed, block } = paid;
    let reason = operation_failed(&failure);
    let blocks = slice::from_ref(&block);
    // The refund commits before its first await: once committed, it is this event.
    let refund_event = custody.next_event();
    let given = give_back(custody, Purpose::Swap, reason, vec![landed], blocks).await;
    refund_reply(failure, block, refund_event, given)
}

/// The reply once the landed deposit of a swap that failed with `failure` was given back:
/// sent back (or kept in the DEX balance) by the refund committed as `refund_event`, taken
/// over by the settle timer, or not saved. A committed refund that shows no delivery and a
/// taken deposit with no record are states the code never expects: `InternalError`, whose
/// reply carries the stable code only; its error line in the log names the refund event or
/// the deposit.
fn refund_reply(
    failure: SwapFailure,
    block: DepositBlock,
    refund_event: EventId,
    given: GivenBack,
) -> SwapError {
    match given {
        GivenBack::Refunded(deliveries) => match deliveries.into_iter().next() {
            Some(refund) => SwapError::Refunded {
                error: failure,
                refund: Box::new(refund),
            },
            None => SwapError::Rejected(internal_error(&format_args!(
                "the swap failed ({failure:?}); the refund of the deposit {block:?} was \
                 committed as event {} but shows no delivery",
                refund_event.0
            ))),
        },
        GivenBack::Pending { transfer_ids, .. } => match transfer_ids.first() {
            Some(id) => SwapError::DepositPending {
                transfer_id: *id,
                error: Some(failure),
            },
            None => SwapError::Rejected(internal_error(&format_args!(
                "the swap failed ({failure:?}); the settle timer took the deposit {block:?} \
                 over and settles it, but its record has no id"
            ))),
        },
        GivenBack::NotSaved(message) => SwapError::DepositNotSaved {
            token: block.token,
            block_index: Some(block.block_index),
            message,
        },
    }
}

#[cfg(test)]
mod tests;

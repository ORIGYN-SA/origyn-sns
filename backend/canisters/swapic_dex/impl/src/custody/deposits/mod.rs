//! Deposits: the `deposit` method and the wallet deposits of other calls.
//!
//! Nothing is saved before a deposit's answer: the call waits in the waiting list. A refused
//! deposit then leaves no trace, but for the new fee a BadFee names. A landed deposit is
//! credited by one commit, the caller's own when the deposit pays for an operation. A lost
//! answer becomes a journal record for the settle timer.
//!
//! On a ledger of another kind a lost answer makes a Stuck record at once, which stays open
//! until an SNS upgrade and counts toward the Stuck thresholds of its payer and its token
//! (`MAX_STUCK_PER_USER`, `MAX_STUCK_PER_TOKEN`), though it holds no room. So the DEX first
//! reads the payer's allowance there, and refuses with nothing saved a payer that approved
//! too little and a ledger that does not answer. The read awaits, so the call's checks then
//! run again: a pause meanwhile refuses the deposit before it is sent. That read takes the
//! place of the resend after a refused time, which such a deposit never sends: one call
//! context still awaits at most five ledger calls in a row.
//!
//! Exactly one path saves each answer. The call holds its waiting entries, renewed at each
//! new ledger call of any of its deposits and until it saves them, so the settle timer takes
//! none of them over meanwhile. Should the timer still take one (an answer that came after
//! the hold ran out), the call's own save is refused and the timer's record settles it; the
//! call's reply names that record. A landed deposit is not `Clone`: it moves into exactly
//! one save, one refund, or a drop that leaves it to the settle timer.

use std::cell::RefCell;
use std::num::NonZeroU128;
use std::rc::{Rc, Weak};
use std::slice;

use candid::{Nat, Principal};
use futures::future::join_all;
use icrc_ledger_types::icrc1::transfer::Memo;
use icrc_ledger_types::icrc2::allowance::{Allowance, AllowanceArgs};
use icrc_ledger_types::icrc2::transfer_from::{TransferFromArgs, TransferFromError};
use swapic_dex_api_canister::deposit::{
    Args as DepositArgs, DepositError, DepositOk, Response as DepositResponse,
};
use swapic_dex_api_canister::{CommonError, Credit, Delivery as WireDelivery, Withdrawal};
use swapic_dex_core::events::{Delivery, DepositReceipt, EventKind, RefundReason};
use swapic_dex_core::journal::{
    on_reply, DepositCall, DepositFee, FailCause, LedgerError, LedgerReply, Purpose, Settlement,
    TransferKind, TransferRecord, TransferState,
};
use swapic_dex_core::ops::{self, Commit, DepositFailure, DepositRefund};
use swapic_dex_core::store::{Changes, Overlay, Store};
use swapic_dex_core::types::{
    Account, EventId, LedgerKind, PauseSwitch, TokenId, TokenInfo, TransferId,
};
use tracing::error;

use super::answer::{answer, Answer};
use super::books::Closing;
use super::heap::{self, Counted, Held, HoldGuard, LandedGuard, Reservation};
use super::waiting::{DepositRequest, WaitingDeposit};
use super::withdrawals::SaveError;
use super::{
    check_ledgers_up, icrc_account, remove_waiting, repeated, usable_token, with_waiting, Custody,
    Opening, MAX_AMOUNT,
};
use crate::env::Env;
use crate::guards::{reject_anonymous, InFlightGuard};
use crate::ledger::{CallTimeout, LedgerClient, LedgerOutcome};
use crate::state::read_state;
use crate::wire::{
    account_to_wire, internal_error, nat_from_u128, pause_switch_to_wire, u128_from_nat,
};

/// A deposit the ledger executed, not saved yet: the commit of the call it pays for credits
/// it (the core operation credits the `receipt` it is given), or `refund_deposits` sends it
/// back. Until then its call waits in the waiting list, held for the call, so a commit that
/// never happens leaves it to the settle timer once the hold runs out. It is not `Clone`:
/// each landed deposit moves into one save, one refund or a drop, so none is credited or
/// sent back twice.
#[derive(Debug, PartialEq, Eq)]
pub struct LandedDeposit {
    attempt: u64,
    call: DepositCall,
    fee: Option<DepositFee>,
    block_index: u128,
    duplicate: bool,
    hold: Option<Rc<HoldGuard>>,
    /// Keeps this deposit out of the room that withdrawals of its token see, until the call
    /// saves it or sends it back. `None` when the settle timer took the call over before it
    /// landed: the timer's record counts it.
    landed: Option<LandedGuard>,
}

impl LandedDeposit {
    /// The fixed arguments of the call: token, payer, amount, purpose, memo and time.
    pub fn call(&self) -> &DepositCall {
        &self.call
    }

    pub fn block_index(&self) -> u128 {
        self.block_index
    }

    /// The deposit as an event names it, and as the core operation it pays for credits it.
    pub fn receipt(&self) -> DepositReceipt {
        DepositReceipt {
            token: self.call.token,
            from: self.call.from,
            amount: self.call.amount,
            memo: self.call.memo,
            block_index: self.block_index,
        }
    }
}

/// A landed deposit the settle timer took over before the call saved it: the timer's
/// journal record settles it, so the call neither credits it nor sends it back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TakenDeposit {
    pub deposit: DepositReceipt,
    /// The record the timer saved it as, open or already closed. `None` only when no record
    /// can be named.
    pub transfer: Option<TransferId>,
}

/// A `commit_operation` that saved nothing, with the landed deposits it was given: the call
/// can still send them back with `refund_deposits`.
#[derive(Debug, PartialEq, Eq)]
pub struct Unsaved {
    pub error: SaveError,
    pub landed: Vec<LandedDeposit>,
}

/// Where `refund_deposits` put the landed deposits of a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refunds {
    /// The deposits sent back to their wallets or kept in the payers' DEX balances, in order.
    pub deliveries: Vec<WireDelivery>,
    /// The deposits the settle timer took over, in order.
    pub taken: Vec<TakenDeposit>,
}

/// The holds of one call's deposit calls. Each new ledger call of any of them renews every
/// hold still kept, landed deposits included, so the settle timer takes none of them over
/// while the call goes on.
#[derive(Default)]
struct DepositHolds(RefCell<Vec<Weak<HoldGuard>>>);

impl DepositHolds {
    fn add(&self, hold: Option<HoldGuard>) -> Option<Rc<HoldGuard>> {
        let hold = Rc::new(hold?);
        self.0.borrow_mut().push(Rc::downgrade(&hold));
        Some(hold)
    }

    fn renew(&self, now: u64) {
        for hold in self.0.borrow().iter().filter_map(Weak::upgrade) {
            hold.renew(now);
        }
    }
}

/// What became of one deposit call.
#[derive(Debug, PartialEq, Eq)]
pub enum DepositOutcome {
    /// The ledger executed it. Nothing is saved yet.
    Landed(LandedDeposit),
    /// The ledger refused it, with its own error. Nothing was saved.
    Refused(TransferFromError),
    /// The ledger could not be called, or did not run the call. Nothing was saved.
    CallFailed { message: String },
    /// A failure of the DEX itself before any ledger call: the token has no row, or every
    /// attempt number is used. Nothing moved. The reply is an `InternalError`, and `message`
    /// goes to the canister log.
    Internal { message: String },
    /// The answer was lost, or came after the settle timer took the call over: the journal
    /// record settles it, or has settled it already.
    Pending(TransferId),
    /// The answer was lost and the DEX could not save its record, with the cause already in
    /// the canister log. Its tokens may land: the call still waits in the waiting list, where
    /// the settle timer finds it and settles it later.
    LostNotSaved,
}

impl<E: Env + Clone + 'static, L: LedgerClient + Clone + 'static> Custody<E, L> {
    /// The `deposit` method: the caller's wallet pays `amount` plus the ledger fee, and the
    /// caller's DEX balance gets exactly `amount`.
    pub async fn deposit(&self, args: DepositArgs) -> DepositResponse {
        let caller = self.env.caller();
        let (request, ledger, _guard) = self
            .start_deposit(caller, &args)
            .map_err(DepositError::Rejected)?;
        // After an allowance read, the deposit's checks, the log's exit share and the token's
        // switch run again on what holds then: no deposit is sent to a ledger that went down.
        let opening = Opening::Deposit {
            token: request.token,
            ledger,
        };
        let still_admitted = || {
            read_state(|state| {
                checked_deposit(&state.store, caller, &args)?;
                if state.has_entry_room() {
                    Ok(())
                } else {
                    Err(CommonError::EventLogNearlyFull)
                }
            })?;
            check_ledgers_up(slice::from_ref(&opening))
        };
        let outcome = self
            .deposit_one(request, &DepositHolds::default(), &still_admitted)
            .await
            .map_err(DepositError::Rejected)?;
        match outcome {
            DepositOutcome::Landed(landed) => self.save_deposited(landed, ledger),
            DepositOutcome::Refused(error) => Err(DepositError::DepositFailed(error)),
            DepositOutcome::CallFailed { message } => {
                Err(DepositError::LedgerCallFailed { message })
            }
            DepositOutcome::Internal { message } => Err(DepositError::Rejected(internal_error(
                &format_args!("{message}"),
            ))),
            DepositOutcome::Pending(id) => Err(DepositError::DepositPending { transfer_id: id.0 }),
            DepositOutcome::LostNotSaved => Err(DepositError::DepositNotSaved {
                token: ledger,
                block_index: None,
                message: LOST_NOT_SAVED_MESSAGE.to_string(),
            }),
        }
    }

    /// The checks of a `deposit` call by `caller`, in order: the anonymous caller, then
    /// `checked_deposit`, then the log's exit share (`EventLogNearlyFull`: a new deposit starts
    /// something new, while a deposit already sent always settles), then the caps.
    fn start_deposit(
        &self,
        caller: Principal,
        args: &DepositArgs,
    ) -> Result<(DepositRequest, Principal, InFlightGuard), CommonError> {
        reject_anonymous(caller)?;
        let (request, ledger) = read_state(|state| {
            let checked = checked_deposit(&state.store, caller, args)?;
            if !state.has_entry_room() {
                return Err(CommonError::EventLogNearlyFull);
            }
            Ok(checked)
        })?;
        let opening = Opening::Deposit {
            token: request.token,
            ledger,
        };
        let guard = self.admit(caller, &[opening])?;
        Ok((request, ledger, guard))
    }

    /// Credits a landed `deposit` call in one commit. A credit that no longer fits leaves the
    /// deposit Stuck; a failed commit leaves it to the settle timer, and so does a call the
    /// timer took over, whose reply names the timer's record.
    fn save_deposited(&self, landed: LandedDeposit, ledger: Principal) -> DepositResponse {
        let call = landed.call;
        let credited = read_state(|state| {
            let mut overlay = Overlay::new(&state.store);
            let kind = ops::deposit(&mut overlay, &landed.receipt())?;
            Ok::<_, DepositFailure>((kind, overlay.into_changes()))
        });
        let reply = LedgerReply::Executed {
            block_index: landed.block_index,
        };
        let Ok((kind, changes)) = credited else {
            let stuck = call
                .record_with(TransferId(0), EventId(0), landed.fee)
                .after_stuck(Some(&reply), self.env.now());
            let saved = match self.save_deposit(landed.attempt, &call, &stuck, &reply) {
                Ok(saved) => Some(saved.id),
                Err(SaveError::NotWaiting(_)) => taken_record(landed.attempt, &call),
                Err(_) => None,
            };
            return Err(saved.map_or_else(
                || not_saved(&landed, ledger),
                |id| DepositError::DepositPending { transfer_id: id.0 },
            ));
        };
        let event = match self.commit_saving(kind, changes, &[landed.attempt]) {
            Ok(event) => event,
            Err(error) => {
                // A call the settle timer took over names the timer's record: the timer
                // notes it for the call, which holds its attempt.
                let taken = match error {
                    SaveError::NotWaiting(_) => taken_record(landed.attempt, &call),
                    _ => None,
                };
                return Err(taken.map_or_else(
                    || not_saved(&landed, ledger),
                    |id| DepositError::DepositPending { transfer_id: id.0 },
                ));
            }
        };
        let balance_after = read_state(|state| state.store.balance(&call.from, call.token));
        Ok(DepositOk {
            credit: credit_view(&call.from, ledger, call.amount, balance_after),
            block_index: nat_from_u128(landed.block_index),
            event_id: event.0,
        })
    }

    /// Sends wallet deposits for one call, all at once, and returns what became of each, in
    /// order. Landed deposits are not saved: credit them in the call's commit
    /// (`commit_operation`) or send them back (`refund_deposits`). They stay held for the
    /// call until then, counted from when the last deposit answered. A deposit that awaited
    /// an allowance read runs the call's checks again first (`still_admitted`): when they
    /// refuse it, its result is their error, with nothing saved.
    pub async fn deposit_all<R>(
        &self,
        requests: Vec<DepositRequest>,
        still_admitted: &dyn Fn() -> Result<(), R>,
    ) -> Vec<Result<DepositOutcome, R>> {
        let holds = DepositHolds::default();
        let outcomes = join_all(
            requests
                .into_iter()
                .map(|request| self.deposit_one(request, &holds, still_admitted)),
        )
        .await;
        holds.renew(self.env.now());
        outcomes
    }

    /// `deposit_all` for tests whose calls run no checks again after an allowance read.
    #[cfg(test)]
    pub async fn deposit_all_unchecked(
        &self,
        requests: Vec<DepositRequest>,
    ) -> Vec<DepositOutcome> {
        let checked = self
            .deposit_all(requests, &|| Ok::<(), std::convert::Infallible>(()))
            .await;
        checked
            .into_iter()
            .map(|outcome| match outcome {
                Ok(outcome) => outcome,
                Err(never) => match never {},
            })
            .collect()
    }

    /// Commits an operation together with the credits of its landed deposits, which
    /// `changes` must hold (the core operation credits the receipts it is given), and drops
    /// their waiting entries in the same step. On an error nothing is saved and the deposits
    /// come back: with `SaveError::NotWaiting` the settle timer took one of them over, and
    /// `refund_deposits` then sends the others back and names the taken ones.
    pub fn commit_operation(
        &self,
        kind: EventKind,
        changes: Changes,
        landed: Vec<LandedDeposit>,
    ) -> Result<EventId, Box<Unsaved>> {
        let attempts: Vec<u64> = landed.iter().map(|deposit| deposit.attempt).collect();
        self.commit_saving(kind, changes, &attempts)
            .map_err(|error| Box::new(Unsaved { error, landed }))
    }

    /// Sends one deposit call and settles nothing but a lost answer. Its hold joins `holds`.
    /// Call it in the message that admitted the call: until its waiting entry counts it, the
    /// deposit holds its room from before its first await. On a ledger of another kind it
    /// reads the payer's allowance first. That read awaits, so `still_admitted` then runs the
    /// call's checks again on what holds now: a pause meanwhile, or anything else they refuse,
    /// refuses the deposit with their error, with nothing saved and its room given back.
    async fn deposit_one<R>(
        &self,
        request: DepositRequest,
        holds: &DepositHolds,
        still_admitted: &dyn Fn() -> Result<(), R>,
    ) -> Result<DepositOutcome, R> {
        let Some(mut token) = current_token(request.token) else {
            return Ok(DepositOutcome::Internal {
                message: format!("the deposit's token {:?} has no row", request.token),
            });
        };
        let room = heap::reserve(Counted::deposit(request.token, request.from.owner));
        // Every call of this attempt waits as long as the first: its hold counts that long.
        let timeout = self.timeout();
        if token.ledger_kind == LedgerKind::Other {
            let allowance = match self.read_allowance(&token, &request, timeout).await {
                Ok(allowance) => allowance,
                Err(failed) => return Ok(failed),
            };
            still_admitted()?;
            // The deposit names the token's fee as it is once the read answered, and the
            // allowance must cover that fee. Token rows are never deleted; the row read before
            // is only a fallback the type asks for.
            token = current_token(request.token).unwrap_or(token);
            if let Some(refused) = too_little(&token, &request, allowance) {
                return Ok(refused);
            }
        }
        Ok(self
            .send_deposit(request, &token, room, timeout, holds)
            .await)
    }

    /// Sends the deposit call of `request` to the ledger of `token`, each call waiting at most
    /// `timeout`, and settles nothing but a lost answer. `room` holds the deposit's place until
    /// its waiting entry counts it. Its hold joins `holds`.
    async fn send_deposit(
        &self,
        request: DepositRequest,
        token: &TokenInfo,
        room: Reservation,
        timeout: CallTimeout,
        holds: &DepositHolds,
    ) -> DepositOutcome {
        let now = self.env.now();
        // Every call of the deposit names the token's fee as it is now, on every ledger kind,
        // and every resend names it again. A named fee is never charged twice and never more
        // than the user saw. After a fee change, a lost answer's resend gets BadFee, which the
        // ledger checks before duplicates: the record waits, then goes Stuck for the SNS to
        // decide.
        let fee = Some(DepositFee(token.fee));
        let Some((attempt, mut call)) = with_waiting(|waiting| waiting.add(&request, fee, now))
        else {
            return DepositOutcome::Internal {
                message: "every deposit attempt number is used".to_string(),
            };
        };
        heap::opened(Counted::call(&call));
        drop(room);
        self.ensure_timer();
        let hold = holds.add(heap::hold(Held::Waiting(attempt), now, timeout));
        // A new ledger call of the call's deposits: every hold it keeps counts from now.
        holds.renew(now);
        let mut probe = call.record_with(TransferId(0), EventId(0), fee);
        loop {
            let arg = transfer_from_arg(&call, fee, self.env.canister_id());
            let outcome = self
                .ledger
                .icrc2_transfer_from(token.ledger, arg, timeout)
                .await;
            self.note_outcome(call.token, token.ledger, &outcome);
            let answered = answer(outcome);
            let reply = answered.reply();
            let now = self.env.now();
            match on_reply(&probe, token.ledger_kind, &reply, now) {
                Settlement::Settled {
                    block_index,
                    duplicate,
                } => {
                    // Only a deposit that still waits leaves the room withdrawals see: one the
                    // settle timer took over counts as the timer's record.
                    let landed = with_waiting(|waiting| waiting.contains(attempt))
                        .then(|| heap::landed(call.token));
                    return DepositOutcome::Landed(LandedDeposit {
                        attempt,
                        call,
                        fee,
                        block_index,
                        duplicate,
                        hold,
                        landed,
                    });
                }
                Settlement::Failed { .. } | Settlement::RefreshFee => {
                    return self.refused_deposit(token, attempt, &call, answered);
                }
                // On other ledgers the allowance read took the resend's place: TooOld or
                // CreatedInFuture on the first answer refuses the deposit at once, with the
                // ledger's own error, as any refusal of a first call does. This is on purpose:
                // it keeps the longest chain of ledger calls in one call at five.
                Settlement::Retry { .. } if token.ledger_kind == LedgerKind::Other => {
                    return self.refused_deposit(token, attempt, &call, answered);
                }
                Settlement::Unknown => {
                    let pending = probe.after_unknown(&reply, now);
                    return self.save_lost(attempt, &call, &pending, &reply);
                }
                Settlement::Stuck => {
                    let stuck = probe.after_stuck(Some(&reply), now);
                    return self.save_lost(attempt, &call, &stuck, &reply);
                }
                Settlement::Retry { .. } => {
                    let resend = DepositCall {
                        created_at_time: now,
                        ..call
                    };
                    let entry = WaitingDeposit {
                        call: resend,
                        sent_at: now,
                        fee,
                    };
                    if !with_waiting(|waiting| waiting.replace(attempt, &entry)) {
                        // The settle timer took the call over: the ledger refused the only
                        // call sent, as in the Failed arm.
                        if self.close_unsent(attempt, &reply) {
                            return refused(answered);
                        }
                        return taken_over(attempt, &call);
                    }
                    probe = probe.rebuilt(&reply, now);
                    call = resend;
                    holds.renew(now);
                }
            }
        }
    }

    /// Reads the allowance `request`'s payer gave the DEX on the ledger of `token`, a ledger of
    /// another kind, before its deposit is sent: an allowance past its expiry is none. A read
    /// that gets no answer, such as from a stopped ledger, refuses the deposit as a failed call,
    /// with nothing saved.
    async fn read_allowance(
        &self,
        token: &TokenInfo,
        request: &DepositRequest,
        timeout: CallTimeout,
    ) -> Result<Nat, DepositOutcome> {
        let args = AllowanceArgs {
            account: icrc_account(&request.from),
            spender: icrc_account(&Account::new(self.env.canister_id(), None)),
        };
        let outcome = self
            .ledger
            .icrc2_allowance(token.ledger, args, timeout)
            .await;
        self.note_outcome(request.token, token.ledger, &outcome);
        let message = match outcome {
            LedgerOutcome::Ok(Allowance {
                allowance,
                expires_at,
            }) => {
                let expired = expires_at.is_some_and(|at| at <= self.env.now());
                return Ok(if expired { Nat::from(0u8) } else { allowance });
            }
            LedgerOutcome::Unknown { message, .. }
            | LedgerOutcome::CalleeFailed { message, .. }
            | LedgerOutcome::Rejected { message, .. }
            | LedgerOutcome::DecodeFailed { message } => message,
        };
        Err(DepositOutcome::CallFailed {
            message: format!("the allowance could not be read: {}", message.as_str()),
        })
    }

    /// After the ledger refused the deposit `call`, waiting as `attempt`, with `answered`:
    /// the refusal, with nothing saved but the new fee a BadFee names. A call the settle timer
    /// took over and has sent again is left to the timer's record.
    fn refused_deposit(
        &self,
        token: &TokenInfo,
        attempt: u64,
        call: &DepositCall,
        answered: Answer<TransferFromError>,
    ) -> DepositOutcome {
        let reply = answered.reply();
        self.learn_fee(token, call, &reply);
        if self.forget(attempt) || self.close_unsent(attempt, &reply) {
            return refused(answered);
        }
        taken_over(attempt, call)
    }

    /// Saves the deposit `call`, waiting as `attempt`, as the journal record `record` (its
    /// state after `reply`), in one commit that also drops the waiting entry. A record saved
    /// Stuck gets its TransferStuck event too. A failed commit leaves the entry to the timer,
    /// with an error line in the canister log.
    fn save_lost(
        &self,
        attempt: u64,
        call: &DepositCall,
        record: &TransferRecord,
        reply: &LedgerReply,
    ) -> DepositOutcome {
        match self.save_deposit(attempt, call, record, reply) {
            Ok(saved) => DepositOutcome::Pending(saved.id),
            Err(SaveError::NotWaiting(_)) => taken_over(attempt, call),
            Err(failure) => {
                error!(
                    "the answer of deposit attempt {attempt} of {:?} was lost and could not be \
                     saved ({failure:?}); the settle timer finds the call later",
                    call.token
                );
                DepositOutcome::LostNotSaved
            }
        }
    }

    /// Saves as `save_lost` does and returns the record as saved. The settle timer saves a
    /// waiting deposit it takes over with it.
    pub(super) fn save_deposit(
        &self,
        attempt: u64,
        call: &DepositCall,
        record: &TransferRecord,
        reply: &LedgerReply,
    ) -> Result<TransferRecord, SaveError> {
        let event = self.next_event();
        let (changes, saved) = read_state(|state| {
            let mut overlay = Overlay::new(&state.store);
            let id = overlay.alloc_transfer_id()?;
            let saved = TransferRecord {
                id,
                event,
                ..record.clone()
            };
            overlay.set_transfer(id, Some(saved.clone()));
            Ok((overlay.into_changes(), saved))
        })
        .map_err(SaveError::Overlay)?;
        let id = saved.id;
        let kind = EventKind::DepositStarted {
            transfer: id,
            token: call.token,
            from: call.from,
            amount: call.amount,
            purpose: call.purpose,
            memo: call.memo,
            created_at_time: call.created_at_time,
            reply: reply.clone(),
        };
        self.commit_saving(kind, changes, &[attempt])?;
        if matches!(record.state, TransferState::Stuck { .. }) {
            let stuck = EventKind::TransferStuck { transfer: id };
            // The record is saved either way; only the marker event can be missing.
            let _ = self.commit(stuck, Changes::default());
        }
        Ok(saved)
    }

    /// After `reply` refused the deposit `call` of `token`: BadFee makes the fee it names the
    /// token's fee, so the payer's next deposit names it, on every ledger kind. As after a fee
    /// read, any fee that fits 128 bits is stored: the ledger can report any fee through
    /// `icrc1_fee` too. A waiting call keeps naming its own first fee. A deposit from the
    /// token's minting account is a mint, whose fee is not the token's: its BadFee stores
    /// nothing.
    fn learn_fee(&self, token: &TokenInfo, call: &DepositCall, reply: &LedgerReply) {
        let LedgerReply::Refused(LedgerError::BadFee { expected_fee }) = reply else {
            return;
        };
        if token.minting_account != Some(call.from) {
            self.update_fee(call.token, *expected_fee);
        }
    }

    /// Drops the waiting entry of a deposit whose answer saved nothing. `false` when the
    /// settle timer took the call over first.
    fn forget(&self, attempt: u64) -> bool {
        remove_waiting(attempt)
    }

    /// After `reply` refused the deposit `attempt` that the settle timer took over: closes the
    /// timer's record as failed while the timer has not sent its call again. That record is
    /// this same call (same memo, same time), so this refusal answers the only call ever sent
    /// and nothing executed. Compare, then close: a record changed since is left to the
    /// timer. True when the record closed.
    fn close_unsent(&self, attempt: u64, reply: &LedgerReply) -> bool {
        let Some(record) = heap::taken(attempt).and_then(|taken| taken.unsent) else {
            return false;
        };
        let cause = FailCause::Reply(reply.clone());
        matches!(
            self.failed(&record, reply, cause, false),
            Closing::Failed(_)
        )
    }

    /// Sends landed deposits of a call that could not use them back to the wallets they came
    /// from, in one commit of the core refund (`ops::refund_deposits`, event DepositRefunded
    /// with `purpose` and `reason`), then sends those withdrawals and returns where each
    /// deposit went. What lands is the deposit less one ledger fee; a deposit at or below the
    /// fee, or of a paused token, or while withdrawals are paused, stays in the payer's DEX
    /// balance. A deposit the settle timer took over is left to the timer and named in
    /// `taken`. A deposit given twice refuses the whole refund before anything is built. On an
    /// error nothing is saved and the deposits stay waiting: the settle timer finds them and
    /// sends them back later.
    pub async fn refund_deposits(
        &self,
        purpose: Purpose,
        reason: RefundReason,
        landed: Vec<LandedDeposit>,
    ) -> Result<Refunds, SaveError> {
        if let Some(attempt) = repeated(landed.iter().map(|deposit| deposit.attempt)) {
            return Err(SaveError::RepeatedDeposit(attempt));
        }
        let (landed, taken): (Vec<LandedDeposit>, Vec<LandedDeposit>) = landed
            .into_iter()
            .partition(|deposit| with_waiting(|waiting| waiting.contains(deposit.attempt)));
        // Consumed here, so their landed guards drop before any await: withdrawals count the
        // timer's records again.
        let taken = taken
            .into_iter()
            .map(|deposit| TakenDeposit {
                deposit: deposit.receipt(),
                transfer: taken_record(deposit.attempt, &deposit.call),
            })
            .collect();
        if landed.is_empty() {
            return Ok(Refunds {
                deliveries: Vec::new(),
                taken,
            });
        }
        let commit = Commit {
            now: self.env.now(),
            event: self.next_event(),
        };
        let receipts: Vec<DepositReceipt> = landed.iter().map(LandedDeposit::receipt).collect();
        let (refund, changes, sends, credits) = read_state(|state| {
            let mut overlay = Overlay::new(&state.store);
            let refund = ops::refund_deposits(&mut overlay, purpose, reason, &receipts, commit)
                .map_err(SaveError::Deposit)?;
            let sends = refund_sends(&overlay, &refund)?;
            let credits = refund_credits(&overlay, &refund)?;
            Ok::<_, SaveError>((refund, overlay.into_changes(), sends, credits))
        })?;
        self.commit_operation(refund.kind(), changes, landed)
            .map_err(|unsaved| unsaved.error)?;
        let mut sent = self.send_withdrawals(sends).await.into_iter();
        let mut credits = credits.into_iter();
        let deliveries = refund
            .refunds
            .iter()
            .filter_map(|delivery| delivery_view(delivery, &mut credits, &mut sent))
            .collect();
        Ok(Refunds { deliveries, taken })
    }
}

/// The public view of a delivery of `refund_deposits`, in order: credits take theirs from
/// `credits`, wallet deliveries from `sent`.
fn delivery_view(
    delivery: &Delivery,
    credits: &mut impl Iterator<Item = Credit>,
    sent: &mut impl Iterator<Item = Withdrawal>,
) -> Option<WireDelivery> {
    match delivery {
        Delivery::Wallet { .. } => sent.next().map(WireDelivery::Wallet),
        Delivery::DexBalance { .. } => credits.next().map(WireDelivery::DexBalance),
    }
}

/// The views of the credits of `refund`, in order, as `overlay` holds them before its
/// commit: each shows the balance the commit leaves, whatever later calls change while the
/// refund withdrawals are sent.
fn refund_credits<S: Store>(
    overlay: &Overlay<S>,
    refund: &DepositRefund,
) -> Result<Vec<Credit>, SaveError> {
    refund
        .refunds
        .iter()
        .filter_map(|delivery| match *delivery {
            Delivery::DexBalance {
                account,
                token,
                amount,
            } => Some((account, token, amount)),
            Delivery::Wallet { .. } => None,
        })
        .map(|(account, token, amount)| {
            let ledger = overlay
                .token(token)
                .ok_or(SaveError::UnknownToken(token))?
                .ledger;
            let balance = overlay.balance(&account, token);
            Ok(credit_view(&account, ledger, amount, balance))
        })
        .collect()
}

/// The refund withdrawals of `refund`, in order, with their token rows, as `overlay` holds
/// them before its commit: what to send once committed.
fn refund_sends<S: Store>(
    overlay: &Overlay<S>,
    refund: &DepositRefund,
) -> Result<Vec<(TransferRecord, TokenInfo)>, SaveError> {
    refund
        .withdrawals()
        .map(|id| {
            let record = overlay
                .transfer(id)
                .ok_or(SaveError::Deposit(DepositFailure::TransferNotFound(id)))?;
            let token = overlay
                .token(record.token)
                .ok_or(SaveError::UnknownToken(record.token))?;
            Ok((record, token))
        })
        .collect()
}

/// The token row of `token`, read now.
fn current_token(token: TokenId) -> Option<TokenInfo> {
    read_state(|state| state.store.token(token))
}

/// The ledger's own InsufficientAllowance refusal when `allowance` does not cover `request`:
/// its amount and the fee of `token`, the fee the deposit names. A deposit from the token's
/// minting account is a mint, which pays no fee (`learn_fee` treats it so too): it needs its
/// amount only.
fn too_little(
    token: &TokenInfo,
    request: &DepositRequest,
    allowance: Nat,
) -> Option<DepositOutcome> {
    let mint = token.minting_account == Some(request.from);
    let fee = if mint { 0 } else { token.fee };
    let needed = Nat::from(request.amount.get()) + Nat::from(fee);
    (allowance < needed).then_some(DepositOutcome::Refused(
        TransferFromError::InsufficientAllowance { allowance },
    ))
}

/// The outcome of a deposit call whose answer came after the settle timer took the call over:
/// the timer's record settles it, or has settled it already.
fn taken_over(attempt: u64, call: &DepositCall) -> DepositOutcome {
    match taken_record(attempt, call) {
        Some(id) => DepositOutcome::Pending(id),
        None => DepositOutcome::CallFailed {
            message: "the DEX settled this deposit separately; its events show the result"
                .to_string(),
        },
    }
}

/// The record the settle timer saved the deposit `call`, waiting as `attempt`, as: noted for
/// the call that holds it, open or already closed, or else the open record of the call. A
/// running call always holds its attempts, so the note is there; only a call that held
/// nothing would find no record once the timer closed it.
fn taken_record(attempt: u64, call: &DepositCall) -> Option<TransferId> {
    heap::taken(attempt)
        .map(|taken| taken.transfer)
        .or_else(|| deposit_record(call))
}

/// The open journal record of the deposit `call`, found by its payer and memo.
fn deposit_record(call: &DepositCall) -> Option<TransferId> {
    read_state(|state| {
        let store = &state.store;
        store
            .transfer_ids_of(&call.from.owner)
            .into_iter()
            .find(|id| {
                store.transfer(*id).is_some_and(|record| {
                    record.memo == call.memo
                        && record.kind == TransferKind::Deposit { from: call.from }
                })
            })
    })
}

/// The reply message of a deposit whose answer was lost and could not be saved.
pub const LOST_NOT_SAVED_MESSAGE: &str = "the ledger's answer was lost and could not be saved \
                                          yet; the settle timer settles the deposit later";

/// The answer of a deposit that executed nothing.
fn refused(answered: Answer<TransferFromError>) -> DepositOutcome {
    match answered {
        Answer::Refused { original, .. } => DepositOutcome::Refused(original),
        other => DepositOutcome::CallFailed {
            message: other.message(),
        },
    }
}

/// The reply of a landed deposit that could not be saved: the settle timer credits it later.
fn not_saved(landed: &LandedDeposit, ledger: Principal) -> DepositError {
    let message = format!(
        "the deposit landed at block {} but could not be saved yet; the DEX credits it when \
         it settles",
        landed.block_index
    );
    error!("{message} (token {ledger})");
    DepositError::DepositNotSaved {
        token: ledger,
        block_index: Some(nat_from_u128(landed.block_index)),
        message,
    }
}

/// The `icrc2_transfer_from` of a deposit call: from the payer's wallet into the DEX's
/// account, naming `fee`, with the call's memo and time. Every resend is identical.
pub(super) fn transfer_from_arg(
    call: &DepositCall,
    fee: Option<DepositFee>,
    dex: Principal,
) -> TransferFromArgs {
    TransferFromArgs {
        spender_subaccount: None,
        from: icrc_account(&call.from),
        to: icrc_account(&Account::new(dex, None)),
        amount: Nat::from(call.amount),
        fee: fee.map(|fee| Nat::from(fee.0)),
        memo: Some(Memo::from(call.memo.to_vec())),
        created_at_time: Some(call.created_at_time),
    }
}

/// The public view of `amount` credited to `account` in the token of `ledger`.
pub fn credit_view(
    account: &Account,
    ledger: Principal,
    amount: u128,
    balance_after: u128,
) -> Credit {
    Credit {
        account: account_to_wire(account),
        token: ledger,
        amount: nat_from_u128(amount),
        balance_after: nat_from_u128(balance_after),
    }
}

/// A `deposit` argument that passed the checks that read no balance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedDeposit {
    pub token: TokenId,
    pub info: TokenInfo,
    /// The caller's account: its wallet pays, its DEX balance is credited.
    pub from: Account,
    pub amount: NonZeroU128,
}

/// The checks of a `deposit` argument that read no balance, in order: the deposits switch,
/// the token, the amount (1 to `MAX_AMOUNT`) and the subaccount. The method and its approval
/// text both run them.
pub fn check_deposit(
    store: &impl Store,
    caller: Principal,
    args: &DepositArgs,
) -> Result<CheckedDeposit, CommonError> {
    if store.config().paused.deposits {
        return Err(CommonError::Paused(pause_switch_to_wire(
            PauseSwitch::Deposits,
        )));
    }
    let (token, info) = usable_token(store, &args.token)?;
    let amount = u128_from_nat(&args.amount)
        .filter(|amount| *amount <= MAX_AMOUNT)
        .ok_or(CommonError::AmountTooLarge)?;
    let amount = NonZeroU128::new(amount).ok_or(CommonError::AmountZero)?;
    let from = Account::from_wire(caller, args.subaccount.as_deref())
        .map_err(|_| CommonError::InvalidSubaccount)?;
    Ok(CheckedDeposit {
        token,
        info,
        from,
        amount,
    })
}

/// The checks of a `deposit` call by `caller` that read the state, in order: the switch,
/// the token, the amount, the subaccount (`check_deposit`), then a credit that could not fit.
/// The request they admit, with the token's ledger. They run before the call is admitted,
/// and again after an allowance read.
fn checked_deposit(
    store: &impl Store,
    caller: Principal,
    args: &DepositArgs,
) -> Result<(DepositRequest, Principal), CommonError> {
    let checked = check_deposit(store, caller, args)?;
    store
        .balance(&checked.from, checked.token)
        .checked_add(checked.amount.get())
        .ok_or(CommonError::AmountTooLarge)?;
    let request = DepositRequest {
        token: checked.token,
        from: checked.from,
        amount: checked.amount,
        purpose: Purpose::Deposit,
    };
    Ok((request, checked.info.ledger))
}

#[cfg(test)]
mod tests;

//! Deposits: the `deposit` method and the wallet deposits of other calls.
//!
//! Nothing is saved before a deposit's answer: the call waits in the waiting list. A refused
//! deposit then leaves no trace. A landed deposit is credited by one commit, the caller's own
//! when the deposit pays for an operation. A lost answer becomes a journal record for the
//! settle timer.
//!
//! Exactly one path saves each answer. The call holds its waiting entries, renewed at each
//! new ledger call of any of its deposits and until it saves them, so the settle timer takes
//! none of them over meanwhile. Should the timer still take one (an answer that came after
//! the hold ran out), the call's own save is refused and the timer's record settles it.

use std::cell::RefCell;
use std::num::NonZeroU128;
use std::rc::{Rc, Weak};

use candid::{Nat, Principal};
use futures::future::join_all;
use icrc_ledger_types::icrc1::transfer::Memo;
use icrc_ledger_types::icrc2::transfer_from::{TransferFromArgs, TransferFromError};
use swapic_dex_api_canister::deposit::{
    Args as DepositArgs, DepositError, DepositOk, Response as DepositResponse,
};
use swapic_dex_api_canister::{CommonError, Credit, Delivery as WireDelivery, Withdrawal};
use swapic_dex_core::events::{Delivery, DepositReceipt, EventKind, RefundReason};
use swapic_dex_core::journal::{
    on_reply, refund_amounts, DepositCall, LedgerReply, Owner, Purpose, Settlement, TransferKind,
    TransferRecord, TransferState,
};
use swapic_dex_core::store::{Changes, Overlay, OverlayError, Store};
use swapic_dex_core::types::{Account, EventId, PauseSwitch, TokenInfo, TransferId};

use super::answer::{answer, Answer};
use super::heap::{self, Held, HoldGuard};
use super::waiting::{DepositRequest, WaitingDeposit};
use super::withdrawals::{add_withdrawal, NewWithdrawal, SaveError};
use super::{icrc_account, remove_waiting, usable_token, with_waiting, Custody};
use crate::env::Env;
use crate::guards::{reject_anonymous, InFlightGuard};
use crate::ledger::LedgerClient;
use crate::state::read_state;
use crate::wire::{account_to_wire, nat_from_u128, pause_switch_to_wire, u128_from_nat};

/// A deposit the ledger executed, not saved yet: the commit of the call it pays for credits
/// it, or `refund_deposits` sends it back. Until then its call waits in the waiting list,
/// held for the call, so a commit that never happens leaves it to the settle timer once the
/// hold runs out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LandedDeposit {
    attempt: u64,
    call: DepositCall,
    block_index: u128,
    duplicate: bool,
    hold: Option<Rc<HoldGuard>>,
}

impl LandedDeposit {
    /// The fixed arguments of the call: token, payer, amount, purpose, memo and time.
    pub fn call(&self) -> &DepositCall {
        &self.call
    }

    pub fn block_index(&self) -> u128 {
        self.block_index
    }

    /// The deposit as an event names it.
    pub fn receipt(&self) -> DepositReceipt {
        DepositReceipt {
            token: self.call.token,
            from: self.call.from,
            amount: self.call.amount,
            memo: self.call.memo,
            block_index: self.block_index,
        }
    }

    /// Credits the deposit to the DEX balance of its payer in `overlay`.
    pub fn credit<S: Store>(&self, overlay: &mut Overlay<S>) -> Result<(), OverlayError> {
        overlay.add_balance(&self.call.from, self.call.token, self.call.amount)
    }
}

/// A landed deposit the settle timer took over before the call saved it: the timer's
/// journal record settles it, so the call neither credits it nor sends it back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TakenDeposit {
    pub deposit: DepositReceipt,
    /// The timer's record while it is open; `None` once the timer settled the deposit.
    pub transfer: Option<TransferId>,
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DepositOutcome {
    /// The ledger executed it. Nothing is saved yet.
    Landed(LandedDeposit),
    /// The ledger refused it, with its own error. Nothing was saved.
    Refused(TransferFromError),
    /// The ledger could not be called, or did not run the call. Nothing was saved, except a
    /// deposit whose answer could not be saved: the settle timer finds its call later. Also a
    /// deposit the settle timer took over and settled already.
    CallFailed { message: String },
    /// The answer was lost, or came after the settle timer took the call over: the journal
    /// record waits for the settle timer.
    Pending(TransferId),
}

impl<E: Env + Clone + 'static, L: LedgerClient + Clone + 'static> Custody<E, L> {
    /// The `deposit` method: the caller's wallet pays `amount` plus the ledger fee, and the
    /// caller's DEX balance gets exactly `amount`.
    pub async fn deposit(&self, args: DepositArgs) -> DepositResponse {
        let (request, ledger, _guard) =
            self.start_deposit(&args).map_err(DepositError::Rejected)?;
        match self.deposit_one(request, &DepositHolds::default()).await {
            DepositOutcome::Landed(landed) => self.save_deposited(&landed, ledger),
            DepositOutcome::Refused(error) => Err(DepositError::DepositFailed(error)),
            DepositOutcome::CallFailed { message } => {
                Err(DepositError::LedgerCallFailed { message })
            }
            DepositOutcome::Pending(id) => Err(DepositError::DepositPending { transfer_id: id.0 }),
        }
    }

    /// The checks of a `deposit` call, in order: the switch, the token, the amount, the
    /// subaccount, a credit that could not fit, then the caps.
    fn start_deposit(
        &self,
        args: &DepositArgs,
    ) -> Result<(DepositRequest, Principal, InFlightGuard), CommonError> {
        let caller = self.env.caller();
        reject_anonymous(caller)?;
        let (request, ledger) = read_state(|state| {
            let store = &state.store;
            if store.config().paused.deposits {
                return Err(CommonError::Paused(pause_switch_to_wire(
                    PauseSwitch::Deposits,
                )));
            }
            let (token, info) = usable_token(store, &args.token)?;
            let amount = u128_from_nat(&args.amount).ok_or(CommonError::AmountTooLarge)?;
            let amount = NonZeroU128::new(amount).ok_or(CommonError::AmountZero)?;
            let from = Account::from_wire(caller, args.subaccount.as_deref())
                .map_err(|_| CommonError::InvalidSubaccount)?;
            store
                .balance(&from, token)
                .checked_add(amount.get())
                .ok_or(CommonError::AmountTooLarge)?;
            let request = DepositRequest {
                token,
                from,
                amount,
                purpose: Purpose::Deposit,
            };
            Ok((request, info.ledger))
        })?;
        let guard = self.admit(caller, &[(request.token, ledger)])?;
        Ok((request, ledger, guard))
    }

    /// Credits a landed `deposit` call in one commit. A credit that no longer fits leaves the
    /// deposit Stuck; a failed commit leaves it to the settle timer, and so does a call the
    /// timer took over.
    fn save_deposited(&self, landed: &LandedDeposit, ledger: Principal) -> DepositResponse {
        let call = landed.call;
        let credited = read_state(|state| {
            let mut overlay = Overlay::new(&state.store);
            landed.credit(&mut overlay).map(|()| overlay.into_changes())
        });
        let reply = LedgerReply::Executed {
            block_index: landed.block_index,
        };
        let Ok(changes) = credited else {
            let stuck = call
                .record(TransferId(0), EventId(0))
                .after_stuck(Some(&reply), self.env.now());
            return match self.save_lost(landed.attempt, &call, &stuck, &reply) {
                DepositOutcome::Pending(id) => {
                    Err(DepositError::DepositPending { transfer_id: id.0 })
                }
                _ => Err(not_saved(landed)),
            };
        };
        let kind = EventKind::Deposited {
            token: call.token,
            from: call.from,
            amount: call.amount,
            memo: call.memo,
            block_index: landed.block_index,
        };
        let event = match self.commit_saving(kind, changes, &[landed.attempt]) {
            Ok(event) => event,
            Err(SaveError::NotWaiting(_)) => {
                return match taken_over(&call) {
                    DepositOutcome::Pending(id) => {
                        Err(DepositError::DepositPending { transfer_id: id.0 })
                    }
                    _ => Err(not_saved(landed)),
                }
            }
            Err(_) => return Err(not_saved(landed)),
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
    /// call until then, counted from when the last deposit answered.
    pub async fn deposit_all(&self, requests: Vec<DepositRequest>) -> Vec<DepositOutcome> {
        let holds = DepositHolds::default();
        let outcomes = join_all(
            requests
                .into_iter()
                .map(|request| self.deposit_one(request, &holds)),
        )
        .await;
        holds.renew(self.env.now());
        outcomes
    }

    /// Commits an operation together with the credits of its landed deposits, which
    /// `changes` must hold (`LandedDeposit::credit`), and drops their waiting entries in the
    /// same step. `SaveError::NotWaiting` when the settle timer took one of them over:
    /// nothing is saved, and `refund_deposits` then sends the others back and names the
    /// taken ones.
    pub fn commit_operation(
        &self,
        kind: EventKind,
        changes: Changes,
        landed: &[LandedDeposit],
    ) -> Result<EventId, SaveError> {
        let attempts: Vec<u64> = landed.iter().map(|deposit| deposit.attempt).collect();
        self.commit_saving(kind, changes, &attempts)
    }

    /// Sends one deposit call and settles nothing but a lost answer. Its hold joins `holds`.
    async fn deposit_one(&self, request: DepositRequest, holds: &DepositHolds) -> DepositOutcome {
        let now = self.env.now();
        let Some(token) = read_state(|state| state.store.token(request.token)) else {
            return DepositOutcome::CallFailed {
                message: format!("token {:?} is not approved", request.token),
            };
        };
        let Some((attempt, mut call)) = with_waiting(|waiting| waiting.add(&request, now)) else {
            return DepositOutcome::CallFailed {
                message: "every deposit attempt number is used".to_string(),
            };
        };
        heap::opened(call.token);
        self.ensure_timer();
        let hold = holds.add(heap::hold(Held::Waiting(attempt), now, self.stale_after()));
        let mut probe = call.record(TransferId(0), EventId(0));
        loop {
            let arg = transfer_from_arg(&call, self.env.canister_id());
            let outcome = self
                .ledger
                .icrc2_transfer_from(token.ledger, arg, self.timeout())
                .await;
            let answered = answer(outcome, token.ledger_kind);
            let reply = answered.reply();
            let now = self.env.now();
            match on_reply(&probe, token.ledger_kind, &reply, now) {
                Settlement::Settled {
                    block_index,
                    duplicate,
                } => {
                    return DepositOutcome::Landed(LandedDeposit {
                        attempt,
                        call,
                        block_index,
                        duplicate,
                        hold,
                    })
                }
                Settlement::Failed { .. } | Settlement::RefreshFee => {
                    if !self.forget(attempt) {
                        return taken_over(&call);
                    }
                    return refused(answered);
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
                    probe = probe.rebuilt(&reply, now);
                    call.created_at_time = now;
                    let entry = WaitingDeposit { call, sent_at: now };
                    if !with_waiting(|waiting| waiting.replace(attempt, &entry)) {
                        return taken_over(&call);
                    }
                    holds.renew(now);
                }
            }
        }
    }

    /// Saves the deposit `call`, waiting as `attempt`, as the journal record `record` (its
    /// state after `reply`), in one commit that also drops the waiting entry. A record saved
    /// Stuck gets its TransferStuck event too. A failed commit leaves the entry to the timer.
    pub(super) fn save_lost(
        &self,
        attempt: u64,
        call: &DepositCall,
        record: &TransferRecord,
        reply: &LedgerReply,
    ) -> DepositOutcome {
        match self.save_deposit(attempt, call, record, reply) {
            Ok(id) => DepositOutcome::Pending(id),
            Err(SaveError::NotWaiting(_)) => taken_over(call),
            Err(failure) => DepositOutcome::CallFailed {
                message: format!(
                    "the deposit's answer was lost and could not be saved ({failure:?}); \
                     the DEX settles it later"
                ),
            },
        }
    }

    fn save_deposit(
        &self,
        attempt: u64,
        call: &DepositCall,
        record: &TransferRecord,
        reply: &LedgerReply,
    ) -> Result<TransferId, SaveError> {
        let event = self.next_event();
        let (changes, id) = read_state(|state| {
            let mut overlay = Overlay::new(&state.store);
            let id = overlay.alloc_transfer_id()?;
            let saved = TransferRecord {
                id,
                event,
                ..record.clone()
            };
            overlay.set_transfer(id, Some(saved));
            Ok((overlay.into_changes(), id))
        })
        .map_err(SaveError::Overlay)?;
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
        Ok(id)
    }

    /// Drops the waiting entry of a deposit whose answer saved nothing. `false` when the
    /// settle timer took the call over first.
    fn forget(&self, attempt: u64) -> bool {
        remove_waiting(attempt)
    }

    /// Sends landed deposits of a call that could not use them back to the wallets they came
    /// from, in one commit (event DepositRefunded with `purpose` and `reason`), then sends
    /// those withdrawals and returns where each deposit went. What lands is the deposit less
    /// one ledger fee; a deposit at or below the fee, or of a paused token, or while
    /// withdrawals are paused, stays in the payer's DEX balance. A deposit the settle timer
    /// took over is left to the timer and named in `taken`. On an error nothing is saved and
    /// the deposits stay waiting: the settle timer finds them and sends them back later.
    pub async fn refund_deposits(
        &self,
        purpose: Purpose,
        reason: RefundReason,
        landed: Vec<LandedDeposit>,
    ) -> Result<Refunds, SaveError> {
        let (landed, taken): (Vec<LandedDeposit>, Vec<LandedDeposit>) = landed
            .into_iter()
            .partition(|deposit| with_waiting(|waiting| waiting.contains(deposit.attempt)));
        let taken = taken
            .iter()
            .map(|deposit| TakenDeposit {
                deposit: deposit.receipt(),
                transfer: deposit_record(&deposit.call),
            })
            .collect();
        if landed.is_empty() {
            return Ok(Refunds {
                deliveries: Vec::new(),
                taken,
            });
        }
        let event = self.next_event();
        let now = self.env.now();
        let (changes, refunds, sends) =
            read_state(|state| plan_refunds(&state.store, &landed, event, now))?;
        let kind = EventKind::DepositRefunded {
            purpose,
            reason,
            refunds: refunds.clone(),
            deposits: landed.iter().map(LandedDeposit::receipt).collect(),
        };
        self.commit_operation(kind, changes, &landed)?;
        let mut sent = self.send_withdrawals(sends).await.into_iter();
        let deliveries = refunds
            .iter()
            .filter_map(|delivery| self.delivery_view(delivery, &mut sent))
            .collect();
        Ok(Refunds { deliveries, taken })
    }

    /// The public view of a delivery of `refund_deposits`; wallet deliveries take their views
    /// from `sent`, in order.
    fn delivery_view(
        &self,
        delivery: &Delivery,
        sent: &mut impl Iterator<Item = Withdrawal>,
    ) -> Option<WireDelivery> {
        match delivery {
            Delivery::Wallet { .. } => sent.next().map(WireDelivery::Wallet),
            Delivery::DexBalance {
                account,
                token,
                amount,
            } => read_state(|state| {
                let ledger = state.store.token(*token)?.ledger;
                let balance = state.store.balance(account, *token);
                Some(WireDelivery::DexBalance(credit_view(
                    account, ledger, *amount, balance,
                )))
            }),
        }
    }
}

/// Where each landed deposit goes back: a refund withdrawal when anything would land and
/// nothing is paused, else the payer's DEX balance. Returns the changes, the deliveries in
/// the order of `landed`, and the refund records to send.
#[allow(clippy::type_complexity)]
fn plan_refunds(
    store: &impl Store,
    landed: &[LandedDeposit],
    event: EventId,
    now: u64,
) -> Result<(Changes, Vec<Delivery>, Vec<(TransferRecord, TokenInfo)>), SaveError> {
    let paused = store.config().paused.withdrawals;
    let mut overlay = Overlay::new(store);
    let mut refunds = Vec::new();
    let mut sends = Vec::new();
    for deposit in landed {
        let DepositCall {
            token,
            from,
            amount,
            ..
        } = deposit.call;
        let info = store.token(token).ok_or(SaveError::UnknownToken(token))?;
        match refund_amounts(amount, info.fee, paused, info.paused) {
            Some(amounts) => {
                let withdrawal = NewWithdrawal {
                    token,
                    to: from,
                    owner: Owner::Account(from),
                    amounts,
                    purpose: Purpose::Refund,
                };
                let record = add_withdrawal(&mut overlay, &withdrawal, event, now)?;
                refunds.extend([Delivery::Wallet {
                    transfer: record.id,
                    to: from,
                    token,
                    amount: amounts.amount,
                    fee: amounts.fee,
                }]);
                sends.extend([(record, info)]);
            }
            None => {
                overlay
                    .add_balance(&from, token, amount)
                    .map_err(SaveError::Overlay)?;
                refunds.extend([Delivery::DexBalance {
                    account: from,
                    token,
                    amount,
                }]);
            }
        }
    }
    Ok((overlay.into_changes(), refunds, sends))
}

/// The outcome of a deposit call whose answer came after the settle timer took the call over:
/// the timer's record settles it. Once that record is closed, the deposit is settled already.
fn taken_over(call: &DepositCall) -> DepositOutcome {
    match deposit_record(call) {
        Some(id) => DepositOutcome::Pending(id),
        None => DepositOutcome::CallFailed {
            message: "the DEX settled this deposit separately; its events show the result"
                .to_string(),
        },
    }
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
fn not_saved(landed: &LandedDeposit) -> DepositError {
    DepositError::LedgerCallFailed {
        message: format!(
            "the deposit landed at block {} but could not be saved yet; the DEX credits it \
             when it settles",
            landed.block_index
        ),
    }
}

/// The `icrc2_transfer_from` of a deposit call: from the payer's wallet into the DEX's
/// account, with no fee (the ledger charges the payer its current fee), the call's memo and
/// time. Every resend is identical.
pub(super) fn transfer_from_arg(call: &DepositCall, dex: Principal) -> TransferFromArgs {
    TransferFromArgs {
        spender_subaccount: None,
        from: icrc_account(&call.from),
        to: icrc_account(&Account::new(dex, None)),
        amount: Nat::from(call.amount),
        fee: None,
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

#[cfg(test)]
mod tests;

//! Withdrawals: the record an operation commits, the `withdraw` method, and sending a
//! committed withdrawal until its answer is settled.
//!
//! The commit that writes a withdrawal record also takes `amount + fee` from the source, so
//! the debit is saved before the ledger call. Then the call that committed it sends it at
//! once, as a first attempt.

use candid::{Nat, Principal};
use futures::future::join_all;
use icrc_ledger_types::icrc1::transfer::{Memo, TransferArg};
use swapic_dex_api_canister::withdraw::{
    Args as WithdrawArgs, Response as WithdrawResponse, WithdrawError, WithdrawOk,
};
use swapic_dex_api_canister::{CommonError, Withdrawal, WithdrawalStatus};
use swapic_dex_core::events::EventKind;
use swapic_dex_core::journal::{
    check_recipient, FailCause, JournalError, Owner, Purpose, RecordStart, TransferKind,
    TransferRecord, WithdrawalAmounts,
};
use swapic_dex_core::ops::DepositFailure;
use swapic_dex_core::store::{Overlay, OverlayError, Store};
use swapic_dex_core::types::{Account, EventId, PauseSwitch, TokenId, TokenInfo};

use super::answer::{answer, Answer};
use super::books::Closing;
use super::heap::{self, Held, HoldGuard};
use super::{icrc_account, usable_token, Custody};
use crate::env::Env;
use crate::guards::{reject_anonymous, InFlightGuard};
use crate::ledger::LedgerClient;
use crate::state::{read_state, CommitError};
use crate::wire::{
    account_from_wire, account_to_wire, internal_error, nat_from_u128, pause_switch_to_wire,
    u128_from_nat,
};

/// A withdrawal an operation commits: `to` receives `amounts.amount`, and if it fails for
/// sure `owner` gets `amount + fee` back. The owner is the account that made the call, never
/// a third-party recipient.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NewWithdrawal {
    pub token: TokenId,
    pub to: Account,
    pub owner: Owner,
    pub amounts: WithdrawalAmounts,
    pub purpose: Purpose,
}

/// Why a custody commit was not made. Nothing was written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveError {
    Overlay(OverlayError),
    Journal(JournalError),
    Commit(CommitError),
    /// A record names a token that has no row.
    UnknownToken(TokenId),
    /// The deposit call waiting as this attempt no longer waits: the settle timer took it
    /// over and settles it, so this commit must not save its answer.
    NotWaiting(u64),
    /// The deposit call waiting as this attempt was given twice: one landed deposit is
    /// credited or sent back once.
    RepeatedDeposit(u64),
    /// The core refused to credit or send back a landed deposit.
    Deposit(DepositFailure),
}

/// Writes the record of `withdrawal` into `overlay`, for the commit of event `event` at
/// `now`. The caller takes `amount + fee` from the withdrawal's source in the same overlay,
/// commits, and then sends the record with `send_withdrawals`.
pub fn add_withdrawal<S: Store>(
    overlay: &mut Overlay<S>,
    withdrawal: &NewWithdrawal,
    event: EventId,
    now: u64,
) -> Result<TransferRecord, SaveError> {
    let id = overlay.alloc_transfer_id().map_err(SaveError::Overlay)?;
    let start = RecordStart {
        purpose: withdrawal.purpose,
        event,
        now,
    };
    let record = TransferRecord::withdrawal(
        id,
        withdrawal.token,
        withdrawal.to,
        withdrawal.owner,
        withdrawal.amounts,
        start,
    )
    .map_err(SaveError::Journal)?;
    overlay.set_transfer(id, Some(record.clone()));
    Ok(record)
}

/// What a checked `withdraw` call is about to commit.
struct Plan {
    withdrawal: NewWithdrawal,
    from: Account,
    required: u128,
    ledger: Principal,
}

/// A `withdraw` call after its commit.
struct Started {
    record: TransferRecord,
    token: TokenInfo,
    /// The payer's DEX balance as the commit left it: the reply shows it, whatever other
    /// calls change while the withdrawal is sent.
    balance_after: u128,
    event: EventId,
    _guard: InFlightGuard,
}

/// What a `withdraw` commit wrote: the record, its token, and the payer's DEX balance after
/// the debit.
struct Committed {
    record: TransferRecord,
    token: TokenInfo,
    balance_after: u128,
}

impl<E: Env + Clone + 'static, L: LedgerClient + Clone + 'static> Custody<E, L> {
    /// The `withdraw` method: the recipient receives exactly `amount`, and the caller's DEX
    /// balance pays `amount + fee`.
    pub async fn withdraw(&self, args: WithdrawArgs) -> WithdrawResponse {
        let started = self.start_withdraw(&args)?;
        let status = self
            .send_withdrawal(started.record.clone(), &started.token)
            .await;
        let withdrawal = withdrawal_view(&started.record, started.token.ledger, status.clone());
        match status {
            WithdrawalStatus::Completed { .. } | WithdrawalStatus::Pending => Ok(WithdrawOk {
                withdrawal,
                balance_after: nat_from_u128(started.balance_after),
                event_id: started.event.0,
            }),
            WithdrawalStatus::FeeChanged { old_fee, new_fee } => {
                Err(WithdrawError::FeeChanged { old_fee, new_fee })
            }
            WithdrawalStatus::Failed(error) => Err(WithdrawError::WithdrawFailed(error)),
            WithdrawalStatus::LedgerCallFailed { message } => {
                Err(WithdrawError::LedgerCallFailed { message })
            }
        }
    }

    /// Checks a `withdraw` call and commits its record with the debit. Nothing moves on an
    /// error.
    fn start_withdraw(&self, args: &WithdrawArgs) -> Result<Started, WithdrawError> {
        let caller = self.env.caller();
        reject_anonymous(caller).map_err(WithdrawError::Rejected)?;
        let dex = self.env.canister_id();
        let plan = read_state(|state| plan_withdraw(&state.store, caller, dex, args))?;
        let token = (plan.withdrawal.token, plan.ledger);
        let guard = self
            .admit(caller, &[token])
            .map_err(WithdrawError::Rejected)?;
        let event = self.next_event();
        let committed = self.commit_withdraw(&plan, event).map_err(|failure| {
            WithdrawError::Rejected(internal_error(&format_args!(
                "the withdrawal could not be saved, nothing moved: {failure:?}"
            )))
        })?;
        Ok(Started {
            record: committed.record,
            token: committed.token,
            balance_after: committed.balance_after,
            event,
            _guard: guard,
        })
    }

    fn commit_withdraw(&self, plan: &Plan, event: EventId) -> Result<Committed, SaveError> {
        let now = self.env.now();
        let withdrawal = &plan.withdrawal;
        let (changes, committed) = read_state(|state| {
            let store = &state.store;
            let token = store
                .token(withdrawal.token)
                .ok_or(SaveError::UnknownToken(withdrawal.token))?;
            let mut overlay = Overlay::new(store);
            overlay
                .sub_balance(&plan.from, withdrawal.token, plan.required)
                .map_err(SaveError::Overlay)?;
            let record = add_withdrawal(&mut overlay, withdrawal, event, now)?;
            let committed = Committed {
                record,
                token,
                balance_after: overlay.balance(&plan.from, withdrawal.token),
            };
            Ok::<_, SaveError>((overlay.into_changes(), committed))
        })?;
        let kind = EventKind::WithdrawStarted {
            transfer: committed.record.id,
            token: withdrawal.token,
            from: plan.from,
            to: withdrawal.to,
            amount: withdrawal.amounts.amount,
            fee: withdrawal.amounts.fee,
        };
        self.commit(kind, changes).map_err(SaveError::Commit)?;
        Ok(committed)
    }

    /// Sends committed withdrawal records, each with its token, all at once, and settles each
    /// answer. Call it right after the commit that wrote them.
    pub async fn send_withdrawals(
        &self,
        records: Vec<(TransferRecord, TokenInfo)>,
    ) -> Vec<Withdrawal> {
        let sends = records.iter().map(|(record, token)| async move {
            let status = self.send_withdrawal(record.clone(), token).await;
            withdrawal_view(record, token.ledger, status)
        });
        join_all(sends).await
    }

    /// Sends one committed withdrawal record of `token` and settles its answer. A record that
    /// another call holds, or that is not a withdrawal, is left to the settle timer.
    pub async fn send_withdrawal(
        &self,
        record: TransferRecord,
        token: &TokenInfo,
    ) -> WithdrawalStatus {
        let hold = heap::hold(Held::Transfer(record.id), self.env.now(), self.timeout());
        let (Some(hold), TransferKind::Withdrawal { to }) = (hold, record.kind) else {
            return WithdrawalStatus::Pending;
        };
        self.withdrawal_attempts(record, token, to, &hold).await
    }

    /// Sends the call of a withdrawal `record` to `to` and settles the answer; after a refused
    /// time, once more with the new time.
    pub(super) async fn withdrawal_attempts(
        &self,
        mut record: TransferRecord,
        token: &TokenInfo,
        to: Account,
        hold: &HoldGuard,
    ) -> WithdrawalStatus {
        loop {
            let arg = transfer_arg(&record, &to);
            let outcome = self
                .ledger
                .icrc1_transfer(token.ledger, arg, hold.timeout())
                .await;
            let answered = answer(outcome, token.ledger_kind);
            match self.settle(&record, &answered.reply(), hold).await {
                Closing::Executed { block_index, .. } => {
                    return WithdrawalStatus::Completed {
                        block_index: nat_from_u128(block_index),
                    }
                }
                Closing::Failed(cause) => return failure_status(cause, answered),
                Closing::Open => return WithdrawalStatus::Pending,
                Closing::Resend(rebuilt) => {
                    hold.renew(self.env.now());
                    record = rebuilt;
                }
            }
        }
    }
}

/// The checks of a `withdraw` call, in order: the switch, the token, the amount, the
/// accounts and the recipient (`check_withdraw`), then the balance.
fn plan_withdraw(
    store: &impl Store,
    caller: Principal,
    dex: Principal,
    args: &WithdrawArgs,
) -> Result<Plan, WithdrawError> {
    let checked = check_withdraw(store, caller, dex, args).map_err(WithdrawError::Rejected)?;
    let balance = store.balance(&checked.from, checked.token);
    if balance < checked.required {
        return Err(WithdrawError::InsufficientDexBalance {
            token: args.token,
            balance: nat_from_u128(balance),
            required: nat_from_u128(checked.required),
        });
    }
    Ok(Plan {
        withdrawal: NewWithdrawal {
            token: checked.token,
            to: checked.to,
            owner: Owner::Account(checked.from),
            amounts: checked.amounts,
            purpose: Purpose::Withdraw,
        },
        from: checked.from,
        required: checked.required,
        ledger: checked.info.ledger,
    })
}

/// A `withdraw` argument that passed the checks that read no balance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedWithdraw {
    pub token: TokenId,
    pub info: TokenInfo,
    /// The caller's account whose DEX balance pays.
    pub from: Account,
    /// The recipient: the named account, or `from`.
    pub to: Account,
    pub amounts: WithdrawalAmounts,
    /// What the DEX balance pays: `amount + fee`.
    pub required: u128,
}

/// The checks of a `withdraw` argument that read no balance, in order: the withdrawals
/// switch, the token, the amount, the accounts, the recipient, and the total `amount + fee`.
/// The method and its approval text both run them.
pub fn check_withdraw(
    store: &impl Store,
    caller: Principal,
    dex: Principal,
    args: &WithdrawArgs,
) -> Result<CheckedWithdraw, CommonError> {
    if store.config().paused.withdrawals {
        let switch = pause_switch_to_wire(PauseSwitch::Withdrawals);
        return Err(CommonError::Paused(switch));
    }
    let (token, info) = usable_token(store, &args.token)?;
    let amount = u128_from_nat(&args.amount).ok_or(CommonError::AmountTooLarge)?;
    if amount == 0 {
        return Err(CommonError::AmountZero);
    }
    let invalid = |_| CommonError::InvalidSubaccount;
    let from = Account::from_wire(caller, args.subaccount.as_deref()).map_err(invalid)?;
    let to = args
        .to
        .as_ref()
        .map_or(Ok(from), account_from_wire)
        .map_err(invalid)?;
    check_recipient(&to, &dex, info.minting_account.as_ref()).map_err(|_| {
        CommonError::RecipientNotAllowed {
            recipient: account_to_wire(&to),
        }
    })?;
    let amounts = WithdrawalAmounts {
        amount,
        fee: info.fee,
    };
    let required = amounts.total().ok_or(CommonError::AmountTooLarge)?;
    Ok(CheckedWithdraw {
        token,
        info,
        from,
        to,
        amounts,
        required,
    })
}

/// The `icrc1_transfer` of a withdrawal record: from the DEX's account to `to`, with the fee
/// the record fixed, its memo and its time. Every resend is identical.
fn transfer_arg(record: &TransferRecord, to: &Account) -> TransferArg {
    TransferArg {
        from_subaccount: None,
        to: icrc_account(to),
        fee: record.fee.map(Nat::from),
        created_at_time: Some(record.created_at_time),
        memo: Some(Memo::from(record.memo.to_vec())),
        amount: Nat::from(record.amount),
    }
}

/// The status of a withdrawal that failed for sure: the fee changed, the ledger's own error,
/// or a call that could not reach the ledger.
fn failure_status(
    cause: FailCause,
    answer: Answer<icrc_ledger_types::icrc1::transfer::TransferError>,
) -> WithdrawalStatus {
    match (cause, answer) {
        (FailCause::FeeChanged { old_fee, new_fee }, _) => WithdrawalStatus::FeeChanged {
            old_fee: nat_from_u128(old_fee),
            new_fee: new_fee.map(nat_from_u128),
        },
        (_, Answer::Refused { original, .. }) => WithdrawalStatus::Failed(original),
        (_, other) => WithdrawalStatus::LedgerCallFailed {
            message: other.message(),
        },
    }
}

/// Who a record pays: the recipient of a withdrawal, the payer of a deposit.
fn recipient(record: &TransferRecord) -> Account {
    match record.kind {
        TransferKind::Withdrawal { to } => to,
        TransferKind::Deposit { from } => from,
    }
}

/// The public view of a withdrawal record of the token whose ledger is `ledger`.
pub fn withdrawal_view(
    record: &TransferRecord,
    ledger: Principal,
    status: WithdrawalStatus,
) -> Withdrawal {
    Withdrawal {
        transfer_id: record.id.0,
        to: account_to_wire(&recipient(record)),
        token: ledger,
        amount: nat_from_u128(record.amount),
        fee: nat_from_u128(record.fee.unwrap_or_default()),
        status,
    }
}

#[cfg(test)]
mod tests;

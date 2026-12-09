//! The commits that settle one ledger answer for a journal record: every row of the
//! settlement table, the fee refresh after BadFee, the DEX's own pause of withdrawals, and the
//! late deposit rule.

use swapic_dex_core::events::{Delivery, EventKind, PauseBy, RefundReason};
use swapic_dex_core::journal::{
    late_deposit, on_reply, ErrorText, FailCause, LateDeposit, LedgerReply, Owner, Purpose,
    Settlement, TransferKind, TransferRecord, WithdrawalAmounts,
};
use swapic_dex_core::store::{Changes, Overlay, Store};
use swapic_dex_core::types::{Account, Config, PauseState, TokenId, TokenInfo};
use tracing::error;

use super::heap::HoldGuard;
use super::withdrawals::{add_withdrawal, NewWithdrawal, SaveError};
use super::Custody;
use crate::env::Env;
use crate::ledger::{LedgerClient, LedgerOutcome};
use crate::state::read_state;
use crate::wire::u128_from_nat;

/// Why the DEX paused withdrawals by itself.
const SHORT_ACCOUNT: &str =
    "a withdrawal was refused for lack of funds: the DEX's own ledger account is short";

/// What settling one answer did to its record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Closing {
    /// The ledger executed it and the record is closed. `refund` is the withdrawal that sends a
    /// late deposit back to its wallet: committed, still to send.
    Executed {
        block_index: u128,
        refund: Option<TransferRecord>,
    },
    /// Nothing executed and the record is closed; a withdrawal's `amount + fee` went back.
    Failed(FailCause),
    /// The record stays open: its answer is unknown, it is Stuck, or a commit failed and the
    /// settle timer finishes it later.
    Open,
    /// The ledger refused the time: the record, rebuilt with a new one and committed, is to be
    /// sent once more now.
    Resend(TransferRecord),
}

/// Why a record did not close.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NotClosed {
    /// Another call closed or changed the record since it was read: that call settles it.
    Changed,
    /// The closing credit does not fit 128 bits.
    CreditOverflow,
}

impl<E: Env + Clone + 'static, L: LedgerClient + Clone + 'static> Custody<E, L> {
    /// Settles `reply`, the answer to the call of `record`, in a commit. The caller holds the
    /// record with `hold`. The answer comes after an await, so the stored record and the
    /// token row are read again here: a record another call closed or changed meanwhile
    /// stays untouched.
    pub(super) async fn settle(
        &self,
        record: &TransferRecord,
        reply: &LedgerReply,
        hold: &HoldGuard,
    ) -> Closing {
        let token = read_state(|state| {
            let store = &state.store;
            still_open(store, record)
                .then(|| store.token(record.token))
                .flatten()
        });
        let Some(token) = token else {
            return Closing::Open;
        };
        let token = &token;
        let now = self.env.now();
        match on_reply(record, token.ledger_kind, reply, now) {
            Settlement::Settled {
                block_index,
                duplicate,
            } => self.executed(record, token, reply, block_index, duplicate),
            Settlement::Failed {
                cause,
                pause_withdrawals,
            } => self.failed(record, reply, cause, pause_withdrawals),
            Settlement::Unknown => {
                let record = record.after_unknown(reply, now);
                let kind = EventKind::TransferPending {
                    transfer: record.id,
                    attempt: record.attempts,
                    reply: reply.clone(),
                };
                self.keep(record, kind);
                Closing::Open
            }
            Settlement::Stuck => self.stuck(record.after_stuck(Some(reply), now)),
            Settlement::Retry { reason } => {
                let rebuilt = record.rebuilt(reply, now);
                let kind = EventKind::TransferRetried {
                    transfer: record.id,
                    reason,
                    created_at_time: now,
                };
                if self.keep(rebuilt.clone(), kind) {
                    Closing::Resend(rebuilt)
                } else {
                    Closing::Open
                }
            }
            Settlement::RefreshFee => self.refresh_fee(record, token, reply, hold).await,
        }
    }

    /// Writes `record` back in a commit of `kind`. False when the commit failed and the stored
    /// record is unchanged.
    fn keep(&self, record: TransferRecord, kind: EventKind) -> bool {
        let changes = read_state(|state| {
            let mut overlay = Overlay::new(&state.store);
            overlay.set_transfer(record.id, Some(record));
            overlay.into_changes()
        });
        self.commit(kind, changes).is_ok()
    }

    /// Keeps `record`, now Stuck, for an SNS upgrade to settle.
    pub(super) fn stuck(&self, record: TransferRecord) -> Closing {
        let kind = EventKind::TransferStuck {
            transfer: record.id,
        };
        self.keep(record, kind);
        Closing::Open
    }

    /// The ledger executed the call of `record`. A withdrawal closes; a deposit is credited to
    /// its payer, and the deposit of a swap or a liquidity call goes back to its wallet when
    /// it can.
    fn executed(
        &self,
        record: &TransferRecord,
        token: &TokenInfo,
        reply: &LedgerReply,
        block_index: u128,
        duplicate: bool,
    ) -> Closing {
        let executed = Closing::Executed {
            block_index,
            refund: None,
        };
        let late = RefundReason::LateSettle {
            transfer: record.id,
            block_index,
            duplicate,
        };
        let paused = read_state(|state| state.store.config().paused.withdrawals);
        let kind = match (
            record.kind,
            late_deposit(record, token.fee, paused, token.paused),
        ) {
            (TransferKind::Deposit { .. }, LateDeposit::Refund { to, amounts }) => {
                let refund = self.send_back(record, late, to, amounts);
                return refund.map_or(Closing::Open, |refund| Closing::Executed {
                    block_index,
                    refund: Some(refund),
                });
            }
            (TransferKind::Deposit { from }, _) if record.purpose.refunds_late_deposit() => {
                EventKind::DepositRefunded {
                    purpose: record.purpose,
                    reason: late,
                    refunds: vec![Delivery::DexBalance {
                        account: from,
                        token: record.token,
                        amount: record.amount,
                    }],
                    deposits: Vec::new(),
                }
            }
            _ => EventKind::TransferSettled {
                transfer: record.id,
                block_index,
                duplicate,
            },
        };
        if self.close(record, reply, true, kind) {
            executed
        } else {
            Closing::Open
        }
    }

    /// Nothing executed: the record closes, and a withdrawal's `amount + fee` goes back to its
    /// owner. After InsufficientFunds on a withdrawal the DEX also pauses withdrawals.
    fn failed(
        &self,
        record: &TransferRecord,
        reply: &LedgerReply,
        cause: FailCause,
        pause_withdrawals: bool,
    ) -> Closing {
        let kind = EventKind::TransferFailed {
            transfer: record.id,
            cause: cause.clone(),
        };
        if !self.close(record, reply, false, kind) {
            return Closing::Open;
        }
        if pause_withdrawals {
            self.pause_withdrawals(record.id);
        }
        Closing::Failed(cause)
    }

    /// Deletes `record` in a commit of `kind`, with what it brings to the books: an executed
    /// deposit credits its payer, a withdrawal that did not execute gives `amount + fee` back.
    /// A credit that does not fit 128 bits leaves the record Stuck instead, never a smaller
    /// credit. A record another call closed or changed is left to that call. False when this
    /// call did not close the record.
    fn close(
        &self,
        record: &TransferRecord,
        reply: &LedgerReply,
        executed: bool,
        kind: EventKind,
    ) -> bool {
        match read_state(|state| closing_changes(&state.store, record, executed)) {
            Ok(changes) => self.commit(kind, changes).is_ok(),
            Err(NotClosed::Changed) => false,
            Err(NotClosed::CreditOverflow) => {
                self.stuck(record.after_stuck(Some(reply), self.env.now()));
                false
            }
        }
    }

    /// Sends a late deposit back to the wallet `to` it came from: in one commit the record
    /// closes and a refund withdrawal of the same tokens opens, so no balance changes.
    fn send_back(
        &self,
        record: &TransferRecord,
        reason: RefundReason,
        to: Account,
        amounts: WithdrawalAmounts,
    ) -> Result<TransferRecord, SaveError> {
        let event = self.next_event();
        let now = self.env.now();
        let withdrawal = NewWithdrawal {
            token: record.token,
            to,
            owner: Owner::Account(to),
            amounts,
            purpose: Purpose::Refund,
        };
        let (changes, refund) = read_state(|state| {
            let mut overlay = Overlay::new(&state.store);
            overlay.set_transfer(record.id, None);
            let refund = add_withdrawal(&mut overlay, &withdrawal, event, now)?;
            Ok::<_, SaveError>((overlay.into_changes(), refund))
        })?;
        let kind = EventKind::DepositRefunded {
            purpose: record.purpose,
            reason,
            refunds: vec![Delivery::Wallet {
                transfer: refund.id,
                to,
                token: record.token,
                amount: amounts.amount,
                fee: amounts.fee,
            }],
            deposits: Vec::new(),
        };
        self.commit(kind, changes).map_err(SaveError::Commit)?;
        Ok(refund)
    }

    /// The DEX's own ledger account was short for a withdrawal: every withdrawal pauses until
    /// the SNS resumes them. A failed commit leaves them running, with a log line.
    fn pause_withdrawals(&self, transfer: swapic_dex_core::types::TransferId) {
        let config = read_state(|state| state.store.config());
        if config.paused.withdrawals {
            return;
        }
        let paused = PauseState {
            withdrawals: true,
            ..config.paused
        };
        let changes = read_state(|state| {
            let mut overlay = Overlay::new(&state.store);
            overlay.set_config(Config { paused, ..config });
            overlay.into_changes()
        });
        let kind = EventKind::PauseChanged {
            by: PauseBy::Dex { transfer },
            paused,
            reason: Some(ErrorText::new(SHORT_ACCOUNT)),
        };
        if let Err(failure) = self.commit(kind, changes) {
            error!("withdrawals could not pause after transfer {transfer:?}: {failure:?}");
        }
    }

    /// BadFee on a withdrawal's first answer: the DEX reads the ledger's fee again (never the
    /// fee the error names), stores it, and fails the withdrawal. It is never sent again with
    /// another fee, so what lands is never less than what the caller set. The hold is renewed
    /// for the fee read, so the settle timer leaves the record alone meanwhile.
    async fn refresh_fee(
        &self,
        record: &TransferRecord,
        token: &TokenInfo,
        reply: &LedgerReply,
        hold: &HoldGuard,
    ) -> Closing {
        let old_fee = record.fee.unwrap_or_default();
        hold.renew(self.env.now());
        let new_fee = match self.ledger.icrc1_fee(token.ledger, self.timeout()).await {
            LedgerOutcome::Ok(fee) => u128_from_nat(&fee),
            _ => None,
        };
        if let Some(new_fee) = new_fee {
            self.update_fee(record.token, new_fee);
        }
        self.failed(
            record,
            reply,
            FailCause::FeeChanged { old_fee, new_fee },
            false,
        )
    }

    /// Stores `new_fee` as the token's fee when it differs. Only the token's row changes.
    fn update_fee(&self, token: TokenId, new_fee: u128) {
        let row = read_state(|state| state.store.token(token)).filter(|row| row.fee != new_fee);
        if let Some(row) = row {
            let old_fee = row.fee;
            let changes = read_state(|state| {
                let mut overlay = Overlay::new(&state.store);
                overlay.set_token(
                    token,
                    TokenInfo {
                        fee: new_fee,
                        ..row
                    },
                );
                overlay.into_changes()
            });
            let kind = EventKind::TokenFeeUpdated {
                token,
                old_fee,
                new_fee,
            };
            if let Err(failure) = self.commit(kind, changes) {
                error!("the new fee of token {token:?} could not be stored: {failure:?}");
            }
        }
    }
}

/// The changes that delete `record`, with its closing credit, made only while `record` is
/// still the stored record: compare, then close.
pub(super) fn closing_changes(
    store: &impl Store,
    record: &TransferRecord,
    executed: bool,
) -> Result<Changes, NotClosed> {
    if !still_open(store, record) {
        return Err(NotClosed::Changed);
    }
    deletion_changes(store, record, executed).ok_or(NotClosed::CreditOverflow)
}

/// Whether `record` is still the stored record, not closed or changed by another call since
/// it was read. The settle timer's copy counts its last answer as lost only in memory, and
/// every write of another call changes more than that, or deletes the record.
fn still_open(store: &impl Store, record: &TransferRecord) -> bool {
    store
        .transfer(record.id)
        .is_some_and(|stored| stored.presumed_unknown() == record.presumed_unknown())
}

/// The changes that delete `record`, with its closing credit. `None` when the credit does not
/// fit 128 bits.
fn deletion_changes(
    store: &impl Store,
    record: &TransferRecord,
    executed: bool,
) -> Option<Changes> {
    let mut overlay = Overlay::new(store);
    overlay.set_transfer(record.id, None);
    if let Some(credit) = record.closing_credit(executed).ok()? {
        match credit.owner {
            Owner::Account(account) => overlay.add_balance(&account, credit.token, credit.amount),
            Owner::Protocol => overlay.add_protocol_fees(credit.token, credit.amount),
        }
        .ok()?;
    }
    Some(overlay.into_changes())
}

#[cfg(test)]
mod tests;

//! The commits that settle one ledger answer for a journal record: every row of the
//! settlement table, the fee refresh after BadFee, the DEX's own pause of a token, and an
//! executed deposit by the core rule, late deposits included.

use swapic_dex_core::events::{EventKind, TokenFeeBy, TokenPauseBy};
use swapic_dex_core::journal::{
    on_reply, FailCause, LedgerReply, Owner, Settlement, TransferRecord,
};
use swapic_dex_core::ops::{self, Commit, DepositFailure, SettledDeposit};
use swapic_dex_core::store::{Changes, Overlay, Store};
use swapic_dex_core::types::{TokenId, TokenInfo, TransferId};
use tracing::error;

use super::heap::HoldGuard;
use super::Custody;
use crate::env::Env;
use crate::ledger::{LedgerClient, LedgerOutcome};
use crate::state::read_state;
use crate::wire::u128_from_nat;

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
    ///
    /// Once another call took the record over (`HoldGuard::is_current`), it has sent the
    /// identical call again, and that call may still execute. Only Executed or Duplicate then
    /// says anything about it, so only they close the record; any other answer writes
    /// nothing and leaves the record to the call that holds it now.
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
        let settlement = on_reply(record, token.ledger_kind, reply, now);
        if !hold.is_current() && !matches!(settlement, Settlement::Settled { .. }) {
            return Closing::Open;
        }
        match settlement {
            Settlement::Settled {
                block_index,
                duplicate,
            } => self.executed(record, reply, block_index, duplicate),
            Settlement::Failed { cause, pause_token } => {
                self.failed(record, reply, cause, pause_token)
            }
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

    /// The ledger executed the call of `record`. A withdrawal closes. A deposit settles by the
    /// core rule (`ops::settle_deposit`): credited to its payer, or, for a swap or a liquidity
    /// call that has ended, sent back to its wallet when it can.
    fn executed(
        &self,
        record: &TransferRecord,
        reply: &LedgerReply,
        block_index: u128,
        duplicate: bool,
    ) -> Closing {
        if record.is_withdrawal() {
            let kind = EventKind::TransferSettled {
                transfer: record.id,
                block_index,
                duplicate,
            };
            return if self.close(record, reply, true, kind) {
                Closing::Executed {
                    block_index,
                    refund: None,
                }
            } else {
                Closing::Open
            };
        }
        let commit = Commit {
            now: self.env.now(),
            event: self.next_event(),
        };
        let settled = read_state(|state| {
            settle_changes(&state.store, record, block_index, duplicate, commit)
        });
        match settled {
            Some(Ok(settled)) => match self.commit(settled.kind, settled.changes) {
                Ok(_) => Closing::Executed {
                    block_index,
                    refund: settled.refund,
                },
                Err(_) => Closing::Open,
            },
            None => Closing::Open,
            Some(Err(DepositFailure::AmountTooLarge)) => {
                self.stuck(record.after_stuck(Some(reply), self.env.now()))
            }
            Some(Err(failure)) => {
                error!("the deposit {:?} could not settle: {failure:?}", record.id);
                Closing::Open
            }
        }
    }

    /// Nothing executed: the record closes, and a withdrawal's `amount + fee` goes back to its
    /// owner. After InsufficientFunds on a withdrawal the DEX also pauses that token.
    pub(super) fn failed(
        &self,
        record: &TransferRecord,
        reply: &LedgerReply,
        cause: FailCause,
        pause_token: bool,
    ) -> Closing {
        let kind = EventKind::TransferFailed {
            transfer: record.id,
            cause: cause.clone(),
        };
        if !self.close(record, reply, false, kind) {
            return Closing::Open;
        }
        if pause_token {
            self.pause_token(record.token, record.id);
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

    /// The DEX's own ledger account for `token` was short for the withdrawal `transfer`: that
    /// token pauses until the SNS unpauses it, and every other token keeps working. A token
    /// already paused stays as it is; a failed commit leaves it running, with a log line.
    fn pause_token(&self, token: TokenId, transfer: TransferId) {
        let row = read_state(|state| state.store.token(token)).filter(|row| !row.paused);
        let Some(row) = row else {
            return;
        };
        let by = TokenPauseBy::Dex { transfer };
        let changes = read_state(|state| {
            let mut overlay = Overlay::new(&state.store);
            overlay.set_token(token, row.with_pause(Some(by)));
            overlay.into_changes()
        });
        let kind = EventKind::TokenPauseChanged {
            token,
            paused: true,
            by,
        };
        if let Err(failure) = self.commit(kind, changes) {
            error!("the token {token:?} could not pause after transfer {transfer:?}: {failure:?}");
        }
    }

    /// BadFee on a withdrawal's first answer: the DEX reads the ledger's fee again (never the
    /// fee the error names), stores it, and fails the withdrawal. It is never sent again with
    /// another fee, so what lands is never less than what the caller set. The hold is renewed
    /// for the fee read, so the settle timer leaves the record alone meanwhile. Should the
    /// timer still take the record over during the read, its identical call may execute: the
    /// fee is stored, and the record is left to the timer.
    async fn refresh_fee(
        &self,
        record: &TransferRecord,
        token: &TokenInfo,
        reply: &LedgerReply,
        hold: &HoldGuard,
    ) -> Closing {
        let old_fee = record.fee.unwrap_or_default();
        hold.renew(self.env.now());
        let outcome = self.ledger.icrc1_fee(token.ledger, hold.timeout()).await;
        self.note_outcome(record.token, token.ledger, &outcome);
        let new_fee = match outcome {
            LedgerOutcome::Ok(fee) => u128_from_nat(&fee),
            _ => None,
        };
        if let Some(new_fee) = new_fee {
            self.update_fee(record.token, new_fee);
        }
        if !hold.is_current() {
            return Closing::Open;
        }
        self.failed(
            record,
            reply,
            FailCause::FeeChanged { old_fee, new_fee },
            false,
        )
    }

    /// Stores `new_fee` as the token's fee when it differs. Only the token's row changes.
    pub(super) fn update_fee(&self, token: TokenId, new_fee: u128) {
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
                by: TokenFeeBy::Dex,
            };
            if let Err(failure) = self.commit(kind, changes) {
                error!("the new fee of token {token:?} could not be stored: {failure:?}");
            }
        }
    }
}

/// An executed deposit record settled by the core rule, still to commit.
pub(super) struct SettledChanges {
    pub(super) kind: EventKind,
    pub(super) changes: Changes,
    /// The withdrawal that sends a late deposit back, to send once committed.
    pub(super) refund: Option<TransferRecord>,
}

/// What settles the executed deposit `record`, by the core rule, made only while `record` is
/// still the stored record. `None` when another call closed or changed the record.
pub(super) fn settle_changes(
    store: &impl Store,
    record: &TransferRecord,
    block_index: u128,
    duplicate: bool,
    commit: Commit,
) -> Option<Result<SettledChanges, DepositFailure>> {
    if !still_open(store, record) {
        return None;
    }
    let mut overlay = Overlay::new(store);
    let settled = ops::settle_deposit(&mut overlay, record.id, block_index, duplicate, commit);
    Some(settled.map(|settled| {
        let refund = match &settled {
            SettledDeposit::Refunded(refund) => refund
                .withdrawals()
                .next()
                .and_then(|id| overlay.transfer(id)),
            SettledDeposit::Credited { .. } => None,
        };
        SettledChanges {
            kind: settled.kind(),
            changes: overlay.into_changes(),
            refund,
        }
    }))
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

use crate::types::{Account, LedgerKind, TokenId};

use super::{
    FailCause, LedgerError, LedgerReply, Owner, Purpose, RetryReason, TransferKind, TransferRecord,
    TransferState,
};

/// How long a DFINITY ledger remembers a transaction for duplicate detection: 24 hours, in
/// nanoseconds. After it, an identical retry is refused as TooOld and proves nothing.
pub const DEDUP_WINDOW_NANOS: u64 = 86_400_000_000_000;

/// What one ledger reply means for a transfer record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Settlement {
    /// The ledger executed the transfer. Delete the record; a pull credits its owner
    /// (`Credit` with `executed = true`).
    Settled { block_index: u128, duplicate: bool },
    /// No attempt executed. Delete the record; a push gives its gross back to its owner
    /// (`Credit` with `executed = false`). `pause_withdrawals`: a push was refused for lack of
    /// funds, so the DEX's own account is short and withdrawals must pause.
    Failed {
        cause: FailCause,
        pause_withdrawals: bool,
    },
    /// The outcome is not known. Keep the record (`after_unknown`); the settle timer sends the
    /// identical call again.
    Unknown,
    /// The DEX can no longer find out by itself. Keep the record (`after_stuck`); only an SNS
    /// upgrade settles it.
    Stuck,
    /// The ledger refused the time (`reason` is TooOld or CreatedInFuture). Rebuild with a new
    /// `created_at_time` (`rebuilt`) and send once more now.
    Retry { reason: RetryReason },
    /// The ledger refused the fee of a push. Read the ledger's fee again (never use the fee the
    /// error reports), store it, rebuild with it (`rebuilt_with_fee`) and send once more now.
    RefreshFee,
}

/// Decides what `reply` means for `record`, on a token whose ledger is `ledger`.
///
/// Executed and Duplicate prove the transfer executed, on any ledger and after any number of
/// lost replies. Before any lost reply, a definite refusal proves the attempt did not
/// execute, so a retry is safe on any ledger. After a lost reply, only InsufficientFunds or
/// InsufficientAllowance prove no attempt did: DFINITY's ledger checks duplicates before
/// balances and allowances and keeps every transaction for 24 hours. Other ledgers make no
/// such promise, so for them a lost reply means Stuck at once, and so does every later reply
/// that does not prove execution.
pub fn on_reply(
    record: &TransferRecord,
    ledger: LedgerKind,
    reply: &LedgerReply,
    now: u64,
) -> Settlement {
    match (ledger, by_table(record, reply)) {
        (_, settled @ Settlement::Settled { .. }) => settled,
        (LedgerKind::Other, _) if record.any_unknown => Settlement::Stuck,
        (LedgerKind::Other, Settlement::Unknown) => Settlement::Stuck,
        (LedgerKind::Dfinity, Settlement::Unknown) if window_ended(record, now) => {
            Settlement::Stuck
        }
        (_, settlement) => settlement,
    }
}

/// The settlement table, as DFINITY's ledger answers. `on_reply` makes it stricter for other
/// ledgers and once the 24 hours are over.
fn by_table(record: &TransferRecord, reply: &LedgerReply) -> Settlement {
    let push = record.is_push();
    let failed = |pause_withdrawals| Settlement::Failed {
        cause: FailCause::Reply(reply.clone()),
        pause_withdrawals,
    };
    // A record that was rebuilt and sent again without any lost reply has had one reply
    // already; it gets no second rebuild.
    let first_reply = record.attempts == 0;
    match reply {
        LedgerReply::Executed { block_index } => Settlement::Settled {
            block_index: *block_index,
            duplicate: false,
        },
        LedgerReply::Refused(LedgerError::Duplicate { duplicate_of }) => Settlement::Settled {
            block_index: *duplicate_of,
            duplicate: true,
        },
        // Proof that no attempt executed, even after a lost reply. For a push it also means
        // the DEX's own account is short.
        LedgerReply::Refused(LedgerError::InsufficientFunds { .. }) => failed(push),
        LedgerReply::Refused(LedgerError::InsufficientAllowance { .. }) if !push => failed(false),
        _ if record.any_unknown => after_lost_reply(reply),
        LedgerReply::Unknown { .. } => Settlement::Unknown,
        LedgerReply::Refused(LedgerError::BadFee { .. }) if push && first_reply => {
            Settlement::RefreshFee
        }
        LedgerReply::Refused(LedgerError::TooOld) if first_reply => Settlement::Retry {
            reason: RetryReason::TooOld,
        },
        LedgerReply::Refused(LedgerError::CreatedInFuture { .. }) if first_reply => {
            Settlement::Retry {
                reason: RetryReason::CreatedInFuture,
            }
        }
        _ => failed(false),
    }
}

/// The table's second column: an earlier attempt may have executed, so a refusal proves
/// nothing and the record waits.
fn after_lost_reply(reply: &LedgerReply) -> Settlement {
    match reply {
        // The duplicate window is over: the ledger can no longer tell whether the earlier
        // attempt executed.
        LedgerReply::Refused(LedgerError::TooOld) => Settlement::Stuck,
        _ => Settlement::Unknown,
    }
}

fn window_ended(record: &TransferRecord, now: u64) -> bool {
    now >= record.created_at_time.saturating_add(DEDUP_WINDOW_NANOS)
}

/// Tokens that return to the books when a record closes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Credit {
    pub owner: Owner,
    pub token: TokenId,
    pub amount: u128,
}

/// What the settle timer does with one record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TimerStep {
    /// Nothing now: the record is Stuck, or its first call may still be running.
    Wait,
    /// Send the identical call again, then settle with this record (it is marked as having
    /// had a lost reply).
    Resend(Box<TransferRecord>),
    /// Do not call: the token's ledger is not DFINITY's code and the answer was lost.
    MarkStuck,
}

/// What the settle timer does with `record`. An `InFlight` record older than `stale_after`
/// nanoseconds belongs to a message that trapped or was cut off after the call, so its
/// answer counts as lost.
pub fn timer_step(
    record: &TransferRecord,
    ledger: LedgerKind,
    now: u64,
    stale_after: u64,
) -> TimerStep {
    match record.state {
        TransferState::Stuck { .. } => TimerStep::Wait,
        TransferState::InFlight { since } if now.saturating_sub(since) <= stale_after => {
            TimerStep::Wait
        }
        _ => match ledger {
            LedgerKind::Dfinity => TimerStep::Resend(Box::new(record.presumed_unknown())),
            LedgerKind::Other => TimerStep::MarkStuck,
        },
    }
}

/// What happens to a funding pull that settled after its call ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LateFunding {
    /// The credited tokens stay in the DEX balance.
    Keep,
    /// Credit, then push `gross` back to the wallet `to` in the same commit.
    Refund { to: Account, gross: u128 },
}

/// The rule for a pull that the settle timer finds executed: a funding pull goes back to the
/// wallet it came from if it is above the ledger fee and neither withdrawals nor the token are
/// paused; anything else (a deposit, dust, a paused push) stays credited.
pub fn late_funding(
    record: &TransferRecord,
    token_fee: u128,
    withdrawals_paused: bool,
    token_paused: bool,
) -> LateFunding {
    match (record.kind, record.purpose) {
        (TransferKind::Pull { from }, Purpose::Funding(_))
            if record.amount > token_fee && !withdrawals_paused && !token_paused =>
        {
            LateFunding::Refund {
                to: from,
                gross: record.amount,
            }
        }
        _ => LateFunding::Keep,
    }
}

impl TransferRecord {
    /// The record after `reply` left the outcome unknown.
    pub fn after_unknown(&self, reply: &LedgerReply, now: u64) -> Self {
        let since = match self.state {
            TransferState::Unknown { since } => since,
            _ => now,
        };
        Self {
            state: TransferState::Unknown { since },
            any_unknown: true,
            ..self.after_reply(reply)
        }
    }

    /// The record once it is Stuck. `reply` is the reply that made it so, if any.
    pub fn after_stuck(&self, reply: Option<&LedgerReply>, now: u64) -> Self {
        let record = reply.map_or_else(|| self.clone(), |reply| self.after_reply(reply));
        Self {
            state: TransferState::Stuck { since: now },
            any_unknown: true,
            ..record
        }
    }

    /// The record rebuilt with a new `created_at_time` after the ledger refused the time.
    pub fn rebuilt(&self, reply: &LedgerReply, now: u64) -> Self {
        Self {
            created_at_time: now,
            state: TransferState::InFlight { since: now },
            ..self.after_reply(reply)
        }
    }

    /// The push rebuilt with the ledger's new `fee` and a new `created_at_time` after a
    /// BadFee refusal. Fails for sure when the push holds no more than the new fee.
    pub fn rebuilt_with_fee(
        &self,
        reply: &LedgerReply,
        fee: u128,
        now: u64,
    ) -> Result<Self, FailCause> {
        if !self.is_push() {
            return Err(FailCause::Reply(reply.clone()));
        }
        let amount = self
            .gross
            .checked_sub(fee)
            .filter(|amount| *amount > 0)
            .ok_or(FailCause::FeeNotCovered { fee })?;
        Ok(Self {
            amount,
            fee: Some(fee),
            ..self.rebuilt(reply, now)
        })
    }

    /// The record with its last answer counted as lost.
    pub fn presumed_unknown(&self) -> Self {
        Self {
            any_unknown: true,
            ..self.clone()
        }
    }

    /// What returns to the books when this record closes: a pull that executed credits its
    /// owner with `amount`; a push that did not execute gives `gross` back to its owner.
    pub fn closing_credit(&self, executed: bool) -> Option<Credit> {
        let amount = match (self.kind, executed) {
            (TransferKind::Pull { .. }, true) => self.amount,
            (TransferKind::Push { .. }, false) => self.gross,
            _ => return None,
        };
        Some(Credit {
            owner: self.owner,
            token: self.token,
            amount,
        })
    }

    fn after_reply(&self, reply: &LedgerReply) -> Self {
        Self {
            attempts: self.attempts.saturating_add(1),
            last_error: Some(reply.describe()),
            ..self.clone()
        }
    }
}

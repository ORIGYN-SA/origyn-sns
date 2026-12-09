use crate::types::{Account, LedgerKind, TokenId};

use super::{
    FailCause, LedgerError, LedgerReply, Owner, RetryReason, TransferKind, TransferRecord,
    TransferState, WithdrawalAmounts,
};

/// How long a DFINITY ledger remembers a transaction for duplicate detection: 24 hours, in
/// nanoseconds. After it, an identical retry is refused as TooOld and proves nothing.
pub const DEDUP_WINDOW_NANOS: u64 = 86_400_000_000_000;

/// What one ledger reply means for a transfer record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Settlement {
    /// The ledger executed the transfer. Delete the record; a deposit credits its owner
    /// (`closing_credit(true)`).
    Settled { block_index: u128, duplicate: bool },
    /// No attempt executed. Delete the record; a withdrawal gives `amount + fee` back to its
    /// owner (`closing_credit(false)`). `pause_withdrawals`: a withdrawal was refused for lack
    /// of funds, so the DEX's own account is short and withdrawals must pause.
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
    /// The ledger refused the fee of a withdrawal, and no earlier answer was lost, so nothing
    /// executed. Read the ledger's fee again (never use the fee the error reports), store it,
    /// and fail the withdrawal with `FailCause::FeeChanged`: it is never sent again with
    /// another fee.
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
    let withdrawal = record.is_withdrawal();
    let failed = |pause_withdrawals| Settlement::Failed {
        cause: FailCause::Reply(reply.clone()),
        pause_withdrawals,
    };
    // A record rebuilt with a new time has had one reply already; it gets no second rebuild.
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
        // Proof that no attempt executed, even after a lost reply, now or later. An attempt
        // whose reply was lost is the identical call (same memo and time), and the IC starts
        // two calls from one canister to another in the order they were sent, bounded waits
        // included: it starts before this one or never. Had it executed, this one would
        // answer Duplicate, as DFINITY's ledger checks duplicates before balances and
        // allowances. For a withdrawal it also means the DEX's own account is short.
        LedgerReply::Refused(LedgerError::InsufficientFunds { .. }) => failed(withdrawal),
        LedgerReply::Refused(LedgerError::InsufficientAllowance { .. }) if !withdrawal => {
            failed(false)
        }
        _ if record.any_unknown => after_lost_reply(reply),
        LedgerReply::Unknown { .. } => Settlement::Unknown,
        LedgerReply::Refused(LedgerError::BadFee { .. }) if withdrawal => Settlement::RefreshFee,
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

/// A withdrawal's `amount + fee` does not fit 128 bits. No constructor builds such a record;
/// the settlement leaves one Stuck rather than credit less.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreditOverflow;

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

/// What happens to the deposit of a swap or a liquidity call that landed after its call
/// ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LateDeposit {
    /// The credited tokens stay in the DEX balance.
    Keep,
    /// Credit, then withdraw to the wallet `to` in the same commit: `amounts.amount` lands
    /// and the ledger fee comes out of the deposit.
    Refund {
        to: Account,
        amounts: WithdrawalAmounts,
    },
}

/// The rule for a deposit that the settle timer finds executed: the deposit of a swap or a
/// liquidity call goes back to the wallet it came from, by `refund_amounts`; anything else (a
/// `deposit` call, dust, a paused withdrawal) stays credited.
pub fn late_deposit(
    record: &TransferRecord,
    token_fee: u128,
    withdrawals_paused: bool,
    token_paused: bool,
) -> LateDeposit {
    let amounts = refund_amounts(record.amount, token_fee, withdrawals_paused, token_paused);
    match (record.kind, amounts) {
        (TransferKind::Deposit { from }, Some(amounts))
            if record.purpose.refunds_late_deposit() =>
        {
            LateDeposit::Refund { to: from, amounts }
        }
        _ => LateDeposit::Keep,
    }
}

/// How `deposited` tokens go back to the wallet they came from: what lands is the deposit less
/// one ledger fee, so the books pay exactly `deposited`. `None` when nothing would land (the
/// deposit is at or below the fee) or when withdrawals or the token are paused: the tokens
/// then stay in the payer's DEX balance.
pub fn refund_amounts(
    deposited: u128,
    token_fee: u128,
    withdrawals_paused: bool,
    token_paused: bool,
) -> Option<WithdrawalAmounts> {
    let amount = deposited.checked_sub(token_fee)?;
    (amount > 0 && !withdrawals_paused && !token_paused).then_some(WithdrawalAmounts {
        amount,
        fee: token_fee,
    })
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

    /// The record with its last answer counted as lost.
    pub fn presumed_unknown(&self) -> Self {
        Self {
            any_unknown: true,
            ..self.clone()
        }
    }

    /// What returns to the books when this record closes: a deposit that executed credits its
    /// owner with `amount`; a withdrawal that did not execute gives `amount + fee` back to its
    /// owner. Nothing returns otherwise.
    pub fn closing_credit(&self, executed: bool) -> Result<Option<Credit>, CreditOverflow> {
        let amount = match (self.kind, executed) {
            (TransferKind::Deposit { .. }, true) => self.amount,
            (TransferKind::Withdrawal { .. }, false) => self.in_transit().ok_or(CreditOverflow)?,
            _ => return Ok(None),
        };
        Ok(Some(Credit {
            owner: self.owner,
            token: self.token,
            amount,
        }))
    }

    fn after_reply(&self, reply: &LedgerReply) -> Self {
        Self {
            attempts: self.attempts.saturating_add(1),
            last_error: Some(reply.describe()),
            ..self.clone()
        }
    }
}

//! The start of a user withdrawal: the checks of `withdraw` that read the store, the debit of
//! `amount + fee` and the journal record that sends `amount`. The canister's `withdraw`
//! commits it, and the re-run repeats every `WithdrawStarted` event through it.

use candid::Principal;

use super::{token, Commit, Unexpected};
use crate::events::EventKind;
use crate::journal::{
    check_recipient, Owner, Purpose, RecipientError, RecordStart, TransferRecord, WithdrawalAmounts,
};
use crate::store::{Overlay, Store};
use crate::types::{Account, PauseSwitch, TokenId, TokenInfo};

/// A user withdrawal: `to` receives `amount` of `token`, and the DEX balance of `from` pays
/// `amount` plus the fee the token row holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WithdrawStart {
    pub token: TokenId,
    pub from: Account,
    pub to: Account,
    pub amount: u128,
}

/// Why a user withdrawal does not start. Nothing is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WithdrawStartFailure {
    Paused(PauseSwitch),
    TokenPaused(TokenId),
    AmountZero,
    RecipientNotAllowed(RecipientError),
    /// `amount + fee` does not fit 128 bits.
    AmountTooLarge,
    /// The DEX balance of `from` holds less than `amount + fee`.
    InsufficientDexBalance {
        balance: u128,
        required: u128,
    },
    /// A row the withdrawal needs is missing or refused: a state the canister never builds.
    Unexpected(Box<Unexpected>),
}

impl From<Unexpected> for WithdrawStartFailure {
    fn from(error: Unexpected) -> Self {
        Self::Unexpected(Box::new(error))
    }
}

/// A user withdrawal written into an overlay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WithdrawalStarted {
    pub start: WithdrawStart,
    /// The ledger fee the DEX pays on top of `amount`: the token row's.
    pub fee: u128,
    /// The journal record that sends the withdrawal.
    pub record: TransferRecord,
    /// The token row the withdrawal was checked against: its ledger takes the call.
    pub token: TokenInfo,
}

impl WithdrawalStarted {
    /// The payload of the `WithdrawStarted` event.
    pub fn kind(&self) -> EventKind {
        EventKind::WithdrawStarted {
            transfer: self.record.id,
            token: self.start.token,
            from: self.start.from,
            to: self.start.to,
            amount: self.start.amount,
            fee: self.fee,
        }
    }
}

/// Starts the user withdrawal `start` on the state `ov` shows, for the commit `commit` of the
/// DEX canister `dex`. The checks of `withdraw` that read the store, in its order: the
/// withdrawals switch, the token, the amount, the recipient, the total `amount + fee` and
/// the balance of `from`. Then `amount + fee` leaves that balance, and the journal record
/// sends `amount` to `to` and gives `amount + fee` back to `from` if the ledger refuses it
/// for sure.
pub fn start_withdrawal<S: Store>(
    ov: &mut Overlay<'_, S>,
    start: &WithdrawStart,
    dex: &Principal,
    commit: Commit,
) -> Result<WithdrawalStarted, WithdrawStartFailure> {
    if ov.config().paused.withdrawals {
        return Err(WithdrawStartFailure::Paused(PauseSwitch::Withdrawals));
    }
    let info = token(ov, start.token)?;
    if info.paused {
        return Err(WithdrawStartFailure::TokenPaused(start.token));
    }
    if start.amount == 0 {
        return Err(WithdrawStartFailure::AmountZero);
    }
    check_recipient(&start.to, dex, info.minting_account.as_ref())
        .map_err(WithdrawStartFailure::RecipientNotAllowed)?;
    let amounts = WithdrawalAmounts {
        amount: start.amount,
        fee: info.fee,
    };
    let required = amounts
        .total()
        .ok_or(WithdrawStartFailure::AmountTooLarge)?;
    let balance = ov.balance(&start.from, start.token);
    if balance < required {
        return Err(WithdrawStartFailure::InsufficientDexBalance { balance, required });
    }
    ov.sub_balance(&start.from, start.token, required)
        .map_err(Unexpected::Overlay)?;
    let owner = Owner::Account(start.from);
    let record = add_withdrawal_record(
        ov,
        (start.token, start.to, owner),
        amounts,
        Purpose::Withdraw,
        commit,
    )?;
    Ok(WithdrawalStarted {
        start: *start,
        fee: info.fee,
        record,
        token: info,
    })
}

/// Writes the journal record of a withdrawal of `token` to `to` into `ov`, for the commit
/// `commit`: `to` receives `amounts.amount`, and `owner` gets `amount + fee` back if the
/// ledger refuses it for sure. The tokens must already be off the books (out of a balance or
/// of the protocol fees).
pub fn add_withdrawal_record<S: Store>(
    ov: &mut Overlay<'_, S>,
    (token, to, owner): (TokenId, Account, Owner),
    amounts: WithdrawalAmounts,
    purpose: Purpose,
    commit: Commit,
) -> Result<TransferRecord, Unexpected> {
    let id = ov.alloc_transfer_id().map_err(Unexpected::Overlay)?;
    let start = RecordStart {
        purpose,
        event: commit.event,
        now: commit.now,
    };
    let record = TransferRecord::withdrawal(id, token, to, owner, amounts, start)
        .map_err(Unexpected::Journal)?;
    ov.set_transfer(id, Some(record.clone()));
    Ok(record)
}

#[cfg(test)]
mod tests;

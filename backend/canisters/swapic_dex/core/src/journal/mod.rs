//! The transfer journal: `TransferRecord` and its pure state transitions.
//!
//! Every ledger transfer, in or out, is written down before the ledger is called, with fixed
//! arguments and a unique memo. The functions here decide, without calling anything, what a
//! ledger reply means for the record and for the books. The canister does the calls.

mod reply;
mod settle;

use candid::Principal;
use minicbor::{Decode, Encode};

use crate::types::{cbor, Account, EventId, TokenId, TransferId};

pub use reply::{ErrorText, FailCause, LedgerError, LedgerReply, RetryReason};
pub use settle::{
    late_funding, on_reply, timer_step, Credit, LateFunding, Settlement, TimerStep,
    DEDUP_WINDOW_NANOS,
};

/// The first eight bytes of every memo.
pub const MEMO_PREFIX: [u8; 8] = *b"SWAPICDX";

/// The direction of a transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub enum TransferKind {
    /// `icrc2_transfer_from` from this account into the DEX's account.
    #[n(0)]
    Pull {
        #[n(0)]
        from: Account,
    },
    /// `icrc1_transfer` from the DEX's account to this account.
    #[n(1)]
    Push {
        #[n(0)]
        to: Account,
    },
}

/// Whose books absorb the result of a transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode)]
pub enum Owner {
    /// A DEX balance. For a push this is the account that made the call, never a third-party
    /// recipient.
    #[n(0)]
    Account(#[n(0)] Account),
    /// The protocol fees of the token (a protocol fee collection).
    #[n(1)]
    Protocol,
}

/// Why a transfer exists. The event ids point at the event that started it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub enum Purpose {
    #[n(0)]
    Deposit,
    /// A wallet pull that funds a swap or a liquidity call.
    #[n(1)]
    Funding(#[n(0)] EventId),
    #[n(2)]
    Withdraw,
    /// A wallet delivery of an operation's output.
    #[n(3)]
    Payout(#[n(0)] EventId),
    /// Pulled tokens sent back to the wallet they came from.
    #[n(4)]
    Refund(#[n(0)] EventId),
    #[n(5)]
    ProtocolFees,
}

/// Where a transfer stands. Settled and failed transfers are deleted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub enum TransferState {
    /// Sent, or about to be sent, at `since`.
    #[n(0)]
    InFlight {
        #[n(0)]
        since: u64,
    },
    /// An attempt had no definite answer; the settle timer sends it again.
    #[n(1)]
    Unknown {
        #[n(0)]
        since: u64,
    },
    /// The DEX can no longer find out by itself whether the ledger executed it. Only an SNS
    /// upgrade settles it.
    #[n(2)]
    Stuck {
        #[n(0)]
        since: u64,
    },
}

/// One open ledger transfer. A push holds `gross` tokens in transit; a pull holds nothing
/// until the ledger confirms it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub struct TransferRecord {
    #[n(0)]
    pub id: TransferId,
    #[n(1)]
    pub token: TokenId,
    #[n(2)]
    pub kind: TransferKind,
    #[n(3)]
    pub owner: Owner,
    /// Push: tokens in transit (amount plus fee). Pull: the amount.
    #[cbor(n(4), with = "cbor::uint128")]
    pub gross: u128,
    /// The ledger call's `amount` field.
    #[cbor(n(5), with = "cbor::uint128")]
    pub amount: u128,
    /// Push: the fee the DEX pays. Pull: `None`, so the ledger charges the payer its current
    /// fee and a fee change cannot fail the pull.
    #[cbor(n(6), with = "cbor::opt_uint128")]
    pub fee: Option<u128>,
    #[cbor(n(7), with = "minicbor::bytes")]
    pub memo: [u8; 16],
    /// Fixed when the record is built and reused by every identical retry, so the ledger can
    /// recognise a retry as a duplicate.
    #[n(8)]
    pub created_at_time: u64,
    #[n(9)]
    pub purpose: Purpose,
    #[n(10)]
    pub state: TransferState,
    /// Ledger replies processed so far.
    #[n(11)]
    pub attempts: u32,
    /// True once any attempt had no definite answer.
    #[n(12)]
    pub any_unknown: bool,
    #[n(13)]
    pub last_error: Option<ErrorText>,
}

/// Why a transfer record cannot be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JournalError {
    ZeroAmount,
    /// A push must hold more than the fee, so the recipient gets at least one unit.
    GrossNotAboveFee {
        gross: u128,
        fee: u128,
    },
}

/// Why an account may not receive a push.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecipientError {
    Anonymous,
    /// Any account of the DEX itself: the tokens would leave the books without leaving the
    /// DEX's control.
    Dex,
    /// A push to the minting account is a burn with fee 0.
    MintingAccount,
}

/// The memo of a transfer: `SWAPICDX`, then the transfer id as a big-endian u64. Unique per
/// transfer, so two equal payouts are never mistaken for duplicates.
pub fn memo(id: TransferId) -> [u8; 16] {
    let mut memo = [0u8; 16];
    memo.iter_mut()
        .zip(MEMO_PREFIX.iter().chain(id.0.to_be_bytes().iter()))
        .for_each(|(slot, byte)| *slot = *byte);
    memo
}

/// Checks that `to` may receive a push of a token whose ledger has `minting_account`.
pub fn check_recipient(
    to: &Account,
    dex: &Principal,
    minting_account: Option<&Account>,
) -> Result<(), RecipientError> {
    if to.owner == Principal::anonymous() {
        Err(RecipientError::Anonymous)
    } else if to.owner == *dex {
        Err(RecipientError::Dex)
    } else if minting_account == Some(to) {
        Err(RecipientError::MintingAccount)
    } else {
        Ok(())
    }
}

/// The tokens a push holds: the recipient gets `gross - fee` and the DEX pays the ledger fee
/// out of `gross`. Named fields, so the two amounts cannot be swapped by position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PushAmounts {
    pub gross: u128,
    pub fee: u128,
}

impl TransferRecord {
    /// A pull of `amount` from `from`, credited to the same account when it settles.
    pub fn pull(
        id: TransferId,
        token: TokenId,
        from: Account,
        amount: u128,
        purpose: Purpose,
        now: u64,
    ) -> Result<Self, JournalError> {
        if amount == 0 {
            return Err(JournalError::ZeroAmount);
        }
        Ok(Self {
            gross: amount,
            amount,
            ..Self::fresh(
                id,
                token,
                TransferKind::Pull { from },
                Owner::Account(from),
                purpose,
                now,
            )
        })
    }

    /// A push to `to`. `owner` gets `gross` back if the push fails for sure.
    pub fn push(
        id: TransferId,
        token: TokenId,
        to: Account,
        owner: Owner,
        amounts: PushAmounts,
        purpose: Purpose,
        now: u64,
    ) -> Result<Self, JournalError> {
        let PushAmounts { gross, fee } = amounts;
        let amount = gross
            .checked_sub(fee)
            .filter(|amount| *amount > 0)
            .ok_or(JournalError::GrossNotAboveFee { gross, fee })?;
        Ok(Self {
            gross,
            amount,
            fee: Some(fee),
            ..Self::fresh(id, token, TransferKind::Push { to }, owner, purpose, now)
        })
    }

    pub fn is_push(&self) -> bool {
        matches!(self.kind, TransferKind::Push { .. })
    }

    /// The parts every new record shares; the constructors fill in the amounts.
    fn fresh(
        id: TransferId,
        token: TokenId,
        kind: TransferKind,
        owner: Owner,
        purpose: Purpose,
        now: u64,
    ) -> Self {
        Self {
            id,
            token,
            kind,
            owner,
            gross: 0,
            amount: 0,
            fee: None,
            memo: memo(id),
            created_at_time: now,
            purpose,
            state: TransferState::InFlight { since: now },
            attempts: 0,
            any_unknown: false,
            last_error: None,
        }
    }
}

#[cfg(test)]
mod tests;

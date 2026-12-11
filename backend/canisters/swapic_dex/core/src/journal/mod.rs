//! The transfer journal: `TransferRecord` and its pure state transitions.
//!
//! Tokens move by deposit (a wallet into the DEX, `icrc2_transfer_from`) or by withdrawal
//! (the DEX out to a wallet, `icrc1_transfer`). Every open transfer is written down with fixed
//! arguments and a unique memo, so a call whose answer was lost can be sent again exactly.
//! The functions here decide, without calling anything, what a ledger reply means for the
//! record and for the books. The canister does the calls.

mod reply;
mod settle;

use candid::Principal;
use minicbor::{Decode, Encode};

use crate::types::{cbor, Account, EventId, TokenId, TransferId};

pub use reply::{ErrorText, FailCause, LedgerError, LedgerReply, RetryReason};
pub use settle::{
    on_reply, refund_amounts, timer_step, Credit, CreditOverflow, Settlement, TimerStep,
    DEDUP_WINDOW_NANOS,
};

/// The first eight bytes of every withdrawal memo.
pub const MEMO_PREFIX: [u8; 8] = *b"SWAPICDX";

/// The first eight bytes of every deposit memo.
pub const DEPOSIT_MEMO_PREFIX: [u8; 8] = *b"SWAPICDP";

/// The direction of a transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub enum TransferKind {
    /// `icrc2_transfer_from` from this wallet account into the DEX's account.
    #[n(0)]
    Deposit {
        #[n(0)]
        from: Account,
    },
    /// `icrc1_transfer` from the DEX's account to this wallet account.
    #[n(1)]
    Withdrawal {
        #[n(0)]
        to: Account,
    },
}

/// Whose books absorb the result of a transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode)]
pub enum Owner {
    /// A DEX balance. For a withdrawal this is the account that made the call, never a
    /// third-party recipient.
    #[n(0)]
    Account(#[n(0)] Account),
    /// The protocol fees of the token (a protocol fee collection).
    #[n(1)]
    Protocol,
}

/// The call a transfer belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub enum Purpose {
    /// A `deposit` call.
    #[n(0)]
    Deposit,
    /// A `withdraw` call.
    #[n(1)]
    Withdraw,
    /// A swap: the deposit that pays for it, or the withdrawal of its output or of its unused
    /// input.
    #[n(2)]
    Swap,
    /// `open_position` or `add_liquidity`: a deposit that pays for it, or the withdrawal of an
    /// unused amount.
    #[n(3)]
    AddLiquidity,
    /// The withdrawal of what `remove_liquidity` paid out.
    #[n(4)]
    RemoveLiquidity,
    /// The withdrawal of what `collect_fees` paid out.
    #[n(5)]
    CollectFees,
    /// Deposited tokens sent back to the wallet they came from.
    #[n(6)]
    Refund,
    /// A collection of protocol fees.
    #[n(7)]
    ProtocolFees,
}

impl Purpose {
    /// Whether a deposit for this purpose goes back to its wallet when it lands after its call
    /// ended: the deposits of swaps and liquidity calls do; a `deposit` call's tokens stay.
    pub fn refunds_late_deposit(self) -> bool {
        matches!(self, Self::Swap | Self::AddLiquidity)
    }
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

/// One open ledger transfer. A withdrawal holds `amount + fee` tokens in transit; a deposit
/// holds nothing until the ledger confirms it.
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
    /// What lands: the ledger call's `amount` field.
    #[cbor(n(4), with = "cbor::uint128")]
    pub amount: u128,
    /// The ledger call's `fee` field. Withdrawal: the ledger fee the DEX pays on top of
    /// `amount`. Deposit: the `DepositFee` of its call, which every resend names again.
    #[cbor(n(5), with = "cbor::opt_uint128")]
    pub fee: Option<u128>,
    #[cbor(n(6), with = "minicbor::bytes")]
    pub memo: [u8; 16],
    /// Fixed when the record is built and reused by every identical retry, so the ledger can
    /// recognise a retry as a duplicate.
    #[n(7)]
    pub created_at_time: u64,
    #[n(8)]
    pub purpose: Purpose,
    /// The event of the commit that wrote the record: the operation it belongs to.
    #[n(9)]
    pub event: EventId,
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
    /// A withdrawal's `amount + fee` does not fit 128 bits.
    AmountTooLarge {
        amount: u128,
        fee: u128,
    },
}

/// Why an account may not receive a withdrawal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecipientError {
    Anonymous,
    /// Any account of the DEX itself: the tokens would leave the books without leaving the
    /// DEX's control.
    Dex,
    /// A transfer to the minting account is a burn with fee 0.
    MintingAccount,
}

/// The memo of a withdrawal: `SWAPICDX`, then the transfer id as a big-endian u64. Unique
/// per transfer, so two equal withdrawals are never mistaken for duplicates.
pub fn memo(id: TransferId) -> [u8; 16] {
    memo_of(MEMO_PREFIX, id.0)
}

/// The memo of a deposit call: `SWAPICDP`, then the call's attempt number as a big-endian
/// u64. The canister numbers its deposit calls and never reuses a number, so two equal
/// deposits are never mistaken for duplicates.
pub fn deposit_memo(attempt: u64) -> [u8; 16] {
    memo_of(DEPOSIT_MEMO_PREFIX, attempt)
}

fn memo_of(prefix: [u8; 8], number: u64) -> [u8; 16] {
    let mut memo = [0u8; 16];
    memo.iter_mut()
        .zip(prefix.iter().chain(number.to_be_bytes().iter()))
        .for_each(|(slot, byte)| *slot = *byte);
    memo
}

/// Checks that `to` may receive a withdrawal of a token whose ledger has `minting_account`.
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

/// The tokens a withdrawal moves: the recipient gets `amount` and the DEX pays the ledger
/// `fee` on top. Named fields, so the two amounts cannot be swapped by position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WithdrawalAmounts {
    pub amount: u128,
    pub fee: u128,
}

impl WithdrawalAmounts {
    /// What leaves the books: `amount + fee`.
    pub fn total(&self) -> Option<u128> {
        self.amount.checked_add(self.fee)
    }
}

/// The fixed arguments of one deposit call, chosen before the call and kept by every identical
/// resend: `amount` from the wallet account `from` into the DEX, for `purpose`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub struct DepositCall {
    #[n(0)]
    pub token: TokenId,
    #[n(1)]
    pub from: Account,
    #[cbor(n(2), with = "cbor::uint128")]
    pub amount: u128,
    #[n(3)]
    pub purpose: Purpose,
    #[cbor(n(4), with = "minicbor::bytes")]
    pub memo: [u8; 16],
    #[n(5)]
    pub created_at_time: u64,
}

/// The fee a deposit call names: on a DFINITY ledger, the token's fee when its first call
/// went out, named again by every resend; `None` on other ledgers, where the ledger charges
/// the payer its current fee. The ICP ledger hashes the fee it charges into the transaction,
/// so a resend naming no fee after a fee change would be a new transfer and charge the payer
/// twice; naming the first fee, it is refused with BadFee instead, and its record waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DepositFee(pub u128);

impl<C> Encode<C> for DepositFee {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut minicbor::Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        cbor::uint128::encode(&self.0, e, ctx)
    }
}

impl<'b, C> Decode<'b, C> for DepositFee {
    fn decode(d: &mut minicbor::Decoder<'b>, ctx: &mut C) -> Result<Self, minicbor::decode::Error> {
        cbor::uint128::decode(d, ctx).map(Self)
    }
}

impl DepositCall {
    /// The journal record of this call, written by the commit of event `event`. It keeps the
    /// call's memo, time and `fee`, so a resend is the identical call. The canister makes a
    /// call only for an amount above zero.
    pub fn record_with(
        &self,
        id: TransferId,
        event: EventId,
        fee: Option<DepositFee>,
    ) -> TransferRecord {
        TransferRecord {
            fee: fee.map(|fee| fee.0),
            ..self.record(id, event)
        }
    }

    /// `record_with` for a call that names no fee.
    pub fn record(&self, id: TransferId, event: EventId) -> TransferRecord {
        let start = RecordStart {
            purpose: self.purpose,
            event,
            now: self.created_at_time,
        };
        let from = self.from;
        TransferRecord {
            amount: self.amount,
            memo: self.memo,
            ..TransferRecord::fresh(
                id,
                self.token,
                TransferKind::Deposit { from },
                Owner::Account(from),
                start,
            )
        }
    }
}

/// What a new record belongs to and when it starts: the call, the event of the commit that
/// writes the record, and the time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordStart {
    pub purpose: Purpose,
    pub event: EventId,
    pub now: u64,
}

impl TransferRecord {
    /// A deposit of `amount` from `from`, credited to the same account when it lands.
    pub fn deposit(
        id: TransferId,
        token: TokenId,
        from: Account,
        amount: u128,
        start: RecordStart,
    ) -> Result<Self, JournalError> {
        if amount == 0 {
            return Err(JournalError::ZeroAmount);
        }
        Ok(Self {
            amount,
            ..Self::fresh(
                id,
                token,
                TransferKind::Deposit { from },
                Owner::Account(from),
                start,
            )
        })
    }

    /// A withdrawal to `to`. `owner` gets `amount + fee` back if it fails for sure.
    pub fn withdrawal(
        id: TransferId,
        token: TokenId,
        to: Account,
        owner: Owner,
        amounts: WithdrawalAmounts,
        start: RecordStart,
    ) -> Result<Self, JournalError> {
        let WithdrawalAmounts { amount, fee } = amounts;
        if amount == 0 {
            return Err(JournalError::ZeroAmount);
        }
        amounts
            .total()
            .ok_or(JournalError::AmountTooLarge { amount, fee })?;
        Ok(Self {
            amount,
            fee: Some(fee),
            ..Self::fresh(id, token, TransferKind::Withdrawal { to }, owner, start)
        })
    }

    pub fn is_withdrawal(&self) -> bool {
        matches!(self.kind, TransferKind::Withdrawal { .. })
    }

    /// The tokens a withdrawal holds in transit, `amount + fee`; `None` for a deposit, which
    /// holds nothing, and for a sum that does not fit (no constructor builds one).
    pub fn in_transit(&self) -> Option<u128> {
        match self.kind {
            TransferKind::Withdrawal { .. } => self.amount.checked_add(self.fee.unwrap_or(0)),
            TransferKind::Deposit { .. } => None,
        }
    }

    /// The parts every new record shares; the constructors fill in the amounts.
    fn fresh(
        id: TransferId,
        token: TokenId,
        kind: TransferKind,
        owner: Owner,
        start: RecordStart,
    ) -> Self {
        let RecordStart {
            purpose,
            event,
            now,
        } = start;
        Self {
            id,
            token,
            kind,
            owner,
            amount: 0,
            fee: None,
            memo: memo(id),
            created_at_time: now,
            purpose,
            event,
            state: TransferState::InFlight { since: now },
            attempts: 0,
            any_unknown: false,
            last_error: None,
        }
    }
}

#[cfg(test)]
mod tests;

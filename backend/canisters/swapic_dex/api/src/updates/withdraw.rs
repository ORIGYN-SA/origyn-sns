//! The recipient (by default your own account) receives exactly `amount`; your DEX balance pays
//! `amount` plus the ledger fee. To withdraw everything, send the balance less the fee: a
//! balance at or below the fee cannot be withdrawn, but it can still be swapped.

use candid::{CandidType, Nat, Principal};
use serde::Deserialize;

use crate::{Account, CommonError, TransferError, Withdrawal};

pub type Args = WithdrawArgs;
pub type Response = Result<WithdrawOk, WithdrawError>;

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct WithdrawArgs {
    pub token: Principal,
    pub amount: Nat,
    pub subaccount: Option<Vec<u8>>,
    pub to: Option<Account>,
}

/// A Pending withdrawal is still an `Ok`: the DEX has committed to send it.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct WithdrawOk {
    pub withdrawal: Withdrawal,
    pub balance_after: Nat,
    pub event_id: u64,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum WithdrawError {
    /// Nothing moved.
    Rejected(CommonError),
    /// The DEX balance must cover `required`, which is `amount + fee`; nothing moved. To
    /// withdraw everything, send `balance - fee`.
    InsufficientDexBalance {
        token: Principal,
        balance: Nat,
        required: Nat,
    },
    /// Nothing sent and the balance is unchanged: the ledger fee changed. Retry with the new
    /// fee; `new_fee` is `None` when the DEX could not read it.
    FeeChanged { old_fee: Nat, new_fee: Option<Nat> },
    /// The ledger refused, with its own error; the balance is unchanged.
    WithdrawFailed(TransferError),
    /// The ledger could not be called; the balance is unchanged.
    LedgerCallFailed { message: String },
}

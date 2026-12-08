//! The recipient (by default your own account) receives exactly `amount`; your DEX balance pays
//! `amount` plus the ledger fee, the gross of the push. To withdraw everything, send the balance
//! less the fee: a balance at or below the fee cannot be withdrawn, but it can still be swapped.

use candid::{CandidType, Nat, Principal};
use serde::Deserialize;

use crate::{Account, CommonError, Credit, Payout, PushError};

pub type Args = WithdrawArgs;
pub type Response = Result<WithdrawOk, WithdrawError>;

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct WithdrawArgs {
    pub token: Principal,
    pub amount: Nat,
    pub subaccount: Option<Vec<u8>>,
    pub to: Option<Account>,
}

/// A Pending payout is still an `Ok`: the DEX has committed to pay.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct WithdrawOk {
    pub payout: Payout,
    pub balance_after: Nat,
    pub event_id: u64,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum WithdrawError {
    Common(CommonError),
    /// The DEX balance must cover `amount + fee`; nothing moved. A "withdraw max" that meets
    /// this (the fee rose or the balance fell since the app read them) is retried as
    /// `balance - fee`.
    InsufficientBalance {
        balance: Nat,
        fee: Nat,
    },
    /// The ledger refused for sure; `amount + fee` is credited back.
    Failed {
        error: PushError,
        credited_back: Credit,
    },
}

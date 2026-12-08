//! `amount` leaves your DEX balance; the recipient (by default your own account) receives
//! `amount` minus the ledger fee.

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
    AmountBelowFee {
        amount: Nat,
        fee: Nat,
    },
    InsufficientBalance {
        balance: Nat,
    },
    /// The ledger refused for sure; the balance is restored.
    Failed {
        error: PushError,
        credited_back: Credit,
    },
}

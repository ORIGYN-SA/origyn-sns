//! Your wallet `(caller, subaccount)` pays `amount` plus the ledger fee; your DEX balance
//! `(caller, subaccount)` gets exactly `amount`.

use candid::{CandidType, Nat, Principal};
use serde::Deserialize;

use crate::{CommonError, Credit, PullError};

pub type Args = DepositArgs;
pub type Response = Result<DepositOk, DepositError>;

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DepositArgs {
    pub token: Principal,
    pub amount: Nat,
    pub subaccount: Option<Vec<u8>>,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DepositOk {
    pub credit: Credit,
    pub block_index: Nat,
    pub event_id: u64,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum DepositError {
    Common(CommonError),
    /// Nothing moved.
    Pull(PullError),
    /// The ledger's answer was lost; the deposit settles into your DEX balance later.
    Pending {
        transfer_id: u64,
    },
}

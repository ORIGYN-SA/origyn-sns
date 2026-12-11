//! Your wallet `(caller, subaccount)` pays `amount` plus the ledger fee; your DEX balance
//! `(caller, subaccount)` gets exactly `amount`.

use candid::{CandidType, Nat, Principal};
use serde::Deserialize;

use crate::{CommonError, Credit, TransferFromError};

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
    /// Nothing moved.
    Rejected(CommonError),
    /// The ledger refused, with its own error; nothing moved. After BadFee the DEX holds the
    /// fee the ledger named, so a new deposit names it.
    DepositFailed(TransferFromError),
    /// The ledger could not be called (stopped, missing, out of cycles); nothing moved.
    LedgerCallFailed { message: String },
    /// The ledger's answer was lost. If the deposit went through, your DEX balance is
    /// credited when it settles.
    DepositPending { transfer_id: u64 },
    /// Your deposit landed at `block_index`, or may land when `block_index` is null (the
    /// ledger's answer was lost), but the DEX could not save it; the settle timer credits it
    /// when it settles it.
    DepositNotSaved {
        token: Principal,
        block_index: Option<Nat>,
        message: String,
    },
}

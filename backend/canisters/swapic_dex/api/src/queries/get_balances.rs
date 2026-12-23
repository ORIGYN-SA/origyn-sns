//! DEX balances of every account of one principal: by subaccount, then by token.

use candid::{CandidType, Nat, Principal};
use serde::Deserialize;

use crate::Account;

pub type Args = GetBalancesArgs;
pub type Response = Vec<BalanceView>;

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct GetBalancesArgs {
    pub owner: Principal,
    pub start_after: Option<BalanceCursor>,
    pub limit: Option<u32>,
}

/// The last balance of the previous page.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct BalanceCursor {
    pub subaccount: Option<Vec<u8>>,
    pub token: Principal,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct BalanceView {
    pub account: Account,
    pub token: Principal,
    pub amount: Nat,
}

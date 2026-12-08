use candid::{CandidType, Principal};
use serde::Deserialize;

/// An ICRC-1 account. A subaccount must have 32 bytes; a missing one is the default (all
/// zero) subaccount. The canister refuses other lengths with `InvalidSubaccount`.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub owner: Principal,
    pub subaccount: Option<Vec<u8>>,
}

/// Where the input of a call comes from. The account is always the caller's own.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// The caller's DEX balance in this subaccount.
    DexBalance { subaccount: Option<Vec<u8>> },
    /// Deposited from the caller's wallet in this subaccount; needs an ICRC-2 approval.
    Wallet { subaccount: Option<Vec<u8>> },
}

/// Where the output of a call goes. A missing account means the caller's own account.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Destination {
    DexBalance { account: Option<Account> },
    Wallet { account: Option<Account> },
}

use candid::{CandidType, Nat, Principal};
use serde::Deserialize;

use crate::{Account, LedgerKind, TokenPauseBy};

/// One approved token.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TokenView {
    pub ledger: Principal,
    pub symbol: String,
    pub decimals: u8,
    /// The ledger fee on top of every withdrawal, as last read from the ledger.
    pub fee: Nat,
    pub minting_account: Option<Account>,
    /// Protocol fees of this token held for the SNS.
    pub protocol_fees: Nat,
    pub approved_event: u64,
    pub paused: bool,
    /// Who paused the token, while it is paused: a vote, a guardian key or the DEX itself.
    pub paused_by: Option<TokenPauseBy>,
    pub ledger_kind: LedgerKind,
    /// As read at approval.
    pub ledger_module_hash: Option<Vec<u8>>,
    /// As read at approval.
    pub ledger_controllers: Vec<Principal>,
}

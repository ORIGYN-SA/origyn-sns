use candid::{CandidType, Nat, Principal};
use serde::Deserialize;

use crate::{Account, PushError};

/// Tokens credited to a DEX balance.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Credit {
    pub account: Account,
    pub token: Principal,
    pub amount: Nat,
    pub balance_after: Nat,
}

/// Where a push to a wallet stands when the call replies.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum TransferStatus {
    Settled {
        block_index: Nat,
    },
    /// The ledger's answer was lost; the DEX keeps asking until it knows.
    Pending,
    /// The ledger refused for sure; the tokens are in the caller's DEX balance.
    Failed {
        error: PushError,
        credited: Credit,
    },
}

/// A push to a wallet: `to` receives `amount`, and the DEX pays `fee` on top.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Payout {
    pub transfer_id: u64,
    pub to: Account,
    pub token: Principal,
    pub amount: Nat,
    pub fee: Nat,
    pub status: TransferStatus,
}

/// How tokens reached their destination.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Delivery {
    DexBalance(Credit),
    Wallet(Payout),
}

/// The direction of an open transfer.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum TransferKind {
    /// Pulled from this account into the DEX.
    Pull { from: Account },
    /// Pushed from the DEX to this account.
    Push { to: Account },
}

/// Whose books absorb the result of an open transfer.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum TransferOwner {
    Account(Account),
    /// The protocol fees of the token.
    Protocol,
}

/// Why an open transfer exists. The numbers are event ids.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum TransferPurpose {
    Deposit,
    Funding(u64),
    Withdraw,
    Payout(u64),
    Refund(u64),
    ProtocolFees,
}

/// Where an open transfer stands. Times are nanoseconds since the Unix epoch.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum TransferState {
    InFlight {
        since: u64,
    },
    Unknown {
        since: u64,
    },
    /// Only an SNS upgrade can settle it.
    Stuck {
        since: u64,
    },
}

/// An open ledger transfer of the DEX's journal.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TransferView {
    pub id: u64,
    pub token: Principal,
    pub kind: TransferKind,
    pub owner: TransferOwner,
    /// Push: tokens in transit (amount plus fee). Pull: the amount.
    pub gross: Nat,
    pub amount: Nat,
    pub fee: Option<Nat>,
    pub memo: Vec<u8>,
    pub created_at_time: u64,
    pub purpose: TransferPurpose,
    pub state: TransferState,
    pub attempts: u32,
    pub last_error: Option<String>,
}

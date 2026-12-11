use candid::{CandidType, Nat, Principal};
use serde::Deserialize;

use crate::{Account, TransferError};

/// Tokens added to a DEX balance.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Credit {
    pub account: Account,
    pub token: Principal,
    pub amount: Nat,
    pub balance_after: Nat,
}

/// Tokens sent from the DEX to a wallet.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Withdrawal {
    pub transfer_id: u64,
    pub to: Account,
    pub token: Principal,
    /// What lands in the wallet.
    pub amount: Nat,
    /// The ledger fee, on top of `amount`.
    pub fee: Nat,
    pub status: WithdrawalStatus,
}

/// Where a withdrawal stands when the call replies.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum WithdrawalStatus {
    Completed {
        block_index: Nat,
    },
    /// The ledger's answer was lost; the DEX checks until it knows.
    Pending,
    /// Not sent: the ledger fee changed, and the tokens are in your DEX balance. `new_fee` is
    /// `None` when the DEX could not read it.
    FeeChanged {
        old_fee: Nat,
        new_fee: Option<Nat>,
    },
    /// Not sent: the ledger's own error. The tokens are in your DEX balance.
    Failed(TransferError),
    /// Not sent: the ledger could not be called. The tokens are in your DEX balance.
    LedgerCallFailed {
        message: String,
    },
}

/// Where tokens went.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Delivery {
    DexBalance(Credit),
    Wallet(Withdrawal),
}

/// The direction of an open transfer.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum TransferKind {
    /// From this wallet account into the DEX.
    Deposit { from: Account },
    /// From the DEX to this wallet account.
    Withdrawal { to: Account },
}

/// Whose books take the result of an open transfer.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum TransferOwner {
    Account(Account),
    /// The protocol fees of the token.
    Protocol,
}

/// The call a transfer belongs to.
#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferPurpose {
    Deposit,
    Withdraw,
    Swap,
    AddLiquidity,
    RemoveLiquidity,
    CollectFees,
    /// Deposited tokens going back to the wallet they came from.
    Refund,
    ProtocolFees,
}

/// Where an open transfer stands. Times are nanoseconds since the Unix epoch.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum OpenTransferStatus {
    InFlight {
        since: u64,
    },
    /// The ledger's answer was lost; the DEX keeps checking.
    Pending {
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
    /// What lands.
    pub amount: Nat,
    /// The fee the ledger call names. Withdrawals: the ledger fee on top of `amount`. Deposits:
    /// on a DFINITY ledger the token's fee when the first call went out, named again by every
    /// resend; `None` on other ledgers. The wallet pays a deposit's fee.
    pub fee: Option<Nat>,
    pub memo: Vec<u8>,
    pub created_at_time: u64,
    pub purpose: TransferPurpose,
    /// The event of the commit that wrote it: the operation it belongs to.
    pub event_id: u64,
    pub status: OpenTransferStatus,
    pub attempts: u32,
    pub last_error: Option<String>,
}

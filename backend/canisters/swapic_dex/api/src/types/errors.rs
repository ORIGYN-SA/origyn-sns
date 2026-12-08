use candid::{CandidType, Nat, Principal};
use serde::Deserialize;

use crate::{Account, PauseSwitch};

/// Refusals every update method shares. Nothing moved.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum CommonError {
    AnonymousCaller,
    DeadlinePassed {
        deadline: u64,
        now: u64,
    },
    Paused(PauseSwitch),
    TokenNotApproved(Principal),
    AmountZero,
    /// An amount does not fit 128 bits (swap amounts: 127 bits).
    AmountTooLarge,
    /// A subaccount that does not have 32 bytes.
    InvalidSubaccount,
    RecipientNotAllowed(Account),
    TooManyInFlight,
    /// The token has too many open transfers; try again later.
    TokenBusy(Principal),
    /// Everything involving this token is stopped.
    TokenPaused(Principal),
}

/// Why a pull from a wallet did not happen. Nothing moved.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum PullError {
    InsufficientAllowance { allowance: Nat },
    InsufficientFunds { balance: Nat },
    TemporarilyUnavailable,
    Ledger { code: Nat, message: String },
    NotDelivered(String),
}

/// Why a push to a wallet did not happen.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum PushError {
    /// The ledger's fee changed: nothing was sent and the tokens are back in the caller's DEX
    /// balance. `new_fee` is `None` when the DEX could not read the new fee.
    FeeChanged {
        old_fee: Nat,
        new_fee: Option<Nat>,
    },
    TemporarilyUnavailable,
    InsufficientFunds,
    Ledger {
        code: Nat,
        message: String,
    },
    NotDelivered(String),
}

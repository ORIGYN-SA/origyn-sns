use candid::{CandidType, Principal};
use serde::Deserialize;

use crate::{Account, PauseSwitch};

/// The ledger's own refusal of an `icrc1_transfer`, unchanged.
pub use icrc_ledger_types::icrc1::transfer::TransferError;
/// The ledger's own refusal of an `icrc2_transfer_from`, unchanged.
pub use icrc_ledger_types::icrc2::transfer_from::TransferFromError;

/// Refusals every update method makes before anything moves.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum CommonError {
    AnonymousCaller,
    DeadlinePassed {
        deadline: u64,
        now: u64,
    },
    Paused(PauseSwitch),
    /// Everything involving this token is stopped.
    TokenPaused {
        token: Principal,
    },
    TokenNotApproved {
        token: Principal,
    },
    AmountZero,
    /// An amount does not fit 128 bits (swap, deposit and liquidity amounts: 127 bits).
    AmountTooLarge,
    /// A subaccount that does not have 32 bytes.
    InvalidSubaccount,
    /// Anonymous, the DEX itself, or the token's minting account.
    RecipientNotAllowed {
        recipient: Account,
    },
    TooManyInFlight,
    /// The token has too many open transfers; try again later.
    TokenBusy {
        token: Principal,
    },
    /// The token's ledger failed a call or did not answer it: it may be stopped, broken or
    /// overloaded. New transfers of the token wait until the ledger answers again, which the
    /// DEX checks at each settle run (60 s by default). Trading on DEX balances goes on.
    LedgerDown {
        token: Principal,
    },
    /// The caller has `max` transfers of this token that only an SNS upgrade can settle, or
    /// the token has `max` such transfers in all, which holds back only new deposits. New
    /// transfers wait until some of them are settled.
    TooManyStuckTransfers {
        token: Principal,
        max: u32,
    },
    /// The DEX found its own state inconsistent, which never happens: a bug. Nothing moved
    /// that the reply does not name; the canister log has the details.
    InternalError {
        message: String,
    },
    /// The DEX's event log is nearly full and keeps its last room for exits: new swaps,
    /// liquidity adds, positions, pools, deposits and removes that leave liquidity in their
    /// position wait until an upgrade makes room. Withdrawals, removes of a whole position
    /// and fee collections go on.
    EventLogNearlyFull,
}

/// Declares a public error enum whose cases are every `CommonError` case followed by the
/// listed ones, with a conversion from `CommonError`. A method that fails in its own ways
/// too replies with one flat list, so a client matches a single enum.
macro_rules! with_common_errors {
    ($(#[$attr:meta])* pub enum $name:ident { $($cases:tt)* }) => {
        $(#[$attr])*
        #[derive(candid::CandidType, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
        pub enum $name {
            AnonymousCaller,
            DeadlinePassed {
                deadline: u64,
                now: u64,
            },
            Paused($crate::PauseSwitch),
            TokenPaused {
                token: candid::Principal,
            },
            TokenNotApproved {
                token: candid::Principal,
            },
            AmountZero,
            AmountTooLarge,
            InvalidSubaccount,
            RecipientNotAllowed {
                recipient: $crate::Account,
            },
            TooManyInFlight,
            TokenBusy {
                token: candid::Principal,
            },
            LedgerDown {
                token: candid::Principal,
            },
            TooManyStuckTransfers {
                token: candid::Principal,
                max: u32,
            },
            InternalError {
                message: String,
            },
            EventLogNearlyFull,
            $($cases)*
        }

        impl From<$crate::CommonError> for $name {
            fn from(error: $crate::CommonError) -> Self {
                use $crate::CommonError as Common;
                match error {
                    Common::AnonymousCaller => Self::AnonymousCaller,
                    Common::DeadlinePassed { deadline, now } => {
                        Self::DeadlinePassed { deadline, now }
                    }
                    Common::Paused(switch) => Self::Paused(switch),
                    Common::TokenPaused { token } => Self::TokenPaused { token },
                    Common::TokenNotApproved { token } => Self::TokenNotApproved { token },
                    Common::AmountZero => Self::AmountZero,
                    Common::AmountTooLarge => Self::AmountTooLarge,
                    Common::InvalidSubaccount => Self::InvalidSubaccount,
                    Common::RecipientNotAllowed { recipient } => {
                        Self::RecipientNotAllowed { recipient }
                    }
                    Common::TooManyInFlight => Self::TooManyInFlight,
                    Common::TokenBusy { token } => Self::TokenBusy { token },
                    Common::LedgerDown { token } => Self::LedgerDown { token },
                    Common::TooManyStuckTransfers { token, max } => {
                        Self::TooManyStuckTransfers { token, max }
                    }
                    Common::InternalError { message } => Self::InternalError { message },
                    Common::EventLogNearlyFull => Self::EventLogNearlyFull,
                }
            }
        }
    };
}

pub(crate) use with_common_errors;

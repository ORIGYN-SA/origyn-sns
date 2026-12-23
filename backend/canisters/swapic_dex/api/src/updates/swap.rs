//! One call that swaps along a route of 1 to 4 hops, all or nothing.

use candid::{CandidType, Nat, Principal};
use serde::Deserialize;

use crate::{Delivery, Destination, HopResult, Source, SwapFailure, SwapRoute, TransferFromError};

pub type Args = SwapArgs;
pub type Response = Result<SwapOk, SwapError>;

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SwapArgs {
    pub route: SwapRoute,
    pub from: Source,
    pub to: Destination,
    /// Nanoseconds since the Unix epoch.
    pub deadline: Option<u64>,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SwapOk {
    /// What entered the route.
    pub amount_in: Nat,
    /// What lands where you asked.
    pub amount_out: Nat,
    pub hops: Vec<HopResult>,
    /// Where the output went.
    pub delivery: Delivery,
    /// Exact output paid from a wallet: the unused input, sent back.
    pub refund: Option<Delivery>,
    pub event_id: u64,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum SwapError {
    /// Nothing moved.
    Rejected(SwapFailure),
    /// The ledger refused the deposit from your wallet, with its own error; nothing moved.
    DepositFailed(TransferFromError),
    /// The ledger could not be called; nothing moved.
    LedgerCallFailed { message: String },
    /// The ledger's answer was lost, or the settle timer took the deposit over; no swap. If
    /// the deposit went through, it goes back to your wallet when it settles. `error` is why
    /// the swap failed when it ran after the deposit landed; null when it never ran.
    DepositPending {
        transfer_id: u64,
        error: Option<SwapFailure>,
    },
    /// Your deposit arrived but the swap could not run; it was sent back (an amount at or
    /// below the ledger fee stays in your DEX balance).
    Refunded {
        error: SwapFailure,
        refund: Box<Delivery>,
    },
    /// Your deposit landed at `block_index`, or may land when `block_index` is null (the
    /// ledger's answer was lost), but the DEX could not save it or its refund; no swap. The
    /// settle timer sends it back to your wallet when it settles it.
    DepositNotSaved {
        token: Principal,
        block_index: Option<Nat>,
        message: String,
    },
}

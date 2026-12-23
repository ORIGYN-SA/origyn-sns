//! Opens a new numbered position owned by `(caller, the source subaccount)`.

use candid::{CandidType, Nat, Principal};
use serde::Deserialize;

use crate::{Delivery, LiquidityAmounts, LiquidityFailure, PoolKey, Source, TransferFromError};

pub type Args = OpenPositionArgs;
pub type Response = Result<AddLiquidityOk, AddLiquidityError>;

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct OpenPositionArgs {
    pub pool: PoolKey,
    pub tick_lower: i32,
    pub tick_upper: i32,
    pub amounts: LiquidityAmounts,
    /// The new position's owner is `(caller, that subaccount)`.
    pub from: Source,
    /// Nanoseconds since the Unix epoch.
    pub deadline: Option<u64>,
}

/// The reply of `open_position` and `add_liquidity`.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AddLiquidityOk {
    /// The new number, for `open_position`.
    pub position_id: u64,
    pub liquidity_added: Nat,
    pub liquidity: Nat,
    /// Paid into the pool.
    pub amount0: Nat,
    pub amount1: Nat,
    /// Unclaimed fees on the position; `collect_fees` or `remove_liquidity` pays them.
    pub tokens_owed0: Nat,
    pub tokens_owed1: Nat,
    /// Wallet source: the unused amounts, sent back.
    pub refunds: Vec<Delivery>,
    pub event_id: u64,
}

/// The errors of `open_position` and `add_liquidity`.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum AddLiquidityError {
    /// Nothing moved.
    Rejected(LiquidityFailure),
    /// The ledger refused the deposit of `token`; the other token, if it arrived, was sent
    /// back.
    DepositFailed {
        token: Principal,
        error: TransferFromError,
        refunds: Vec<Delivery>,
    },
    /// The ledger of `token` could not be called; the other token, if it arrived, was sent
    /// back.
    LedgerCallFailed {
        token: Principal,
        message: String,
        refunds: Vec<Delivery>,
    },
    /// A deposit's answer was lost, or the settle timer took a deposit over; it goes back to
    /// the wallet when it settles. `transfer_ids` names the journal records that settle them;
    /// a lost answer the DEX could not save has no record yet, and the settle timer finds it.
    /// `error` is why the add failed when it ran after the deposits landed, or InternalError
    /// when the DEX itself failed on a deposit; null otherwise.
    DepositPending {
        transfer_ids: Vec<u64>,
        refunds: Vec<Delivery>,
        error: Option<Box<LiquidityFailure>>,
    },
    /// Your deposits arrived but could not be added; they were sent back.
    Refunded {
        error: LiquidityFailure,
        refunds: Vec<Delivery>,
    },
    /// Your deposits landed (`landed`) or may land, but the DEX could not save them or their
    /// refunds; nothing was added. The settle timer sends each back to your wallet when it
    /// settles it, and settles the deposits whose answers were lost too; `pending_transfer_ids`
    /// names those it has records for.
    DepositNotSaved {
        landed: Vec<DepositBlock>,
        message: String,
        pending_transfer_ids: Vec<u64>,
    },
}

/// A wallet deposit that landed: its token and the ledger block that holds it.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DepositBlock {
    pub token: Principal,
    pub block_index: Nat,
}

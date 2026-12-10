//! Everything the check tool reads, behind one trait.
//!
//! The commands are plain async functions over a `Source`. `AgentSource` reads a real network
//! with ic-agent; the unit tests read an in-memory fake. A source returns the DEX's answers
//! as they are: one page per call, so the commands do the paging and see every page.

use std::fmt;
use std::future::Future;

use candid::{Nat, Principal};
use swapic_dex_api_canister::get_balances::{BalanceView, GetBalancesArgs};
use swapic_dex_api_canister::get_ticks::GetTicksArgs;
use swapic_dex_api_canister::get_tokens::GetTokensArgs;
use swapic_dex_api_canister::get_transfers::GetTransfersArgs;
use swapic_dex_api_canister::{
    Account, ConfigView, GetEventBytesResult, TickView, TokenView, TransferView,
};

use crate::hash::Hash256;

#[cfg(test)]
mod tests;

/// SNS-W's number for the ledger canister type.
pub const SNS_LEDGER_TYPE: i32 = 3;

/// What the certified state tree says about a canister.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanisterInfo {
    /// `None` while the canister has no code.
    pub module_hash: Option<Hash256>,
    pub controllers: Vec<Principal>,
}

/// Why a read failed. `message` is the network library's own text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceError {
    /// The call failed, or its answer did not decode.
    Call {
        canister: Principal,
        method: String,
        message: String,
    },
    /// A certificate did not verify, or it lacks the path it must have.
    Certificate { message: String },
    /// A read of the certified state tree failed.
    StateTree {
        canister: Principal,
        message: String,
    },
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Call {
                canister,
                method,
                message,
            } => write!(f, "the call {method} to {canister} failed: {message}"),
            Self::Certificate { message } => write!(f, "the certificate failed: {message}"),
            Self::StateTree { canister, message } => {
                write!(f, "the state tree read of {canister} failed: {message}")
            }
        }
    }
}

/// Everything the commands read. Each method is one call: the DEX's queries answer one page
/// for the arguments given.
pub trait Source {
    /// The DEX canister this source reads.
    fn dex(&self) -> Principal;

    /// `get_event_bytes`: the stored events from `start`, with the tip hash and the IC
    /// certificate over it.
    fn event_page(
        &self,
        start: u64,
        length: u32,
    ) -> impl Future<Output = Result<GetEventBytesResult, SourceError>>;

    /// Verifies `certificate` (the IC's signature, the subnet delegation and the time) and
    /// returns the DEX's `certified_data` from it.
    fn certified_data(&self, certificate: &[u8]) -> Result<Vec<u8>, SourceError>;

    fn config(&self) -> impl Future<Output = Result<ConfigView, SourceError>>;

    fn tokens(
        &self,
        args: GetTokensArgs,
    ) -> impl Future<Output = Result<Vec<TokenView>, SourceError>>;

    fn ticks(&self, args: GetTicksArgs)
        -> impl Future<Output = Result<Vec<TickView>, SourceError>>;

    fn balances(
        &self,
        args: GetBalancesArgs,
    ) -> impl Future<Output = Result<Vec<BalanceView>, SourceError>>;

    fn transfer(&self, id: u64) -> impl Future<Output = Result<Option<TransferView>, SourceError>>;

    fn transfers(
        &self,
        args: GetTransfersArgs,
    ) -> impl Future<Output = Result<Vec<TransferView>, SourceError>>;

    /// `icrc1_balance_of` of `account` on `ledger`.
    fn ledger_balance(
        &self,
        ledger: Principal,
        account: Account,
    ) -> impl Future<Output = Result<Nat, SourceError>>;

    /// The module hash and the controllers of `canister`, read from the certified state tree.
    fn canister_info(
        &self,
        canister: Principal,
    ) -> impl Future<Output = Result<CanisterInfo, SourceError>>;

    /// The ledgers of every SNS that SNS-W deployed.
    fn sns_ledgers(&self) -> impl Future<Output = Result<Vec<Principal>, SourceError>>;

    /// SNS-W's canister type for the blessed wasm with this hash; `None` when SNS-W has no
    /// such wasm.
    fn sns_wasm_type(
        &self,
        hash: Hash256,
    ) -> impl Future<Output = Result<Option<i32>, SourceError>>;
}

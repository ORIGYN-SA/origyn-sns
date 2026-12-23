//! Everything the check tool reads, behind one trait.
//!
//! The commands are plain async functions over a `Source`. `AgentSource` reads a real network
//! with ic-agent; the unit tests read an in-memory fake. A source returns the answers as they
//! are: one page per call, so the commands do the paging and see every page.

use std::fmt;
use std::future::Future;

use candid::{CandidType, Nat, Principal};
use serde::{Deserialize, Serialize, Serializer};
use swapic_dex_api_canister::get_balances::{BalanceView, GetBalancesArgs};
use swapic_dex_api_canister::get_pools::GetPoolsArgs;
use swapic_dex_api_canister::get_positions::GetPositionsArgs;
use swapic_dex_api_canister::get_ticks::GetTicksArgs;
use swapic_dex_api_canister::get_tokens::GetTokensArgs;
use swapic_dex_api_canister::get_transfers::GetTransfersArgs;
use swapic_dex_api_canister::{
    Account, ConfigView, GetEventBytesResult, PoolKey, PoolView, PositionView, TickView, TokenView,
    TransferView,
};

use crate::hash::Hash256;
use crate::render::visible;

#[cfg(test)]
mod tests;

/// The IC's time in a certificate: nanoseconds since 1970-01-01 UTC. Each subnet certifies
/// its state with the time of that state, so a certificate that is older than another
/// certifies an older state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct CertTime(pub u64);

/// A value read from a certificate, with the certificate's time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Certified<T> {
    pub value: T,
    pub time: CertTime,
}

/// What the certified state tree says about a canister that exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanisterInfo {
    /// `None` while the canister has no code.
    pub module_hash: Option<Hash256>,
    pub controllers: Vec<Principal>,
}

/// One SNS that SNS-W deployed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeployedSns {
    pub governance: Option<Principal>,
    pub ledger: Option<Principal>,
}

/// One version on SNS-W's upgrade path: the wasm hash of each SNS canister, as SNS-W's
/// candid interface names them.
#[derive(CandidType, Deserialize, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct SnsVersion {
    pub root_wasm_hash: Vec<u8>,
    pub governance_wasm_hash: Vec<u8>,
    pub ledger_wasm_hash: Vec<u8>,
    pub swap_wasm_hash: Vec<u8>,
    pub archive_wasm_hash: Vec<u8>,
    pub index_wasm_hash: Vec<u8>,
}

/// The root key that checks every certificate, which says what a passed check proves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RootKey {
    /// Mainnet's root key, built into the tool.
    Mainnet,
    /// The root key `--fetch-root-key` asked `url` for.
    Fetched { url: String },
}

impl fmt::Display for RootKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Mainnet => f.write_str("certified by the IC (mainnet root key, built in)"),
            Self::Fetched { url } => write!(
                f,
                "certified by the root key fetched from {url} (a local test network, not mainnet)"
            ),
        }
    }
}

impl Serialize for RootKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

/// Why a read failed. `message` is the network library's own text, which can hold text a
/// canister, a node or a gateway chose: it prints escaped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceError {
    /// The call failed, or its answer did not decode.
    Call {
        canister: Principal,
        method: String,
        message: String,
    },
    /// An answer whose certificate or signature does not verify, or that lacks what it must
    /// hold. An honest network never sends one, so it fails the check.
    Untrusted { answer: String, reason: String },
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
            } => write!(
                f,
                "the call {} to {canister} failed: {}",
                visible(method),
                visible(message)
            ),
            Self::Untrusted { answer, reason } => {
                write!(
                    f,
                    "{} fails its check: {}",
                    visible(answer),
                    visible(reason)
                )
            }
            Self::StateTree { canister, message } => write!(
                f,
                "the state tree read of {canister} failed: {}",
                visible(message)
            ),
        }
    }
}

/// Everything the commands read. Each method is one call: the DEX's queries answer one page
/// for the arguments given.
pub trait Source {
    /// The DEX canister this source reads.
    fn dex(&self) -> Principal;

    /// The root key that checks this source's certificates.
    fn root_key(&self) -> RootKey;

    /// `get_event_bytes`: the stored events from `start`, with the tip hash and the IC
    /// certificate over it.
    fn event_page(
        &self,
        start: u64,
        length: u32,
    ) -> impl Future<Output = Result<GetEventBytesResult, SourceError>>;

    /// Verifies `certificate` (the IC's signature, the subnet delegation and the time) and
    /// returns the DEX's `certified_data` from it, with the certificate's time.
    fn certified_data(&self, certificate: &[u8]) -> Result<Certified<Vec<u8>>, SourceError>;

    fn config(&self) -> impl Future<Output = Result<ConfigView, SourceError>>;

    fn tokens(
        &self,
        args: GetTokensArgs,
    ) -> impl Future<Output = Result<Vec<TokenView>, SourceError>>;

    fn ticks(&self, args: GetTicksArgs)
        -> impl Future<Output = Result<Vec<TickView>, SourceError>>;

    fn pool(&self, key: PoolKey) -> impl Future<Output = Result<Option<PoolView>, SourceError>>;

    fn pools(&self, args: GetPoolsArgs)
        -> impl Future<Output = Result<Vec<PoolView>, SourceError>>;

    fn position(&self, id: u64) -> impl Future<Output = Result<Option<PositionView>, SourceError>>;

    fn positions(
        &self,
        args: GetPositionsArgs,
    ) -> impl Future<Output = Result<Vec<PositionView>, SourceError>>;

    fn balances(
        &self,
        args: GetBalancesArgs,
    ) -> impl Future<Output = Result<Vec<BalanceView>, SourceError>>;

    fn transfer(&self, id: u64) -> impl Future<Output = Result<Option<TransferView>, SourceError>>;

    fn transfers(
        &self,
        args: GetTransfersArgs,
    ) -> impl Future<Output = Result<Vec<TransferView>, SourceError>>;

    /// `icrc1_balance_of` of `account` on `ledger`, as an update call: the subnet certifies
    /// the reply, so no single node can change it. The time is that of the reply's
    /// certificate.
    fn ledger_balance(
        &self,
        ledger: Principal,
        account: Account,
    ) -> impl Future<Output = Result<Certified<Nat>, SourceError>>;

    /// The module hash and the controllers of `canister`, read from one certificate of the
    /// state tree; `None` when the state tree proves the canister does not exist.
    fn canister_info(
        &self,
        canister: Principal,
    ) -> impl Future<Output = Result<Certified<Option<CanisterInfo>>, SourceError>>;

    /// Waits a little before a read is asked again because the node that answered was behind.
    fn pause(&self) -> impl Future<Output = ()>;

    /// SNS-W's `list_deployed_snses`, as an update call.
    fn deployed_snses(&self) -> impl Future<Output = Result<Vec<DeployedSns>, SourceError>>;

    /// One page of SNS-W's `list_upgrade_steps`, as an update call: the complete versions on
    /// the upgrade path of the SNS whose governance canister is `governance` (SNS-W's main
    /// path, unless that SNS has a path of its own), from `starting_at` (the first version
    /// when `None`, else that version first) and at most `limit` steps after it.
    fn upgrade_steps(
        &self,
        governance: Principal,
        starting_at: Option<SnsVersion>,
        limit: u32,
    ) -> impl Future<Output = Result<Vec<SnsVersion>, SourceError>>;
}

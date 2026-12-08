use bity_ic_types::BuildVersion;
use candid::{CandidType, Nat};
use serde::Deserialize;

/// The argument of every upgrade.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct UpgradeArgs {
    pub version: BuildVersion,
    pub commit_hash: String,
    /// The outcome of Stuck transfers, as voters checked them on the ledger. At most 100.
    pub resolve_transfers: Option<Vec<TransferResolution>>,
}

/// Whether the ledger executed a Stuck transfer.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TransferResolution {
    pub transfer_id: u64,
    pub executed: bool,
    /// Required when `executed`.
    pub block_index: Option<Nat>,
}

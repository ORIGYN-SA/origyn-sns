use bity_ic_types::BuildVersion;
use candid::{CandidType, Principal};
use serde::Deserialize;

use crate::{FeeTier, Limits};

/// The argument of the first install.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct InitArgs {
    /// Only lets `sns_governance` differ from ORIGYN's governance canister. It changes
    /// nothing else.
    pub test_mode: bool,
    pub version: BuildVersion,
    pub commit_hash: String,
    /// The only caller of the governance methods.
    pub sns_governance: Principal,
    /// Zero to three keys that can pause.
    pub guardians: Vec<Principal>,
    /// At least one.
    pub fee_tiers: Vec<FeeTier>,
    /// `None` installs the default limits.
    pub limits: Option<Limits>,
}

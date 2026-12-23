use bity_ic_types::BuildVersion;
use candid::{CandidType, Principal};
use serde::Deserialize;

use crate::{FeeTier, Limits, PauseState};

/// The canister's settings and the size of its books.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ConfigView {
    pub version: BuildVersion,
    pub commit_hash: String,
    pub sns_governance: Principal,
    pub guardians: Vec<Principal>,
    pub paused: PauseState,
    /// 0 is off; otherwise the protocol takes 1/divisor of every swap fee.
    pub protocol_fee_divisor: u8,
    pub fee_tiers: Vec<FeeTier>,
    pub limits: Limits,
    pub token_count: u32,
    pub pool_count: u32,
    pub event_count: u64,
    pub open_transfers: u64,
}

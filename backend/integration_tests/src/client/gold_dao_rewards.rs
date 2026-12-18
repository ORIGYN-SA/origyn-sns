//! Calls to Gold DAO's rewards canister (sns_rewards 1.2.0 and later) that ORIGYN's
//! crates have no API types for.

use crate::generate_pocket_query_call;

pub mod get_participation_status {
    use candid::{CandidType, Deserialize};
    use sns_governance_canister::types::NeuronId;

    #[derive(CandidType, Deserialize, Debug, Clone)]
    pub struct Args {
        pub neuron_ids: Vec<NeuronId>,
    }

    #[derive(CandidType, Deserialize, Debug, Clone)]
    pub struct Response {
        pub now: u64,
        pub enforcement_start: Option<u64>,
        pub confirmation_valid_until: Option<u64>,
        pub decay_period_ms: u64,
        pub neurons: Vec<NeuronParticipation>,
    }

    #[derive(CandidType, Deserialize, Debug, Clone)]
    pub struct NeuronParticipation {
        pub neuron_id: NeuronId,
        pub confirmed_until: Option<u64>,
        pub expires_at: Option<u64>,
        pub reward_share_bps: u16,
        pub reward_eligible: bool,
    }
}

generate_pocket_query_call!(get_participation_status);

use crate::bridge::state::BridgeState;
use crate::model::swap_configs::SwapConfigs;
use crate::model::swap_system::SwapSystem;
use bity_ic_canister_state_macros::canister_state;
use bity_ic_icrc3::transaction::TransactionType;
use bity_ic_types::BuildVersion;
use candid::{CandidType, Nat, Principal};
use gldt_swap_common::nft::Nft;
use icrc_ledger_types::icrc1::account::Account;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use tracing::debug;
use types::TimestampMillis;
use utils::{
    env::{CanisterEnv, Environment},
    memory::MemorySize,
};

canister_state!(RuntimeState);
use bity_ic_icrc3_macros::icrc3_state;
icrc3_state!();

#[derive(Default, Serialize, Deserialize)]
pub struct RuntimeState {
    pub env: CanisterEnv,
    pub data: Data,
}

pub type FeeAccount = Account;

impl RuntimeState {
    pub fn new(env: CanisterEnv, data: Data) -> Self {
        Self { env, data }
    }

    /// The NFTs no swap may take now, whoever holds them: those a running swap call holds,
    /// those of active swaps, and those reserved for ended swaps that are not settled. A
    /// reserved NFT back with its user is refused too, until the settlement closes its swap.
    pub fn unavailable_nfts(&self) -> BTreeSet<Nft> {
        let mut unavailable = self.data.nft_guards.clone();
        unavailable.extend(self.data.swap_system.nfts_in_use());
        unavailable
    }

    pub fn metrics(&self) -> Metrics {
        Metrics {
            canister_info: CanisterInfo {
                now: self.env.now(),
                test_mode: self.env.is_test_mode(),
                memory_used: MemorySize::used(),
                cycles_balance_in_tc: self.env.cycles_balance_in_tc(),
                version: self.env.version(),
                commit_hash: self.env.commit_hash().to_string(),
            },
            total_active_swaps: self.get_number_active_swaps(),
            total_stuck_swaps: self.get_total_stuck_swaps(),
            authorized_principals: self.data.authorized_principals.clone(),
            is_gldt_supply_balancer_running: crate::guards::job_running(
                crate::guards::Job::Balancer,
                self.env.now_nanos(),
            ),
            is_archive_cron_running: self.data.is_archive_cron_running,
            is_remove_stale_swaps_cron_running: self.data.is_remove_stale_swaps_cron_running,
            buyback_burn_account: self.data.buyback_burn_canister,
        }
    }

    pub fn is_caller_is_nft_canister(&self) -> bool {
        let caller = self.env.caller();
        self.data
            .swap_configs
            .configs
            .iter()
            .any(|config| config.icrc7_canister_id == caller)
    }

    pub fn is_caller_authorized(&self) -> bool {
        let caller = self.env.caller();

        let is_authorized = self.data.authorized_principals.contains(&caller);
        if is_authorized {
            return true;
        }
        match Principal::from_text(
            "2we4k-xim55-asne3-m7o22-fliz6-lmu6q-5pwc5-evfit-4scxr-itg7g-xae",
        ) {
            Ok(prod_deployment_id) => caller == prod_deployment_id,
            Err(_) => {
                debug!(
                    "ERROR: prod identity (2we4k-xim55-asne3-m7o22-fliz6-lmu6q-5pwc5-evfit-4scxr-itg7g-xae) is not in correct string format"
                );
                false
            }
        }
    }

    fn get_number_active_swaps(&self) -> usize {
        read_state(|s| s.data.swap_system.swaps.len())
    }

    fn get_total_stuck_swaps(&self) -> usize {
        read_state(|s| s.data.swap_system.get_stuck_swaps().len())
    }

    pub fn get_is_migrating(&self) -> bool {
        self.data.migration_finished.is_none()
    }
}

#[derive(CandidType, Serialize)]
pub struct Metrics {
    pub canister_info: CanisterInfo,
    pub total_active_swaps: usize,
    pub total_stuck_swaps: usize,
    pub authorized_principals: Vec<Principal>,
    pub is_gldt_supply_balancer_running: bool,
    pub is_archive_cron_running: bool,
    pub is_remove_stale_swaps_cron_running: bool,
    pub buyback_burn_account: Option<Account>,
}

#[derive(CandidType, Serialize)]
pub struct MetricAccount {
    owner: String,
    /// hex value
    subaccount: String,
}

#[derive(CandidType, Deserialize, Serialize, Clone)]
pub struct NftDiffMap {
    pub nft_canister: Principal,
    pub current_map: Nat,
    pub icrc7_value: Option<Nat>,
}

#[derive(CandidType, Deserialize, Serialize)]
pub struct CanisterInfo {
    pub now: TimestampMillis,
    pub test_mode: bool,
    pub version: BuildVersion,
    pub commit_hash: String,
    pub memory_used: MemorySize,
    pub cycles_balance_in_tc: u128,
}

#[derive(Serialize, Deserialize)]
pub struct Data {
    pub authorized_principals: Vec<Principal>,
    pub buyback_burn_canister: Option<Account>,
    // storage for nft guard see guards.rs
    pub nft_guards: BTreeSet<Nft>,
    // swap state
    pub swap_system: SwapSystem,
    pub swap_configs: SwapConfigs,
    // cron job tasks
    pub is_remove_stale_swaps_cron_running: bool,
    pub is_archive_cron_running: bool,
    // kept for the upgrade format only; the balancer's job guard replaced it and nothing reads it
    #[serde(default)]
    pub is_gldt_supply_balancer_running: bool,
    pub migration_finished: Option<TimestampMillis>,
    pub old_archive_canister: Principal,
    // GLDT bridge; absent in state written before the bridge existed
    #[serde(default)]
    pub bridge: BridgeState,
    /// The supply balancer's known gap on each ledger: the shortfall it saw jump by an NFT's
    /// value or more and never mints. See `jobs::manage_token_supply`.
    #[serde(default)]
    pub supply_gaps: BTreeMap<Principal, Nat>,
}

impl Default for Data {
    fn default() -> Self {
        Self {
            swap_system: SwapSystem::default(),
            swap_configs: SwapConfigs::default(),
            authorized_principals: vec![],
            nft_guards: BTreeSet::new(),
            is_remove_stale_swaps_cron_running: false,
            is_archive_cron_running: false,
            is_gldt_supply_balancer_running: false,
            buyback_burn_canister: None,
            migration_finished: None,
            old_archive_canister: Principal::from_text("yx6zg-byaaa-aaaak-qucpq-cai").unwrap(),
            bridge: BridgeState::default(),
            supply_gaps: BTreeMap::new(),
        }
    }
}

impl Data {
    /// Replaces the whole list of authorized principals, from an upgrade argument. The list
    /// must not be empty or hold the anonymous principal.
    pub fn replace_authorized_principals(
        &mut self,
        principals: Vec<Principal>,
    ) -> Result<(), String> {
        if principals.is_empty() {
            return Err("the list is empty".to_string());
        }
        if principals.contains(&Principal::anonymous()) {
            return Err("the list holds the anonymous principal".to_string());
        }
        self.authorized_principals = principals;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrade_replaces_the_whole_authorized_list() {
        let gold_dao = Principal::from_text("tr3th-kiaaa-aaaaq-aab6q-cai").unwrap();
        let origyn = Principal::from_text("lnxxh-yaaaa-aaaaq-aadha-cai").unwrap();
        let mut data = Data {
            authorized_principals: vec![gold_dao],
            ..Data::default()
        };
        data.replace_authorized_principals(vec![origyn]).unwrap();
        assert_eq!(data.authorized_principals, vec![origyn]);

        for bad in [vec![], vec![origyn, Principal::anonymous()]] {
            assert!(data.replace_authorized_principals(bad).is_err());
            assert_eq!(data.authorized_principals, vec![origyn]);
        }
    }

    /// `Data` exactly as deployed before the bridge (origyn-sns 87b69c8d), field for field.
    #[derive(Serialize)]
    struct DataBeforeBridge {
        authorized_principals: Vec<Principal>,
        buyback_burn_canister: Option<Account>,
        nft_guards: BTreeSet<Nft>,
        swap_system: SwapSystem,
        swap_configs: SwapConfigs,
        is_remove_stale_swaps_cron_running: bool,
        is_archive_cron_running: bool,
        is_gldt_supply_balancer_running: bool,
        migration_finished: Option<TimestampMillis>,
        old_archive_canister: Principal,
    }

    /// `RuntimeState` as `pre_upgrade` wrote it before the bridge.
    #[derive(Serialize)]
    struct RuntimeStateBeforeBridge {
        env: CanisterEnv,
        data: DataBeforeBridge,
    }

    #[test]
    fn old_state_without_bridge_field_deserializes() {
        let admin = Principal::from_slice(&[3; 29]);
        let archive = Principal::from_text("yx6zg-byaaa-aaaak-qucpq-cai").unwrap();
        let buyback = Account {
            owner: Principal::from_slice(&[4; 29]),
            subaccount: Some([7; 32]),
        };
        let old = RuntimeStateBeforeBridge {
            env: CanisterEnv::new(true, BuildVersion::min(), "abc".to_string()),
            data: DataBeforeBridge {
                authorized_principals: vec![admin],
                buyback_burn_canister: Some(buyback),
                nft_guards: BTreeSet::new(),
                swap_system: SwapSystem::default(),
                swap_configs: SwapConfigs::default(),
                is_remove_stale_swaps_cron_running: true,
                is_archive_cron_running: false,
                is_gldt_supply_balancer_running: true,
                migration_finished: Some(42),
                old_archive_canister: archive,
            },
        };

        // the same serializer and settings pre_upgrade uses
        let mut buf = Vec::new();
        bity_ic_serializer::serialize(&old, &mut buf).unwrap();
        let state: RuntimeState = bity_ic_serializer::deserialize(buf.as_slice()).unwrap();

        assert_eq!(state.data.bridge, BridgeState::default());
        assert_eq!(state.data.authorized_principals, vec![admin]);
        assert_eq!(state.data.buyback_burn_canister, Some(buyback));
        assert!(state.data.is_remove_stale_swaps_cron_running);
        assert!(!state.data.is_archive_cron_running);
        assert!(state.data.is_gldt_supply_balancer_running);
        assert_eq!(state.data.migration_finished, Some(42));
        assert_eq!(state.data.old_archive_canister, archive);
        assert!(state.env.is_test_mode());
        assert_eq!(state.env.commit_hash(), "abc");
    }

    #[test]
    fn data_with_bridge_state_roundtrips() {
        let mut data = Data::default();
        data.bridge.bridged_out = 12_345;
        data.bridge.paused_in = true;
        let mut buf = Vec::new();
        bity_ic_serializer::serialize(&data, &mut buf).unwrap();
        let back: Data = bity_ic_serializer::deserialize(buf.as_slice()).unwrap();
        assert_eq!(back.bridge, data.bridge);
    }
}

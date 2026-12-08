use bity_ic_types::BuildVersion;
use candid::Nat;
use ic_management_canister_types::CanisterStatusType;
use swapic_dex_api_canister::{Args, ConfigView, TransferResolution, UpgradeArgs};
use swapic_dex_core::events::{self, EventKind};
use swapic_dex_core::types::BuildVersion as StoredVersion;

use crate::swapic_dex_suite::invariants::download_event_log;
use crate::swapic_dex_suite::setup::{
    init_args, upgrade_args, wasm_hash, with_installed_dex, DexEnv,
};

#[test]
fn an_upgrade_by_proposal_keeps_the_state() {
    with_installed_dex(|env| {
        let before = env.config();
        let events_before = download_event_log(env).blocks;
        let version = BuildVersion::new(0, 2, 0);

        env.propose_upgrade(&upgrade_args(version));

        assert_eq!(env.module_hash(), Some(wasm_hash()));
        assert_eq!(env.status(), CanisterStatusType::Running);
        let after = env.config();
        assert_eq!(after.version, version);
        assert_eq!(after.commit_hash, "upgrade to 0.2.0");
        assert_eq!(after.event_count, 2);
        // Everything else is as the install left it.
        assert_eq!(
            ConfigView {
                version: before.version,
                commit_hash: before.commit_hash.clone(),
                event_count: before.event_count,
                ..after
            },
            before
        );
        let events_after = download_event_log(env).blocks;
        assert_eq!(events_after[..1], events_before[..]);
        let upgraded = events::decode(&events_after[1]).unwrap();
        assert_eq!(upgraded.caller, env.sns.root_id);
        assert_eq!(
            upgraded.kind,
            EventKind::Upgraded {
                version: StoredVersion {
                    major: 0,
                    minor: 2,
                    patch: 0
                },
                commit_hash: "upgrade to 0.2.0".to_string(),
            }
        );
    });
}

/// After a failed upgrade the old code runs on with its state as it was.
fn assert_unchanged(env: &DexEnv, config: &ConfigView, events: &[Vec<u8>]) {
    assert_eq!(env.module_hash(), Some(wasm_hash()));
    assert_eq!(env.status(), CanisterStatusType::Running);
    assert_eq!(&env.config(), config);
    assert_eq!(download_event_log(env).blocks, events);
}

#[test]
fn an_upgrade_proposal_with_the_install_argument_fails_and_changes_nothing() {
    with_installed_dex(|env| {
        let config = env.config();
        let events = download_event_log(env).blocks;

        env.propose_upgrade(&Args::Init(init_args(env)));

        assert_unchanged(env, &config, &events);
    });
}

#[test]
fn an_upgrade_that_resolves_a_transfer_that_is_not_stuck_fails_and_changes_nothing() {
    with_installed_dex(|env| {
        let config = env.config();
        let events = download_event_log(env).blocks;

        env.propose_upgrade(&Args::Upgrade(UpgradeArgs {
            version: BuildVersion::new(0, 2, 0),
            commit_hash: "resolve".to_string(),
            resolve_transfers: Some(vec![TransferResolution {
                transfer_id: 0,
                executed: true,
                block_index: Some(Nat::from(1u8)),
            }]),
        }));

        assert_unchanged(env, &config, &events);
    });
}

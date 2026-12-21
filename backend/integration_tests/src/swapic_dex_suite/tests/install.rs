use bity_ic_types::BuildVersion;
use candid::Principal;
use ic_management_canister_types::CanisterInstallMode;
use swapic_dex_api_canister::{Args, ConfigRecord, EventKindView, PauseState};
use swapic_dex_core::events::{self, EventKind};

use crate::swapic_dex_suite::invariants::{certified_data, download_event_log};
use crate::swapic_dex_suite::setup::{
    guardian, init_args, upgrade_args, wasm_hash, with_registered_dex, DexEnv,
};
use crate::utils::random_principal;

#[test]
fn the_sns_installs_the_empty_dex_by_proposal() {
    with_registered_dex(|env| {
        assert_eq!(env.module_hash(), None);
        let args = init_args(env);
        env.install(args.clone());

        assert_eq!(env.controllers(), vec![env.sns.root_id]);
        let config = env.config();
        assert_eq!(config.sns_governance, env.sns.governance_id);
        assert_eq!(config.guardians, args.guardians);
        assert_eq!(config.fee_tiers, args.fee_tiers);
        assert_eq!(config.version, args.version);
        assert_eq!(config.commit_hash, args.commit_hash);
        assert_eq!(config.paused, PauseState::default());
        assert_eq!(config.protocol_fee_divisor, 0);
        assert_eq!(
            (
                config.token_count,
                config.pool_count,
                config.open_transfers,
                config.event_count
            ),
            (0, 0, 0, 1)
        );

        // The one event is the install, made by SNS root: the caller of `install_code`.
        let log = download_event_log(env);
        // The certificate check of `invariants` reads the DEX's certified data, the tip, from a
        // certificate whose signature it checks: a certificate with any other data fails.
        assert_eq!(certified_data(env, &log.certificate), Ok(log.tip.to_vec()));
        let at = log
            .certificate
            .windows(32)
            .position(|window| window == log.tip)
            .expect("the certificate holds the tip");
        let mut forged = log.certificate.clone();
        forged[at] ^= 1;
        assert_eq!(
            certified_data(env, &forged),
            Err("Signature verification failed".to_string())
        );
        let installed = events::decode(&log.blocks[0]).unwrap();
        assert_eq!(installed.caller, env.sns.root_id);
        assert!(matches!(installed.kind, EventKind::Installed { .. }));
        let page = env.events(0, 10);
        assert_eq!(page.log_length, 1);
        let [view] = page.events.as_slice() else {
            panic!("one event expected: {:?}", page.events);
        };
        assert_eq!((view.id, view.caller), (0, env.sns.root_id));
        assert_eq!(
            view.kind,
            Some(EventKindView::Installed {
                config: ConfigRecord {
                    layout_version: 1,
                    version: args.version,
                    commit_hash: args.commit_hash,
                    test_mode: false,
                    sns_governance: env.sns.governance_id,
                    guardians: args.guardians,
                    paused: PauseState::default(),
                    protocol_fee_divisor: 0,
                    fee_tiers: args.fee_tiers,
                    limits: config.limits,
                }
            })
        );
    });
}

#[test]
fn an_install_with_four_guardians_fails_and_leaves_the_dex_empty() {
    with_registered_dex(|env| {
        let mut args = init_args(env);
        args.guardians = (1..=4).map(guardian).collect();
        env.propose_install(args);

        assert_eq!(env.module_hash(), None);
        assert_eq!(env.controllers(), vec![env.sns.root_id]);
        // A correct proposal still installs it.
        env.install(init_args(env));
    });
}

#[test]
fn an_install_for_another_governance_canister_fails_outside_test_mode() {
    with_registered_dex(|env| {
        let mut args = init_args(env);
        args.sns_governance = random_principal();
        env.propose_install(args);

        assert_eq!(env.module_hash(), None);
        env.install(init_args(env));
        assert_eq!(env.config().sns_governance, env.sns.governance_id);
    });
}

/// Everyone who could try: the developer who created the canister, the neuron owner, SNS
/// governance itself (only root controls the DEX), a guardian key and the anonymous principal.
fn outsiders(env: &DexEnv) -> [Principal; 5] {
    [
        env.developer,
        env.neuron_owner,
        env.sns.governance_id,
        guardian(1),
        Principal::anonymous(),
    ]
}

/// Tries every way to change the DEX's code or controllers directly, as `sender`.
fn assert_cannot_change(env: &DexEnv, sender: Principal) {
    let init = Args::Init(init_args(env));
    let upgrade = upgrade_args(BuildVersion::new(0, 2, 0));
    let pic = || env.pic.borrow();
    assert!(env
        .install_code_as(sender, CanisterInstallMode::Install, &init)
        .is_err());
    assert!(env
        .install_code_as(sender, CanisterInstallMode::Reinstall, &init)
        .is_err());
    assert!(env
        .install_code_as(sender, CanisterInstallMode::Upgrade(None), &upgrade)
        .is_err());
    assert!(pic().uninstall_canister(env.dex, Some(sender)).is_err());
    assert!(pic().stop_canister(env.dex, Some(sender)).is_err());
    assert!(pic()
        .set_controllers(env.dex, Some(sender), vec![sender])
        .is_err());
}

#[test]
fn nobody_but_sns_root_installs_or_changes_the_dex() {
    with_registered_dex(|env| {
        for sender in outsiders(env) {
            assert_cannot_change(env, sender);
        }
        assert_eq!(env.module_hash(), None);

        env.install(init_args(env));
        for sender in outsiders(env) {
            assert_cannot_change(env, sender);
        }
        assert_eq!(env.module_hash(), Some(wasm_hash()));
        assert_eq!(env.controllers(), vec![env.sns.root_id]);
        assert_eq!(env.config().event_count, 1);
    });
}

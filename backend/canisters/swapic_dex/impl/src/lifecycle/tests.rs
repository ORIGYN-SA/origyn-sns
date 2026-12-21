use std::borrow::Cow;

use candid::{Nat, Principal};
use ic_stable_structures::memory_manager::MemoryManager;
use ic_stable_structures::{StableCell, Storable, VectorMemory};
use swapic_dex_api_canister::{FeeTier, Limits as WireLimits, TransferResolution, UpgradeArgs};
use swapic_dex_core::events::{self, EventKind, GENESIS_PARENT};
use swapic_dex_core::store::Store;
use swapic_dex_core::types::{BuildVersion, EventId, PauseState};

use super::*;
use crate::state::config::{MAX_COMMIT_HASH_BYTES, MAX_FEE_TIERS};
use crate::state::storable::{decode_counters, StoredCountersRow};
use crate::testing::{
    add_token, fresh_state, init_args, installed_state, ledger, state_on, user, TestEnv, TestState,
    DEX, GOVERNANCE, GUARDIANS, START,
};
use crate::wire::limits_to_wire;

/// An upgrade whose `Upgraded` event is `event` and that has no refund to send.
fn nothing_to_send(event: u64) -> Upgraded {
    Upgraded {
        event: EventId(event),
        refunds: Vec::new(),
    }
}

fn install_with(args: swapic_dex_api_canister::InitArgs) -> Result<EventId, InstallError> {
    let env = TestEnv::new();
    install(&mut fresh_state(), &env, Args::Init(args))
}

fn upgrade_args(patch: u32) -> UpgradeArgs {
    UpgradeArgs {
        version: bity_ic_types::BuildVersion {
            major: 0,
            minor: 1,
            patch,
        },
        commit_hash: format!("commit-{patch}"),
        resolve_transfers: None,
    }
}

#[test]
fn the_install_stores_the_settings_with_every_switch_running() {
    let env = TestEnv::new();
    env.set_caller(user(5));
    let mut state = fresh_state();
    assert_eq!(
        install(&mut state, &env, Args::Init(init_args())),
        Ok(EventId(0))
    );

    let config = state.store.config();
    assert_eq!(config.layout_version, LAYOUT_VERSION);
    assert_eq!(
        config.version,
        BuildVersion {
            major: 0,
            minor: 1,
            patch: 0
        }
    );
    assert_eq!(config.commit_hash, "test");
    assert!(config.test_mode);
    assert_eq!(config.sns_governance, GOVERNANCE);
    assert_eq!(config.guardians, GUARDIANS);
    assert_eq!(config.paused, PauseState::default());
    assert_eq!(config.protocol_fee_divisor, 0);
    let tiers: Vec<(u32, i32)> = config
        .fee_tiers
        .iter()
        .map(|tier| (tier.fee.pips(), tier.tick_spacing.get()))
        .collect();
    assert_eq!(tiers, [(500, 10), (3_000, 60), (10_000, 200)]);
    assert_eq!(config.limits, default_limits());
    assert_eq!(state.store.counters(), Default::default());

    let bytes = state.log.get(EventId(0)).unwrap();
    let event = events::decode(&bytes).unwrap();
    assert_eq!(event.kind, EventKind::Installed { config });
    assert_eq!((event.time, event.caller), (START, user(5)));
    assert_eq!(event.parent_hash, GENESIS_PARENT);
    assert_eq!(env.certified_data(), Some(events::hash(&bytes)));
}

#[test]
fn the_install_takes_limits_from_its_argument() {
    let env = TestEnv::new();
    let mut limits = limits_to_wire(default_limits());
    limits.max_page_size = 50;
    let args = swapic_dex_api_canister::InitArgs {
        limits: Some(limits),
        ..init_args()
    };
    let mut state = fresh_state();
    install(&mut state, &env, Args::Init(args)).unwrap();
    assert_eq!(state.store.config().limits.max_page_size, 50);
}

#[test]
fn the_install_refuses_an_upgrade_argument() {
    assert_eq!(
        install(
            &mut fresh_state(),
            &TestEnv::new(),
            Args::Upgrade(upgrade_args(1))
        ),
        Err(InstallError::UpgradeArgument)
    );
}

#[test]
fn a_state_that_holds_events_cannot_be_installed_again() {
    let env = TestEnv::new();
    let mut state = installed_state(&env);
    assert_eq!(
        install(&mut state, &env, Args::Init(init_args())),
        Err(InstallError::AlreadyInstalled)
    );
    assert_eq!(state.log.len(), 1);
}

#[test]
fn outside_test_mode_governance_must_be_origyns() {
    let args = swapic_dex_api_canister::InitArgs {
        test_mode: false,
        ..init_args()
    };
    assert_eq!(
        install_with(args.clone()),
        Err(InstallError::GovernanceNotOrigyn { given: GOVERNANCE })
    );
    let origyn = swapic_dex_api_canister::InitArgs {
        sns_governance: SNS_GOVERNANCE_CANISTER_ID,
        ..args
    };
    assert_eq!(install_with(origyn), Ok(EventId(0)));
}

#[test]
fn the_install_refuses_invalid_fee_tiers() {
    let with_tiers = |fee_tiers: Vec<FeeTier>| swapic_dex_api_canister::InitArgs {
        fee_tiers,
        ..init_args()
    };
    let tier = |fee, tick_spacing| FeeTier { fee, tick_spacing };
    assert_eq!(
        install_with(with_tiers(vec![tier(1_000_000, 60)])),
        Err(InstallError::FeeTier(FeeTierError::Fee { pips: 1_000_000 }))
    );
    assert_eq!(
        install_with(with_tiers(vec![tier(500, 0)])),
        Err(InstallError::FeeTier(FeeTierError::TickSpacing {
            spacing: 0
        }))
    );
    assert_eq!(
        install_with(with_tiers(Vec::new())),
        Err(InstallError::FeeTiers(FeeTierListError::Empty))
    );
    assert_eq!(
        install_with(with_tiers(vec![tier(500, 10), tier(500, 60)])),
        Err(InstallError::FeeTiers(FeeTierListError::RepeatedFee {
            pips: 500
        }))
    );
}

#[test]
fn the_install_takes_up_to_sixteen_fee_tiers() {
    let with_tiers = |count: u32| swapic_dex_api_canister::InitArgs {
        fee_tiers: (1..=count)
            .map(|fee| FeeTier {
                fee,
                tick_spacing: 1,
            })
            .collect(),
        ..init_args()
    };
    assert_eq!(MAX_FEE_TIERS, 16);
    let env = TestEnv::new();
    let mut state = fresh_state();
    assert_eq!(
        install(&mut state, &env, Args::Init(with_tiers(16))),
        Ok(EventId(0))
    );
    assert_eq!(state.store.config().fee_tiers.len(), 16);
    assert_eq!(
        install_with(with_tiers(17)),
        Err(InstallError::FeeTiers(FeeTierListError::TooMany {
            count: 17
        }))
    );
}

#[test]
fn the_install_takes_a_commit_hash_of_up_to_64_bytes() {
    let with_hash = |commit_hash: String| swapic_dex_api_canister::InitArgs {
        commit_hash,
        ..init_args()
    };
    assert_eq!(MAX_COMMIT_HASH_BYTES, 64);
    let env = TestEnv::new();
    let mut state = fresh_state();
    let hash = "f".repeat(64);
    assert_eq!(
        install(&mut state, &env, Args::Init(with_hash(hash.clone()))),
        Ok(EventId(0))
    );
    assert_eq!(state.store.config().commit_hash, hash);
    let mut state = fresh_state();
    assert_eq!(
        install(&mut state, &env, Args::Init(with_hash("f".repeat(65)))),
        Err(InstallError::CommitHash(CommitHashTooLong { bytes: 65 }))
    );
    assert!(state.log.is_empty());
}

#[test]
fn the_install_refuses_invalid_guardian_lists() {
    let with_guardians = |guardians: Vec<Principal>| swapic_dex_api_canister::InitArgs {
        guardians,
        ..init_args()
    };
    let mut four = GUARDIANS.to_vec();
    four.extend([user(0xA4)]);
    assert_eq!(
        install_with(with_guardians(four)),
        Err(InstallError::Guardians(GuardianListError::TooMany {
            count: 4
        }))
    );
    assert_eq!(
        install_with(with_guardians(vec![Principal::anonymous()])),
        Err(InstallError::Guardians(GuardianListError::Anonymous))
    );
    assert_eq!(
        install_with(with_guardians(vec![user(1), user(1)])),
        Err(InstallError::Guardians(GuardianListError::Repeated(user(
            1
        ))))
    );
    assert_eq!(install_with(with_guardians(Vec::new())), Ok(EventId(0)));
}

#[test]
fn the_install_refuses_limits_outside_their_ranges() {
    let limits = WireLimits {
        settle_batch: 0,
        ..limits_to_wire(default_limits())
    };
    let args = swapic_dex_api_canister::InitArgs {
        limits: Some(limits),
        ..init_args()
    };
    let Err(InstallError::Limits(error)) = install_with(args) else {
        panic!("limits out of range were accepted");
    };
    assert_eq!((error.range.name, error.value), ("settle_batch", 0));
}

#[test]
fn a_refused_install_writes_nothing() {
    let env = TestEnv::new();
    let mut state = fresh_state();
    let args = swapic_dex_api_canister::InitArgs {
        guardians: vec![Principal::anonymous()],
        ..init_args()
    };
    assert!(install(&mut state, &env, Args::Init(args)).is_err());
    assert!(state.log.is_empty());
    assert_eq!(state.store.config(), Default::default());
    assert_eq!(env.certified_data(), None);
}

#[test]
fn an_upgrade_records_the_new_version_and_keeps_everything_else() {
    let memory = VectorMemory::default();
    let env = TestEnv::new();
    let mut state = state_on(&memory);
    install(&mut state, &env, Args::Init(init_args())).unwrap();
    add_token(&mut state, &env, ledger(1));
    let before = state.store.config();
    let tip = state.store.tip();

    // The new code opens the same memory.
    let mut upgraded = state_on(&memory);
    env.set_caller(user(6));
    assert_eq!(
        upgrade(&mut upgraded, &env, Args::Upgrade(upgrade_args(7))),
        Ok(nothing_to_send(2))
    );
    let after = upgraded.store.config();
    assert_eq!(after.version.patch, 7);
    assert_eq!(after.commit_hash, "commit-7");
    assert_eq!(
        Config {
            version: before.version,
            commit_hash: before.commit_hash.clone(),
            ..after
        },
        before
    );
    assert_eq!(
        upgraded.store.token_by_ledger(&ledger(1)).map(|id| id.0),
        Some(0)
    );
    let bytes = upgraded.log.get(EventId(2)).unwrap();
    let event = events::decode(&bytes).unwrap();
    assert_eq!(
        event.kind,
        EventKind::Upgraded {
            version: BuildVersion {
                major: 0,
                minor: 1,
                patch: 7
            },
            commit_hash: "commit-7".to_string(),
        }
    );
    assert_eq!(event.caller, user(6));
    assert_eq!(event.parent_hash, tip);
    assert_eq!(env.certified_data(), Some(events::hash(&bytes)));
}

#[test]
fn an_upgrade_refuses_an_install_argument() {
    let env = TestEnv::new();
    let mut state = installed_state(&env);
    assert_eq!(
        upgrade(&mut state, &env, Args::Init(init_args())),
        Err(UpgradeError::InitArgument)
    );
    assert_eq!(state.log.len(), 1);
}

#[test]
fn an_upgrade_refuses_a_layout_it_does_not_read() {
    let env = TestEnv::new();
    let mut state = fresh_state();
    assert_eq!(
        upgrade(&mut state, &env, Args::Upgrade(upgrade_args(1))),
        Err(UpgradeError::UnknownLayout { found: Some(0) })
    );
    let mut state = installed_state(&env);
    let mut overlay = swapic_dex_core::store::Overlay::new(&state.store);
    overlay.set_config(Config {
        layout_version: LAYOUT_VERSION + 1,
        ..state.store.config()
    });
    let changes = overlay.into_changes();
    state
        .commit(&env, EventKind::ProtocolFeeSet { divisor: 0 }, changes)
        .unwrap();
    assert_eq!(
        upgrade(&mut state, &env, Args::Upgrade(upgrade_args(1))),
        Err(UpgradeError::UnknownLayout {
            found: Some(LAYOUT_VERSION + 1)
        })
    );
    assert_eq!(state.log.len(), 2);
}

/// A config of layout `version` whose second field this code cannot read: a `BuildVersion`
/// here, text in that layout.
fn config_of_another_layout(version: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = minicbor::Encoder::new(&mut bytes);
    encoder
        .array(2)
        .unwrap()
        .u32(version)
        .unwrap()
        .str("another layout")
        .unwrap();
    bytes
}

/// An installed state whose stored config bytes are then replaced by `config`, reopened
/// the way the new code opens it.
fn reopened_with_config(env: &TestEnv, config: Vec<u8>) -> (VectorMemory, TestState) {
    let memory = VectorMemory::default();
    let mut state = state_on(&memory);
    install(&mut state, env, Args::Init(init_args())).unwrap();
    state.store.replace_config_bytes(config);
    let reopened = state_on(&memory);
    (memory, reopened)
}

#[test]
fn an_upgrade_reads_the_layout_version_before_it_decodes_the_config() {
    let env = TestEnv::new();
    // A later layout's config that this code cannot decode: the state still opens, and the
    // refusal names the layout.
    let (_, mut state) = reopened_with_config(&env, config_of_another_layout(2));
    assert_eq!(
        upgrade(&mut state, &env, Args::Upgrade(upgrade_args(1))),
        Err(UpgradeError::UnknownLayout { found: Some(2) })
    );
    assert_eq!(state.log.len(), 1);
    // Bytes that do not even name a layout.
    let (_, mut state) = reopened_with_config(&env, vec![0xFF, 0x00]);
    assert_eq!(
        upgrade(&mut state, &env, Args::Upgrade(upgrade_args(1))),
        Err(UpgradeError::UnknownLayout { found: None })
    );
}

#[test]
fn a_later_layout_may_change_the_counters_row_too() {
    let env = TestEnv::new();
    let memory = VectorMemory::default();
    let mut state = state_on(&memory);
    install(&mut state, &env, Args::Init(init_args())).unwrap();
    state
        .store
        .replace_config_bytes(config_of_another_layout(2));
    // The counters row of that layout has version 2, which this code does not decode.
    let manager = MemoryManager::init(memory.clone());
    let mut cell = StableCell::init(
        manager.get(crate::memory::COUNTERS),
        StoredCountersRow::default(),
    );
    let mut bytes = cell.get().bytes().to_vec();
    bytes[0] = 2;
    assert_eq!(decode_counters(&bytes), None);
    cell.set(StoredCountersRow::from_bytes(Cow::Owned(bytes)));
    let mut reopened = state_on(&memory);
    assert_eq!(
        upgrade(&mut reopened, &env, Args::Upgrade(upgrade_args(1))),
        Err(UpgradeError::UnknownLayout { found: Some(2) })
    );
}

#[test]
#[should_panic(expected = "BUG: the stored config does not decode")]
fn an_upgrade_over_a_damaged_config_of_this_layout_is_a_bug() {
    let env = TestEnv::new();
    let (_, mut state) = reopened_with_config(&env, config_of_another_layout(LAYOUT_VERSION));
    let _ = upgrade(&mut state, &env, Args::Upgrade(upgrade_args(1)));
}

#[test]
fn an_upgrade_takes_a_commit_hash_of_up_to_64_bytes() {
    let env = TestEnv::new();
    let mut state = installed_state(&env);
    let args = UpgradeArgs {
        commit_hash: "f".repeat(65),
        ..upgrade_args(2)
    };
    assert_eq!(
        upgrade(&mut state, &env, Args::Upgrade(args)),
        Err(UpgradeError::CommitHash(CommitHashTooLong { bytes: 65 }))
    );
    assert_eq!(state.log.len(), 1);
    let args = UpgradeArgs {
        commit_hash: "f".repeat(64),
        ..upgrade_args(2)
    };
    assert_eq!(
        upgrade(&mut state, &env, Args::Upgrade(args)),
        Ok(nothing_to_send(1))
    );
    assert_eq!(state.store.config().commit_hash, "f".repeat(64));
}

#[test]
fn an_upgrade_refuses_resolutions_of_unknown_transfers_and_accepts_an_empty_list() {
    let env = TestEnv::new();
    let mut state = installed_state(&env);
    let resolution = TransferResolution {
        transfer_id: 0,
        executed: true,
        block_index: Some(Nat::from(5u8)),
    };
    let args = UpgradeArgs {
        resolve_transfers: Some(vec![resolution.clone(), resolution]),
        ..upgrade_args(2)
    };
    assert_eq!(
        upgrade(&mut state, &env, Args::Upgrade(args)),
        Err(UpgradeError::Resolution(ResolveError::NotFound {
            transfer_id: 0
        }))
    );
    assert_eq!(state.log.len(), 1);
    let args = UpgradeArgs {
        resolve_transfers: Some(Vec::new()),
        ..upgrade_args(2)
    };
    assert_eq!(
        upgrade(&mut state, &env, Args::Upgrade(args)),
        Ok(nothing_to_send(1))
    );
}

/// The install takes no fee tier that AddFeeTier would refuse later: a tier must charge 1 to
/// 100_000 pips, as a proposal's.
#[test]
fn fix_install_refuses_fee_tiers_add_fee_tier_refuses() {
    let with_tiers = |fee_tiers: Vec<FeeTier>| swapic_dex_api_canister::InitArgs {
        fee_tiers,
        ..init_args()
    };
    let tier = |fee| FeeTier {
        fee,
        tick_spacing: 60,
    };
    for pips in [0, 100_001, 999_999] {
        assert_eq!(
            install_with(with_tiers(vec![tier(500), tier(pips)])),
            Err(InstallError::Tier(ActionError::TierFeeOutOfRange { pips })),
            "{pips}"
        );
    }
    for pips in [1, 100_000] {
        assert_eq!(install_with(with_tiers(vec![tier(pips)])), Ok(EventId(0)));
    }
}

/// Only SNS governance may call the proposal methods, so the install refuses the anonymous
/// principal, which every unsigned call carries, and the DEX itself, in test mode as well.
#[test]
fn fix_install_refuses_anonymous_or_dex_as_governance() {
    for test_mode in [true, false] {
        let governed_by = |sns_governance| swapic_dex_api_canister::InitArgs {
            test_mode,
            sns_governance,
            ..init_args()
        };
        assert_eq!(
            install_with(governed_by(Principal::anonymous())),
            Err(InstallError::GovernanceAnonymous)
        );
        assert_eq!(
            install_with(governed_by(DEX)),
            Err(InstallError::GovernanceIsDex)
        );
    }
}

/// A guardian key the DEX holds would let the DEX pause itself; SetGuardians refuses it, and
/// so does the install.
#[test]
fn fix_install_refuses_dex_as_guardian() {
    let args = swapic_dex_api_canister::InitArgs {
        guardians: vec![GUARDIANS[0], DEX],
        ..init_args()
    };
    assert_eq!(install_with(args), Err(InstallError::GuardianIsDex));
}

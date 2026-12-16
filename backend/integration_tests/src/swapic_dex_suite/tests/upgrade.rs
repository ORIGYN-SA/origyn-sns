use bity_ic_types::BuildVersion;
use candid::{Nat, Principal};
use ic_management_canister_types::{CanisterInstallMode, CanisterStatusType};
use icrc_ledger_types::icrc1::account::Account;
use swapic_dex_api_canister::{Args, ConfigView, TransferResolution, UpgradeArgs};
use swapic_dex_api_canister::{
    LimitsUpdate, PauseSwitch, PauseTarget, SafetyAction, SettingsAction,
};
use swapic_dex_core::events::{self, EventKind};
use swapic_dex_core::types::BuildVersion as StoredVersion;

use crate::swapic_dex_suite::invariants::download_event_log;
use crate::swapic_dex_suite::setup::custody::{
    alice, bob, sub, user, with_custody, CustodyEnv, Open, FAKE_FEE, TIMEOUT_SECONDS,
};
use crate::swapic_dex_suite::setup::fake_ledger::Method;
use crate::swapic_dex_suite::setup::governance::{
    add_fee_tier, assert_executed, set_switches, set_token_paused,
};
use crate::swapic_dex_suite::setup::guardian;
use crate::swapic_dex_suite::setup::{
    init_args, resolving_args, upgrade_args, wasm_hash, with_installed_dex, DexEnv,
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

/// v(n) to v(n+1) and back on a state governance filled: the approved tokens, a new fee tier,
/// limits, the protocol fee, new guardians, a token the SNS paused and a switch a guardian
/// paused survive both upgrades, and the SNS and the guardians govern as before.
#[test]
fn governance_settings_survive_an_upgrade_and_the_way_back() {
    with_custody(|c| {
        assert_executed(&c.dex.propose_settings(vec![
            add_fee_tier(400, 8),
            SettingsAction::SetLimits(LimitsUpdate {
                settle_batch: Some(30),
                ..LimitsUpdate::default()
            }),
            SettingsAction::SetProtocolFee { divisor: 4 },
        ]));
        assert_executed(&c.dex.propose_safety(vec![
            SafetyAction::SetGuardians {
                guardians: vec![guardian(7)],
            },
            set_token_paused(c.fake.ledger, true),
        ]));
        let swaps = vec![PauseTarget::Switch(PauseSwitch::Swaps)];
        assert!(c.dex.guardian_pause(guardian(7), swaps).is_ok());
        let config = c.dex.config();
        let tokens = c.dex.tokens();

        for (version, upgrades) in [
            (BuildVersion::new(0, 2, 0), 1),
            (BuildVersion::new(0, 1, 0), 2),
        ] {
            c.dex.propose_upgrade(&upgrade_args(version));
            let after = c.dex.config();
            assert_eq!(after.version, version);
            assert_eq!(after.event_count, config.event_count + upgrades);
            assert_eq!(
                ConfigView {
                    version: config.version,
                    commit_hash: config.commit_hash.clone(),
                    event_count: config.event_count,
                    ..after
                },
                config
            );
            assert_eq!(c.dex.tokens(), tokens);
        }

        // The guardian and the SNS govern as before.
        let icrc = vec![PauseTarget::Token(c.icrc.ledger)];
        assert!(c.dex.guardian_pause(guardian(7), icrc).is_ok());
        assert!(c.token_view(c.icrc).paused);
        assert_executed(&c.dex.propose_safety(vec![
            set_switches(false),
            set_token_paused(c.fake.ledger, false),
            set_token_paused(c.icrc.ledger, false),
        ]));
        c.deposit_ok(c.fake, alice(), 1_000);
        CustodyEnv::completed_block(&c.withdraw(alice(), c.fake, 500, None));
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

/// An upgrade may settle 97 Stuck transfers (`MAX_RESOLUTIONS`): as many of the largest kind
/// as fit the room the event log keeps for upgrades. One more fails the upgrade before
/// anything changes, and the old code runs on with its state as it was.
#[test]
fn an_upgrade_with_more_resolutions_than_fit_fails_and_the_old_code_runs_on() {
    with_installed_dex(|env| {
        let config = env.config();
        let events = download_event_log(env).blocks;
        let resolutions = (0..98)
            .map(|transfer_id| TransferResolution {
                transfer_id,
                executed: false,
                block_index: None,
            })
            .collect();
        let upgrade = resolving_args(resolutions);

        env.propose_upgrade(&upgrade);

        assert_unchanged(env, &config, &events);
        let refusal = env
            .install_code_as(
                env.sns.root_id,
                CanisterInstallMode::Upgrade(None),
                &upgrade,
            )
            .unwrap_err();
        assert!(
            refusal
                .reject_message
                .contains("upgrade refused: Resolution(TooMany { count: 98 })"),
            "{refusal:?}"
        );
        assert_unchanged(env, &config, &events);
    });
}

/// The config of a later layout: version 2, then a second field that this code reads as a
/// `BuildVersion` and that layout stores as text, so this code cannot decode it. CBOR: an array
/// of two items, 2 and "later".
fn config_of_a_later_layout() -> Vec<u8> {
    let mut bytes = vec![0x82, 0x02, 0x65];
    bytes.extend_from_slice(b"later");
    bytes
}

#[test]
fn hardening_49_an_upgrade_over_a_layout_the_code_does_not_know_fails_and_the_old_code_runs_on() {
    with_installed_dex(|env| {
        let config = env.config();
        let events = download_event_log(env).blocks;
        let later = config_of_a_later_layout();
        let installed = env.replace_config_bytes(later.clone());
        let upgrade = upgrade_args(BuildVersion::new(0, 2, 0));

        env.propose_upgrade(&upgrade);

        // The old code runs on, and the refusal is the typed one: root's own install_code call
        // gets it back.
        assert_eq!(env.module_hash(), Some(wasm_hash()));
        assert_eq!(env.status(), CanisterStatusType::Running);
        let refusal = env
            .install_code_as(
                env.sns.root_id,
                CanisterInstallMode::Upgrade(None),
                &upgrade,
            )
            .unwrap_err();
        assert!(
            refusal
                .reject_message
                .contains("upgrade refused: UnknownLayout { found: Some(2) }"),
            "{refusal:?}"
        );
        assert_eq!(env.module_hash(), Some(wasm_hash()));
        // The stored config is still the one the test wrote; with the installed bytes back, the
        // state is the one the install left.
        assert_eq!(env.replace_config_bytes(installed), later);
        assert_unchanged(env, &config, &events);
    });
}

// Upgrades with open transfers.

/// Open transfer counts with the tokens that have none left out.
fn open_counts(c: &CustodyEnv) -> Vec<(Principal, u32)> {
    let mut open = c.custody().open;
    open.retain(|(_, count)| *count > 0);
    open.sort();
    open
}

#[test]
fn finding_14_upgrade_completes_while_ledger_holds_reply() {
    with_custody(|c| {
        let token = c.fake;
        let fake = c.fake_ledger(token);
        c.deposit_ok(token, alice(), 100_000);
        let start = c.event_count();

        // The ledger executes a withdrawal and holds its reply.
        fake.hold_next(1);
        let call = c.submit_withdraw(alice(), token, 1_000, Some(bob()));
        c.rounds(5);
        assert!(!c.finished(&call));
        assert_eq!(c.wallet(token, bob()), 1_000);

        // Root stops the DEX for the upgrade; the stop waits for the held call.
        let version = BuildVersion::new(0, 2, 0);
        c.dex.propose_upgrade_and_return(&upgrade_args(version));
        c.rounds(5);
        assert_eq!(c.dex.status(), CanisterStatusType::Stopping);

        // The bounded wait ends the call; the DEX stops, and root installs and starts it.
        c.dex.await_root(TIMEOUT_SECONDS as u32 + 30);
        assert_eq!(c.dex.module_hash(), Some(wasm_hash()));
        assert_eq!(c.dex.config().version, version);
        assert!(c
            .kinds_since(start)
            .iter()
            .any(|kind| matches!(kind, EventKind::Upgraded { .. })));
        let id = CustodyEnv::pending_withdrawal(c.outcome(call));
        assert_eq!(c.status_of(id), Open::Pending);

        // The late reply goes nowhere; the new code's settle timer sends the identical call
        // again, and Duplicate settles it once.
        fake.release();
        c.rounds(5);
        assert_eq!(c.status_of(id), Open::Pending);
        c.run_settle_timer();
        assert_eq!(c.transfer(id), None);
        assert_eq!(c.wallet(token, bob()), 1_000);
        assert_eq!(c.balance(alice(), token), 100_000 - 1_000 - FAKE_FEE);
        let sent = fake.received_through(Method::Transfer);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].arg, sent[1].arg);
    });
}

#[test]
fn hardening_51_an_upgrade_with_open_transfers_starts_the_settle_timer_again() {
    with_custody(|c| {
        let token = c.fake;
        let dave = Account {
            owner: user(4),
            subaccount: None,
        };
        c.deposit_ok(token, alice(), 100_000);
        // Each lost answer closes the token until a settle run's fee read opens it; that run
        // sends nothing again.
        let withdrawal = c.lost_withdrawal(alice(), token, 1_000);
        c.run_settle_timer();
        c.ready_to_deposit(token, bob(), 2_000);
        let deposit = c.lost_deposit(bob(), token, 2_000);
        c.run_settle_timer();
        assert_eq!(c.status_of(withdrawal), Open::Pending);
        // A deposit whose callback trapped after the ledger took it: only its waiting entry
        // is left.
        c.ready_to_deposit(token, dave, 3_000);
        c.trap_after_next_ledger_call();
        let call = c.submit_deposit(dave, token, 3_000);
        assert!(c.raw_outcome(call).is_err());
        // A Stuck withdrawal of another token stays Stuck across the upgrade; it holds no room,
        // so it is not counted open.
        c.deposit_ok(c.fake_other, alice(), 100_000);
        let stuck = c.lost_withdrawal(alice(), c.fake_other, 1_000);
        assert_eq!(c.status_of(stuck), Open::Stuck);
        let before = c.custody();
        assert_eq!(before.waiting.len(), 1);

        c.dex
            .propose_upgrade(&upgrade_args(BuildVersion::new(0, 2, 0)));

        // The new code counted the open transfers again and scheduled its timer.
        assert_eq!(c.dex.config().version, BuildVersion::new(0, 2, 0));
        let after = c.custody();
        assert!(after.timer_at.is_some());
        assert_eq!(after.waiting, before.waiting);
        assert_eq!(open_counts(c), vec![(token.ledger, 3)]);
        assert_eq!(c.status_of(stuck), Open::Stuck);

        // Every transfer started before the upgrade settles once.
        c.advance(TIMEOUT_SECONDS);
        c.run_settle_timer();
        c.run_settle_timer();
        assert_eq!(c.transfer(withdrawal), None);
        assert_eq!(c.transfer(deposit), None);
        assert!(c.custody().waiting.is_empty());
        assert_eq!(c.wallet(token, alice()), 1_000);
        assert_eq!(c.balance(bob(), token), 2_000);
        assert_eq!(c.balance(dave, token), 3_000);
        assert_eq!(c.status_of(stuck), Open::Stuck);
        assert_eq!(open_counts(c), vec![]);
    });
}

#[test]
fn an_upgrade_that_resolves_a_pending_transfer_fails_and_the_transfer_still_settles() {
    with_custody(|c| {
        let token = c.fake;
        c.deposit_ok(token, alice(), 100_000);
        let id = c.lost_withdrawal(alice(), token, 1_000);
        let config = c.dex.config();
        let events = download_event_log(&c.dex).blocks;

        c.dex
            .propose_upgrade(&resolving_args(vec![TransferResolution {
                transfer_id: id,
                executed: false,
                block_index: None,
            }]));

        // Only a Stuck transfer can be resolved: the old code runs on, and the DEX settles
        // the transfer itself. The lost answer closed the token: the first settle run's fee
        // read opens it, and the next sends the call again.
        assert_unchanged(&c.dex, &config, &events);
        assert_eq!(c.status_of(id), Open::Pending);
        c.run_settle_timer();
        assert_eq!(c.status_of(id), Open::Pending);
        c.run_settle_timer();
        assert_eq!(c.transfer(id), None);
        assert_eq!(c.wallet(token, alice()), 1_000);
        assert_eq!(c.balance(alice(), token), 100_000 - 1_000 - FAKE_FEE);
    });
}

#[test]
fn an_upgrade_settles_an_executed_stuck_deposit_as_the_settle_timer_does() {
    with_custody(|c| {
        let token = c.fake_other;
        let fake = c.fake_ledger(token);
        c.ready_to_deposit(token, bob(), 2_000);
        // The deposit executed at the block after this mint, and its answer was lost: on a
        // ledger approved as other, Stuck at once.
        let mark = fake.mint(sub(user(9), 9), 1);
        let deposit = c.lost_deposit(bob(), token, 2_000);
        assert_eq!(c.status_of(deposit), Open::Stuck);
        let start = c.event_count();

        c.dex
            .propose_upgrade(&resolving_args(vec![TransferResolution {
                transfer_id: deposit,
                executed: true,
                block_index: Some(mark + Nat::from(1u8)),
            }]));

        // The resolution is logged, then the deposit is credited by the same rule and with
        // the same event as when the settle timer finds it executed.
        assert_eq!(c.transfer(deposit), None);
        assert_eq!(c.balance(bob(), token), 2_000);
        let kinds = c.kinds_since(start);
        assert!(
            matches!(
                kinds[..],
                [
                    EventKind::Upgraded { .. },
                    EventKind::TransferResolved { executed: true, .. },
                    EventKind::TransferSettled {
                        duplicate: false,
                        ..
                    },
                ]
            ),
            "{kinds:?}"
        );
    });
}

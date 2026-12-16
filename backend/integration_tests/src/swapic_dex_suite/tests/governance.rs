//! Governance under the ORIGYN SNS: the three generic functions, every action through real
//! proposals, the guardian keys, and the refusals for every caller but SNS governance.

use bity_ic_types::BuildVersion;
use candid::{Nat, Principal};
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc2::transfer_from::TransferFromError;
use pocket_ic::RejectResponse;
use swapic_dex_api_canister::deposit::DepositError;
use swapic_dex_api_canister::withdraw::WithdrawError;
use swapic_dex_api_canister::{
    Account as WireAccount, CommonError, FeeTier, GuardianError, LedgerKind, LimitsUpdate,
    PauseState, PauseSwitch, PauseTarget, SafetyAction, SettingsAction, TreasuryAction,
};
use swapic_dex_core::events::{self, EventKind, PauseBy, TokenFeeBy, TokenPauseBy};

use crate::swapic_dex_suite::invariants::download_event_log;
use crate::swapic_dex_suite::setup::custody::{
    alice, bob, carol, with_custody, CustodyEnv, Token, FAKE_FEE,
};
use crate::swapic_dex_suite::setup::fake_ledger::Method;
use crate::swapic_dex_suite::setup::governance::{
    add_fee_tier, approve_token, assert_executed, assert_failed, assert_refused, failure,
    set_switches, set_token_paused, voter_text, FakeSpec, SAFETY,
};
use crate::swapic_dex_suite::setup::ledgers::install_icp_without_icrc2;
use crate::swapic_dex_suite::setup::safety::inspect_refusal;
use crate::swapic_dex_suite::setup::{
    executed, guardian, upgrade_args, with_installed_dex, with_installed_dex_and_two_neurons,
    DexEnv,
};
use crate::utils::random_principal;

const VALIDATORS: [&str; 3] = [
    "validate_settings_actions",
    "validate_safety_actions",
    "validate_treasury_actions",
];
const EXECUTORS: [&str; 3] = ["settings_actions", "safety_actions", "treasury_actions"];

/// The fake ledger most tests approve: 6 decimals and a fee of 7.
const TEST_TOKEN: FakeSpec = FakeSpec {
    symbol: "ckTEST",
    decimals: 6,
    fee: 7,
};

/// Runs `test` on a DEX the SNS installed, with its three generic functions registered.
fn with_governed_dex(test: impl FnOnce(&DexEnv)) {
    with_installed_dex(|env| {
        env.register_functions();
        test(env);
    });
}

/// Everyone but SNS governance: the developer, the neuron owner, SNS root, a guardian key, the
/// anonymous principal and a stranger.
fn outsiders(env: &DexEnv) -> [Principal; 6] {
    [
        env.developer,
        env.neuron_owner,
        env.sns.root_id,
        guardian(1),
        Principal::anonymous(),
        random_principal(),
    ]
}

/// The callers and kinds of the events from number `start` on.
fn events_since(env: &DexEnv, start: u64) -> Vec<(Principal, EventKind)> {
    let start = usize::try_from(start).unwrap();
    download_event_log(env).blocks[start..]
        .iter()
        .map(|bytes| events::decode(bytes).unwrap())
        .map(|event| (event.caller, event.kind))
        .collect()
}

fn pause_token(ledger: Principal) -> Vec<PauseTarget> {
    vec![PauseTarget::Token(ledger)]
}

/// Every pause switch, as guardian targets.
fn every_switch() -> Vec<PauseTarget> {
    [
        PauseSwitch::Swaps,
        PauseSwitch::AddLiquidity,
        PauseSwitch::RemoveLiquidity,
        PauseSwitch::Deposits,
        PauseSwitch::Withdrawals,
    ]
    .into_iter()
    .map(PauseTarget::Switch)
    .collect()
}

#[test]
fn the_three_functions_run_their_actions_and_voters_read_the_validator_text() {
    with_governed_dex(|env| {
        let proposal = env.propose_settings(vec![add_fee_tier(400, 8)]);
        assert_executed(&proposal);
        let text = voter_text(&proposal.unwrap());
        assert!(
            text.ends_with("\n1. Add tier 0.04% (400 pips), tick spacing 8."),
            "{text}"
        );
        let tier = FeeTier {
            fee: 400,
            tick_spacing: 8,
        };
        assert!(env.config().fee_tiers.contains(&tier));

        let guardians = vec![guardian(5)];
        assert_executed(&env.propose_safety(vec![SafetyAction::SetGuardians {
            guardians: guardians.clone(),
        }]));
        assert_eq!(env.config().guardians, guardians);

        // The treasury function runs its validator too: no token is approved, so nothing can
        // be collected.
        let collect = TreasuryAction::CollectProtocolFees {
            token: env.dex,
            amount: None,
            to: WireAccount {
                owner: guardian(5),
                subaccount: None,
            },
        };
        assert_refused(
            &env.propose_treasury(vec![collect]),
            &format!(
                "action 1 of 1 (CollectProtocolFees): the ledger {} is not approved",
                env.dex
            ),
        );
    });
}

#[test]
fn validators_and_executors_refuse_every_caller_but_sns_governance() {
    with_governed_dex(|env| {
        let config = env.config();
        for sender in outsiders(env) {
            for method in VALIDATORS {
                let reply: Result<Result<String, String>, RejectResponse> =
                    env.call_governance(sender, method, &[add_fee_tier(400, 8)]);
                assert!(reply.is_err(), "{method} answered {sender}: {reply:?}");
            }
            for method in EXECUTORS {
                let reply: Result<(), RejectResponse> =
                    env.call_governance(sender, method, &[add_fee_tier(400, 8)]);
                assert!(reply.is_err(), "{method} ran for {sender}");
            }
        }
        // A proposal the validator refuses is never made, and changes nothing.
        assert_refused(
            &env.propose_settings(vec![add_fee_tier(400, 8), add_fee_tier(400, 8)]),
            "action 2 of 2 (AddFeeTier): the tier of 400 pips exists",
        );
        assert_eq!(env.config(), config);
    });
}

/// A validator only reads: SNS governance calling it with actions it passes changes no setting,
/// approves nothing and writes no event. The settings validator reads no ledger at all.
#[test]
fn validators_change_nothing() {
    with_governed_dex(|env| {
        let fake = env.install_fake(random_principal(), &TEST_TOKEN);
        let config = env.config();
        let governance = env.sns.governance_id;
        let settings = [
            approve_token(fake.id, "ckTEST", 6, 7, LedgerKind::Dfinity),
            add_fee_tier(400, 8),
            SettingsAction::SetProtocolFee { divisor: 4 },
        ];
        let reply: Result<Result<String, String>, RejectResponse> =
            env.call_governance(governance, "validate_settings_actions", &settings);
        assert!(matches!(reply, Ok(Ok(_))), "{reply:?}");
        let safety = [
            set_switches(true),
            SafetyAction::SetGuardians {
                guardians: Vec::new(),
            },
        ];
        let reply: Result<Result<String, String>, RejectResponse> =
            env.call_governance(governance, "validate_safety_actions", &safety);
        assert!(matches!(reply, Ok(Ok(_))), "{reply:?}");

        assert_eq!(env.config(), config);
        assert!(env.tokens().is_empty());
        assert!(fake.approval_checks().is_empty());
    });
}

#[test]
fn hardening_29_only_sns_governance_makes_the_dex_read_a_ledger_it_has_not_approved() {
    with_governed_dex(|env| {
        let minter = random_principal();
        let fake = env.install_fake(minter, &TEST_TOKEN);
        let approval = [approve_token(fake.id, "ckTEST", 6, 7, LedgerKind::Other)];
        for sender in outsiders(env).into_iter().chain([minter]) {
            let reply: Result<Result<String, String>, RejectResponse> =
                env.call_governance(sender, "validate_settings_actions", &approval);
            assert!(reply.is_err(), "{sender}: {reply:?}");
            let reply: Result<(), RejectResponse> =
                env.call_governance(sender, "settings_actions", &approval);
            assert!(reply.is_err(), "{sender}");
        }
        assert!(fake.received_all().is_empty());
        assert_eq!(env.config().token_count, 0);

        // SNS governance makes the DEX read it once, in the executor: the validator reads no
        // ledger.
        assert_executed(&env.propose_settings(approval.to_vec()));
        assert_eq!(fake.approval_checks().len(), 1);
        assert_eq!(env.config().token_count, 1);
    });
}

#[test]
fn hardening_30_a_token_is_approved_only_if_its_ledger_reports_what_the_proposal_states() {
    with_governed_dex(|env| {
        let minter = random_principal();
        let fake = env.install_fake(minter, &TEST_TOKEN);
        // The executor reads the ledger and fails the proposal; the validator reads nothing.
        let failed = |symbol: &str, decimals: u8, fee: u128, text: &str| {
            let action = approve_token(fake.id, symbol, decimals, fee, LedgerKind::Dfinity);
            assert_failed(&env.propose_settings(vec![action]), text);
        };
        // SNS governance keeps the executor's error in its debug form, quotes escaped.
        failed(
            "ckOTHER",
            6,
            7,
            r#"the ledger's symbol is \"ckTEST\", not \"ckOTHER\""#,
        );
        failed("ckTEST", 8, 7, "the ledger has 6 decimals, not 8");
        failed("ckTEST", 6, 8, "the ledger's fee is 7, not 8");

        // The ICP ledger with ICRC-2 turned off: its icrc2_transfer_from traps, in its own
        // words.
        let icp = install_icp_without_icrc2(&env.pic.borrow(), minter, 10_000);
        let action = approve_token(icp, "ICP", 8, 10_000, LedgerKind::Dfinity);
        let failed = env.propose_settings(vec![action]);
        assert_failed(
            &failed,
            "action 1 of 1 (ApproveToken): icrc2_transfer_from: the canister failed the call",
        );
        assert_failed(&failed, "ICRC-2 features are not enabled on the ledger.");
        assert_eq!(env.config().token_count, 0);

        // A proposal that states exactly what the ledger reports passes, and voters read the
        // kind, the module hash and the controllers.
        let action = approve_token(fake.id, "ckTEST", 6, 7, LedgerKind::Other);
        let proposal = env.propose_settings(vec![action]);
        assert_executed(&proposal);
        let text = voter_text(&proposal.unwrap());
        let hash = env
            .pic
            .borrow()
            .canister_status(fake.id, Some(minter))
            .unwrap()
            .module_hash
            .unwrap();
        let hex: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
        for part in [
            format!("1. Approve \"ckTEST\" (ledger {}).", fake.id),
            "Decimals 6, fee 7 (0.000007 \"ckTEST\").".to_string(),
            format!("Ledger controllers: [{minter}]."),
            format!("Module hash: {hex}."),
            "Kind: custom ledger.".to_string(),
        ] {
            assert!(text.contains(&part), "{part} is not in {text}");
        }
        let [token] = env.tokens().try_into().unwrap();
        assert_eq!(
            (
                token.ledger_kind,
                token.ledger_controllers,
                token.ledger_module_hash
            ),
            (LedgerKind::Other, vec![minter], Some(hash))
        );
    });
}

/// The executor reads the ledger: the validator reads nothing, so a proposal that states fee 7
/// for a ledger whose fee is 9 is made, and its execution fails. Nothing is approved.
#[test]
fn the_executor_reads_the_ledger_again_and_a_mismatch_fails_the_proposal() {
    with_governed_dex(|env| {
        let fake = env.install_fake(random_principal(), &TEST_TOKEN);
        let action = approve_token(fake.id, "ckTEST", 6, 7, LedgerKind::Dfinity);
        fake.set_fee(9);
        assert_failed(
            &env.propose_settings(vec![action]),
            "the ledger's fee is 9, not 7",
        );
        assert_eq!(env.config().token_count, 0);
        assert_eq!(fake.approval_checks().len(), 1);
    });
}

#[test]
fn hardening_50_a_fee_tier_comes_only_from_an_sns_proposal_and_survives_upgrades() {
    with_governed_dex(|env| {
        for sender in outsiders(env) {
            let reply: Result<(), RejectResponse> =
                env.call_governance(sender, "settings_actions", &[add_fee_tier(400, 8)]);
            assert!(reply.is_err());
        }
        let start = env.config().event_count;
        assert_executed(&env.propose_settings(vec![add_fee_tier(400, 8)]));
        let [(caller, kind)] = events_since(env, start).try_into().unwrap();
        assert_eq!(caller, env.sns.governance_id);
        assert!(matches!(kind, EventKind::FeeTierAdded { .. }), "{kind:?}");

        let tiers = env.config().fee_tiers;
        env.propose_upgrade(&upgrade_args(BuildVersion::new(0, 2, 0)));
        assert_eq!(env.config().fee_tiers, tiers);
        assert_refused(
            &env.propose_settings(vec![add_fee_tier(400, 16)]),
            "the tier of 400 pips exists",
        );
    });
}

#[test]
fn limits_and_the_protocol_fee_change_by_proposal_inside_their_ranges() {
    with_governed_dex(|env| {
        let limits = LimitsUpdate {
            settle_batch: Some(30),
            ..LimitsUpdate::default()
        };
        let proposal = env.propose_settings(vec![
            SettingsAction::SetLimits(limits),
            SettingsAction::SetProtocolFee { divisor: 6 },
        ]);
        assert_executed(&proposal);
        let text = voter_text(&proposal.unwrap());
        assert!(
            text.ends_with(
                "\n1. Limits: settle_batch 20 → 30.\n2. Protocol fee: off → 1/6 of every swap \
                 fee (16.67%)."
            ),
            "{text}"
        );
        let config = env.config();
        assert_eq!(config.limits.settle_batch, 30);
        assert_eq!(config.protocol_fee_divisor, 6);

        let too_many = LimitsUpdate {
            max_swap_steps: Some(10_001),
            ..LimitsUpdate::default()
        };
        assert_refused(
            &env.propose_settings(vec![SettingsAction::SetLimits(too_many)]),
            "max_swap_steps must be 1 to 10000, not 10001",
        );
        assert_refused(
            &env.propose_settings(vec![SettingsAction::SetProtocolFee { divisor: 11 }]),
            "the protocol fee divisor must be 0 (off) or 4 to 10, not 11",
        );
        assert_refused(
            &env.propose_settings(vec![SettingsAction::SetProtocolFee { divisor: 6 }]),
            "(SetProtocolFee): it changes nothing: the DEX already has every value it sets",
        );
        assert_eq!(env.config(), config);
    });
}

/// A paused token stops its deposits and withdrawals while the other tokens keep working; a
/// guardian can pause it, only the SNS unpauses it.
#[test]
fn a_guardian_pauses_a_token_and_only_the_sns_unpauses_it() {
    with_custody(|c| {
        let token = c.fake;
        c.deposit_ok(token, alice(), 10_000);
        c.ready_to_deposit(token, bob(), 1_000);
        assert_eq!(
            c.dex.guardian_pause(guardian(2), pause_token(token.ledger)),
            Ok(PauseState::default())
        );
        let view = c.token_view(token);
        assert!(view.paused);
        assert_eq!(
            view.paused_by,
            Some(swapic_dex_api_canister::TokenPauseBy::Guardian)
        );
        let paused = CommonError::TokenPaused {
            token: token.ledger,
        };
        assert_eq!(
            c.deposit(bob(), token, 1_000),
            Err(DepositError::Rejected(paused.clone()))
        );
        assert_eq!(
            c.withdraw(alice(), token, 1_000, None),
            Err(WithdrawError::Rejected(paused))
        );
        for other in [c.icrc, c.fake_other] {
            c.deposit_ok(other, carol(), 100_000);
            CustodyEnv::completed_block(&c.withdraw(carol(), other, 1_000, None));
        }

        // Pausing a paused token changes nothing, and a guardian cannot unpause.
        let events = c.event_count();
        assert!(c
            .dex
            .guardian_pause(guardian(3), pause_token(token.ledger))
            .is_ok());
        let unpause = [set_token_paused(token.ledger, false)];
        for method in ["validate_safety_actions", "safety_actions"] {
            let reply: Result<(), RejectResponse> =
                c.dex.call_governance(guardian(2), method, &unpause);
            assert!(reply.is_err());
        }
        assert_eq!(c.event_count(), events);
        assert!(c.token_view(token).paused);

        assert_executed(&c.dex.propose_safety(unpause.to_vec()));
        let view = c.token_view(token);
        assert_eq!((view.paused, view.paused_by), (false, None));
        assert!(c.deposit(bob(), token, 1_000).is_ok());
        CustodyEnv::completed_block(&c.withdraw(alice(), token, 1_000, None));
    });
}

/// The DEX pauses a token itself when its ledger answers a withdrawal with InsufficientFunds.
/// The view says so, a guardian key cannot unpause the token, the voters read who paused it,
/// and the SNS unpauses it.
#[test]
fn the_sns_alone_unpauses_a_token_the_dex_paused_itself() {
    with_custody(|c| {
        let token = c.fake_other;
        c.deposit_ok(token, alice(), 10_000);
        let short = TransferFromError::InsufficientFunds {
            balance: Nat::from(0u8),
        };
        c.fake_ledger(token).fail_next(Method::Transfer, short, 1);
        assert!(c.withdraw(alice(), token, 1_000, None).is_err());
        let view = c.token_view(token);
        assert!(view.paused);
        let transfer = match view.paused_by {
            Some(swapic_dex_api_canister::TokenPauseBy::Dex { transfer }) => transfer,
            other => panic!("the DEX did not pause the token itself: {other:?}"),
        };

        // A guardian key cannot unpause it, and its pause changes nothing.
        let events = c.event_count();
        let unpause = [set_token_paused(token.ledger, false)];
        for method in ["validate_safety_actions", "safety_actions"] {
            let reply: Result<(), RejectResponse> =
                c.dex.call_governance(guardian(1), method, &unpause);
            assert!(reply.is_err());
        }
        assert!(c
            .dex
            .guardian_pause(guardian(1), pause_token(token.ledger))
            .is_ok());
        assert_eq!(c.event_count(), events);
        assert_eq!(c.token_view(token).paused_by, view.paused_by);

        let proposal = c.dex.propose_safety(unpause.to_vec());
        assert_executed(&proposal);
        let text = voter_text(&proposal.unwrap());
        assert!(
            text.ends_with(&format!(
                "\n1. Unpause \"FAKE\" (paused by the DEX itself when its ledger answered \
                 withdrawal {transfer} with InsufficientFunds). When the proposal executes, the \
                 DEX first reads the fee of \"FAKE\" from its ledger and stores it if it \
                 changed; the DEX has 10 (0.0000001 \"FAKE\") now."
            )),
            "{text}"
        );
        let view = c.token_view(token);
        assert_eq!((view.paused, view.paused_by), (false, None));
        CustodyEnv::completed_block(&c.withdraw(alice(), token, 1_000, None));
    });
}

/// A withdrawal the ledger received before the SNS paused its token still settles.
#[test]
fn a_withdrawal_sent_before_an_sns_pause_still_settles() {
    with_custody(|c| {
        let token = c.fake;
        let fake = c.fake_ledger(token);
        c.deposit_ok(token, alice(), 10_000);
        let wallet = c.wallet(token, alice());
        fake.hold_next(1);
        let call = c.submit_withdraw(alice(), token, 1_000, None);
        c.rounds(5);
        assert_executed(
            &c.dex
                .propose_safety(vec![set_token_paused(token.ledger, true)]),
        );
        assert!(c.token_view(token).paused);

        fake.release();
        CustodyEnv::completed_block(&c.outcome(call));
        assert_eq!(c.wallet(token, alice()), wallet + 1_000);
        assert_eq!(c.balance(alice(), token), 10_000 - 1_000 - FAKE_FEE);
        assert!(c.transfers().is_empty());
    });
}

/// Every SNS unpause reads the token's fee when it executes and stores it first,
/// RefreshTokenFee reads and stores it on its own, and a fee that cannot be read fails the
/// unpause and keeps the token paused.
#[test]
fn an_sns_unpause_and_refresh_token_fee_store_the_fee_the_ledger_reports() {
    with_custody(|c| {
        let token = c.fake;
        let fake = c.fake_ledger(token);
        let start = c.event_count();
        fake.set_fee(12);
        let refresh = SettingsAction::RefreshTokenFee {
            ledger: token.ledger,
        };
        let proposal = c.dex.propose_settings(vec![refresh]);
        assert_executed(&proposal);
        let text = voter_text(&proposal.unwrap());
        assert!(
            text.ends_with(
                "\n1. Read the fee of \"FAKE\" from its ledger when the proposal executes, and \
                 store it even when unchanged; the DEX has 10 (0.0000001 \"FAKE\") now."
            ),
            "{text}"
        );
        assert_eq!(c.fee_of(token), 12);

        assert!(c
            .dex
            .guardian_pause(guardian(1), pause_token(token.ledger))
            .is_ok());
        fake.set_fee(15);
        let unpause = vec![set_token_paused(token.ledger, false)];
        c.stop_ledger(token);
        assert_failed(
            &c.dex.propose_safety(unpause.clone()),
            "action 1 of 1 (SetTokenPaused): icrc1_fee: the canister failed the call (reject code \
             5)",
        );
        c.start_ledger(token);
        assert!(c.token_view(token).paused);
        assert_eq!(c.fee_of(token), 12);

        let proposal = c.dex.propose_safety(unpause);
        assert_executed(&proposal);
        let text = voter_text(&proposal.unwrap());
        assert!(
            text.ends_with(
                "\n1. Unpause \"FAKE\" (paused by a guardian key). When the proposal executes, \
                 the DEX first reads the fee of \"FAKE\" from its ledger and stores it if it \
                 changed; the DEX has 12 (0.00000012 \"FAKE\") now."
            ),
            "{text}"
        );
        assert_eq!(c.fee_of(token), 15);
        let fees: Vec<(u128, u128)> = c
            .kinds_since(start)
            .into_iter()
            .filter_map(|kind| match kind {
                EventKind::TokenFeeUpdated {
                    old_fee,
                    new_fee,
                    by: TokenFeeBy::Sns,
                    ..
                } => Some((old_fee, new_fee)),
                _ => None,
            })
            .collect();
        assert_eq!(fees, vec![(10, 12), (12, 15)]);

        // The token runs again, with the fee its ledger has.
        let token = Token { fee: 15, ..token };
        c.deposit_ok(token, alice(), 1_000);
        CustodyEnv::completed_block(&c.withdraw(alice(), token, 500, None));
    });
}

#[test]
fn up_to_three_guardian_keys_each_can_pause_and_a_removed_key_cannot() {
    with_governed_dex(|env| {
        let keys = vec![guardian(4), guardian(5), guardian(6)];
        assert_executed(&env.propose_safety(vec![SafetyAction::SetGuardians {
            guardians: keys.clone(),
        }]));
        assert_eq!(
            inspect_refusal(env.try_guardian_pause(guardian(1), every_switch())),
            "guardian_pause: the caller is not a guardian key"
        );
        let switches = [
            PauseSwitch::Swaps,
            PauseSwitch::Deposits,
            PauseSwitch::Withdrawals,
        ];
        for (key, switch) in keys.iter().zip(switches) {
            let targets = vec![PauseTarget::Switch(switch)];
            assert!(env.guardian_pause(*key, targets).is_ok());
        }
        let paused = env.config().paused;
        assert!(paused.swaps && paused.deposits && paused.withdrawals);
        assert!(!paused.add_liquidity && !paused.remove_liquidity);

        let four = SafetyAction::SetGuardians {
            guardians: (4..=7).map(guardian).collect(),
        };
        assert_refused(
            &env.propose_safety(vec![four]),
            "4 guardians; at most 3 are allowed",
        );
        assert_eq!(
            env.guardian_pause(guardian(4), Vec::new()),
            Err(GuardianError::EmptyRequest)
        );
        assert_eq!(
            env.guardian_pause(guardian(4), pause_token(env.dex)),
            Err(GuardianError::TokenNotApproved { token: env.dex })
        );
        assert_eq!(env.config().paused, paused);
    });
}

/// A guardian pauses a token while the SNS votes on [pause it, new guardians]. An adopted
/// proposal must not fail only because its target state was reached during the vote: the
/// executor skips the pause, with no event, and the guardians change. The token stays paused
/// by the guardian.
#[test]
fn a_guardian_pause_during_the_vote_leaves_the_rest_of_the_proposal_to_run() {
    with_installed_dex_and_two_neurons(|env| {
        env.register_functions();
        let fake = env.install_fake(random_principal(), &TEST_TOKEN);
        let approval = approve_token(fake.id, "ckTEST", 6, 7, LedgerKind::Dfinity);
        assert_executed(&env.propose_settings(vec![approval]));
        let actions = [
            set_token_paused(fake.id, true),
            SafetyAction::SetGuardians {
                guardians: vec![guardian(9)],
            },
        ];
        let open = env.open_actions(SAFETY, &actions).unwrap();
        assert!(env
            .guardian_pause(guardian(1), pause_token(fake.id))
            .is_ok());
        let start = env.config().event_count;

        let proposal = env.pass(open);
        assert!(executed(&proposal), "{}", failure(&proposal));
        assert_eq!(env.config().guardians, vec![guardian(9)]);
        let view = env
            .tokens()
            .into_iter()
            .find(|view| view.ledger == fake.id)
            .unwrap();
        assert_eq!(
            (view.paused, view.paused_by),
            (true, Some(swapic_dex_api_canister::TokenPauseBy::Guardian))
        );
        assert_eq!(
            events_since(env, start),
            vec![(
                env.sns.governance_id,
                EventKind::GuardiansChanged {
                    guardians: vec![guardian(9)]
                }
            )]
        );
    });
}

/// `[SetGuardians, SetPaused]` runs as one proposal, so a stolen key is gone in the same step
/// that turns the switches back on.
#[test]
fn new_guardians_and_running_switches_come_in_one_proposal() {
    with_governed_dex(|env| {
        assert!(env.guardian_pause(guardian(1), every_switch()).is_ok());
        let start = env.config().event_count;
        let proposal = env.propose_safety(vec![
            SafetyAction::SetGuardians {
                guardians: vec![guardian(9)],
            },
            set_switches(false),
        ]);
        assert_executed(&proposal);
        let text = voter_text(&proposal.unwrap());
        assert!(
            text.contains("\n2. Set the pause switches. swaps: paused → running;"),
            "{text}"
        );
        assert_eq!(env.config().paused, PauseState::default());
        assert_eq!(env.config().guardians, vec![guardian(9)]);
        assert_eq!(
            inspect_refusal(env.try_guardian_pause(guardian(1), every_switch())),
            "guardian_pause: the caller is not a guardian key"
        );
        let kinds: Vec<EventKind> = events_since(env, start)
            .into_iter()
            .map(|(_, kind)| kind)
            .collect();
        assert!(
            matches!(
                kinds.as_slice(),
                [
                    EventKind::GuardiansChanged { .. },
                    EventKind::PauseChanged {
                        by: PauseBy::Sns,
                        ..
                    }
                ]
            ),
            "{kinds:?}"
        );
    });
}

/// CollectProtocolFees is checked against the fees the token holds: with none, the validator
/// refuses it. Swaps are what fill the fees.
#[test]
fn collect_protocol_fees_needs_fees_beyond_the_ledger_fee() {
    with_custody(|c| {
        let collect = TreasuryAction::CollectProtocolFees {
            token: c.fake.ledger,
            amount: None,
            to: WireAccount {
                owner: guardian(1),
                subaccount: None,
            },
        };
        assert_refused(
            &c.dex.propose_treasury(vec![collect]),
            "action 1 of 1 (CollectProtocolFees): the protocol fees are 0, not more than the \
             ledger fee 10",
        );
        assert!(c.transfers().is_empty());
    });
}

/// Every SNS action, every guardian pause and the DEX's own pause is an event, with the caller
/// that made it.
#[test]
fn hardening_52_every_sns_action_guardian_pause_and_self_pause_is_logged() {
    with_custody(|c| {
        let governance = c.dex.sns.governance_id;
        let start = c.event_count();
        assert_executed(&c.dex.propose_settings(vec![
            add_fee_tier(400, 8),
            SettingsAction::SetLimits(LimitsUpdate {
                settle_batch: Some(30),
                ..LimitsUpdate::default()
            }),
            SettingsAction::SetProtocolFee { divisor: 5 },
            SettingsAction::RefreshTokenFee {
                ledger: c.fake.ledger,
            },
        ]));
        assert_executed(&c.dex.propose_safety(vec![
            set_switches(true),
            set_switches(false),
            SafetyAction::SetGuardians {
                guardians: vec![guardian(1), guardian(2)],
            },
            set_token_paused(c.icrc.ledger, true),
        ]));
        let swaps = vec![PauseTarget::Switch(PauseSwitch::Swaps)];
        assert!(c.dex.guardian_pause(guardian(2), swaps).is_ok());
        assert!(c
            .dex
            .guardian_pause(guardian(1), pause_token(c.fake.ledger))
            .is_ok());
        assert_executed(
            &c.dex
                .propose_safety(vec![set_token_paused(c.fake.ledger, false)]),
        );

        // The DEX pauses a token whose ledger answers a withdrawal with InsufficientFunds.
        let token = c.fake_other;
        c.deposit_ok(token, alice(), 10_000);
        let short = TransferFromError::InsufficientFunds {
            balance: Nat::from(0u8),
        };
        c.fake_ledger(token).fail_next(Method::Transfer, short, 1);
        assert!(c.withdraw(alice(), token, 1_000, None).is_err());
        assert!(c.token_view(token).paused);

        let logged = events_since(&c.dex, start);
        let by_governance: Vec<&EventKind> = logged
            .iter()
            .filter(|(caller, _)| *caller == governance)
            .map(|(_, kind)| kind)
            .collect();
        assert!(
            matches!(
                by_governance.as_slice(),
                [
                    EventKind::FeeTierAdded { .. },
                    EventKind::LimitsSet { .. },
                    EventKind::ProtocolFeeSet { divisor: 5 },
                    EventKind::TokenFeeUpdated {
                        by: TokenFeeBy::Sns,
                        ..
                    },
                    EventKind::PauseChanged {
                        by: PauseBy::Sns,
                        ..
                    },
                    EventKind::PauseChanged {
                        by: PauseBy::Sns,
                        ..
                    },
                    EventKind::GuardiansChanged { .. },
                    EventKind::TokenPauseChanged {
                        paused: true,
                        by: TokenPauseBy::Sns,
                        ..
                    },
                    EventKind::TokenPauseChanged {
                        paused: false,
                        by: TokenPauseBy::Sns,
                        ..
                    },
                ]
            ),
            "{by_governance:?}"
        );
        let by_guardians: Vec<&(Principal, EventKind)> = logged
            .iter()
            .filter(|(caller, _)| [guardian(1), guardian(2)].contains(caller))
            .collect();
        assert!(
            matches!(
                by_guardians.as_slice(),
                [
                    (
                        _,
                        EventKind::PauseChanged {
                            by: PauseBy::Guardian,
                            ..
                        }
                    ),
                    (
                        _,
                        EventKind::TokenPauseChanged {
                            paused: true,
                            by: TokenPauseBy::Guardian,
                            ..
                        }
                    ),
                ]
            ),
            "{by_guardians:?}"
        );
        assert_eq!(by_guardians[0].0, guardian(2));
        assert_eq!(by_guardians[1].0, guardian(1));
        assert!(
            logged.iter().any(|(_, kind)| matches!(
                kind,
                EventKind::TokenPauseChanged {
                    paused: true,
                    by: TokenPauseBy::Dex { .. },
                    ..
                }
            )),
            "{logged:?}"
        );
    });
}

/// Finding C4: the DEX has no rescue method. No method of its interface is one, and a guardian
/// key is refused by every method that changes settings or moves the DEX's tokens.
#[test]
fn finding_c4_no_rescue_method() {
    let did = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../canisters/swapic_dex/api/can.did"
    ))
    .unwrap();
    let service = &did[did.find("service :").unwrap()..];
    let methods: Vec<&str> = service
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with("//"))
        .filter_map(|line| line.split_once(" : (").map(|(name, _)| name))
        .collect();
    assert!(methods.contains(&"withdraw"), "{methods:?}");
    for word in [
        "rescue",
        "recover",
        "sweep",
        "skim",
        "drain",
        "emergency",
        "admin",
        "migrate",
        "force",
        "credit",
        "set_balance",
    ] {
        assert!(
            methods.iter().all(|method| !method.contains(word)),
            "a method has {word} in its name: {methods:?}"
        );
    }

    with_custody(|c| {
        c.deposit_ok(c.fake, alice(), 10_000);
        let key = guardian(1);
        let events = c.event_count();
        let collect = [TreasuryAction::CollectProtocolFees {
            token: c.fake.ledger,
            amount: None,
            to: WireAccount {
                owner: key,
                subaccount: None,
            },
        }];
        let settings = [add_fee_tier(400, 8)];
        let safety = [set_switches(false)];
        for (validator, executor) in VALIDATORS.into_iter().zip(EXECUTORS) {
            let replies: [Result<(), RejectResponse>; 6] = [
                c.dex.call_governance(key, validator, &collect),
                c.dex.call_governance(key, executor, &collect),
                c.dex.call_governance(key, validator, &settings),
                c.dex.call_governance(key, executor, &settings),
                c.dex.call_governance(key, validator, &safety),
                c.dex.call_governance(key, executor, &safety),
            ];
            assert!(replies.iter().all(Result::is_err), "{replies:?}");
        }
        // A guardian withdraws only from its own DEX balance, which is empty.
        let own = Account {
            owner: key,
            subaccount: None,
        };
        let reply = c.withdraw(own, c.fake, 1_000, Some(alice()));
        assert!(
            matches!(reply, Err(WithdrawError::InsufficientDexBalance { .. })),
            "{reply:?}"
        );
        assert_eq!(c.event_count(), events);
        assert_eq!(c.balance(alice(), c.fake), 10_000);
    });
}

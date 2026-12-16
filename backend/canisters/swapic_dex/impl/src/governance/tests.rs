use candid::{Nat, Principal};
use futures::FutureExt;
use icrc_ledger_types::icrc1::transfer::TransferError;
use swapic_dex_api_canister::{
    Account as WireAccount, FeeTier as WireFeeTier, LedgerKind as WireLedgerKind, LimitsUpdate,
    PauseSwitch as WirePauseSwitch,
};
use swapic_dex_core::events::{EventKind, PauseBy, TokenFeeBy};
use swapic_dex_core::governance::Approval;
use swapic_dex_core::journal::ErrorText;
use swapic_dex_core::journal::FailCause;
use swapic_dex_core::types::{
    Account, Fee, FeeTier, LedgerKind, Limits, PauseState, TickSpacing, TokenPauseBy, TransferId,
};

use super::testkit::*;
use super::*;
use crate::custody::fail_commits;
use crate::guards::in_flight;
use crate::ledger::{CanisterInfoResult, LedgerOutcome};
use crate::state::config::{default_limits, MAX_FEE_TIERS};
use crate::testing::{ledger, user, LedgerCall, TestEnv, TestLedger, DEX, GOVERNANCE, GUARDIANS};

fn tier(fee: u32, tick_spacing: i32) -> SettingsAction {
    SettingsAction::AddFeeTier(WireFeeTier { fee, tick_spacing })
}

/// An approval of ledger `byte` that states `symbol`, `decimals` and `fee` and pins the code
/// and the controllers of an honest test ledger.
fn approve_token(byte: u8, symbol: &str, decimals: u8, fee: u128) -> SettingsAction {
    SettingsAction::ApproveToken {
        ledger: ledger(byte),
        symbol: symbol.to_owned(),
        decimals,
        fee: Nat::from(fee),
        ledger_kind: WireLedgerKind::Dfinity,
        ledger_module_hash: MODULE_HASH.to_vec(),
        ledger_controllers: controllers(),
    }
}

fn pause_token(byte: u8, paused: bool) -> SafetyAction {
    SafetyAction::SetTokenPaused {
        ledger: ledger(byte),
        paused,
    }
}

fn set_paused(swaps: Option<bool>, withdrawals: Option<bool>) -> SafetyAction {
    SafetyAction::SetPaused {
        swaps,
        add_liquidity: None,
        remove_liquidity: None,
        deposits: None,
        withdrawals,
    }
}

fn collect(byte: u8, amount: Option<u128>, to: Principal) -> TreasuryAction {
    TreasuryAction::CollectProtocolFees {
        token: ledger(byte),
        amount: amount.map(Nat::from),
        to: WireAccount {
            owner: to,
            subaccount: None,
        },
    }
}

/// Gives `token` `amount` of protocol fees in the stored books. No swap runs in these tests,
/// so the fees come under a protocol fee event.
fn give_protocol_fees(env: &TestEnv, token: TokenId, amount: u128) {
    let kind = EventKind::ProtocolFeeSet { divisor: 4 };
    change_books(env, kind, |overlay| {
        overlay.add_protocol_fees(token, amount).unwrap();
    });
}

/// Pauses `token` as custody does after a withdrawal answered InsufficientFunds.
fn self_pause(env: &TestEnv, token: TokenId) {
    let by = TokenPauseBy::Dex {
        transfer: TransferId(3),
    };
    let kind = EventKind::TokenPauseChanged {
        token,
        paused: true,
        by,
    };
    let row = token_row(token).with_pause(Some(by));
    change_books(env, kind, |overlay| overlay.set_token(token, row));
}

/// Every SNS method, called with one harmless action.
fn sns_calls(governance: &TestGovernance) -> Vec<Result<String, String>> {
    let done = |result: Result<(), String>| result.map(|()| String::new());
    vec![
        run(governance.validate_settings(vec![tier(400, 8)])),
        done(run(governance.execute_settings(vec![tier(400, 8)]))),
        run(governance.validate_safety(vec![set_paused(Some(true), None)])),
        done(run(
            governance.execute_safety(vec![set_paused(Some(true), None)])
        )),
        run(governance.validate_treasury(vec![collect(1, Some(1), user(5))])),
        done(run(governance.execute_treasury(vec![collect(
            1,
            Some(1),
            user(5),
        )]))),
    ]
}

#[test]
fn the_canister_governs_through_the_ic() {
    let _ = ic();
}

#[test]
fn validators_and_executors_refuse_every_caller_but_sns_governance() {
    let (governance, env, test) = setup();
    approve(&env, 1);
    let before = (log_len(), dump());
    for caller in [user(1), GUARDIANS[0], Principal::anonymous()] {
        env.set_caller(caller);
        let refused = format!("only SNS governance ({GOVERNANCE}) may call this method");
        for result in sns_calls(&governance) {
            assert_eq!(result, Err(refused.clone()));
        }
    }
    assert_eq!((log_len(), dump()), before);
    assert!(test.calls().is_empty());
}

/// Uniswap's UniswapV3Factory `enableFeeAmount` "fails if caller is not owner"; the SNS is
/// the owner here.
#[test]
fn enable_fee_amount_fails_if_caller_is_not_owner() {
    let (governance, env, _) = setup();
    env.set_caller(user(1));
    assert!(run(governance.execute_settings(vec![tier(100, 2)])).is_err());
    assert!(!config_has_tier(100));
    env.set_caller(GOVERNANCE);
    assert_eq!(run(governance.execute_settings(vec![tier(100, 2)])), Ok(()));
    assert!(config_has_tier(100));
}

fn config_has_tier(pips: u32) -> bool {
    read_state(|state| state.store.config().fee_tier(pips).is_some())
}

#[test]
fn a_proposal_lists_one_to_twenty_actions() {
    let (governance, _, _) = setup();
    assert_eq!(
        run(governance.validate_settings(Vec::new())),
        Err("the proposal lists no action".to_owned())
    );
    let fees = |count| {
        (0..count)
            .map(|index| SettingsAction::SetProtocolFee {
                divisor: if index % 2 == 0 { 5 } else { 6 },
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        run(governance.execute_settings(fees(21))),
        Err("the proposal lists 21 actions; at most 20 are allowed".to_owned())
    );
    let start = log_len();
    assert_eq!(run(governance.execute_settings(fees(20))), Ok(()));
    assert_eq!(log_len() - start, 20);
}

#[test]
fn a_validator_changes_nothing_and_returns_the_text_voters_read() {
    let (governance, _, test) = setup();
    let before = (log_len(), dump());
    let text = run(governance.validate_settings(vec![
        tier(400, 8),
        SettingsAction::SetProtocolFee { divisor: 6 },
    ]));
    assert_eq!(
        text,
        Ok(
            "1. Add tier 0.04% (400 pips), tick spacing 8.\n2. Protocol fee: off → 1/6 of every \
            swap fee (16.67%)."
                .to_owned()
        )
    );
    assert_eq!((log_len(), dump()), before);
    assert!(test.calls().is_empty());
}

#[test]
fn an_executor_commits_every_action_in_order_with_one_event_each() {
    let (governance, _, _) = setup();
    let start = log_len();
    let limits = LimitsUpdate {
        settle_batch: Some(30),
        ..LimitsUpdate::default()
    };
    let actions = vec![
        tier(400, 8),
        SettingsAction::SetLimits(limits),
        SettingsAction::SetProtocolFee { divisor: 6 },
    ];
    assert_eq!(run(governance.execute_settings(actions)), Ok(()));
    let tier = FeeTier {
        fee: Fee::new(400).unwrap(),
        tick_spacing: TickSpacing::new(8).unwrap(),
    };
    let limits = Limits {
        settle_batch: 30,
        ..default_limits()
    };
    assert_eq!(
        events_since(start),
        vec![
            EventKind::FeeTierAdded {
                fee: tier.fee,
                tick_spacing: tier.tick_spacing
            },
            EventKind::LimitsSet { limits },
            EventKind::ProtocolFeeSet { divisor: 6 },
        ]
    );
    let config = read_state(|state| state.store.config());
    assert_eq!(config.fee_tier(400), Some(tier));
    assert_eq!(config.limits, limits);
    assert_eq!(config.protocol_fee_divisor, 6);
    assert_log_rebuilds();
}

/// One refused action fails the whole list, before anything is written, and the refusal
/// names it. Each action sees the ones before it: the third finds the tier the second adds,
/// with another tick spacing.
#[test]
fn a_refused_action_fails_the_whole_list() {
    let (governance, _, _) = setup();
    let before = (log_len(), dump());
    let refused = run(governance.execute_settings(vec![
        SettingsAction::SetProtocolFee { divisor: 5 },
        tier(400, 8),
        tier(400, 16),
    ]));
    assert_eq!(
        refused,
        Err("action 3 of 3 (AddFeeTier): the tier of 400 pips exists".to_owned())
    );
    assert_eq!((log_len(), dump()), before);
}

/// The validator calls no ledger and shows what the proposal states and pins; the executor
/// reads the ledger and approves what it answered.
#[test]
fn approve_token_reads_the_ledger_only_in_the_executor() {
    let (governance, _, test) = setup();
    let action = || vec![approve_token(9, "ckUSDC", 6, 10_000)];
    let facts = honest_facts("ckUSDC", 6, 10_000);
    let approval = Approval {
        ledger: ledger(9),
        symbol: "ckUSDC".to_owned(),
        decimals: 6,
        fee: 10_000,
        ledger_kind: LedgerKind::Dfinity,
    };
    let stated = text::approve_token(&approval, &MODULE_HASH, &controllers());
    assert_eq!(
        run(governance.validate_settings(action())),
        Ok(format!("1. {stated}"))
    );
    assert!(test.calls().is_empty());
    let start = log_len();
    honest(&test, "ckUSDC", 6, 10_000);
    assert_eq!(run(governance.execute_settings(action())), Ok(()));
    assert_eq!(test.calls().len(), 6);
    let token = read_state(|state| state.store.token_by_ledger(&ledger(9))).unwrap();
    assert_eq!(
        events_since(start),
        vec![EventKind::TokenApproved {
            token,
            ledger: ledger(9),
            symbol: "ckUSDC".to_owned(),
            decimals: 6,
            fee: 10_000,
            minting_account: Some(minter()),
            ledger_kind: LedgerKind::Dfinity,
            ledger_controllers: facts.controllers.clone(),
            ledger_module_hash: facts.module_hash,
        }]
    );
    let row = token_row(token);
    assert_eq!(
        (row.minting_account, row.ledger_controllers, row.paused),
        (Some(minter()), facts.controllers, false)
    );
    assert_log_rebuilds();
}

#[test]
fn the_executor_checks_again_and_a_ledger_that_changed_fails_the_proposal() {
    let (governance, _, test) = setup();
    let action = || vec![approve_token(9, "ckUSDC", 6, 10_000)];
    assert!(run(governance.validate_settings(action())).is_ok());
    honest(&test, "ckUSDC", 6, 20_000);
    let before = (log_len(), dump());
    assert_eq!(
        run(governance.execute_settings(action())),
        Err("action 1 of 1 (ApproveToken): the ledger's fee is 20000, not 10000".to_owned())
    );
    assert_eq!((log_len(), dump()), before);
}

#[test]
fn checks_that_need_no_ledger_refuse_before_any_ledger_call() {
    let (governance, env, test) = setup();
    approve(&env, 1);
    assert_eq!(
        run(governance.validate_settings(vec![approve_token(1, "TKN", 8, 10)])),
        Err(format!(
            "action 1 of 1 (ApproveToken): the ledger {} is approved",
            ledger(1)
        ))
    );
    let long = "S".repeat(33);
    assert_eq!(
        run(governance.execute_settings(vec![tier(400, 8), approve_token(9, &long, 6, 1)])),
        Err(
            "action 2 of 2 (ApproveToken): the symbol has 33 bytes; at most 32 are allowed"
                .to_owned()
        )
    );
    // A later action that needs no ledger refuses before the ledger of an earlier one is read.
    assert_eq!(
        run(governance.validate_settings(vec![
            approve_token(9, "ckUSDC", 6, 1),
            SettingsAction::SetProtocolFee { divisor: 1 },
        ])),
        Err(
            "action 2 of 2 (SetProtocolFee): the protocol fee divisor must be 0 (off) or 4 to \
             10, not 1"
                .to_owned()
        )
    );
    assert!(test.calls().is_empty());
}

#[test]
fn a_ledger_read_that_fails_fails_the_approval() {
    let (governance, _, test) = setup();
    test.reply_canister_info(LedgerOutcome::Rejected {
        reject_code: None,
        message: ErrorText::new("out of cycles"),
    });
    honest(&test, "ckUSDC", 6, 10_000);
    let before = (log_len(), dump());
    assert_eq!(
        run(governance.execute_settings(vec![approve_token(9, "ckUSDC", 6, 10_000)])),
        Err(
            "action 1 of 1 (ApproveToken): canister_info: the call did not reach the canister \
             (reject code none): out of cycles"
                .to_owned()
        )
    );
    assert_eq!((log_len(), dump()), before);
}

/// A token approved earlier in the same list is read and refreshed by a later action.
#[test]
fn a_list_can_approve_a_token_and_refresh_it() {
    let (governance, _, test) = setup();
    honest(&test, "ckUSDC", 6, 10_000);
    test.reply_fee(LedgerOutcome::Ok(Nat::from(10_000u32)));
    let start = log_len();
    let actions = vec![
        approve_token(9, "ckUSDC", 6, 10_000),
        SettingsAction::RefreshTokenFee { ledger: ledger(9) },
    ];
    assert_eq!(run(governance.execute_settings(actions)), Ok(()));
    let kinds = events_since(start);
    assert!(matches!(kinds[0], EventKind::TokenApproved { .. }));
    assert!(matches!(
        kinds[1],
        EventKind::TokenFeeUpdated {
            old_fee: 10_000,
            new_fee: 10_000,
            by: TokenFeeBy::Sns,
            ..
        }
    ));
}

/// Only the actions that need a ledger read one; the others in the same list are planned on
/// what the proposal states.
#[test]
fn a_list_reads_only_for_the_actions_that_need_it() {
    let (governance, env, test) = setup();
    let token = approve(&env, 1);
    test.reply_fee(LedgerOutcome::Ok(Nat::from(25u8)));
    let start = log_len();
    let actions = vec![
        tier(100, 2),
        SettingsAction::RefreshTokenFee { ledger: ledger(1) },
        SettingsAction::SetProtocolFee { divisor: 4 },
    ];
    assert_eq!(run(governance.execute_settings(actions)), Ok(()));
    assert_eq!(test.calls().len(), 1);
    assert!(matches!(
        events_since(start).as_slice(),
        [
            EventKind::FeeTierAdded { .. },
            EventKind::TokenFeeUpdated { new_fee: 25, .. },
            EventKind::ProtocolFeeSet { divisor: 4 },
        ]
    ));
    assert_eq!(token_row(token).fee, 25);
}

#[test]
fn refresh_token_fee_stores_the_fee_read_even_when_unchanged() {
    let (governance, env, test) = setup();
    let token = approve(&env, 1);
    let refresh = || vec![SettingsAction::RefreshTokenFee { ledger: ledger(1) }];
    assert_eq!(
        run(governance.validate_settings(refresh())),
        Ok(
            "1. Read the fee of \"TKN\" from its ledger when the proposal executes, and store \
            it even when unchanged; the DEX has 10 (0.0000001 \"TKN\") now."
                .to_owned()
        )
    );
    assert!(test.calls().is_empty(), "the validator reads no fee");
    let start = log_len();
    for (fee, old_fee) in [(10u8, 10), (25, 10)] {
        test.reply_fee(LedgerOutcome::Ok(Nat::from(fee)));
        assert_eq!(run(governance.execute_settings(refresh())), Ok(()));
        assert_eq!(token_row(token).fee, u128::from(fee));
        assert_eq!(
            events_since(log_len() - 1),
            vec![EventKind::TokenFeeUpdated {
                token,
                old_fee,
                new_fee: u128::from(fee),
                by: TokenFeeBy::Sns,
            }]
        );
    }
    assert_eq!(log_len() - start, 2);
    test.reply_fee(lost());
    assert!(run(governance.execute_settings(refresh())).is_err());
    assert_eq!(token_row(token).fee, 25);
    assert_eq!(log_len() - start, 2);
    assert_log_rebuilds();
}

#[test]
fn an_unpause_stores_the_fee_the_ledger_has_now_and_then_resumes() {
    let (governance, env, test) = setup();
    let token = approve(&env, 1);
    self_pause(&env, token);
    assert_eq!(
        run(governance.validate_safety(vec![pause_token(1, false)])),
        Ok(
            "1. Unpause \"TKN\" (paused by the DEX itself when its ledger answered withdrawal 3 \
            with InsufficientFunds). When the proposal executes, the DEX first reads the fee of \
            \"TKN\" from its ledger and stores it if it changed; the DEX has 10 (0.0000001 \
            \"TKN\") now."
                .to_owned()
        )
    );
    assert!(test.calls().is_empty(), "the validator reads no fee");
    let start = log_len();
    test.reply_fee(LedgerOutcome::Ok(Nat::from(30u8)));
    assert_eq!(
        run(governance.execute_safety(vec![pause_token(1, false)])),
        Ok(())
    );
    assert_eq!(
        events_since(start),
        vec![
            EventKind::TokenFeeUpdated {
                token,
                old_fee: 10,
                new_fee: 30,
                by: TokenFeeBy::Sns,
            },
            EventKind::TokenPauseChanged {
                token,
                paused: false,
                by: TokenPauseBy::Sns,
            },
        ]
    );
    let row = token_row(token);
    assert_eq!((row.paused, row.paused_by, row.fee), (false, None, 30));
    assert_log_rebuilds();
}

#[test]
fn an_unpause_with_the_same_fee_writes_only_the_unpause() {
    let (governance, env, test) = setup();
    let token = approve(&env, 1);
    self_pause(&env, token);
    let start = log_len();
    test.reply_fee(LedgerOutcome::Ok(Nat::from(10u8)));
    assert_eq!(
        run(governance.execute_safety(vec![pause_token(1, false)])),
        Ok(())
    );
    assert_eq!(
        events_since(start),
        vec![EventKind::TokenPauseChanged {
            token,
            paused: false,
            by: TokenPauseBy::Sns,
        }]
    );
}

/// Without the fee the token stays paused: it would resume with a fee the ledger may refuse.
#[test]
fn an_unpause_whose_fee_read_fails_leaves_the_token_paused() {
    let (governance, env, test) = setup();
    let token = approve(&env, 1);
    self_pause(&env, token);
    let before = (log_len(), dump());
    test.reply_fee(lost());
    assert_eq!(
        run(governance.execute_safety(vec![pause_token(1, false)])),
        Err(
            "action 1 of 1 (SetTokenPaused): icrc1_fee: no reply before the wait ended \
             (reject code 6): Call deadline has expired."
                .to_owned()
        )
    );
    assert_eq!((log_len(), dump()), before);
    assert!(token_row(token).paused);
}

#[test]
fn an_sns_pause_records_the_sns_and_reads_no_ledger() {
    let (governance, env, test) = setup();
    let token = approve(&env, 1);
    let start = log_len();
    assert_eq!(
        run(governance.execute_safety(vec![pause_token(1, true)])),
        Ok(())
    );
    assert_eq!(
        events_since(start),
        vec![EventKind::TokenPauseChanged {
            token,
            paused: true,
            by: TokenPauseBy::Sns,
        }]
    );
    assert_eq!(token_row(token).paused_by, Some(TokenPauseBy::Sns));
    assert!(test.calls().is_empty());
}

#[test]
fn guardians_and_switches_change_in_one_proposal() {
    let (governance, _, _) = setup();
    let start = log_len();
    let guardians = vec![user(5)];
    let actions = vec![
        SafetyAction::SetGuardians {
            guardians: guardians.clone(),
        },
        set_paused(Some(true), None),
    ];
    assert_eq!(run(governance.execute_safety(actions)), Ok(()));
    let paused = PauseState {
        swaps: true,
        ..PauseState::default()
    };
    assert_eq!(
        events_since(start),
        vec![
            EventKind::GuardiansChanged { guardians },
            EventKind::PauseChanged {
                by: PauseBy::Sns,
                paused
            },
        ]
    );
}

#[test]
fn a_list_whose_first_commit_fails_is_refused_and_writes_nothing() {
    let (governance, _, _) = setup();
    let before = (log_len(), dump());
    fail_commits(0, 1);
    assert_eq!(
        run(governance.execute_settings(vec![SettingsAction::SetProtocolFee { divisor: 5 }])),
        Err("nothing was saved: Commit(LogFull)".to_owned())
    );
    assert_eq!((log_len(), dump()), before);
}

/// A later commit that fails traps, and the IC then rolls back the commits before it: the
/// list is saved whole or not at all.
#[test]
#[should_panic(expected = "trap should only be called inside canisters")]
fn a_list_whose_later_commit_fails_traps() {
    let (governance, _, _) = setup();
    fail_commits(1, 1);
    let _ = run(governance.execute_settings(vec![
        SettingsAction::SetProtocolFee { divisor: 5 },
        SettingsAction::SetProtocolFee { divisor: 6 },
    ]));
}

#[test]
fn a_collection_lands_the_amount_and_the_protocol_fees_pay_amount_and_fee() {
    let (governance, env, test) = setup();
    let token = approve(&env, 1);
    give_protocol_fees(&env, token, 1_000);
    assert_eq!(
        run(governance.validate_treasury(vec![collect(1, Some(400), user(5))])),
        Ok(format!(
            "1. Send 400 (0.000004 \"TKN\") of protocol fees to {}. The protocol fees of \"TKN\" \
             pay it plus the ledger fee 10 (0.0000001 \"TKN\").",
            user(5)
        ))
    );
    let start = log_len();
    test.reply_transfer(LedgerOutcome::Ok(Nat::from(7u8)));
    assert_eq!(
        run(governance.execute_treasury(vec![collect(1, Some(400), user(5))])),
        Ok(())
    );
    let to = Account::new(user(5), None);
    let kinds = events_since(start);
    let EventKind::ProtocolFeesCollected { transfer, .. } = kinds[0] else {
        panic!("ProtocolFeesCollected first: {kinds:?}");
    };
    assert_eq!(
        kinds,
        vec![
            EventKind::ProtocolFeesCollected {
                token,
                amount: 400,
                to,
                transfer,
                fee: 10
            },
            EventKind::TransferSettled {
                transfer,
                block_index: 7,
                duplicate: false
            },
        ]
    );
    assert_eq!(protocol_fees(token), 590);
    let calls = test.calls();
    let [LedgerCall::Transfer { arg, .. }] = calls.as_slice() else {
        panic!("one transfer expected: {calls:?}");
    };
    assert_eq!(
        (arg.amount.clone(), arg.fee.clone(), arg.to.owner),
        (Nat::from(400u16), Some(Nat::from(10u8)), user(5))
    );
    assert_log_rebuilds();
}

#[test]
fn collecting_everything_takes_the_protocol_fees_less_the_fee() {
    let (governance, env, test) = setup();
    let token = approve(&env, 1);
    give_protocol_fees(&env, token, 1_000);
    assert_eq!(
        run(governance.validate_treasury(vec![collect(1, None, user(5))])),
        Ok(format!(
            "1. Send all protocol fees of \"TKN\" to {}, less the ledger fee 10 (0.0000001 \
             \"TKN\"): 990 (0.0000099 \"TKN\") now.",
            user(5)
        ))
    );
    test.reply_transfer(LedgerOutcome::Ok(Nat::from(7u8)));
    assert_eq!(
        run(governance.execute_treasury(vec![collect(1, None, user(5))])),
        Ok(())
    );
    assert_eq!(protocol_fees(token), 0);
}

#[test]
fn a_collection_the_ledger_refuses_goes_back_into_the_protocol_fees() {
    let (governance, env, test) = setup();
    let token = approve(&env, 1);
    give_protocol_fees(&env, token, 1_000);
    test.reply_transfer(LedgerOutcome::LedgerError(TransferError::GenericError {
        error_code: Nat::from(1u8),
        message: "no".to_owned(),
    }));
    let start = log_len();
    assert_eq!(
        run(governance.execute_treasury(vec![collect(1, Some(400), user(5))])),
        Ok(())
    );
    assert_eq!(protocol_fees(token), 1_000);
    let kinds = events_since(start);
    assert!(
        matches!(
            kinds[1],
            EventKind::TransferFailed {
                cause: FailCause::Reply(_),
                ..
            }
        ),
        "{kinds:?}"
    );
    assert_log_rebuilds();
}

#[test]
fn a_collection_refused_for_its_fee_stores_the_new_fee_and_goes_back() {
    let (governance, env, test) = setup();
    let token = approve(&env, 1);
    give_protocol_fees(&env, token, 1_000);
    test.reply_transfer(LedgerOutcome::LedgerError(TransferError::BadFee {
        expected_fee: Nat::from(20u8),
    }));
    test.reply_fee(LedgerOutcome::Ok(Nat::from(20u8)));
    let start = log_len();
    assert_eq!(
        run(governance.execute_treasury(vec![collect(1, Some(400), user(5))])),
        Ok(())
    );
    assert_eq!(protocol_fees(token), 1_000);
    assert_eq!(token_row(token).fee, 20);
    assert!(events_since(start).iter().any(|kind| matches!(
        kind,
        EventKind::TransferFailed {
            cause: FailCause::FeeChanged { .. },
            ..
        }
    )));
}

#[test]
fn a_collection_respects_the_pauses_and_the_recipient_rules() {
    let (governance, env, _) = setup();
    let token = approve(&env, 1);
    give_protocol_fees(&env, token, 1_000);
    let refused = |action| run(governance.execute_treasury(vec![action]));
    assert_eq!(
        refused(collect(1, Some(400), DEX)),
        Err(
            "action 1 of 1 (CollectProtocolFees): the recipient is an account of the DEX"
                .to_owned()
        )
    );
    assert_eq!(
        refused(collect(1, Some(0), user(5))),
        Err("action 1 of 1 (CollectProtocolFees): the amount is 0".to_owned())
    );
    assert_eq!(
        run(governance.execute_safety(vec![set_paused(None, Some(true))])),
        Ok(())
    );
    assert_eq!(
        refused(collect(1, Some(400), user(5))),
        Err("action 1 of 1 (CollectProtocolFees): withdrawals are paused".to_owned())
    );
    assert_eq!(
        run(governance.execute_safety(vec![set_paused(None, Some(false))])),
        Ok(())
    );
    assert_eq!(
        run(governance.execute_safety(vec![pause_token(1, true)])),
        Ok(())
    );
    assert_eq!(
        refused(collect(1, Some(400), user(5))),
        Err("action 1 of 1 (CollectProtocolFees): the token is paused".to_owned())
    );
    assert_eq!(protocol_fees(token), 1_000);
}

/// SNS does not retry a failed proposal, so the caps on calls in flight never refuse a
/// collection: not while another treasury proposal waits for its ledger, not while user calls
/// fill the total. The collection still counts, and other callers see it in the total.
#[test]
fn the_in_flight_caps_never_refuse_sns_governance_but_count_its_calls() {
    let (governance, env, test) = setup();
    let token = approve(&env, 1);
    give_protocol_fees(&env, token, 1_000);
    let limits = LimitsUpdate {
        max_in_flight_per_caller: Some(1),
        max_in_flight_total: Some(2),
        ..LimitsUpdate::default()
    };
    assert_eq!(
        run(governance.execute_settings(vec![SettingsAction::SetLimits(limits)])),
        Ok(())
    );
    let limits = read_state(|state| state.store.config().limits);
    let earlier_proposal = InFlightGuard::new(GOVERNANCE, &limits).unwrap();
    let user_call = InFlightGuard::new(user(7), &limits).unwrap();
    assert_eq!(in_flight(&GOVERNANCE), (1, 2));

    let release = test.hold_transfer();
    let executor = governance.clone();
    let mut running = start(async move {
        executor
            .execute_treasury(vec![collect(1, Some(400), user(5))])
            .await
    });
    assert_eq!(running.poll(), None);
    assert_eq!(in_flight(&GOVERNANCE), (2, 3));
    assert_eq!(
        InFlightGuard::new(user(8), &limits).unwrap_err(),
        CommonError::TooManyInFlight
    );
    release.send(LedgerOutcome::Ok(Nat::from(3u8))).unwrap();
    assert_eq!(running.poll(), Some(Ok(())));
    assert_eq!(in_flight(&GOVERNANCE), (1, 2));
    assert_eq!(protocol_fees(token), 590);
    drop((earlier_proposal, user_call));
    assert_eq!(in_flight(&GOVERNANCE), (0, 0));
}

/// A treasury proposal counts every withdrawal it opens against the token's room: with room
/// for two transfers, three collections of one token are refused before anything is written.
#[test]
fn a_treasury_proposal_opens_no_more_transfers_than_its_token_has_room_for() {
    let (governance, env, test) = setup();
    let token = approve(&env, 1);
    let other = approve(&env, 2);
    give_protocol_fees(&env, token, 1_000);
    give_protocol_fees(&env, other, 1_000);
    let limits = LimitsUpdate {
        max_open_transfers_per_token: Some(2),
        ..LimitsUpdate::default()
    };
    assert_eq!(
        run(governance.execute_settings(vec![SettingsAction::SetLimits(limits)])),
        Ok(())
    );
    let before = (log_len(), dump());
    let three_of_one_token = vec![
        collect(1, Some(100), user(5)),
        collect(2, Some(100), user(5)),
        collect(1, Some(100), user(6)),
        collect(1, Some(100), user(7)),
    ];
    assert_eq!(
        run(governance.execute_treasury(three_of_one_token)),
        Err(format!(
            "the withdrawals cannot start now: {:?}",
            CommonError::TokenBusy { token: ledger(1) }
        ))
    );
    assert_eq!((log_len(), dump()), before);
    assert!(test.calls().is_empty());

    for block in 1..=3u8 {
        test.reply_transfer(LedgerOutcome::Ok(Nat::from(block)));
    }
    let two_of_one_token = vec![
        collect(1, Some(100), user(5)),
        collect(2, Some(100), user(5)),
        collect(1, Some(100), user(6)),
    ];
    assert_eq!(run(governance.execute_treasury(two_of_one_token)), Ok(()));
    assert_eq!(protocol_fees(token), 780);
    assert_eq!(protocol_fees(other), 890);
}

#[test]
fn a_collection_waits_while_the_token_has_no_room_for_another_transfer() {
    let (governance, env, test) = setup();
    let token = approve(&env, 1);
    give_protocol_fees(&env, token, 1_000);
    let limits = LimitsUpdate {
        max_open_transfers_per_token: Some(1),
        ..LimitsUpdate::default()
    };
    assert_eq!(
        run(governance.execute_settings(vec![SettingsAction::SetLimits(limits)])),
        Ok(())
    );
    let release = test.hold_transfer();
    let first = governance.clone();
    let mut running = start(async move {
        first
            .execute_treasury(vec![collect(1, Some(100), user(5))])
            .await
    });
    assert_eq!(running.poll(), None);
    assert_eq!(
        run(governance.execute_treasury(vec![collect(1, Some(100), user(6))])),
        Err(format!(
            "the withdrawals cannot start now: {:?}",
            CommonError::TokenBusy { token: ledger(1) }
        ))
    );
    release.send(LedgerOutcome::Ok(Nat::from(3u8))).unwrap();
    assert_eq!(running.poll(), Some(Ok(())));
    assert_eq!(protocol_fees(token), 890);
}

#[test]
fn a_guardian_pauses_switches_and_tokens_and_nothing_else() {
    let (governance, env, test) = setup();
    let token = approve(&env, 1);
    let start = log_len();
    env.set_caller(GUARDIANS[1]);
    let targets = vec![
        WirePauseTarget::Switch(WirePauseSwitch::Swaps),
        WirePauseTarget::Token(ledger(1)),
        WirePauseTarget::Switch(WirePauseSwitch::Deposits),
    ];
    let paused = WirePauseState {
        swaps: true,
        deposits: true,
        ..WirePauseState::default()
    };
    assert_eq!(governance.guardian_pause(targets.clone()), Ok(paused));
    assert_eq!(
        events_since(start),
        vec![
            EventKind::PauseChanged {
                by: PauseBy::Guardian,
                paused: PauseState {
                    swaps: true,
                    deposits: true,
                    ..PauseState::default()
                }
            },
            EventKind::TokenPauseChanged {
                token,
                paused: true,
                by: TokenPauseBy::Guardian,
            },
        ]
    );
    assert_eq!(token_row(token).paused_by, Some(TokenPauseBy::Guardian));
    // Pausing again changes nothing and writes nothing.
    let after = log_len();
    assert_eq!(governance.guardian_pause(targets), Ok(paused));
    assert_eq!(log_len(), after);
    assert!(test.calls().is_empty());
    assert_log_rebuilds();
}

#[test]
fn a_guardian_pause_is_refused_for_strangers_empty_lists_and_unknown_tokens() {
    let (governance, env, _) = setup();
    approve(&env, 1);
    let before = (log_len(), dump());
    let swaps = WirePauseTarget::Switch(WirePauseSwitch::Swaps);
    env.set_caller(stranger());
    assert_eq!(
        governance.guardian_pause(vec![swaps.clone()]),
        Err(GuardianError::NotGuardian)
    );
    env.set_caller(GOVERNANCE);
    assert_eq!(
        governance.guardian_pause(vec![swaps.clone()]),
        Err(GuardianError::NotGuardian)
    );
    env.set_caller(GUARDIANS[0]);
    assert_eq!(
        governance.guardian_pause(Vec::new()),
        Err(GuardianError::EmptyRequest)
    );
    assert_eq!(
        governance.guardian_pause(vec![swaps, WirePauseTarget::Token(ledger(4))]),
        Err(GuardianError::TokenNotApproved { token: ledger(4) })
    );
    assert_eq!((log_len(), dump()), before);
}

/// Finding C4: a guardian key can only pause. It cannot unpause a switch or a token, change a
/// setting, or move any tokens.
#[test]
fn finding_c4_guardian_cannot_unpause_or_move_funds() {
    let (governance, env, test) = setup();
    let token = approve(&env, 1);
    give_protocol_fees(&env, token, 1_000);
    env.set_caller(GUARDIANS[2]);
    let targets = vec![
        WirePauseTarget::Switch(WirePauseSwitch::Withdrawals),
        WirePauseTarget::Token(ledger(1)),
    ];
    assert!(governance.guardian_pause(targets).is_ok());
    let before = (log_len(), dump());
    for result in sns_calls(&governance) {
        assert!(result.is_err());
    }
    let unpause = vec![
        SafetyAction::SetTokenPaused {
            ledger: ledger(1),
            paused: false,
        },
        set_paused(None, Some(false)),
    ];
    assert!(run(governance.execute_safety(unpause)).is_err());
    assert!(run(governance.execute_treasury(vec![collect(1, None, GUARDIANS[2])])).is_err());
    assert_eq!((log_len(), dump()), before);
    assert!(token_row(token).paused);
    assert!(read_state(|state| state.store.config().paused.withdrawals));
    assert_eq!(protocol_fees(token), 1_000);
    assert!(test.calls().is_empty());
}

#[test]
#[should_panic(expected = "trap should only be called inside canisters")]
fn a_guardian_pause_that_cannot_be_saved_traps() {
    let (governance, env, _) = setup();
    env.set_caller(GUARDIANS[0]);
    fail_commits(0, 1);
    let _ = governance.guardian_pause(vec![WirePauseTarget::Switch(WirePauseSwitch::Swaps)]);
}

#[test]
fn every_refusal_reads_as_text() {
    let cases = [
        (Refusal::Caller("who".to_owned()), "who"),
        (Refusal::NoActions, "the proposal lists no action"),
        (
            Refusal::Busy(CommonError::TooManyInFlight),
            "the withdrawals cannot start now: TooManyInFlight",
        ),
        (
            Refusal::Unsaved(Unsaved::Step(Box::new(Problem::NotRead))),
            "nothing was saved: Step(NotRead)",
        ),
    ];
    for (refusal, text) in cases {
        assert_eq!(refusal.text(), text);
    }
}

/// An executor that ran replies with no value; a refused one rejects. Outside a canister both
/// system calls panic with their names.
#[test]
#[should_panic(expected = "msg_reply_data_append should only be called inside canisters")]
fn an_executor_that_ran_replies() {
    reply(Ok(()));
}

#[test]
#[should_panic(expected = "msg_reject should only be called inside canisters")]
fn a_refused_executor_rejects() {
    reply(Err("refused".to_owned()));
}

#[test]
fn a_symbol_mismatch_fails_with_both_symbols() {
    let (governance, _, test) = setup();
    honest(&test, "ckUSDT", 6, 10_000);
    assert_eq!(
        run(governance.execute_settings(vec![approve_token(9, "ckUSDC", 6, 10_000)])),
        Err(
            "action 1 of 1 (ApproveToken): the ledger's symbol is \"ckUSDT\", not \"ckUSDC\""
                .to_owned()
        )
    );
}

/// The race of the fix round: a guardian pauses a token during the vote on [pause it, new
/// guardians]. The executor skips the pause, writes no event for it, and still changes the
/// guardians. The validator, which sees the state at submission, still refuses the pause.
#[test]
fn an_executor_skips_a_token_pause_a_guardian_made_during_the_vote() {
    let (governance, env, test) = setup();
    let token = approve(&env, 1);
    let actions = vec![
        pause_token(1, true),
        SafetyAction::SetGuardians {
            guardians: vec![user(5)],
        },
    ];
    assert!(run(governance.validate_safety(actions.clone())).is_ok());
    env.set_caller(GUARDIANS[0]);
    assert!(governance
        .guardian_pause(vec![WirePauseTarget::Token(ledger(1))])
        .is_ok());
    env.set_caller(GOVERNANCE);
    let start = log_len();
    assert_eq!(run(governance.execute_safety(actions.clone())), Ok(()));
    assert_eq!(
        events_since(start),
        vec![EventKind::GuardiansChanged {
            guardians: vec![user(5)]
        }]
    );
    assert_eq!(token_row(token).paused_by, Some(TokenPauseBy::Guardian));
    assert_eq!(
        run(governance.validate_safety(actions)),
        Err("action 1 of 2 (SetTokenPaused): the token is already paused".to_owned())
    );
    assert!(test.calls().is_empty());
    assert_log_rebuilds();
}

/// An unpause that finds its token running is skipped: no event, and no fee read. The rest of
/// the list runs.
#[test]
fn an_executor_skips_an_unpause_of_a_running_token_and_reads_no_fee() {
    let (governance, env, test) = setup();
    let token = approve(&env, 1);
    self_pause(&env, token);
    let actions = vec![pause_token(1, false), set_paused(Some(true), None)];
    assert!(run(governance.validate_safety(actions.clone())).is_ok());
    // Another proposal unpauses the token first.
    test.reply_fee(LedgerOutcome::Ok(Nat::from(10u8)));
    assert_eq!(
        run(governance.execute_safety(vec![pause_token(1, false)])),
        Ok(())
    );
    let (calls, start) = (test.calls().len(), log_len());
    assert_eq!(run(governance.execute_safety(actions)), Ok(()));
    assert_eq!(test.calls().len(), calls);
    assert_eq!(
        events_since(start),
        vec![EventKind::PauseChanged {
            by: PauseBy::Sns,
            paused: PauseState {
                swaps: true,
                ..PauseState::default()
            }
        }]
    );
    assert_eq!(token_row(token).paused_by, None);
}

/// A tier added meanwhile with the same tick spacing is skipped, even when the DEX has the
/// most tiers. The same fee with another spacing is a real conflict and fails the list.
#[test]
fn an_executor_skips_a_fee_tier_added_meanwhile_but_not_one_with_another_spacing() {
    let (governance, _, _) = setup();
    assert_eq!(run(governance.execute_settings(vec![tier(400, 8)])), Ok(()));
    let start = log_len();
    let actions = vec![tier(400, 8), SettingsAction::SetProtocolFee { divisor: 5 }];
    assert_eq!(run(governance.execute_settings(actions)), Ok(()));
    assert_eq!(
        events_since(start),
        vec![EventKind::ProtocolFeeSet { divisor: 5 }]
    );
    let exists = "action 1 of 1 (AddFeeTier): the tier of 400 pips exists".to_owned();
    assert_eq!(
        run(governance.execute_settings(vec![tier(400, 16)])),
        Err(exists.clone())
    );
    assert_eq!(
        run(governance.validate_settings(vec![tier(400, 8)])),
        Err(exists)
    );

    let count = read_state(|state| state.store.config().fee_tiers.len());
    let fill: Vec<SettingsAction> = (401..)
        .take(MAX_FEE_TIERS - count)
        .map(|fee| tier(fee, 8))
        .collect();
    assert_eq!(run(governance.execute_settings(fill)), Ok(()));
    let start = log_len();
    assert_eq!(run(governance.execute_settings(vec![tier(400, 8)])), Ok(()));
    assert_eq!(log_len(), start);
    assert_eq!(
        run(governance.execute_settings(vec![tier(999, 8)])),
        Err("action 1 of 1 (AddFeeTier): the DEX has 16 fee tiers, the most".to_owned())
    );
}

/// An approval of a ledger approved meanwhile with the same symbol, decimals, fee and kind is
/// skipped without reading the ledger. Approved with other facts, it is a real conflict.
#[test]
fn an_executor_skips_an_approval_made_meanwhile_with_the_same_facts() {
    let (governance, _, test) = setup();
    honest(&test, "ckUSDC", 6, 10_000);
    let approval = approve_token(9, "ckUSDC", 6, 10_000);
    assert_eq!(
        run(governance.execute_settings(vec![approval.clone()])),
        Ok(())
    );
    let (calls, start) = (test.calls().len(), log_len());
    let actions = vec![approval, SettingsAction::SetProtocolFee { divisor: 5 }];
    assert_eq!(run(governance.execute_settings(actions)), Ok(()));
    assert_eq!(
        events_since(start),
        vec![EventKind::ProtocolFeeSet { divisor: 5 }]
    );
    let other_fee = approve_token(9, "ckUSDC", 6, 20_000);
    assert_eq!(
        run(governance.execute_settings(vec![other_fee])),
        Err(format!(
            "action 1 of 1 (ApproveToken): the ledger {} is approved",
            ledger(9)
        ))
    );
    assert_eq!(test.calls().len(), calls);
}

/// A guardian pauses a token while the executor waits for another token's fee. The plan after
/// the reads finds the pause done and skips it.
#[test]
fn a_pause_done_while_the_executor_reads_is_skipped() {
    let (governance, env, test) = setup();
    let first = approve(&env, 1);
    let second = approve(&env, 2);
    self_pause(&env, second);
    let actions = vec![pause_token(1, true), pause_token(2, false)];
    let release = test.hold_fee();
    let executor = governance.clone();
    let mut running = start(async move { executor.execute_safety(actions).await });
    assert_eq!(running.poll(), None);
    env.set_caller(GUARDIANS[0]);
    assert!(governance
        .guardian_pause(vec![WirePauseTarget::Token(ledger(1))])
        .is_ok());
    env.set_caller(GOVERNANCE);
    let after_guardian = log_len();
    release.send(LedgerOutcome::Ok(Nat::from(10u8))).unwrap();
    assert_eq!(running.poll(), Some(Ok(())));
    assert_eq!(
        events_since(after_guardian),
        vec![EventKind::TokenPauseChanged {
            token: second,
            paused: false,
            by: TokenPauseBy::Sns
        }]
    );
    assert_eq!(token_row(first).paused_by, Some(TokenPauseBy::Guardian));
}

/// The ledgers whose fee the executor read, in order.
fn fee_reads(test: &TestLedger) -> Vec<Principal> {
    test.calls()
        .into_iter()
        .filter_map(|call| match call {
            LedgerCall::Fee { ledger, .. } => Some(ledger),
            _ => None,
        })
        .collect()
}

/// Why a proposal fails when an action skipped before the reads needs the read it skipped.
fn changed_during_reads(action: &str, count: usize) -> String {
    format!(
        "action 1 of {count} ({action}): the token changed while the DEX waited for a ledger; \
         propose again"
    )
}

/// The race of fix round 2: a guardian pauses the first token during the vote on [pause it,
/// unpause the second], so the plan before the reads skips the pause, and the executor waits
/// for the second token's fee. Meanwhile another proposal unpauses the first token. The plan
/// after the reads checks the pause again, finds it no longer done, and pauses the token:
/// the proposal said pause.
#[test]
fn a_pause_skipped_before_the_reads_runs_when_the_token_was_unpaused_during_them() {
    let (governance, env, test) = setup();
    let first = approve(&env, 1);
    let second = approve(&env, 2);
    self_pause(&env, second);
    env.set_caller(GUARDIANS[0]);
    assert!(governance
        .guardian_pause(vec![WirePauseTarget::Token(ledger(1))])
        .is_ok());
    env.set_caller(GOVERNANCE);
    let actions = vec![pause_token(1, true), pause_token(2, false)];
    let release = test.hold_fee();
    let executor = governance.clone();
    let mut running = start(async move { executor.execute_safety(actions).await });
    assert_eq!(running.poll(), None);
    test.reply_fee(LedgerOutcome::Ok(Nat::from(10u8)));
    assert_eq!(
        run(governance.execute_safety(vec![pause_token(1, false)])),
        Ok(())
    );
    assert_eq!(token_row(first).paused_by, None);
    let after_unpause = log_len();
    release.send(LedgerOutcome::Ok(Nat::from(10u8))).unwrap();
    assert_eq!(running.poll(), Some(Ok(())));
    let by = TokenPauseBy::Sns;
    assert_eq!(
        events_since(after_unpause),
        vec![
            EventKind::TokenPauseChanged {
                token: first,
                paused: true,
                by
            },
            EventKind::TokenPauseChanged {
                token: second,
                paused: false,
                by
            },
        ]
    );
    assert_eq!(token_row(first).paused_by, Some(by));
    assert_eq!(token_row(second).paused_by, None);
    assert_log_rebuilds();
}

/// An unpause skipped before the reads, because its token ran, is checked again after them. A
/// guardian paused the token while the executor waited for another token's fee, so the
/// unpause is no longer done, and the fee it needs was never read: the proposal fails, writes
/// nothing, and can be made again. The guardian's pause stands.
#[test]
fn an_unpause_skipped_before_the_reads_fails_when_the_token_was_paused_during_them() {
    let (governance, env, test) = setup();
    let first = approve(&env, 1);
    let second = approve(&env, 2);
    self_pause(&env, second);
    let actions = vec![pause_token(1, false), pause_token(2, false)];
    let release = test.hold_fee();
    let executor = governance.clone();
    let mut running = start(async move { executor.execute_safety(actions).await });
    assert_eq!(running.poll(), None);
    env.set_caller(GUARDIANS[0]);
    assert!(governance
        .guardian_pause(vec![WirePauseTarget::Token(ledger(1))])
        .is_ok());
    env.set_caller(GOVERNANCE);
    let before = (log_len(), dump());
    release.send(LedgerOutcome::Ok(Nat::from(10u8))).unwrap();
    assert_eq!(
        running.poll(),
        Some(Err(changed_during_reads("SetTokenPaused", 2)))
    );
    assert_eq!((log_len(), dump()), before);
    assert_eq!(token_row(first).paused_by, Some(TokenPauseBy::Guardian));
    assert!(token_row(second).paused);
    assert_eq!(fee_reads(&test), vec![ledger(2)]);
}

/// An approval skipped before the reads, because the same approval was made meanwhile, is
/// checked again after them. A fee refresh changed the token's fee while the executor waited
/// for another token's fee, so the approval no longer matches the token, and its ledger was
/// never read: the proposal fails and writes nothing.
#[test]
fn an_approval_skipped_before_the_reads_fails_when_a_fee_refresh_changed_the_token_during_them() {
    let (governance, env, test) = setup();
    honest(&test, "ckUSDC", 6, 10_000);
    let approval = approve_token(9, "ckUSDC", 6, 10_000);
    assert_eq!(
        run(governance.execute_settings(vec![approval.clone()])),
        Ok(())
    );
    approve(&env, 2);
    let refresh = |byte| SettingsAction::RefreshTokenFee {
        ledger: ledger(byte),
    };
    let actions = vec![approval, refresh(2)];
    let release = test.hold_fee();
    let executor = governance.clone();
    let mut running = start(async move { executor.execute_settings(actions).await });
    assert_eq!(running.poll(), None);
    test.reply_fee(LedgerOutcome::Ok(Nat::from(20_000u32)));
    assert_eq!(run(governance.execute_settings(vec![refresh(9)])), Ok(()));
    let before = (log_len(), dump());
    release.send(LedgerOutcome::Ok(Nat::from(10u8))).unwrap();
    assert_eq!(
        running.poll(),
        Some(Err(changed_during_reads("ApproveToken", 2)))
    );
    assert_eq!((log_len(), dump()), before);
}

/// A proposal whose own symbol holds a hidden character is refused before the DEX calls the
/// ledger, by the validator and the executor, and the refusal blames the proposal: the ledger
/// was never asked.
#[test]
fn a_hidden_character_in_the_proposals_own_symbol_is_refused_as_the_proposals() {
    let (governance, _, test) = setup();
    for (symbol, code) in [
        ("X\n2. Pause swaps", "U+000A"),
        ("ck\u{202E}CDSU", "U+202E"),
    ] {
        let refusal = format!(
            "action 1 of 1 (ApproveToken): the proposal's symbol holds the hidden character \
             {code}"
        );
        let action = approve_token(9, symbol, 6, 10_000);
        assert_eq!(
            run(governance.validate_settings(vec![action.clone()])),
            Err(refusal.clone())
        );
        assert_eq!(run(governance.execute_settings(vec![action])), Err(refusal));
    }
    assert!(test.calls().is_empty());
}

/// A symbol with a newline would add a fake numbered line to the text voters read, and a bidi
/// override would turn the text around. The validator reads no ledger, so it shows the
/// symbol the proposal states; the executor refuses a ledger that answers one.
#[test]
fn a_ledger_symbol_cannot_add_a_line_or_turn_the_voter_text_around() {
    let (governance, _, test) = setup();
    for (symbol, code) in [
        ("X\n2. Pause swaps", "U+000A"),
        ("ck\u{202E}CDSU", "U+202E"),
    ] {
        let refusal = format!(
            "action 1 of 1 (ApproveToken): the ledger's symbol holds the hidden character \
             {code}"
        );
        let text = run(governance.validate_settings(vec![approve_token(9, "X", 6, 10_000)]));
        assert!(text.unwrap().starts_with("1. Approve \"X\" (ledger "));
        honest(&test, symbol, 6, 10_000);
        assert_eq!(
            run(governance.execute_settings(vec![approve_token(9, "X", 6, 10_000)])),
            Err(refusal)
        );
    }
    assert_eq!(
        read_state(|state| state.store.token_by_ledger(&ledger(9))),
        None
    );
}

/// What the validator answers for an action, the only one of its list, that would change
/// nothing.
fn changes_nothing(action: &str) -> String {
    format!("action 1 of 1 ({action}): it changes nothing: the DEX already has every value it sets")
}

/// An action that would change nothing is refused by the validator and skipped by the
/// executor, with no event: limits and a protocol fee the DEX has, switches set to the state
/// they have, and the guardians it has, in any order.
#[test]
fn an_action_that_changes_nothing_is_refused_by_the_validator_and_skipped_by_the_executor() {
    let (governance, _, _) = setup();
    let same_limits = SettingsAction::SetLimits(LimitsUpdate {
        settle_batch: Some(default_limits().settle_batch),
        ..LimitsUpdate::default()
    });
    let same_fee = SettingsAction::SetProtocolFee { divisor: 0 };
    for (name, action) in [("SetLimits", same_limits), ("SetProtocolFee", same_fee)] {
        assert_eq!(
            run(governance.validate_settings(vec![action.clone()])),
            Err(changes_nothing(name))
        );
        let before = (log_len(), dump());
        assert_eq!(run(governance.execute_settings(vec![action])), Ok(()));
        assert_eq!((log_len(), dump()), before);
    }
    let mut reordered = GUARDIANS.to_vec();
    reordered.reverse();
    let same_guardians = SafetyAction::SetGuardians {
        guardians: reordered,
    };
    let same_switches = set_paused(Some(false), Some(false));
    for (name, action) in [
        ("SetPaused", same_switches),
        ("SetGuardians", same_guardians),
    ] {
        assert_eq!(
            run(governance.validate_safety(vec![action.clone()])),
            Err(changes_nothing(name))
        );
        let before = (log_len(), dump());
        assert_eq!(run(governance.execute_safety(vec![action])), Ok(()));
        assert_eq!((log_len(), dump()), before);
    }
}

/// A guardian pauses swaps during the vote on [pause swaps, new guardians]. The executor skips
/// the switches, which already have that state, writes no event for them, and still changes
/// the guardians.
#[test]
fn switches_a_guardian_paused_during_the_vote_are_skipped_and_the_rest_runs() {
    let (governance, env, _) = setup();
    let actions = vec![
        set_paused(Some(true), None),
        SafetyAction::SetGuardians {
            guardians: vec![user(5)],
        },
    ];
    assert!(run(governance.validate_safety(actions.clone())).is_ok());
    env.set_caller(GUARDIANS[0]);
    let swaps = vec![WirePauseTarget::Switch(WirePauseSwitch::Swaps)];
    assert!(governance.guardian_pause(swaps).is_ok());
    env.set_caller(GOVERNANCE);
    let start = log_len();
    assert_eq!(run(governance.execute_safety(actions)), Ok(()));
    assert_eq!(
        events_since(start),
        vec![EventKind::GuardiansChanged {
            guardians: vec![user(5)]
        }]
    );
    assert!(read_state(|state| state.store.config().paused.swaps));
    assert_log_rebuilds();
}

/// A SetPaused text shows every switch the payload sets as old to new, even one that already
/// has that value, and only a switch the payload leaves as unchanged: the executor writes
/// every switch the payload sets. So a payload that forces withdrawals to running reads apart
/// from one that leaves them, and after a guardian key pauses withdrawals during the vote the
/// first sets them running again, as its text said, while the second keeps the pause.
#[test]
fn fix_set_paused_text_shows_every_forced_switch() {
    let (governance, env, _) = setup();
    let pause_deposits = |withdrawals| SafetyAction::SetPaused {
        swaps: None,
        add_liquidity: None,
        remove_liquidity: None,
        deposits: Some(true),
        withdrawals,
    };
    let forced = vec![pause_deposits(Some(false))];
    let left = vec![pause_deposits(None)];
    let unchanged = "swaps: unchanged (running); add_liquidity: unchanged (running); \
                     remove_liquidity: unchanged (running); deposits: running → paused";
    assert_eq!(
        run(governance.validate_safety(forced.clone())),
        Ok(format!(
            "1. Set the pause switches. {unchanged}; withdrawals: running → running."
        ))
    );
    assert_eq!(
        run(governance.validate_safety(left.clone())),
        Ok(format!(
            "1. Set the pause switches. {unchanged}; withdrawals: unchanged (running)."
        ))
    );

    env.set_caller(GUARDIANS[0]);
    let withdrawals = vec![WirePauseTarget::Switch(WirePauseSwitch::Withdrawals)];
    assert!(governance.guardian_pause(withdrawals).is_ok());
    env.set_caller(GOVERNANCE);
    let paused = || read_state(|state| state.store.config().paused);
    assert_eq!(run(governance.execute_safety(left)), Ok(()));
    assert!(paused().deposits && paused().withdrawals);
    assert_eq!(run(governance.execute_safety(forced)), Ok(()));
    assert!(paused().deposits && !paused().withdrawals);
    assert_log_rebuilds();
}

/// The symbol always stands in quotes, so it cannot write a statement that reads as the
/// DEX's own: a symbol "OK. Kind: DFINITY ledger code" cannot add a second kind before the
/// true one.
#[test]
fn fix_approve_token_text_quotes_the_symbol() {
    let (governance, _, test) = setup();
    let approval = |byte, symbol: &str| {
        vec![SettingsAction::ApproveToken {
            ledger: ledger(byte),
            symbol: symbol.to_owned(),
            decimals: 8,
            fee: Nat::from(10u8),
            ledger_kind: WireLedgerKind::Other,
            ledger_module_hash: MODULE_HASH.to_vec(),
            ledger_controllers: controllers(),
        }]
    };
    let symbol = "OK. Kind: DFINITY ledger code";
    let text = run(governance.validate_settings(approval(8, symbol))).unwrap();
    let quoted = r#""OK\. Kind\: DFINITY ledger code""#;
    assert!(
        text.starts_with(&format!("1. Approve {quoted} (ledger ")),
        "{text}"
    );
    assert_eq!(text.matches(quoted).count(), 3, "{text}");
    assert_eq!(text.matches("Kind: ").count(), 1, "{text}");
    assert!(text.contains("Kind: custom ledger."), "{text}");
    assert!(test.calls().is_empty());
}

/// A symbol that markdown would read as emphasis, a link and a heading.
const HOSTILE: &str = "**x** [y](z) # h";
/// `HOSTILE` as voter texts show it: in quotes, every ASCII punctuation character after a
/// backslash, so markdown shows it as written and starts nothing.
const HOSTILE_SHOWN: &str = r#""\*\*x\*\* \[y\]\(z\) \# h""#;

/// Asserts that `text` shows the hostile symbol `count` times, and only escaped.
fn assert_inert(text: &str, count: usize) {
    assert_eq!(text.matches(HOSTILE_SHOWN).count(), count, "{text}");
    for mark in [HOSTILE, "**", "](", " # "] {
        assert!(!text.contains(mark), "{mark} in {text}");
    }
}

/// Approves ledger `byte` with the hostile symbol through a proposal, as voters would.
fn approve_hostile(governance: &TestGovernance, test: &TestLedger, byte: u8) -> TokenId {
    honest(test, HOSTILE, 8, 10);
    let approval = vec![approve_token(byte, HOSTILE, 8, 10)];
    assert_eq!(run(governance.execute_settings(approval)), Ok(()));
    read_state(|state| state.store.token_by_ledger(&ledger(byte))).unwrap()
}

#[test]
fn fix_voter_texts_escape_markdown_in_approve_token() {
    let (governance, _, _) = setup();
    let approval = vec![approve_token(1, HOSTILE, 8, 10)];
    let text = run(governance.validate_settings(approval)).unwrap();
    assert_inert(&text, 3);
}

#[test]
fn fix_voter_texts_escape_markdown_in_refresh_token_fee() {
    let (governance, _, test) = setup();
    approve_hostile(&governance, &test, 1);
    let refresh = vec![SettingsAction::RefreshTokenFee { ledger: ledger(1) }];
    assert_inert(&run(governance.validate_settings(refresh)).unwrap(), 2);
}

#[test]
fn fix_voter_texts_escape_markdown_in_pause_token() {
    let (governance, _, test) = setup();
    approve_hostile(&governance, &test, 1);
    let pause = vec![pause_token(1, true)];
    assert_inert(&run(governance.validate_safety(pause)).unwrap(), 2);
}

#[test]
fn fix_voter_texts_escape_markdown_in_unpause_token() {
    let (governance, env, test) = setup();
    let token = approve_hostile(&governance, &test, 1);
    self_pause(&env, token);
    let unpause = vec![pause_token(1, false)];
    assert_inert(&run(governance.validate_safety(unpause)).unwrap(), 3);
}

#[test]
fn fix_voter_texts_escape_markdown_in_collect_protocol_fees() {
    let (governance, env, test) = setup();
    let token = approve_hostile(&governance, &test, 1);
    give_protocol_fees(&env, token, 1_000);
    for amount in [Some(400), None] {
        let collection = vec![collect(1, amount, user(5))];
        assert_inert(&run(governance.validate_treasury(collection)).unwrap(), 3);
    }
}

/// Refusals are plain text: the SNS shows a refused validation's text to the proposer and a
/// failed execution's text as the proposal's failure reason, both as written. So a ledger's
/// symbol and its reject messages show there with their hidden characters escaped, and
/// without the markdown escape of voter texts, which would show as stray backslashes.
#[test]
fn fix_refusals_show_ledger_texts_plain() {
    let (governance, _, test) = setup();
    honest(&test, HOSTILE, 8, 10);
    let refusal = run(governance.execute_settings(vec![approve_token(1, "TKN", 8, 10)]));
    assert_eq!(
        refusal,
        Err(format!(
            "action 1 of 1 (ApproveToken): the ledger's symbol is \"{HOSTILE}\", not \"TKN\""
        ))
    );
    honest(&test, "TKN", 8, 10);
    let refusal = run(governance.execute_settings(vec![approve_token(1, HOSTILE, 8, 10)]));
    assert_eq!(
        refusal,
        Err(format!(
            "action 1 of 1 (ApproveToken): the ledger's symbol is \"TKN\", not \"{HOSTILE}\""
        ))
    );

    test.reply_metadata(LedgerOutcome::CalleeFailed {
        reject_code: 5,
        message: ErrorText::new(HOSTILE),
    });
    honest(&test, "TKN", 8, 10);
    let refusal = run(governance.execute_settings(vec![approve_token(1, "TKN", 8, 10)]));
    assert_eq!(
        refusal,
        Err(format!(
            "action 1 of 1 (ApproveToken): icrc1_metadata: the canister failed the call \
             (reject code 5): {HOSTILE}"
        ))
    );
}

/// An approval pins the module hash and the controllers voters reviewed. The validator reads
/// no ledger; the executor refuses a ledger that has others: nothing is approved and no event
/// is written.
#[test]
fn fix_approve_token_refuses_changed_ledger_code_or_controllers() {
    let (governance, _, test) = setup();
    let names = ["ICRC-1", "ICRC-2", "ICRC-3"];
    let ledger_with = |module_hash: [u8; 32], controllers: Vec<Principal>| CanisterInfoResult {
        module_hash: Some(module_hash.to_vec()),
        controllers,
        ..canister_info(None)
    };
    let refused = |text: String| format!("action 1 of 1 (ApproveToken): {text}");
    let other_code = || {
        refused(format!(
            "the ledger's module hash is {}, not {}",
            "cd".repeat(32),
            "ab".repeat(32)
        ))
    };
    let start = (log_len(), dump());
    let shown = run(governance.validate_settings(vec![approve_token(1, "TKN", 8, 10)])).unwrap();
    assert!(shown.contains("has exactly these controllers and this module hash"));
    assert!(test.calls().is_empty(), "the validator reads no ledger");
    let more = vec![user(0xC1), user(0xC2), stranger()];
    answers(
        &test,
        ("TKN", 8, 10),
        &names,
        ledger_with([0xCD; 32], controllers()),
    );
    assert_eq!(
        run(governance.execute_settings(vec![approve_token(1, "TKN", 8, 10)])),
        Err(other_code())
    );
    // A controller was added before the executor read the ledger.
    answers(
        &test,
        ("TKN", 8, 10),
        &names,
        ledger_with(MODULE_HASH, more.clone()),
    );
    assert_eq!(
        run(governance.execute_settings(vec![approve_token(1, "TKN", 8, 10)])),
        Err(refused(format!(
            "the ledger's controllers are {}, not {}",
            text::principals(&more),
            text::principals(&controllers())
        )))
    );
    assert_eq!((log_len(), dump()), start);

    // The same controllers in another order are the ones pinned.
    let reversed: Vec<Principal> = controllers().into_iter().rev().collect();
    answers(
        &test,
        ("TKN", 8, 10),
        &names,
        ledger_with(MODULE_HASH, reversed.clone()),
    );
    assert_eq!(
        run(governance.execute_settings(vec![approve_token(1, "TKN", 8, 10)])),
        Ok(())
    );
    let token = read_state(|state| state.store.token_by_ledger(&ledger(1))).unwrap();
    let row = token_row(token);
    assert_eq!(
        (row.ledger_module_hash, row.ledger_controllers),
        (Some(MODULE_HASH), reversed)
    );
    assert_log_rebuilds();
}

/// Stores `fee` for `token` as custody does when a ledger answered BadFee.
fn custody_stores_fee(env: &TestEnv, token: TokenId, fee: u128) {
    let mut row = token_row(token);
    let kind = EventKind::TokenFeeUpdated {
        token,
        old_fee: row.fee,
        new_fee: fee,
        by: TokenFeeBy::Dex,
    };
    row.fee = fee;
    change_books(env, kind, |overlay| overlay.set_token(token, row));
}

/// Custody stores a fee it learned from the ledger while the DEX waits for the fee a proposal
/// reads, and the read then answers 20, an older fee. The DEX holds a fee the read did not
/// see, so the executor keeps it: a refresh writes nothing, and an unpause resumes the token
/// with the newer fee. No validator reads a fee: the safety validator answers at once with
/// the fee the DEX holds.
#[test]
fn fix_refresh_token_fee_keeps_a_newer_fee() {
    let (governance, env, test) = setup();
    let token = approve(&env, 1);
    let refresh = || vec![SettingsAction::RefreshTokenFee { ledger: ledger(1) }];

    let release = test.hold_fee();
    let executor = governance.clone();
    let mut running = start(async move { executor.execute_settings(refresh()).await });
    assert_eq!(running.poll(), None);
    custody_stores_fee(&env, token, 30);
    let after_custody = log_len();
    release.send(LedgerOutcome::Ok(Nat::from(20u8))).unwrap();
    assert_eq!(running.poll(), Some(Ok(())));
    assert_eq!(token_row(token).fee, 30);
    assert_eq!(log_len(), after_custody);

    self_pause(&env, token);
    custody_stores_fee(&env, token, 40);
    let calls = test.calls().len();
    let text = governance
        .validate_safety(vec![pause_token(1, false)])
        .now_or_never()
        .expect("the validator awaits nothing")
        .unwrap();
    assert!(text.contains("the DEX has 40 "), "{text}");
    assert_eq!(test.calls().len(), calls, "and reads no fee");
    assert_eq!(token_row(token).fee, 40);

    let release = test.hold_fee();
    let executor = governance.clone();
    let mut running =
        start(async move { executor.execute_safety(vec![pause_token(1, false)]).await });
    assert_eq!(running.poll(), None);
    custody_stores_fee(&env, token, 30);
    let after_custody = log_len();
    release.send(LedgerOutcome::Ok(Nat::from(20u8))).unwrap();
    assert_eq!(running.poll(), Some(Ok(())));
    assert_eq!(
        events_since(after_custody),
        vec![EventKind::TokenPauseChanged {
            token,
            paused: false,
            by: TokenPauseBy::Sns,
        }]
    );
    let row = token_row(token);
    assert_eq!((row.paused, row.fee), (false, 30));
    assert_log_rebuilds();
}

/// The held fee read of a1 F3: a ledger that holds its fee reads past the 50 s wait must not
/// hold a validator, and so the neuron SNS governance may lock while it waits. No validator
/// awaits anything: the unpause of a paused token, a protocol fee collection and a fee
/// refresh are each validated at once with no ledger call, while every fee read would wait.
/// Only the executor reads the fee, and stores it before the unpause.
#[test]
fn fix_review_no_validator_reads_a_ledger_or_awaits() {
    let (governance, env, test) = setup();
    let token = approve(&env, 1);
    give_protocol_fees(&env, token, 1_000);
    let held = test.hold_fee();
    let collection = governance
        .validate_treasury(vec![collect(1, None, user(5))])
        .now_or_never();
    assert!(matches!(collection, Some(Ok(_))), "{collection:?}");
    let refresh = vec![SettingsAction::RefreshTokenFee { ledger: ledger(1) }];
    let refresh = governance.validate_settings(refresh).now_or_never();
    assert!(matches!(refresh, Some(Ok(_))), "{refresh:?}");
    self_pause(&env, token);
    let unpause = governance
        .validate_safety(vec![pause_token(1, false)])
        .now_or_never();
    assert!(matches!(unpause, Some(Ok(_))), "{unpause:?}");
    assert!(test.calls().is_empty(), "a validator called the ledger");

    let executor = governance.clone();
    let mut running =
        start(async move { executor.execute_safety(vec![pause_token(1, false)]).await });
    assert_eq!(running.poll(), None, "the executor waits for the fee");
    held.send(LedgerOutcome::Ok(Nat::from(30u8))).unwrap();
    assert_eq!(running.poll(), Some(Ok(())));
    let row = token_row(token);
    assert_eq!((row.paused, row.fee), (false, 30));
    assert_eq!(test.calls().len(), 1);
    assert_log_rebuilds();
}

/// Anyone can submit a proposal, and an ApproveToken may name any principal: the settings
/// validator calls none of them. Twenty approvals of principals that run no ledger are
/// validated with no call at all. The executor still reads the ledger and fails on a pin
/// that does not match.
#[test]
fn fix_review_the_settings_validator_calls_no_principal() {
    let (governance, _, test) = setup();
    let unknown: Vec<SettingsAction> = (0..20u8)
        .map(|n| SettingsAction::ApproveToken {
            ledger: Principal::from_slice(&[0xE0, n]),
            symbol: format!("T{n}"),
            decimals: 8,
            fee: Nat::from(10u8),
            ledger_kind: WireLedgerKind::Other,
            ledger_module_hash: MODULE_HASH.to_vec(),
            ledger_controllers: controllers(),
        })
        .collect();
    assert_eq!(unknown.len(), MAX_ACTIONS);
    let text = run(governance.validate_settings(unknown)).unwrap();
    assert_eq!(text.lines().count(), 20);
    assert!(test.calls().is_empty(), "the validator called a principal");
    let before = (log_len(), dump());
    let other_code = CanisterInfoResult {
        module_hash: Some([0xCD; 32].to_vec()),
        ..canister_info(None)
    };
    answers(&test, ("TKN", 8, 10), &["ICRC-1", "ICRC-2"], other_code);
    assert_eq!(
        run(governance.execute_settings(vec![approve_token(1, "TKN", 8, 10)])),
        Err(format!(
            "action 1 of 1 (ApproveToken): the ledger's module hash is {}, not {}",
            "cd".repeat(32),
            "ab".repeat(32)
        ))
    );
    assert!(!test.calls().is_empty(), "the executor read the ledger");
    assert_eq!((log_len(), dump()), before);
}

use candid::{Nat, Principal};
use ic_stable_structures::VectorMemory;
use swapic_dex_api_canister::{
    Account as WireAccount, FeeTier as WireFeeTier, LedgerKind as WireLedgerKind,
};
use swapic_dex_core::journal::TransferKind;
use swapic_dex_core::types::{
    Fee, FeeTier, IdKind, LedgerKind, PauseState, TickSpacing, TransferId,
};

use super::*;
use crate::state::config::{default_limits, limit_ranges};
use crate::state::StableStore;
use crate::testing::{add_token, installed_state, ledger, user, TestEnv, TestState, DEX, START};

/// An installed state with two approved tokens: `ledger(1)` and `ledger(2)`, each "TKN" with
/// 8 decimals and fee 10.
fn state() -> TestState {
    let env = TestEnv::new();
    let mut state = installed_state(&env);
    add_token(&mut state, &env, ledger(1));
    add_token(&mut state, &env, ledger(2));
    state
}

/// A validator's context.
fn context(first_event: u64) -> Context {
    Context {
        dex: DEX,
        first_event: EventId(first_event),
        now: START,
        stage: Stage::Validation,
    }
}

/// An executor's context.
fn executing(first_event: u64) -> Context {
    Context {
        stage: Stage::Execution,
        ..context(first_event)
    }
}

fn settings(action: &SettingsAction) -> (Action<'_>, Read) {
    (Action::Settings(action), Read::Unread)
}

fn safety(action: &SafetyAction) -> (Action<'_>, Read) {
    (Action::Safety(action), Read::Unread)
}

fn treasury(action: &TreasuryAction) -> (Action<'_>, Read) {
    (Action::Treasury(action), Read::Unread)
}

/// A fee read that began while the DEX held fee 10 for the token, as `state()` stores it.
fn fee_read(fee: Result<u128, ReadError>) -> Read {
    Read::Fee {
        fee,
        held: Some(10),
    }
}

fn plan_on<S: Store>(store: &S, actions: &[(Action<'_>, Read)]) -> Result<Vec<Planned>, Refused> {
    plan(store, context(10), actions)
}

/// The problem of the only action, refused.
fn problem<S: Store>(store: &S, action: (Action<'_>, Read)) -> Problem {
    let refused = plan_on(store, &[action]).unwrap_err();
    assert_eq!(refused.index, 0);
    *refused.problem
}

/// The steps of the only action, planned.
fn steps<S: Store>(store: &S, action: (Action<'_>, Read)) -> Vec<Step> {
    let mut planned = plan_on(store, &[action]).unwrap();
    assert_eq!(planned.len(), 1);
    planned.remove(0).steps
}

/// An approval of ledger 9 that pins the module hash and the controller of `facts()`.
fn approve_action(symbol: &str, fee: Nat) -> SettingsAction {
    pinned_approval(symbol, fee, vec![0xAB; 32], vec![user(0xC1)])
}

fn pinned_approval(
    symbol: &str,
    fee: Nat,
    module_hash: Vec<u8>,
    controllers: Vec<Principal>,
) -> SettingsAction {
    SettingsAction::ApproveToken {
        ledger: ledger(9),
        symbol: symbol.to_owned(),
        decimals: 6,
        fee,
        ledger_kind: WireLedgerKind::Other,
        ledger_module_hash: module_hash,
        ledger_controllers: controllers,
    }
}

fn approval() -> Approval {
    Approval {
        ledger: ledger(9),
        symbol: "ckUSDC".to_owned(),
        decimals: 6,
        fee: 10_000,
        ledger_kind: LedgerKind::Other,
    }
}

fn facts() -> LedgerFacts {
    LedgerFacts {
        symbol: "ckUSDC".to_owned(),
        decimals: 6,
        fee: 10_000,
        minting_account: None,
        standards: ["ICRC-1", "ICRC-2"].map(str::to_owned).to_vec(),
        controllers: vec![user(0xC1)],
        module_hash: Some([0xAB; 32]),
    }
}

fn tier(fee: u32, tick_spacing: i32) -> SettingsAction {
    SettingsAction::AddFeeTier(WireFeeTier { fee, tick_spacing })
}

fn token_of(store: &impl Store, ledger: Principal) -> (TokenId, TokenInfo) {
    approved_token(store, &ledger).unwrap()
}

fn wire(owner: Principal) -> WireAccount {
    WireAccount {
        owner,
        subaccount: None,
    }
}

fn collect(token: Principal, amount: Option<u128>, to: WireAccount) -> TreasuryAction {
    TreasuryAction::CollectProtocolFees {
        token,
        amount: amount.map(Nat::from),
        to,
    }
}

/// `state` with `fees` of protocol fees for `ledger(1)`.
fn with_fees(state: &TestState, fees: u128) -> Overlay<'_, StableStore<VectorMemory>> {
    let mut overlay = Overlay::new(&state.store);
    let (token, _) = token_of(&overlay, ledger(1));
    overlay.add_protocol_fees(token, fees).unwrap();
    overlay
}

#[test]
fn every_action_has_its_name_and_its_ledger_read() {
    let set_paused = SafetyAction::SetPaused {
        swaps: Some(true),
        add_liquidity: None,
        remove_liquidity: None,
        deposits: None,
        withdrawals: None,
    };
    let cases = [
        (
            Action::Settings(&approve_action("ckUSDC", Nat::from(1u8))),
            "ApproveToken",
            Some(Target::Facts(ledger(9))),
        ),
        (Action::Settings(&tier(400, 8)), "AddFeeTier", None),
        (
            Action::Settings(&SettingsAction::RefreshTokenFee { ledger: ledger(1) }),
            "RefreshTokenFee",
            Some(Target::Fee(ledger(1))),
        ),
        (
            Action::Settings(&SettingsAction::SetLimits(LimitsUpdate::default())),
            "SetLimits",
            None,
        ),
        (
            Action::Settings(&SettingsAction::SetProtocolFee { divisor: 4 }),
            "SetProtocolFee",
            None,
        ),
        (Action::Safety(&set_paused), "SetPaused", None),
        (
            Action::Safety(&SafetyAction::SetGuardians {
                guardians: Vec::new(),
            }),
            "SetGuardians",
            None,
        ),
        (
            Action::Safety(&SafetyAction::SetTokenPaused {
                ledger: ledger(1),
                paused: true,
            }),
            "SetTokenPaused",
            None,
        ),
        (
            Action::Safety(&SafetyAction::SetTokenPaused {
                ledger: ledger(1),
                paused: false,
            }),
            "SetTokenPaused",
            Some(Target::Fee(ledger(1))),
        ),
        (
            Action::Treasury(&collect(ledger(1), None, wire(user(5)))),
            "CollectProtocolFees",
            None,
        ),
    ];
    for (action, name, target) in cases {
        assert_eq!(action.name(), name);
        assert_eq!(action.target(), target, "{name}");
    }
}

#[test]
fn each_action_is_checked_against_the_state_and_the_actions_before_it() {
    let state = state();
    let first = tier(400, 8);
    let again = tier(400, 8);
    let refused = plan_on(&state.store, &[settings(&first), settings(&again)]).unwrap_err();
    assert_eq!(
        refused,
        Refused {
            index: 1,
            name: "AddFeeTier",
            problem: Box::new(Problem::Rule(ActionError::TierExists { pips: 400 })),
        }
    );
    // A token approved by an earlier action can be refreshed by a later one.
    let approve = approve_action("ckUSDC", Nat::from(10_000u32));
    let refresh = SettingsAction::RefreshTokenFee { ledger: ledger(9) };
    let planned = plan_on(&state.store, &[settings(&approve), settings(&refresh)]).unwrap();
    assert_eq!(planned.len(), 2);
    // Planning writes nothing.
    assert_eq!(
        approved_token(&state.store, &ledger(9)).map(|_| ()),
        Err(ActionError::NotApproved { ledger: ledger(9) })
    );
}

#[test]
fn an_approval_before_the_reads_checks_the_proposal_values_alone() {
    let state = state();
    let action = approve_action("ckUSDC", Nat::from(10_000u32));
    // The stated values, and the module hash and the controllers the proposal pins.
    assert_eq!(
        steps(&state.store, settings(&action)),
        vec![Step::Change(Change::ApproveToken {
            approval: approval(),
            facts: Box::new(facts()),
        })]
    );
    let long = approve_action(&"S".repeat(33), Nat::from(1u8));
    assert_eq!(
        problem(&state.store, settings(&long)),
        Problem::SymbolTooLong { bytes: 33 }
    );
    let huge = approve_action("ckUSDC", Nat::from(u128::MAX) + Nat::from(1u8));
    assert_eq!(problem(&state.store, settings(&huge)), Problem::FeeTooLarge);
    let approved = SettingsAction::ApproveToken {
        ledger: ledger(1),
        symbol: "TKN".to_owned(),
        decimals: 8,
        fee: Nat::from(10u8),
        ledger_kind: WireLedgerKind::Dfinity,
        ledger_module_hash: vec![0xAB; 32],
        ledger_controllers: Vec::new(),
    };
    assert_eq!(
        problem(&state.store, settings(&approved)),
        Problem::Rule(ActionError::AlreadyApproved { ledger: ledger(1) })
    );
}

/// The module hash and the controllers an approval pins must be the ledger's own, controllers
/// in any order: before the reads the plan checks only their form, after them their values.
#[test]
fn an_approval_checks_the_module_hash_and_the_controllers_it_pins() {
    let state = state();
    let fee = || Nat::from(10_000u32);
    let short = pinned_approval("ckUSDC", fee(), vec![0xAB; 31], vec![user(0xC1)]);
    assert_eq!(
        problem(&state.store, settings(&short)),
        Problem::ModuleHashLength { len: 31 }
    );
    let crowded = pinned_approval("ckUSDC", fee(), vec![0xAB; 32], (0..11).map(user).collect());
    assert_eq!(
        problem(&state.store, settings(&crowded)),
        Problem::TooManyControllers { count: 11 }
    );
    let ten = pinned_approval("ckUSDC", fee(), vec![0xAB; 32], (0..10).map(user).collect());
    assert_eq!(steps(&state.store, settings(&ten)).len(), 1);

    let action = approve_action("ckUSDC", fee());
    let read = |facts| (Action::Settings(&action), Read::Facts(Ok(facts)));
    let other_code = LedgerFacts {
        module_hash: Some([0xCD; 32]),
        ..facts()
    };
    assert_eq!(
        problem(&state.store, read(other_code)),
        Problem::ModuleHashMismatch {
            expected: [0xAB; 32],
            found: Some([0xCD; 32])
        }
    );
    let no_code = LedgerFacts {
        module_hash: None,
        ..facts()
    };
    assert_eq!(
        problem(&state.store, read(no_code)),
        Problem::ModuleHashMismatch {
            expected: [0xAB; 32],
            found: None
        }
    );
    for controllers in [
        vec![user(0xC1), user(0xC2)],
        Vec::new(),
        vec![user(0xC1), user(0xC1)],
    ] {
        let others = LedgerFacts {
            controllers: controllers.clone(),
            ..facts()
        };
        assert_eq!(
            problem(&state.store, read(others)),
            Problem::ControllersMismatch {
                expected: vec![user(0xC1)],
                found: controllers
            }
        );
    }

    let two = pinned_approval(
        "ckUSDC",
        fee(),
        vec![0xAB; 32],
        vec![user(0xC2), user(0xC1)],
    );
    let in_other_order = LedgerFacts {
        controllers: vec![user(0xC1), user(0xC2)],
        ..facts()
    };
    let planned = plan_on(
        &state.store,
        &[(
            Action::Settings(&two),
            Read::Facts(Ok(in_other_order.clone())),
        )],
    )
    .unwrap();
    assert_eq!(
        planned[0].steps,
        vec![Step::Change(Change::ApproveToken {
            approval: approval(),
            facts: Box::new(in_other_order),
        })]
    );
}

#[test]
fn an_approval_after_the_reads_checks_what_the_ledger_answered() {
    let state = state();
    let action = approve_action("ckUSDC", Nat::from(10_000u32));
    let read = |facts| (Action::Settings(&action), Read::Facts(facts));
    let planned = plan_on(&state.store, &[read(Ok(facts()))]).unwrap();
    assert_eq!(
        planned[0].steps,
        vec![Step::Change(Change::ApproveToken {
            approval: approval(),
            facts: Box::new(facts()),
        })]
    );
    assert!(planned[0].text.starts_with("Approve \"ckUSDC\" (ledger "));
    let other_fee = LedgerFacts {
        fee: 20_000,
        ..facts()
    };
    assert_eq!(
        problem(&state.store, read(Ok(other_fee))),
        Problem::Rule(ActionError::FeeMismatch {
            expected: 10_000,
            found: 20_000
        })
    );
    let failed = ReadError::FeeTooLarge;
    assert_eq!(
        problem(&state.store, read(Err(failed.clone()))),
        Problem::Read(failed)
    );
    assert_eq!(
        problem(&state.store, (Action::Settings(&action), fee_read(Ok(1)))),
        Problem::NotRead
    );
}

#[test]
fn a_fee_refresh_stores_the_fee_read_or_the_current_one_before_the_reads() {
    let state = state();
    let (token, _) = token_of(&state.store, ledger(1));
    let action = SettingsAction::RefreshTokenFee { ledger: ledger(1) };
    let refresh = |fee| {
        vec![Step::Change(Change::UpdateTokenFee {
            token,
            fee,
            by: TokenFeeBy::Sns,
        })]
    };
    assert_eq!(steps(&state.store, settings(&action)), refresh(10));
    let read = |read| (Action::Settings(&action), read);
    assert_eq!(steps(&state.store, read(fee_read(Ok(25)))), refresh(25));
    assert_eq!(
        problem(&state.store, read(fee_read(Err(ReadError::FeeTooLarge)))),
        Problem::Read(ReadError::FeeTooLarge)
    );
    assert_eq!(
        problem(&state.store, read(Read::Facts(Ok(facts())))),
        Problem::NotRead
    );
    let unknown = SettingsAction::RefreshTokenFee { ledger: ledger(7) };
    assert_eq!(
        problem(&state.store, settings(&unknown)),
        Problem::Rule(ActionError::NotApproved { ledger: ledger(7) })
    );
}

#[test]
fn a_fee_tier_needs_a_valid_fee_and_spacing_and_room() {
    let state = state();
    assert_eq!(
        steps(&state.store, settings(&tier(400, 8))),
        vec![Step::Change(Change::AddFeeTier(FeeTier {
            fee: Fee::new(400).unwrap(),
            tick_spacing: TickSpacing::new(8).unwrap(),
        }))]
    );
    assert_eq!(
        problem(&state.store, settings(&tier(1_000_000, 8))),
        Problem::FeeTier(FeeTierError::Fee { pips: 1_000_000 })
    );
    assert_eq!(
        problem(&state.store, settings(&tier(400, 0))),
        Problem::FeeTier(FeeTierError::TickSpacing { spacing: 0 })
    );
    assert_eq!(
        problem(&state.store, settings(&tier(0, 8))),
        Problem::Rule(ActionError::TierFeeOutOfRange { pips: 0 })
    );
    assert_eq!(
        problem(&state.store, settings(&tier(100_001, 8))),
        Problem::Rule(ActionError::TierFeeOutOfRange { pips: 100_001 })
    );
    // The install has three tiers: thirteen more fill the sixteen, a fourteenth has no room.
    let tiers: Vec<SettingsAction> = (1..=14).map(|pips| tier(pips, 1)).collect();
    let actions: Vec<(Action<'_>, Read)> = tiers.iter().map(settings).collect();
    let refused = plan_on(&state.store, &actions).unwrap_err();
    assert_eq!(
        (refused.index, *refused.problem),
        (13, Problem::TooManyTiers)
    );
    assert_eq!(
        plan_on(&state.store, &actions[..13]).map(|planned| planned.len()),
        Ok(13)
    );
}

fn set_one_limit(index: usize, value: u32) -> LimitsUpdate {
    let mut values = [None; 11];
    values[index] = Some(value);
    let [max_swap_steps, max_quote_routes, max_quote_steps, max_page_size, max_events_per_page, max_in_flight_per_caller, max_in_flight_total, max_open_transfers_per_token, ledger_call_timeout_seconds, settle_interval_seconds, settle_batch] =
        values;
    LimitsUpdate {
        max_swap_steps,
        max_quote_routes,
        max_quote_steps,
        max_page_size,
        max_events_per_page,
        max_in_flight_per_caller,
        max_in_flight_total,
        max_open_transfers_per_token,
        ledger_call_timeout_seconds,
        settle_interval_seconds,
        settle_batch,
    }
}

/// Every limit accepts both ends of its range and refuses one past each, with the ceilings
/// fixed in code.
#[test]
fn every_limit_stays_inside_its_range() {
    let state = state();
    let ranges = limit_ranges(&default_limits());
    for (index, (range, default)) in ranges.into_iter().enumerate() {
        for value in [range.min, range.max] {
            let action = SettingsAction::SetLimits(set_one_limit(index, value));
            // An end the default already sits on (the ledger call timeout's 50 s ceiling)
            // changes nothing.
            if value == default {
                assert_eq!(
                    problem(&state.store, settings(&action)),
                    Problem::Rule(ActionError::ChangesNothing),
                    "{}",
                    range.name
                );
                continue;
            }
            let planned = steps(&state.store, settings(&action));
            let [Step::Change(Change::SetLimits(limits))] = planned.as_slice() else {
                panic!("one SetLimits step expected: {planned:?}");
            };
            assert_eq!(limit_ranges(limits)[index].1, value, "{}", range.name);
            let others = limit_ranges(limits)
                .into_iter()
                .zip(limit_ranges(&default_limits()))
                .enumerate()
                .filter(|(other, _)| *other != index)
                .all(|(_, ((_, new), (_, old)))| new == old);
            assert!(others, "{} changed another limit", range.name);
        }
        for value in [range.min - 1, range.max + 1] {
            let action = SettingsAction::SetLimits(set_one_limit(index, value));
            assert_eq!(
                problem(&state.store, settings(&action)),
                Problem::Limit(LimitError { range, value }),
                "{}",
                range.name
            );
        }
    }
    let none = SettingsAction::SetLimits(LimitsUpdate::default());
    assert_eq!(problem(&state.store, settings(&none)), Problem::NoLimitSet);
}

#[test]
fn the_protocol_fee_and_the_guardians_follow_their_rules() {
    let state = state();
    let fee = |divisor| SettingsAction::SetProtocolFee { divisor };
    assert_eq!(
        steps(&state.store, settings(&fee(6))),
        vec![Step::Change(Change::SetProtocolFee { divisor: 6 })]
    );
    assert_eq!(
        problem(&state.store, settings(&fee(3))),
        Problem::Rule(ActionError::ProtocolFeeDivisor { divisor: 3 })
    );
    let guardians = |guardians: Vec<Principal>| SafetyAction::SetGuardians { guardians };
    let three = vec![user(5), user(6), user(7)];
    assert_eq!(
        steps(&state.store, safety(&guardians(three.clone()))),
        vec![Step::Change(Change::SetGuardians(three))]
    );
    assert_eq!(
        steps(&state.store, safety(&guardians(Vec::new()))),
        vec![Step::Change(Change::SetGuardians(Vec::new()))]
    );
    let cases = [
        (
            vec![user(5), user(6), user(7), user(8)],
            Problem::Guardians(GuardianListError::TooMany { count: 4 }),
        ),
        (
            vec![Principal::anonymous()],
            Problem::Guardians(GuardianListError::Anonymous),
        ),
        (
            vec![user(5), user(5)],
            Problem::Guardians(GuardianListError::Repeated(user(5))),
        ),
        (vec![user(5), DEX], Problem::GuardianIsDex),
    ];
    for (list, expected) in cases {
        assert_eq!(problem(&state.store, safety(&guardians(list))), expected);
    }
}

#[test]
fn a_pause_update_sets_its_switches_for_the_sns() {
    let state = state();
    let action = |swaps, deposits| SafetyAction::SetPaused {
        swaps,
        add_liquidity: None,
        remove_liquidity: None,
        deposits,
        withdrawals: None,
    };
    let planned = plan_on(&state.store, &[safety(&action(Some(true), Some(false)))]).unwrap();
    assert_eq!(
        planned[0].steps,
        vec![Step::Change(Change::SetPaused {
            paused: PauseState {
                swaps: true,
                ..PauseState::default()
            },
            by: PauseBy::Sns,
        })]
    );
    assert!(planned[0].text.contains("swaps: running → paused"));
    assert_eq!(
        problem(&state.store, safety(&action(None, None))),
        Problem::Rule(ActionError::NoSwitchSet)
    );
}

#[test]
fn a_token_pause_names_the_sns_and_an_unpause_stores_a_changed_fee_first() {
    let state = state();
    let (token, info) = token_of(&state.store, ledger(1));
    let pause = |paused| SafetyAction::SetTokenPaused {
        ledger: ledger(1),
        paused,
    };
    let by = TokenPauseBy::Sns;
    assert_eq!(
        steps(&state.store, safety(&pause(true))),
        vec![Step::Change(Change::SetTokenPaused {
            token,
            paused: true,
            by
        })]
    );
    assert_eq!(
        problem(&state.store, safety(&pause(false))),
        Problem::Rule(ActionError::TokenPauseUnchanged { paused: false })
    );
    let mut paused = Overlay::new(&state.store);
    paused.set_token(
        token,
        info.with_pause(Some(TokenPauseBy::Dex {
            transfer: TransferId(4),
        })),
    );
    let resume = Step::Change(Change::SetTokenPaused {
        token,
        paused: false,
        by,
    });
    assert_eq!(steps(&paused, safety(&pause(false))), vec![resume.clone()]);
    let unpause = pause(false);
    let read = |read| (Action::Safety(&unpause), read);
    assert_eq!(steps(&paused, read(fee_read(Ok(10)))), vec![resume.clone()]);
    assert_eq!(
        steps(&paused, read(fee_read(Ok(30)))),
        vec![
            Step::Change(Change::UpdateTokenFee {
                token,
                fee: 30,
                by: TokenFeeBy::Sns
            }),
            resume
        ]
    );
    assert_eq!(
        problem(&paused, read(fee_read(Err(ReadError::FeeTooLarge)))),
        Problem::Read(ReadError::FeeTooLarge)
    );
    assert_eq!(
        problem(&paused, safety(&pause(true))),
        Problem::Rule(ActionError::TokenPauseUnchanged { paused: true })
    );
}

#[test]
fn collecting_protocol_fees_plans_one_withdrawal() {
    let state = state();
    let fees = with_fees(&state, 1_000);
    let (token, _) = token_of(&fees, ledger(1));
    let to = Account::new(user(5), None);
    let planned = plan_on(
        &fees,
        &[treasury(&collect(ledger(1), Some(400), wire(user(5))))],
    )
    .unwrap();
    assert_eq!(
        planned[0].steps,
        vec![Step::Collect {
            token,
            amount: Some(400),
            to
        }]
    );
    assert!(planned[0]
        .text
        .starts_with("Send 400 (0.000004 \"TKN\") of protocol fees"));
    let all = plan_on(&fees, &[treasury(&collect(ledger(1), None, wire(user(5))))]).unwrap();
    assert!(
        all[0].text.ends_with(": 990 (0.0000099 \"TKN\") now."),
        "{}",
        all[0].text
    );

    let short = WireAccount {
        owner: user(5),
        subaccount: Some(vec![1; 31]),
    };
    assert_eq!(
        problem(&fees, treasury(&collect(ledger(1), Some(1), short))),
        Problem::Account(AccountError::InvalidSubaccount { len: 31 })
    );
    let huge = TreasuryAction::CollectProtocolFees {
        token: ledger(1),
        amount: Some(Nat::from(u128::MAX) + Nat::from(1u8)),
        to: wire(user(5)),
    };
    assert_eq!(
        problem(&fees, treasury(&huge)),
        Problem::Rule(ActionError::AmountTooLarge)
    );
    assert_eq!(
        problem(
            &fees,
            treasury(&collect(ledger(1), Some(991), wire(user(5))))
        ),
        Problem::Rule(ActionError::Overlay(
            OverlayError::InsufficientProtocolFees {
                token,
                fees: 1_000,
                required: 1_001
            }
        ))
    );
    assert_eq!(
        problem(&fees, treasury(&collect(ledger(1), Some(1), wire(DEX)))),
        Problem::Rule(ActionError::RecipientNotAllowed(RecipientError::Dex))
    );
    assert_eq!(
        problem(&fees, treasury(&collect(ledger(7), Some(1), wire(user(5))))),
        Problem::Rule(ActionError::NotApproved { ledger: ledger(7) })
    );
}

/// The steps of a plan, applied again on the same state as the events the plan counted,
/// give the same records: the executor's commits write what the plan checked.
#[test]
fn applying_the_planned_steps_again_gives_the_same_records() {
    let state = state();
    let fees = with_fees(&state, 1_000);
    let pause = SafetyAction::SetPaused {
        swaps: Some(true),
        add_liquidity: None,
        remove_liquidity: None,
        deposits: None,
        withdrawals: None,
    };
    let first = collect(ledger(1), Some(100), wire(user(5)));
    let second = collect(ledger(1), Some(200), wire(user(6)));
    let actions = [safety(&pause), treasury(&first), treasury(&second)];
    let steps: Vec<Step> = plan_on(&fees, &actions)
        .unwrap()
        .into_iter()
        .flat_map(|planned| planned.steps)
        .collect();
    let mut overlay = Overlay::new(&fees);
    let applied: Vec<Applied> = steps
        .iter()
        .zip(10u64..)
        .map(|(step, event)| apply_step(&mut overlay, step, EventId(event), START, DEX).unwrap())
        .collect();
    assert_eq!(applied[0].record, None);
    let records: Vec<TransferRecord> = applied.iter().filter_map(|a| a.record.clone()).collect();
    assert_eq!(records.len(), 2);
    let (token, _) = token_of(&fees, ledger(1));
    for (record, (event, amount, owner)) in
        records.iter().zip([(11, 100, user(5)), (12, 200, user(6))])
    {
        assert_eq!(record.event, EventId(event));
        assert_eq!(record.amount, amount);
        assert_eq!(record.fee, Some(10));
        assert_eq!(
            record.kind,
            TransferKind::Withdrawal {
                to: Account::new(owner, None)
            }
        );
        assert_eq!(
            applied[usize::try_from(event - 10).unwrap()].kind,
            EventKind::ProtocolFeesCollected {
                token,
                amount,
                to: Account::new(owner, None),
                transfer: record.id,
                fee: 10
            }
        );
    }
    assert_eq!(overlay.protocol_fees(token), 1_000 - 110 - 210);
    // Applying a step the state no longer allows fails before it writes.
    let mut spent = Overlay::new(&fees);
    let too_much = Step::Collect {
        token,
        amount: Some(995),
        to: Account::new(user(5), None),
    };
    assert!(matches!(
        apply_step(&mut spent, &too_much, EventId(10), START, DEX),
        Err(Problem::Rule(ActionError::Overlay(_)))
    ));
}

#[test]
fn every_problem_reads_as_text() {
    let range = limit_ranges(&default_limits())[0].0;
    let cases = [
        (
            Problem::Read(ReadError::FeeTooLarge),
            "icrc1_fee is larger than 128 bits".to_owned(),
        ),
        (Problem::NotRead, "the ledger was not read".to_owned()),
        (
            Problem::FeeTooLarge,
            "the fee is larger than 128 bits".to_owned(),
        ),
        (
            Problem::SymbolTooLong { bytes: 33 },
            "the symbol has 33 bytes; at most 32 are allowed".to_owned(),
        ),
        (
            Problem::SymbolHiddenCharacter { character: '\n' },
            "the proposal's symbol holds the hidden character U+000A".to_owned(),
        ),
        (
            Problem::SymbolHiddenCharacter {
                character: '\u{3164}',
            },
            "the proposal's symbol holds the hidden character U+3164".to_owned(),
        ),
        (
            Problem::ChangedDuringReads,
            "the token changed while the DEX waited for a ledger; propose again".to_owned(),
        ),
        (
            Problem::ModuleHashLength { len: 31 },
            "ledger_module_hash has 31 bytes, not 32".to_owned(),
        ),
        (
            Problem::TooManyControllers { count: 11 },
            "ledger_controllers names 11 principals; a canister has at most 10 controllers"
                .to_owned(),
        ),
        (
            Problem::ModuleHashMismatch {
                expected: [0xAB; 32],
                found: Some([0xCD; 32]),
            },
            format!(
                "the ledger's module hash is {}, not {}",
                "cd".repeat(32),
                "ab".repeat(32)
            ),
        ),
        (
            Problem::ModuleHashMismatch {
                expected: [0xAB; 32],
                found: None,
            },
            format!("the ledger's module hash is none, not {}", "ab".repeat(32)),
        ),
        (
            Problem::ControllersMismatch {
                expected: vec![Principal::anonymous()],
                found: Vec::new(),
            },
            "the ledger's controllers are [], not [2vxsx-fae]".to_owned(),
        ),
        (
            Problem::FeeTier(FeeTierError::Fee { pips: 1_000_000 }),
            "a tier fee must be below 1000000 pips, not 1000000".to_owned(),
        ),
        (
            Problem::FeeTier(FeeTierError::TickSpacing { spacing: 0 }),
            "a tick spacing must be 1 to 16383, not 0".to_owned(),
        ),
        (
            Problem::TooManyTiers,
            "the DEX has 16 fee tiers, the most".to_owned(),
        ),
        (Problem::NoLimitSet, "SetLimits sets no limit".to_owned()),
        (
            Problem::Limit(LimitError { range, value: 0 }),
            "max_swap_steps must be 1 to 10000, not 0".to_owned(),
        ),
        (
            Problem::Guardians(GuardianListError::TooMany { count: 4 }),
            "4 guardians; at most 3 are allowed".to_owned(),
        ),
        (
            Problem::Guardians(GuardianListError::Anonymous),
            "the anonymous principal cannot be a guardian".to_owned(),
        ),
        (
            Problem::Guardians(GuardianListError::Repeated(Principal::anonymous())),
            "the guardian 2vxsx-fae is named twice".to_owned(),
        ),
        (
            Problem::GuardianIsDex,
            "the DEX cannot be its own guardian".to_owned(),
        ),
        (
            Problem::Account(AccountError::InvalidSubaccount { len: 3 }),
            "the recipient's subaccount has 3 bytes, not 32".to_owned(),
        ),
        (
            Problem::Save(SaveError::UnknownToken(TokenId(4))),
            "the withdrawal could not be written: UnknownToken(TokenId(4))".to_owned(),
        ),
    ];
    for (problem, text) in cases {
        assert_eq!(problem.text(), text);
    }
}

#[test]
fn every_rule_reads_as_text() {
    let l = Principal::anonymous();
    let cases = [
        (
            ActionError::AlreadyApproved { ledger: l },
            "the ledger 2vxsx-fae is approved",
        ),
        (
            ActionError::NotApproved { ledger: l },
            "the ledger 2vxsx-fae is not approved",
        ),
        (
            ActionError::MissingStandard { name: "ICRC-2" },
            "the ledger does not list ICRC-2 in icrc1_supported_standards",
        ),
        (
            ActionError::SymbolTooLong { bytes: 40 },
            "the ledger's symbol has 40 bytes; at most 32 are allowed",
        ),
        (
            ActionError::SymbolHiddenCharacter { character: '\n' },
            "the ledger's symbol holds the hidden character U+000A",
        ),
        (
            ActionError::SymbolHiddenCharacter {
                character: '\u{E0041}',
            },
            "the ledger's symbol holds the hidden character U+E0041",
        ),
        (
            ActionError::SymbolMismatch {
                expected: "ckUSDC".to_owned(),
                found: "ckUSDT".to_owned(),
            },
            "the ledger's symbol is \"ckUSDT\", not \"ckUSDC\"",
        ),
        (
            ActionError::SymbolMismatch {
                expected: "X".to_owned(),
                found: "X\n2. Pause swaps\u{202E}".to_owned(),
            },
            r#"the ledger's symbol is "X\\u\{a\}2\. Pause swaps\\u\{202e\}", not "X""#,
        ),
        (
            ActionError::DecimalsMismatch {
                expected: 6,
                found: 8,
            },
            "the ledger has 8 decimals, not 6",
        ),
        (
            ActionError::FeeMismatch {
                expected: 10,
                found: 20,
            },
            "the ledger's fee is 20, not 10",
        ),
        (
            ActionError::TierFeeOutOfRange { pips: 0 },
            "a new tier's fee must be 1 to 100000 pips, not 0",
        ),
        (
            ActionError::TierExists { pips: 500 },
            "the tier of 500 pips exists",
        ),
        (
            ActionError::ProtocolFeeDivisor { divisor: 3 },
            "the protocol fee divisor must be 0 (off) or 4 to 10, not 3",
        ),
        (ActionError::NoSwitchSet, "SetPaused sets no switch"),
        (
            ActionError::ChangesNothing,
            "it changes nothing: the DEX already has every value it sets",
        ),
        (
            ActionError::TokenPauseUnchanged { paused: true },
            "the token is already paused",
        ),
        (
            ActionError::TokenPauseUnchanged { paused: false },
            "the token is already running",
        ),
        (ActionError::WithdrawalsPaused, "withdrawals are paused"),
        (ActionError::TokenPaused, "the token is paused"),
        (
            ActionError::RecipientNotAllowed(RecipientError::Anonymous),
            "the recipient is the anonymous principal",
        ),
        (
            ActionError::RecipientNotAllowed(RecipientError::Dex),
            "the recipient is an account of the DEX",
        ),
        (
            ActionError::RecipientNotAllowed(RecipientError::MintingAccount),
            "the recipient is the token's minting account",
        ),
        (ActionError::AmountZero, "the amount is 0"),
        (ActionError::AmountTooLarge, "the amount is too large"),
        (
            ActionError::NothingToCollect { fees: 10, fee: 10 },
            "the protocol fees are 10, not more than the ledger fee 10",
        ),
        (
            ActionError::Overlay(OverlayError::InsufficientProtocolFees {
                token: TokenId(1),
                fees: 5,
                required: 11,
            }),
            "the protocol fees are 5; the amount and the ledger fee need 11",
        ),
        (
            ActionError::Overlay(OverlayError::IdsExhausted(IdKind::Token)),
            "Overlay(IdsExhausted(Token))",
        ),
        (
            ActionError::UnknownToken(TokenId(3)),
            "UnknownToken(TokenId(3))",
        ),
    ];
    for (error, text) in cases {
        assert_eq!(Problem::Rule(error).text(), text);
    }
}

/// A pause that changes nothing and a collection from a paused token are refused for
/// different reasons, so they read differently.
#[test]
fn an_unchanged_token_pause_reads_apart_from_a_paused_token() {
    let text = |error| Problem::Rule(error).text();
    assert_eq!(
        text(ActionError::TokenPauseUnchanged { paused: true }),
        "the token is already paused"
    );
    assert_eq!(
        text(ActionError::TokenPauseUnchanged { paused: false }),
        "the token is already running"
    );
    assert_eq!(text(ActionError::TokenPaused), "the token is paused");
}

/// An executor's plan skips an action whose target state the DEX already has, where a
/// validator's plan refuses it. A real conflict still fails.
#[test]
fn an_executor_plan_skips_what_is_already_done_and_a_validator_plan_refuses_it() {
    let state = state();
    let (token, info) = token_of(&state.store, ledger(1));
    let mut store = Overlay::new(&state.store);
    store.set_token(token, info.with_pause(Some(TokenPauseBy::Guardian)));
    let pause = SafetyAction::SetTokenPaused {
        ledger: ledger(1),
        paused: true,
    };
    let unpause = SafetyAction::SetTokenPaused {
        ledger: ledger(2),
        paused: false,
    };
    let same_tier = tier(500, 10);
    let done = [safety(&pause), safety(&unpause), settings(&same_tier)];
    let planned = plan(&store, executing(10), &done).unwrap();
    assert_eq!(planned.len(), 3);
    assert!(planned.iter().all(Planned::is_skipped));
    let refused = plan(&store, context(10), &done).unwrap_err();
    assert_eq!(
        (refused.index, *refused.problem),
        (
            0,
            Problem::Rule(ActionError::TokenPauseUnchanged { paused: true })
        )
    );
    let other_spacing = tier(500, 20);
    let conflict = plan(&store, executing(10), &[settings(&other_spacing)]).unwrap_err();
    assert_eq!(
        *conflict.problem,
        Problem::Rule(ActionError::TierExists { pips: 500 })
    );
    let resume = SafetyAction::SetTokenPaused {
        ledger: ledger(1),
        paused: false,
    };
    let read = (Action::Safety(&resume), fee_read(Ok(10)));
    assert_eq!(
        plan(&store, executing(10), &[read]).unwrap()[0].steps,
        vec![Step::Change(Change::SetTokenPaused {
            token,
            paused: false,
            by: TokenPauseBy::Sns
        })]
    );
}

/// The plan after the reads checks again an action the plan before them skipped (`Read::Skip`,
/// nothing read): still done, it stays skipped; no longer done, it is planned when it needs no
/// read, and refused when it needs the read it skipped.
#[test]
fn an_action_skipped_before_the_reads_is_checked_again_after_them() {
    let state = state();
    let (token, info) = token_of(&state.store, ledger(1));
    let pause = SafetyAction::SetTokenPaused {
        ledger: ledger(1),
        paused: true,
    };
    let resume = SafetyAction::SetTokenPaused {
        ledger: ledger(2),
        paused: false,
    };
    let fee = SettingsAction::SetProtocolFee { divisor: 0 };
    let old_tier = tier(500, 10);
    let new_tier = tier(400, 8);
    let done = [
        (Action::Safety(&resume), Read::Skip),
        (Action::Settings(&fee), Read::Skip),
        (Action::Settings(&old_tier), Read::Skip),
    ];
    let planned = plan(&state.store, executing(10), &done).unwrap();
    assert!(planned.iter().all(Planned::is_skipped));

    let no_read = [
        (Action::Safety(&pause), Read::Skip),
        (Action::Settings(&new_tier), Read::Skip),
    ];
    let planned = plan(&state.store, executing(10), &no_read).unwrap();
    let steps: Vec<Step> = planned
        .into_iter()
        .flat_map(|planned| planned.steps)
        .collect();
    assert_eq!(
        steps,
        vec![
            Step::Change(Change::SetTokenPaused {
                token,
                paused: true,
                by: TokenPauseBy::Sns
            }),
            Step::Change(Change::AddFeeTier(FeeTier {
                fee: Fee::new(400).unwrap(),
                tick_spacing: TickSpacing::new(8).unwrap(),
            })),
        ]
    );

    let mut paused = Overlay::new(&state.store);
    paused.set_token(token, info.with_pause(Some(TokenPauseBy::Guardian)));
    let unpause = SafetyAction::SetTokenPaused {
        ledger: ledger(1),
        paused: false,
    };
    let refused = plan(
        &paused,
        executing(10),
        &[(Action::Safety(&unpause), Read::Skip)],
    );
    assert_eq!(*refused.unwrap_err().problem, Problem::ChangedDuringReads);

    let approve = approve_action("TKN", Nat::from(30u8));
    let refused = plan(
        &state.store,
        executing(10),
        &[(Action::Settings(&approve), Read::Skip)],
    );
    assert_eq!(*refused.unwrap_err().problem, Problem::ChangedDuringReads);
}

/// An action that would change nothing is refused by a validator's plan and skipped by an
/// executor's: switches, limits, a protocol fee and guardians the config holds already.
#[test]
fn an_action_that_changes_nothing_is_refused_or_skipped() {
    let state = state();
    let config = state.store.config();
    let switches = SafetyAction::SetPaused {
        swaps: Some(false),
        add_liquidity: None,
        remove_liquidity: None,
        deposits: None,
        withdrawals: None,
    };
    let mut reordered = config.guardians.clone();
    reordered.reverse();
    let guardians = SafetyAction::SetGuardians {
        guardians: reordered,
    };
    let limits = SettingsAction::SetLimits(LimitsUpdate {
        max_swap_steps: Some(config.limits.max_swap_steps),
        ..LimitsUpdate::default()
    });
    let fee = SettingsAction::SetProtocolFee {
        divisor: config.protocol_fee_divisor,
    };
    let unchanged = [
        safety(&switches),
        safety(&guardians),
        settings(&limits),
        settings(&fee),
    ];
    for action in unchanged {
        assert_eq!(
            problem(&state.store, action.clone()),
            Problem::Rule(ActionError::ChangesNothing)
        );
        let planned = plan(&state.store, executing(10), &[action]).unwrap();
        assert!(planned[0].is_skipped());
    }
}

//! What a caller may send, on PocketIC: the rules canister_inspect_message applies to ingress,
//! the decode guard every method of can.did runs first, and what a refused huge argument costs
//! the DEX (finding 15).

use candid::types::{Serializer, Type, TypeInner};
use candid::{decode_one, encode_args, encode_one, CandidType, Nat, Principal};
use icrc_ledger_types::icrc21::errors::Icrc21Error;
use icrc_ledger_types::icrc21::requests::{
    ConsentMessageMetadata, ConsentMessageRequest, ConsentMessageSpec, DisplayMessageType,
};
use icrc_ledger_types::icrc21::responses::ConsentInfo;
use pocket_ic::ErrorCode;
use serde_bytes::ByteBuf;
use swapic_dex_api_canister::get_balances::GetBalancesArgs;
use swapic_dex_api_canister::get_pools::GetPoolsArgs;
use swapic_dex_api_canister::get_positions::GetPositionsArgs;
use swapic_dex_api_canister::get_ticks::GetTicksArgs;
use swapic_dex_api_canister::get_tokens::GetTokensArgs;
use swapic_dex_api_canister::get_transfers::GetTransfersArgs;
use swapic_dex_api_canister::swap::{self, SwapArgs, SwapError};
use swapic_dex_api_canister::{
    Account as WireAccount, Destination, ExactInputParams, GetEventsArgs, LedgerKind, PathKey,
    PauseState, PauseSwitch, PauseTarget, PoolKey, QuoteArgs, Source, SwapFailure, SwapRoute,
};
use types::HttpRequest;

use crate::swapic_dex_suite::setup::custody::user;
use crate::swapic_dex_suite::setup::governance::{assert_refused, SAFETY, SETTINGS, TREASURY};
use crate::swapic_dex_suite::setup::safety::{
    guard_refusal, huge_nat, inspect_refusal, instructions, interface, is_guard_reason, Answer,
    MAX_INGRESS_ARG_BYTES,
};
use crate::swapic_dex_suite::setup::{guardian, with_installed_dex, DexEnv};
use crate::utils::random_principal;

/// The update methods only a signed caller may send by ingress.
const SIGNED: [&str; 8] = [
    "add_liquidity",
    "collect_fees",
    "create_pool",
    "deposit",
    "open_position",
    "remove_liquidity",
    "swap",
    "withdraw",
];

/// The validators and the executors, which only SNS governance calls.
const GOVERNANCE_METHODS: [&str; 6] = [
    "safety_actions",
    "settings_actions",
    "treasury_actions",
    "validate_safety_actions",
    "validate_settings_actions",
    "validate_treasury_actions",
];

/// The queries the wasm has and can.did does not list.
const HIDDEN_QUERIES: [&str; 2] = ["http_request", "__get_candid_interface_tmp_hack"];

/// Method names of the old appic DEX.
const OLD_DEX: [&str; 14] = [
    "cross_chain_swap",
    "minter_order",
    "get_crosschain_swap_status",
    "update_minters",
    "remove_minter",
    "get_minters",
    "admin_rescue_unassigned",
    "mint_position",
    "increase_liquidity",
    "decrease_liquidity",
    "burn",
    "multi_quote",
    "user_balance",
    "user_balances",
];

/// The longest argument a user method takes: twice the largest valid one.
const USER_MAX_BYTES: usize = 804;

/// A token ledger no test installs.
fn ledger(n: u8) -> Principal {
    Principal::from_slice(&[0x4c, n])
}

/// A swap of `amount_in` between two tokens the DEX never approved, from and to the caller's
/// DEX balance.
fn swap_of(amount_in: Nat) -> SwapArgs {
    SwapArgs {
        route: SwapRoute::ExactInput(ExactInputParams {
            token_in: ledger(1),
            path: vec![PathKey {
                intermediary_token: ledger(2),
                fee: 3_000,
            }],
            amount_in,
            amount_out_minimum: Nat::from(0u8),
        }),
        from: Source::DexBalance { subaccount: None },
        to: Destination::DexBalance { account: None },
        deadline: None,
    }
}

/// A nat of `digits` LEB128 bytes, every bit of them set.
fn nat_of(digits: usize) -> Nat {
    let bits = u32::try_from(7 * digits).unwrap();
    Nat((Nat::from(1u8).0 << bits) - 1u32)
}

fn consent_request(method: &str, arg: Vec<u8>) -> ConsentMessageRequest {
    ConsentMessageRequest {
        method: method.to_string(),
        arg,
        user_preferences: ConsentMessageSpec {
            metadata: ConsentMessageMetadata {
                language: "en".to_string(),
                utc_offset_minutes: None,
            },
            device_spec: Some(DisplayMessageType::GenericDisplay),
        },
    }
}

/// Sends `arg` to `method` by ingress and asserts that canister_inspect_message let it
/// through: the DEX ran it and paid for it, whatever it answered.
#[track_caller]
fn accepted(env: &DexEnv, sender: Principal, method: &str, arg: Vec<u8>) -> Answer {
    let arg_bytes = arg.len();
    let (answer, cycles) = env.ingress_cost(sender, method, arg);
    instructions(cycles, method, arg_bytes);
    answer
}

/// PocketIC runs canister_inspect_message on ingress, as the IC does. An anonymous swap comes
/// back as a trap with the inspect reason, and the DEX paid nothing for it: the message was
/// never inducted. The swap method itself never traps on an anonymous caller; it answers with
/// a typed error. Signed, the same message runs, the swap refuses it, and the DEX pays.
#[test]
fn pocket_ic_runs_inspect_message_on_ingress() {
    with_installed_dex(|env| {
        let arg = encode_one(swap_of(Nat::from(1_000u32))).unwrap();
        let (answer, cycles) = env.ingress_cost(Principal::anonymous(), "swap", arg.clone());
        assert_eq!(
            inspect_refusal(answer),
            "anonymous callers cannot call swap"
        );
        assert_eq!(cycles, 0);

        let answer = accepted(env, user(1), "swap", arg);
        let reply: swap::Response = decode_one(&answer.expect("the signed swap was refused"))
            .expect("the swap's answer does not decode");
        assert!(matches!(reply, Err(SwapError::Rejected(_))), "{reply:?}");
    });
}

#[test]
fn inspect_refuses_anonymous_callers_of_the_update_methods() {
    with_installed_dex(|env| {
        // canister_inspect_message reads no argument, so any bytes do.
        let arg = huge_nat(64);
        for method in SIGNED {
            assert_eq!(
                inspect_refusal(env.ingress(Principal::anonymous(), method, arg.clone())),
                format!("anonymous callers cannot call {method}")
            );
            // Signed, the message runs, and the method's decode guard refuses the nat.
            let reason = guard_refusal(accepted(env, user(1), method, arg.clone()));
            assert!(is_guard_reason(&reason), "{method}: {reason}");
        }
        // The approval text is the one update method anyone may ask for.
        let request = consent_request("cross_chain_swap", encode_args(()).unwrap());
        for sender in [Principal::anonymous(), user(1)] {
            let answer = accepted(
                env,
                sender,
                "icrc21_canister_call_consent_message",
                encode_one(&request).unwrap(),
            );
            let reply: Result<ConsentInfo, Icrc21Error> = decode_one(&answer.unwrap()).unwrap();
            assert!(
                matches!(reply, Err(Icrc21Error::UnsupportedCanisterCall(_))),
                "{reply:?}"
            );
        }
    });
}

/// A valid argument for every query of can.did and for the hidden ones.
fn query_arguments() -> Vec<(&'static str, Vec<u8>)> {
    let pool = PoolKey {
        token0: ledger(1),
        token1: ledger(2),
        fee: 3_000,
    };
    let quote = QuoteArgs::ExactInput {
        token_in: ledger(1),
        path: vec![PathKey {
            intermediary_token: ledger(2),
            fee: 3_000,
        }],
        amount_in: Nat::from(1_000u32),
    };
    let events = GetEventsArgs {
        start: 0,
        length: 10,
    };
    let none = encode_args(()).unwrap();
    vec![
        (
            "get_balances",
            encode_one(GetBalancesArgs {
                owner: user(1),
                start_after: None,
                limit: None,
            })
            .unwrap(),
        ),
        ("get_config", none.clone()),
        ("get_event_bytes", encode_one(events).unwrap()),
        ("get_events", encode_one(events).unwrap()),
        ("get_pool", encode_one(pool).unwrap()),
        ("get_pools", encode_one(GetPoolsArgs::default()).unwrap()),
        ("get_position", encode_one(0u64).unwrap()),
        (
            "get_positions",
            encode_one(GetPositionsArgs {
                owner: WireAccount {
                    owner: user(1),
                    subaccount: None,
                },
                start_after: None,
                limit: None,
            })
            .unwrap(),
        ),
        (
            "get_ticks",
            encode_one(GetTicksArgs {
                pool,
                start_after: None,
                limit: None,
            })
            .unwrap(),
        ),
        ("get_tokens", encode_one(GetTokensArgs::default()).unwrap()),
        ("get_transfer", encode_one(0u64).unwrap()),
        (
            "get_transfers",
            encode_one(GetTransfersArgs::default()).unwrap(),
        ),
        ("icrc10_supported_standards", none.clone()),
        ("quote", encode_one(&quote).unwrap()),
        ("quote_many", encode_one(vec![quote]).unwrap()),
        (
            "http_request",
            encode_one(HttpRequest {
                method: "GET".to_string(),
                url: "/".to_string(),
                headers: Vec::new(),
                body: ByteBuf::new(),
            })
            .unwrap(),
        ),
        ("__get_candid_interface_tmp_hack", none),
    ]
}

#[test]
fn inspect_lets_queries_called_as_updates_through_for_everyone() {
    with_installed_dex(|env| {
        let arguments = query_arguments();
        let mut listed: Vec<&str> = arguments
            .iter()
            .map(|(method, _)| *method)
            .filter(|method| !HIDDEN_QUERIES.contains(method))
            .collect();
        let mut queries: Vec<String> = interface()
            .into_iter()
            .filter(|(_, query)| *query)
            .map(|(method, _)| method)
            .collect();
        listed.sort_unstable();
        queries.sort_unstable();
        assert_eq!(listed, queries);
        for (method, arg) in arguments {
            for sender in [Principal::anonymous(), user(1)] {
                let answer = accepted(env, sender, method, arg.clone());
                assert!(answer.is_ok(), "{method} from {sender}: {answer:?}");
            }
        }
    });
}

/// SNS governance calls the validators and executors from its canister, never by ingress, and
/// no key signs an ingress message as a canister id. Only a test can send one as SNS
/// governance, standing in for it.
#[test]
fn inspect_lets_only_sns_governance_send_ingress_to_the_validators_and_executors() {
    with_installed_dex(|env| {
        let events = env.config().event_count;
        let outsiders = [
            env.developer,
            env.neuron_owner,
            env.sns.root_id,
            guardian(1),
            Principal::anonymous(),
            random_principal(),
        ];
        // An argument that is no list of actions: whatever gets through runs nothing.
        let arg = huge_nat(64);
        for method in GOVERNANCE_METHODS {
            for sender in outsiders {
                assert_eq!(
                    inspect_refusal(env.ingress(sender, method, arg.clone())),
                    format!("{method}: only SNS governance calls this method, never by ingress")
                );
            }
            let answer = accepted(env, env.sns.governance_id, method, arg.clone());
            assert!(answer.is_err(), "{method}: {answer:?}");
        }
        assert_eq!(env.config().event_count, events);
    });
}

#[test]
fn inspect_lets_only_guardian_keys_send_guardian_pause() {
    with_installed_dex(|env| {
        let pause = |switch| vec![PauseTarget::Switch(switch)];
        for sender in [
            user(1),
            env.sns.governance_id,
            env.sns.root_id,
            env.developer,
            Principal::anonymous(),
            guardian(4),
        ] {
            assert_eq!(
                inspect_refusal(env.try_guardian_pause(sender, pause(PauseSwitch::Swaps))),
                "guardian_pause: the caller is not a guardian key"
            );
        }
        assert_eq!(env.config().paused, PauseState::default());
        let switches = [
            PauseSwitch::Swaps,
            PauseSwitch::Deposits,
            PauseSwitch::Withdrawals,
        ];
        for (n, switch) in (1..=3).zip(switches) {
            let reply = env
                .try_guardian_pause(guardian(n), pause(switch))
                .expect("inspect refused a guardian key");
            assert!(reply.is_ok(), "{reply:?}");
        }
        let paused = env.config().paused;
        assert!(paused.swaps && paused.deposits && paused.withdrawals);
    });
}

#[test]
fn inspect_refuses_unknown_methods_and_ingress_arguments_over_4_kb() {
    with_installed_dex(|env| {
        let none = encode_args(()).unwrap();
        for method in OLD_DEX.into_iter().chain(["Swap", "swap "]) {
            assert_eq!(
                inspect_refusal(env.ingress(user(1), method, none.clone())),
                format!("the DEX has no method {method:?}")
            );
        }
        // A query never meets canister_inspect_message: the replica answers it.
        let reject = env
            .query_bytes(user(1), "cross_chain_swap", none)
            .expect_err("the DEX answered an unknown query");
        assert_eq!(
            reject.error_code,
            ErrorCode::CanisterMethodNotFound,
            "{reject:?}"
        );

        let over = huge_nat(MAX_INGRESS_ARG_BYTES + 1);
        for (sender, method) in [
            (user(1), "swap"),
            (guardian(1), "guardian_pause"),
            (env.sns.governance_id, "settings_actions"),
            (
                Principal::anonymous(),
                "icrc21_canister_call_consent_message",
            ),
            (Principal::anonymous(), "get_config"),
            (Principal::anonymous(), "http_request"),
        ] {
            assert_eq!(
                inspect_refusal(env.ingress(sender, method, over.clone())),
                format!(
                    "{method}: the argument has 4097 bytes; ingress arguments have at most 4096"
                )
            );
        }
        // At 4 KB the message runs, and the method's own limit refuses it.
        assert_eq!(
            guard_refusal(env.ingress(user(1), "swap", huge_nat(MAX_INGRESS_ARG_BYTES))),
            "the argument has 4096 bytes; this method takes at most 804"
        );
        // As a query, the longer argument meets the method's limit only.
        assert_eq!(
            guard_refusal(env.query_bytes(Principal::anonymous(), "get_config", over)),
            "the argument has 4097 bytes; this method takes at most 344"
        );
    });
}

#[derive(CandidType)]
struct SetTokenPausedArgs {
    ledger: Principal,
    paused: bool,
}

#[derive(CandidType)]
struct ApproveTokenArgs {
    ledger: Principal,
    symbol: String,
    decimals: u8,
    fee: Nat,
    minting_account: Option<WireAccount>,
    ledger_kind: LedgerKind,
}

/// The debug methods of the inttest build stay callable by ingress: the two that only read
/// by anyone, the others by a signed caller. Each argument here changes nothing for good.
#[test]
fn inspect_lets_the_debug_methods_through_in_inttest_builds() {
    with_installed_dex(|env| {
        let none = || encode_args(()).unwrap();
        for method in ["debug_state_dump", "debug_custody"] {
            for sender in [Principal::anonymous(), user(1)] {
                let answer = accepted(env, sender, method, none());
                assert!(answer.is_ok(), "{method}: {answer:?}");
            }
        }
        let calls = [
            ("lose_next_ledger_reply", encode_one(0u32).unwrap()),
            // This DEX approves no ledger, so the hook never fires.
            ("trap_after_next_ledger_call", none()),
            (
                "debug_set_paused",
                encode_one(PauseState::default()).unwrap(),
            ),
            (
                "debug_set_token_paused",
                encode_one(SetTokenPausedArgs {
                    ledger: ledger(1),
                    paused: false,
                })
                .unwrap(),
            ),
            (
                "debug_approve_token",
                encode_one(ApproveTokenArgs {
                    ledger: ledger(1),
                    symbol: "X".to_string(),
                    decimals: 8,
                    fee: nat_of(20),
                    minting_account: None,
                    ledger_kind: LedgerKind::Dfinity,
                })
                .unwrap(),
            ),
        ];
        for (method, arg) in calls {
            assert_eq!(
                inspect_refusal(env.ingress(Principal::anonymous(), method, arg.clone())),
                format!("anonymous callers cannot call {method}")
            );
            let answer = accepted(env, user(1), method, arg);
            assert!(answer.is_ok(), "{method}: {answer:?}");
        }
        // The config's bytes, replaced and put back at once.
        let method = "debug_replace_config_bytes";
        let replace = |bytes: Vec<u8>| -> Vec<u8> {
            let answer = accepted(env, user(1), method, encode_one(bytes).unwrap());
            decode_one(&answer.expect("the bytes were not replaced")).unwrap()
        };
        let old = replace(b"x".to_vec());
        assert_eq!(replace(old), b"x".to_vec());
        assert_eq!(
            inspect_refusal(env.ingress(
                Principal::anonymous(),
                method,
                encode_one(b"x".to_vec()).unwrap()
            )),
            format!("anonymous callers cannot call {method}")
        );
        assert_eq!(env.config().paused, PauseState::default());
        assert!(env.tokens().is_empty());
    });
}

/// A value nested `.0` options deep, of the recursive type `μx. opt x`: one byte a level.
struct Nested(usize);

impl CandidType for Nested {
    fn _ty() -> Type {
        TypeInner::Opt(Nested::ty()).into()
    }

    fn idl_serialize<S: Serializer>(&self, serializer: S) -> Result<(), S::Error> {
        match self.0.checked_sub(1) {
            None => serializer.serialize_option::<Nested>(None),
            Some(depth) => serializer.serialize_option(Some(&Nested(depth))),
        }
    }
}

/// The most instructions a huge argument may cost the DEX when the decode guard refuses it, on
/// top of the fixed fees of its ingress message and its execution. The dearest measured is a
/// nat after the swap's argument, which candid decodes once before the decoding quota refuses
/// it: 2,404,221 instructions on 2026-12-10.
const GUARD_REFUSAL_CAP: u128 = 3_000_000;

/// The most instructions a huge nat may cost the DEX when it decodes as the swap's amount and
/// the swap refuses the amount. The guard and the cdk each decode the nat, in time quadratic
/// in its length, which the method's byte limit bounds: 6,511,797 instructions on 2026-12-10,
/// 3,685,435 more than for an amount of 19 bytes, while a one-hop swap costs 3,587,833. At one
/// cycle an instruction, that is less than the fixed fees of the message itself, 7.8 M cycles
/// for 804 bytes.
const AMOUNT_REFUSAL_CAP: u128 = 8_000_000;

/// A huge nat sent by ingress is refused before the method's code runs. Over 4 KB,
/// canister_inspect_message refuses it, the message is never inducted, and the DEX pays
/// nothing. Up to 4 KB the message runs: the decode guard refuses it by its length, or, within
/// the length, by its type or by the decoding quota, and a nat that decodes as an amount is
/// refused by the swap's own check. Each of these costs the DEX under a fixed cap.
#[test]
fn finding_15_huge_nat_ingress_rejected_cheaply() {
    with_installed_dex(|env| {
        let sender = user(1);
        let events = env.config().event_count;
        for bytes in [MAX_INGRESS_ARG_BYTES + 1, 100_000, 1_000_000] {
            let (answer, cycles) = env.ingress_cost(sender, "swap", huge_nat(bytes));
            assert_eq!(
                inspect_refusal(answer),
                format!(
                    "swap: the argument has {bytes} bytes; ingress arguments have at most 4096"
                )
            );
            assert_eq!(cycles, 0, "{bytes} bytes");
        }

        let mut costs = Vec::new();
        let mut measure = |what: &'static str, cap: u128, arg: Vec<u8>| -> Answer {
            let bytes = arg.len();
            let (answer, cycles) = env.ingress_cost(sender, "swap", arg);
            let cost = instructions(cycles, "swap", bytes);
            println!("refusal cost: {what} ({bytes} bytes): {cost} instructions");
            costs.push((what, cost, cap));
            answer
        };
        let guard = GUARD_REFUSAL_CAP;
        assert_eq!(
            guard_refusal(measure(
                "a nat of 4 KB",
                guard,
                huge_nat(MAX_INGRESS_ARG_BYTES)
            )),
            "the argument has 4096 bytes; this method takes at most 804"
        );
        let reason = guard_refusal(measure(
            "a nat for the swap",
            guard,
            huge_nat(USER_MAX_BYTES),
        ));
        assert!(
            reason.starts_with(
                "the argument does not decode within this method's limits: Fail to decode \
                 argument 0"
            ),
            "{reason}"
        );

        // The swap's amount, of 19 bytes and as long as the argument may be: both decode, and
        // the swap refuses the amount. The difference is the two decodes of the long nat.
        let short = encode_one(swap_of(nat_of(19))).unwrap();
        let base = encode_one(swap_of(Nat::from(0u8))).unwrap().len();
        let long = encode_one(swap_of(nat_of(USER_MAX_BYTES - base + 1))).unwrap();
        assert_eq!(long.len(), USER_MAX_BYTES);
        for (what, arg) in [
            ("an amount of 19 bytes", short),
            ("a nat as the swap's amount", long),
        ] {
            let answer = measure(what, AMOUNT_REFUSAL_CAP, arg);
            let reply: swap::Response = decode_one(&answer.unwrap()).unwrap();
            assert_eq!(
                reply,
                Err(SwapError::Rejected(SwapFailure::AmountTooLarge)),
                "{what}"
            );
        }

        // After a valid swap argument, a nat and a deep nesting the swap does not take: the
        // decoding quota refuses them.
        let swap = || swap_of(Nat::from(1u8));
        let base = encode_args((swap(), Nat::from(0u8))).unwrap().len();
        let arg = encode_args((swap(), nat_of(USER_MAX_BYTES - base + 1))).unwrap();
        assert_eq!(arg.len(), USER_MAX_BYTES);
        let skipped_nat = guard_refusal(measure("a nat the swap does not take", guard, arg));
        let base = encode_args((swap(), Nested(0))).unwrap().len();
        let arg = encode_args((swap(), Nested(USER_MAX_BYTES - base))).unwrap();
        assert_eq!(arg.len(), USER_MAX_BYTES);
        let nested = guard_refusal(measure("a nesting the swap does not take", guard, arg));
        for reason in [skipped_nat, nested] {
            assert!(
                reason.starts_with("the argument does not decode within this method's limits: ")
                    && reason.ends_with("Decoding cost exceeds the limit"),
                "{reason}"
            );
        }

        assert_eq!(env.config().event_count, events);
        for (what, cost, cap) in costs {
            assert!(
                cost <= cap,
                "{what} costs {cost} instructions, over the cap of {cap}"
            );
        }
    });
}

/// The methods without a decode guard. The utils macro makes ICRC-10's method without one;
/// it takes no argument, and the cdk never reads the argument of such a method, so a huge
/// one costs nothing to ignore.
const UNGUARDED: [&str; 1] = ["icrc10_supported_standards"];

/// Every method of can.did and the two hidden queries refuse a huge nat in their decode guard
/// before their code runs: as a query, by ingress from a caller canister_inspect_message lets
/// through, and within the method's own byte limit. A method added without the guard fails
/// here.
#[test]
fn every_method_of_the_interface_refuses_a_huge_nat() {
    with_installed_dex(|env| {
        let mut methods = interface();
        for method in SIGNED
            .into_iter()
            .chain(GOVERNANCE_METHODS)
            .chain(["guardian_pause"])
        {
            let listed = methods.iter().any(|(name, _)| name == method);
            assert!(listed, "can.did has no {method}");
        }
        methods.extend(HIDDEN_QUERIES.map(|method| (method.to_string(), true)));
        let events = env.config().event_count;
        for (method, query) in &methods {
            let method = method.as_str();
            let sender = if method == "guardian_pause" {
                guardian(1)
            } else if GOVERNANCE_METHODS.contains(&method) {
                env.sns.governance_id
            } else {
                user(1)
            };
            let by_query =
                query.then(|| env.query_bytes(Principal::anonymous(), method, huge_nat(100_000)));
            let by_ingress = env.ingress(sender, method, huge_nat(MAX_INGRESS_ARG_BYTES));
            if UNGUARDED.contains(&method) {
                for answer in by_query.into_iter().chain([by_ingress]) {
                    assert!(answer.is_ok(), "{method}: {answer:?}");
                }
                continue;
            }
            let mut max = MAX_INGRESS_ARG_BYTES;
            for (answer, bytes) in [
                (by_query, 100_000),
                (Some(by_ingress), MAX_INGRESS_ARG_BYTES),
            ] {
                let Some(answer) = answer else { continue };
                let reason = guard_refusal(answer);
                let prefix = format!("the argument has {bytes} bytes; this method takes at most ");
                match reason.strip_prefix(&prefix) {
                    Some(limit) => max = limit.parse().unwrap(),
                    // Only http_request takes more than an ingress message carries.
                    None if method == "http_request" && bytes == MAX_INGRESS_ARG_BYTES => {
                        assert!(is_guard_reason(&reason), "{reason}")
                    }
                    None => panic!("{method}: {reason}"),
                }
            }
            let fits = huge_nat(max.min(MAX_INGRESS_ARG_BYTES));
            let reason = guard_refusal(env.ingress(sender, method, fits));
            assert!(
                reason.starts_with("the argument does not decode within this method's limits: "),
                "{method}: {reason}"
            );
        }
        assert_eq!(env.config().event_count, events);
    });
}

/// SNS governance calls a validator with a proposal's payload as its argument, so a payload
/// that is a huge nat meets the validator's decode guard, and SNS makes no proposal. The
/// executor is never called for a payload its validator refused.
#[test]
fn a_proposal_whose_payload_is_a_huge_nat_is_refused_by_the_validator_guard() {
    with_installed_dex(|env| {
        env.register_functions();
        let config = env.config();
        for function in [SETTINGS, SAFETY, TREASURY] {
            assert_refused(
                &env.propose_payload(function, huge_nat(5_000)),
                "the argument has 5000 bytes; this method takes at most 4032",
            );
            assert_refused(
                &env.propose_payload(function, huge_nat(4_000)),
                "the argument does not decode within this method's limits: ",
            );
        }
        assert_eq!(env.config(), config);
    });
}

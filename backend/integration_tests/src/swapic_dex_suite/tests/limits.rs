//! What a caller may send, on PocketIC: the rules canister_inspect_message applies to ingress,
//! the decode guard every method of can.did runs first, and what a refused huge argument costs
//! the DEX (finding 15). Queries take no ingress, and the door decodes a swap's argument as its
//! guard does, so the guard of those methods is reached from another canister, which never
//! meets canister_inspect_message and whose calls the DEX pays for.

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
    quote_many, Account as WireAccount, Destination, ExactInputParams, GetEventsArgs,
    GuardianError, LedgerKind, PathKey, PauseState, PauseSwitch, PauseTarget, PoolKey, QuoteArgs,
    Source, SwapFailure, SwapRoute,
};
use types::{HttpRequest, HttpResponse};

use crate::swapic_dex_suite::setup::custody::user;
use crate::swapic_dex_suite::setup::fake_ledger::FakeLedger;
use crate::swapic_dex_suite::setup::gate::{
    caller_canister, door_refusal, query_only, rejected, would_fail, CANISTER_REJECT,
};
use crate::swapic_dex_suite::setup::governance::{assert_refused, SAFETY, SETTINGS, TREASURY};
use crate::swapic_dex_suite::setup::safety::{
    guard_refusal, huge_nat, inspect_refusal, instructions, interface, is_guard_reason, Answer,
    MAX_INGRESS_ARG_BYTES, NAT_OR_INT,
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

/// The methods with a decode guard that take no argument. The cdk never reads the argument
/// of such a method, so the guard checks its length alone.
const NO_ARGUMENT: [&str; 2] = ["get_config", "__get_candid_interface_tmp_hack"];

/// The longest argument a user method takes: twice the largest valid one.
const USER_MAX_BYTES: usize = 804;

/// The longest argument quote_many takes: twice twenty four-hop routes.
const QUOTE_MANY_MAX_BYTES: usize = 4_036;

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

/// The guard's refusal of a call from a canister: the DEX rejected it as a canister.
#[track_caller]
fn guard_reject<T: std::fmt::Debug>(answer: Result<T, String>) -> String {
    let (code, message) = rejected(answer);
    assert_eq!(code, CANISTER_REJECT, "{message}");
    message
}

/// PocketIC runs canister_inspect_message on ingress, as the IC does. An anonymous swap comes
/// back as a trap with the inspect reason, and the DEX paid nothing for it: the message was
/// never inducted. Signed, the same message meets the door, which runs the swap's checks and
/// refuses it for its unapproved token, for nothing too. The swap method itself never traps
/// on such a swap: from another canister, which never meets canister_inspect_message, the
/// message runs, the swap answers with a typed error, and the DEX pays.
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

        let failure = SwapFailure::TokenNotApproved { token: ledger(1) };
        let (answer, cycles) = env.ingress_cost(user(1), "swap", arg.clone());
        assert_eq!(door_refusal(answer).reason, would_fail(&failure));
        assert_eq!(cycles, 0);

        let caller = caller_canister(env);
        let (answer, cost) = env.canister_call_cost(&caller, "swap", arg);
        let reply: swap::Response = decode_one(&answer.expect("the canister's swap was rejected"))
            .expect("the swap's answer does not decode");
        assert_eq!(reply, Err(SwapError::Rejected(failure)));
        assert!(cost > 0);
    });
}

#[test]
fn inspect_refuses_anonymous_callers_of_the_update_methods() {
    with_installed_dex(|env| {
        // canister_inspect_message reads no argument, so any bytes do.
        let arg = huge_nat(64);
        let caller = caller_canister(env);
        for method in SIGNED {
            assert_eq!(
                inspect_refusal(env.ingress(Principal::anonymous(), method, arg.clone())),
                format!("anonymous callers cannot call {method}")
            );
            if method == "swap" {
                // Signed, the swap meets the door, which decodes its argument as the swap's
                // guard does and refuses the nat for nothing. From a canister, the guard does.
                let (answer, cycles) = env.ingress_cost(user(1), method, arg.clone());
                let reason = door_refusal(answer).reason;
                let guard = guard_reject(env.canister_call_cost(&caller, method, arg.clone()).0);
                assert!(is_guard_reason(&guard), "{method}: {guard}");
                assert_eq!(reason, format!("swap: {guard}"));
                assert_eq!(cycles, 0);
                continue;
            }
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

/// `query_arguments` covers every query of can.did and the hidden ones.
fn every_query() -> Vec<(&'static str, Vec<u8>)> {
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
    arguments
}

/// Ingress always asks for the update route, which the DEX pays for. Every query, the hidden
/// ones too, refuses it from everyone, with a reason that says to send a query call, and the
/// DEX pays nothing.
#[test]
fn eff_queries_refused_by_the_update_route() {
    with_installed_dex(|env| {
        let events = env.config().event_count;
        for (method, arg) in every_query() {
            for sender in [
                Principal::anonymous(),
                user(1),
                guardian(1),
                env.sns.governance_id,
            ] {
                let (answer, cycles) = env.ingress_cost(sender, method, arg.clone());
                assert_eq!(inspect_refusal(answer), query_only(method), "{sender}");
                assert_eq!(cycles, 0, "{method} from {sender}");
            }
        }
        assert_eq!(env.config().event_count, events);
    });
}

/// Every query, the hidden ones too, still answers anyone by the query route, and another
/// canister by a call, which never meets canister_inspect_message.
#[test]
fn eff_queries_still_answer_by_the_query_route() {
    with_installed_dex(|env| {
        let caller = caller_canister(env);
        for (method, arg) in every_query() {
            for sender in [Principal::anonymous(), user(1)] {
                let answer = env.query_bytes(sender, method, arg.clone());
                assert!(answer.is_ok(), "{method} from {sender}: {answer:?}");
            }
            let (answer, _) = env.canister_call_cost(&caller, method, arg);
            assert!(answer.is_ok(), "{method} from a canister: {answer:?}");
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
        let too_long = "the argument has 4096 bytes; this method takes at most 804";
        assert_eq!(
            guard_refusal(env.ingress(user(1), "withdraw", huge_nat(MAX_INGRESS_ARG_BYTES))),
            too_long
        );
        // A swap of 4 KB meets the door, which refuses it by the swap's own limit, for
        // nothing; from a canister, the swap's guard refuses it.
        let (answer, cycles) = env.ingress_cost(user(1), "swap", huge_nat(MAX_INGRESS_ARG_BYTES));
        assert_eq!(door_refusal(answer).reason, format!("swap: {too_long}"));
        assert_eq!(cycles, 0);
        let caller = caller_canister(env);
        let answer = env
            .canister_call_cost(&caller, "swap", huge_nat(MAX_INGRESS_ARG_BYTES))
            .0;
        assert_eq!(guard_reject(answer), too_long);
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

#[derive(CandidType)]
struct FillTicksArgs {
    pool: u32,
    first_tick: i32,
    count: u32,
    remove: bool,
}

/// The debug methods of the inttest build take ingress only from their caller: SNS
/// governance, which the tests stand in for, and for `debug_replace_config_bytes` a
/// controller of the DEX, here SNS root. Inspect refuses every other caller of the seven
/// updates SNS governance calls. `debug_replace_config_bytes` must run while the stored config
/// does not decode, so inspect only refuses the anonymous principal for it, and its guard
/// refuses every signed caller that is not a controller. The two debug queries take no ingress
/// at all, their caller's included, and answer it by the query route. Each argument here
/// changes nothing for good.
#[test]
fn inspect_lets_the_debug_methods_through_only_from_their_caller_in_inttest_builds() {
    with_installed_dex(|env| {
        let none = || encode_args(()).unwrap();
        let strangers = [
            Principal::anonymous(),
            user(1),
            guardian(1),
            env.sns.root_id,
        ];
        for method in ["debug_state_dump", "debug_custody"] {
            for sender in strangers.into_iter().chain([env.debug_caller()]) {
                let (answer, cycles) = env.ingress_cost(sender, method, none());
                assert_eq!(inspect_refusal(answer), query_only(method), "{sender}");
                assert_eq!(cycles, 0);
            }
            let answer = env.query_bytes(env.debug_caller(), method, none());
            assert!(answer.is_ok(), "{method}: {answer:?}");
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
            // No rows: the pool does not exist, and nothing is written.
            (
                "debug_fill_ticks",
                encode_one(FillTicksArgs {
                    pool: u32::MAX,
                    first_tick: 0,
                    count: 0,
                    remove: true,
                })
                .unwrap(),
            ),
            // The default budget, which the door already has.
            ("debug_set_door_budget", encode_one(None::<u64>).unwrap()),
        ];
        for (method, arg) in calls {
            for sender in strangers {
                assert_eq!(
                    inspect_refusal(env.ingress(sender, method, arg.clone())),
                    format!("{method}: only SNS governance calls this method, never by ingress"),
                    "{sender}"
                );
            }
            let answer = accepted(env, env.debug_caller(), method, arg);
            assert!(answer.is_ok(), "{method}: {answer:?}");
        }
        // The config's bytes, replaced and put back at once.
        let method = "debug_replace_config_bytes";
        let x = encode_one(b"x".to_vec()).unwrap();
        assert_eq!(
            inspect_refusal(env.ingress(Principal::anonymous(), method, x.clone())),
            format!("anonymous callers cannot call {method}")
        );
        for sender in [user(1), guardian(1), env.debug_caller()] {
            assert_eq!(
                guard_refusal(accepted(env, sender, method, x.clone())),
                format!(
                    "only a controller of the DEX may call this method, and {sender} is not one"
                )
            );
        }
        let replace = |bytes: Vec<u8>| -> Vec<u8> {
            let answer = accepted(env, env.sns.root_id, method, encode_one(bytes).unwrap());
            decode_one(&answer.expect("the bytes were not replaced")).unwrap()
        };
        let old = replace(b"x".to_vec());
        assert_eq!(replace(old), b"x".to_vec());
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
/// nat sent as the swap's argument, which candid refuses by its type before it reads the nat:
/// 420,759 instructions on 2026-12-10.
const GUARD_REFUSAL_CAP: u128 = 1_000_000;

/// The most instructions a long nat in the swap's argument may cost the DEX: as the swap's
/// amount, which the swap refuses, or after the argument, which the guard and the cdk skip
/// before the swap answers. The guard and the cdk each decode the nat, in time quadratic in its
/// length, which the method's byte limit bounds: 6,511,375 and 6,693,840 instructions on
/// 2026-12-10, while a swap with an amount of 19 bytes costs 2,826,032. At one cycle an
/// instruction, that is less than the fixed fees of the message itself, 7.8 M cycles for 804
/// bytes.
const LONG_NAT_CAP: u128 = 8_000_000;

/// The most instructions a nesting after the swap's argument may cost the DEX: 780 options
/// deep, the most the byte limit leaves room for, which the guard and the cdk each skip one
/// level at a time. 10,994,991 instructions on 2026-12-10.
const NESTING_CAP: u128 = 13_000_000;

/// A huge nat sent by ingress is refused before the method's code runs. Over 4 KB,
/// canister_inspect_message refuses it, the message is never inducted, and the DEX pays
/// nothing. Up to 4 KB, the door decodes the swap's argument as the swap's guard does and runs
/// the swap's checks, so it refuses each of these too, for nothing. From another canister,
/// which never meets the door, the call runs: the decode guard refuses the nat by its length,
/// or, within the length, by its type, and a nat that decodes as an amount is refused by the
/// swap's own check. A nat or a nesting after the swap's argument is skipped, as the cdk's own
/// decode skips it, and the swap answers. Each of these costs the DEX under a fixed cap.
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

        let caller = caller_canister(env);
        let mut costs = Vec::new();
        // The door's reason for `arg` by ingress, which costs the DEX nothing, and the answer
        // of the same call from a canister, whose cost is kept.
        let mut measure = |what: &'static str, cap: u128, arg: Vec<u8>| {
            let bytes = arg.len();
            let (answer, cycles) = env.ingress_cost(sender, "swap", arg.clone());
            let door = door_refusal(answer).reason;
            assert_eq!(cycles, 0, "{what}");
            let (answer, cost) = env.canister_call_cost(&caller, "swap", arg);
            println!("refusal cost: {what} ({bytes} bytes), from a canister: {cost} instructions");
            costs.push((what, cost, cap));
            (door, answer)
        };
        let guard = GUARD_REFUSAL_CAP;
        let (door, answer) = measure("a nat of 4 KB", guard, huge_nat(MAX_INGRESS_ARG_BYTES));
        let reason = guard_reject(answer);
        assert_eq!(
            reason,
            "the argument has 4096 bytes; this method takes at most 804"
        );
        assert_eq!(door, format!("swap: {reason}"));
        let (door, answer) = measure("a nat for the swap", guard, huge_nat(USER_MAX_BYTES));
        let reason = guard_reject(answer);
        assert!(
            reason.starts_with(
                "the argument does not decode within this method's limits: Fail to decode \
                 argument 0"
            ),
            "{reason}"
        );
        assert_eq!(door, format!("swap: {reason}"));

        // The swap's amount, of 19 bytes and as long as the argument may be: both decode, and
        // the swap refuses the amount. The difference is the decode of the long nat.
        let short = encode_one(swap_of(nat_of(19))).unwrap();
        let base = encode_one(swap_of(Nat::from(0u8))).unwrap().len();
        let long = encode_one(swap_of(nat_of(USER_MAX_BYTES - base + 1))).unwrap();
        assert_eq!(long.len(), USER_MAX_BYTES);
        for (what, arg) in [
            ("an amount of 19 bytes", short),
            ("a nat as the swap's amount", long),
        ] {
            let (door, answer) = measure(what, LONG_NAT_CAP, arg);
            let reply: swap::Response = decode_one(&answer.unwrap()).unwrap();
            let failure = SwapFailure::AmountTooLarge;
            assert_eq!(reply, Err(SwapError::Rejected(failure.clone())), "{what}");
            assert_eq!(door, would_fail(&failure), "{what}");
        }

        // After a valid swap argument, a nat and a deep nesting the swap does not take: the
        // guard skips them as the cdk's own decode does, and the swap answers.
        let swap = || swap_of(Nat::from(1u8));
        let base = encode_args((swap(), Nat::from(0u8))).unwrap().len();
        let arg = encode_args((swap(), nat_of(USER_MAX_BYTES - base + 1))).unwrap();
        assert_eq!(arg.len(), USER_MAX_BYTES);
        let skipped_nat = measure("a nat the swap does not take", LONG_NAT_CAP, arg);
        let base = encode_args((swap(), Nested(0))).unwrap().len();
        let arg = encode_args((swap(), Nested(USER_MAX_BYTES - base))).unwrap();
        assert_eq!(arg.len(), USER_MAX_BYTES);
        let nested = measure("a nesting the swap does not take", NESTING_CAP, arg);
        let failure = SwapFailure::TokenNotApproved { token: ledger(1) };
        for (door, answer) in [skipped_nat, nested] {
            let reply: swap::Response = decode_one(&answer.unwrap()).unwrap();
            assert_eq!(reply, Err(SwapError::Rejected(failure.clone())));
            assert_eq!(door, would_fail(&failure));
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

/// Sends `arg` to `method` as an update: by ingress from `sender` when canister_inspect_message
/// lets the message through to the method; for a query, which takes no ingress, and for the
/// swap, whose argument the door decodes as its guard does, by a call from `caller`, after
/// checking that the same ingress is refused for nothing. Returns the reply, or the reason of
/// the method's decode guard.
fn by_update(
    env: &DexEnv,
    caller: &FakeLedger,
    sender: Principal,
    (method, query): (&str, bool),
    arg: Vec<u8>,
) -> Result<Vec<u8>, String> {
    if !query && method != "swap" {
        return match env.ingress(sender, method, arg) {
            Ok(reply) => Ok(reply),
            refused => Err(guard_refusal(refused)),
        };
    }
    let (answer, cycles) = env.ingress_cost(sender, method, arg.clone());
    assert_eq!(cycles, 0, "{method}");
    let refused = if query {
        assert_eq!(inspect_refusal(answer), query_only(method));
        None
    } else {
        Some(door_refusal(answer).reason)
    };
    match env.canister_call_cost(caller, method, arg).0 {
        Ok(reply) => Ok(reply),
        rejected => {
            let reason = guard_reject(rejected);
            if let Some(door) = refused {
                assert_eq!(door, format!("swap: {reason}"));
            }
            Err(reason)
        }
    }
}

/// Every method of can.did and the two hidden queries refuse a huge nat in their decode guard
/// before their code runs: as a query, as an update, and within the method's own byte limit.
/// An update is ingress from a caller canister_inspect_message lets through, or, for the
/// queries and the swap, which it refuses, a call from another canister. http_request refuses
/// a nat within its limit of 64 KiB for being one. A method without an argument never reads
/// it, so within its limit a nat passes, as the cdk lets it. A method added without the guard
/// fails here.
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
        let caller = caller_canister(env);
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
            let update = |arg| by_update(env, &caller, sender, (method, *query), arg);
            let by_query = query.then(|| {
                match env.query_bytes(Principal::anonymous(), method, huge_nat(100_000)) {
                    Ok(reply) => Ok(reply),
                    refused => Err(guard_refusal(refused)),
                }
            });
            let by_update = update(huge_nat(MAX_INGRESS_ARG_BYTES));
            if UNGUARDED.contains(&method) {
                for answer in by_query.into_iter().chain([by_update]) {
                    assert!(answer.is_ok(), "{method}: {answer:?}");
                }
                continue;
            }
            if method == "http_request" {
                let by_query = by_query.expect("http_request is a query");
                assert_eq!(
                    by_query,
                    Err("the argument has 100000 bytes; this method takes at most 65536".into())
                );
                assert_eq!(by_update, Err(NAT_OR_INT.to_string()));
                continue;
            }
            let mut max = MAX_INGRESS_ARG_BYTES;
            for (answer, bytes) in [
                (by_query, 100_000),
                (Some(by_update), MAX_INGRESS_ARG_BYTES),
            ] {
                let Some(answer) = answer else { continue };
                let reason = answer.expect_err(method);
                let prefix = format!("the argument has {bytes} bytes; this method takes at most ");
                match reason.strip_prefix(&prefix) {
                    Some(limit) => max = limit.parse().unwrap(),
                    // guardian_pause and the governance methods take as much as an ingress
                    // message carries.
                    None if (method == "guardian_pause"
                        || GOVERNANCE_METHODS.contains(&method))
                        && bytes == MAX_INGRESS_ARG_BYTES =>
                    {
                        assert!(
                            reason.starts_with(
                                "the argument does not decode within this method's limits: "
                            ),
                            "{reason}"
                        )
                    }
                    None => panic!("{method}: {reason}"),
                }
            }
            let fits = update(huge_nat(max.min(MAX_INGRESS_ARG_BYTES)));
            if NO_ARGUMENT.contains(&method) {
                assert!(fits.is_ok(), "{method}: {fits:?}");
                continue;
            }
            let reason = fits.expect_err(method);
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
                &env.propose_payload(function, huge_nat(17_000)),
                "the argument has 17000 bytes; this method takes at most 16844",
            );
            assert_refused(
                &env.propose_payload(function, huge_nat(16_000)),
                "the argument does not decode within this method's limits: ",
            );
        }
        assert_eq!(env.config(), config);
    });
}

/// get_config and the candid query take no argument, and the cdk never reads theirs, so the
/// decode guard checks its length alone: an empty argument, without even candid's magic
/// bytes, gets the answer of candid's empty argument list, by query and by a call from
/// another canister. Both are queries, so ingress is refused for nothing.
#[test]
fn a_method_without_an_argument_takes_an_empty_argument() {
    with_installed_dex(|env| {
        let caller = caller_canister(env);
        for method in NO_ARGUMENT {
            let none = encode_args(()).unwrap();
            let candid = env
                .query_bytes(Principal::anonymous(), method, none)
                .unwrap();
            let empty = env.query_bytes(Principal::anonymous(), method, Vec::new());
            assert_eq!(empty.unwrap(), candid, "{method}");
            let empty = by_update(env, &caller, user(1), (method, true), Vec::new());
            assert_eq!(empty.unwrap(), candid, "{method}");
        }
    });
}

/// What an HTTP gateway sends to http_request: the browser's request and
/// `certificate_version`, a field the DEX's type does not have.
#[derive(CandidType)]
struct GatewayRequest {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body: ByteBuf,
    certificate_version: Option<u16>,
}

/// A gateway's request for the metrics, `bytes` long: 32 headers and a cookie header that
/// takes the rest.
fn browser_request(bytes: usize) -> GatewayRequest {
    let mut headers: Vec<(String, String)> = (0..32)
        .map(|n| (format!("x-header-{n:02}"), "v".repeat(64)))
        .collect();
    headers.push(("cookie".to_string(), String::new()));
    let mut request = GatewayRequest {
        method: "GET".to_string(),
        url: "/metrics".to_string(),
        headers,
        body: ByteBuf::new(),
        certificate_version: Some(2),
    };
    // A cookie of 16 KiB or more takes two bytes more for its length.
    let cookie = bytes - encode_one(&request).unwrap().len() - 2;
    assert!(cookie >= 16 * 1024, "{bytes} bytes");
    request.headers.last_mut().unwrap().1 = "c".repeat(cookie);
    assert_eq!(encode_one(&request).unwrap().len(), bytes);
    request
}

/// A browser with many cookies sends a request far longer than the old limit of 14,586 bytes,
/// and the gateway forwards it as a query with `certificate_version`. The DEX answers it, up
/// to 64 KiB; one byte more is refused for its length. A nat in it is refused before anything
/// decodes.
#[test]
fn http_request_answers_a_browser_request_with_many_cookies() {
    with_installed_dex(|env| {
        for bytes in [32 * 1024, 48 * 1024, 64 * 1024] {
            let arg = encode_one(browser_request(bytes)).unwrap();
            let answer = env.query_bytes(Principal::anonymous(), "http_request", arg);
            let reply = answer.unwrap_or_else(|reject| panic!("{bytes} bytes: {reject:?}"));
            let response: HttpResponse = decode_one(&reply).unwrap();
            assert_eq!(response.status_code, 200, "{bytes} bytes");
        }
        let too_long = encode_one(browser_request(64 * 1024 + 1)).unwrap();
        let answer = env.query_bytes(Principal::anonymous(), "http_request", too_long);
        assert_eq!(
            guard_refusal(answer),
            "the argument has 65537 bytes; this method takes at most 65536"
        );
        let with_nat = encode_args((browser_request(32 * 1024), Nat::from(0u8))).unwrap();
        let answer = env.query_bytes(Principal::anonymous(), "http_request", with_nat);
        assert_eq!(guard_refusal(answer), NAT_OR_INT);
    });
}

/// A canister id, 10 bytes, as every ledger's.
fn canister_id(n: u16) -> Principal {
    let [high, low] = n.to_be_bytes();
    Principal::from_slice(&[high, low, 0, 0, 0, 0, 0xD0, 0, 1, 1])
}

/// Every switch, then `tokens` ledgers the DEX never approved.
fn guardian_list(tokens: u16) -> Vec<PauseTarget> {
    let switches = [
        PauseSwitch::Swaps,
        PauseSwitch::AddLiquidity,
        PauseSwitch::RemoveLiquidity,
        PauseSwitch::Deposits,
        PauseSwitch::Withdrawals,
    ]
    .map(PauseTarget::Switch);
    let tokens = (0..tokens).map(|n| PauseTarget::Token(canister_id(n)));
    switches.into_iter().chain(tokens).collect()
}

fn fits_in_ingress(list: &[PauseTarget]) -> bool {
    encode_one(list).unwrap().len() <= MAX_INGRESS_ARG_BYTES
}

/// A guardian may pause as much as one ingress message carries: every switch and the most
/// ledgers that fit, and the most targets, every one a switch. Both reach the method: it
/// refuses the first ledger, which the DEX never approved, and pauses every switch. One ledger
/// more is longer than canister_inspect_message lets through.
#[test]
fn guardian_pause_takes_the_longest_list_an_ingress_message_carries() {
    with_installed_dex(|env| {
        let mut tokens = 0;
        while fits_in_ingress(&guardian_list(tokens + 1)) {
            tokens += 1;
        }
        assert_eq!(tokens, 309);
        let reply = env.try_guardian_pause(guardian(1), guardian_list(tokens));
        assert_eq!(
            reply.expect("the longest list with ledgers was refused"),
            Err(GuardianError::TokenNotApproved {
                token: canister_id(0)
            })
        );
        let longer = guardian_list(tokens + 1);
        let bytes = encode_one(&longer).unwrap().len();
        assert_eq!(
            inspect_refusal(env.try_guardian_pause(guardian(1), longer)),
            format!("guardian_pause: the argument has {bytes} bytes; ingress arguments have at most 4096")
        );
        assert_eq!(env.config().paused, PauseState::default());
        let switches = |n: usize| -> Vec<PauseTarget> {
            guardian_list(0).into_iter().cycle().take(n).collect()
        };
        let mut most = 0;
        while fits_in_ingress(&switches(most + 1)) {
            most += 1;
        }
        assert_eq!(most, 2_019);
        let reply = env.try_guardian_pause(guardian(1), switches(most));
        assert_eq!(
            reply.expect("the most switches were refused"),
            Ok(PauseState {
                swaps: true,
                add_liquidity: true,
                remove_liquidity: true,
                deposits: true,
                withdrawals: true,
            })
        );
    });
}

/// A one-hop route of `amount_in`.
fn route_of(amount_in: Nat) -> QuoteArgs {
    QuoteArgs::ExactInput {
        token_in: ledger(1),
        path: vec![PathKey {
            intermediary_token: ledger(2),
            fee: 3_000,
        }],
        amount_in,
    }
}

/// The most instructions a nat as long as a 4 KB method's argument may cost the DEX. Candid
/// decodes a nat in time quadratic in its length, before it charges the decoding quota for it:
/// 78,557,921 instructions as quote_many's amount and 81,088,928 after a guardian's list, by
/// ingress on 2026-12-10, when the guard and the cdk each decoded it. quote_many now decodes
/// it once, and takes it only from a canister. The fixed fees of such a message are about
/// 14.3 M cycles.
const LONG_NAT_4_KB_CAP: u128 = 100_000_000;

/// The most instructions the deepest nesting the skipping quota allows after quote_many's
/// routes may cost the DEX by ingress: 3,332 options deep, which the guard and the cdk each
/// skip one level at a time. 34,152,553 instructions on 2026-12-10.
const DEEPEST_NESTING_CAP: u128 = 45_000_000;

/// `routes`, then a value nested `depth` options deep, built without recursion.
fn routes_then_nesting(routes: &[QuoteArgs], depth: usize) -> Vec<u8> {
    let mut arg = encode_args((routes, Nested(1))).unwrap();
    assert_eq!(arg.split_off(arg.len() - 2), [1, 0]);
    arg.extend(std::iter::repeat_n(1, depth));
    arg.push(0);
    arg
}

/// The dearest arguments of the 4 KB methods cost the DEX under a cap: a nat as long as the
/// argument may be, as quote_many's amount and after a guardian's list, and the deepest
/// nesting after quote_many's routes. A guardian sends its list by ingress; quote_many, a
/// query, takes no ingress, so the DEX pays for it only when another canister calls it. The
/// wasm skips that nesting one level at a time without a trap, as the cdk's own decode does,
/// up to the skipping quota, and one level more is refused by that quota.
#[test]
fn the_dearest_4_kb_arguments_cost_the_dex_under_a_cap() {
    with_installed_dex(|env| {
        let caller = caller_canister(env);
        let mut costs = Vec::new();
        let mut measure =
            |what: &'static str, cap: u128, sender: Principal, method: &str, arg: Vec<u8>| {
                let bytes = arg.len();
                let (answer, cost) = if method == "quote_many" {
                    let (answer, cycles) = env.ingress_cost(sender, method, arg.clone());
                    assert_eq!(inspect_refusal(answer), query_only(method));
                    assert_eq!(cycles, 0);
                    env.canister_call_cost(&caller, method, arg)
                } else {
                    let (answer, cycles) = env.ingress_cost(sender, method, arg);
                    let answer = answer.map_err(|reject| format!("{reject:?}"));
                    (answer, instructions(cycles, method, bytes))
                };
                println!("4 KB cost: {what} ({bytes} bytes): {cost} instructions");
                costs.push((what, cost, cap));
                answer.unwrap_or_else(|error| panic!("{what}: {error}"))
            };
        let anyone = Principal::anonymous();
        let base = encode_one(vec![route_of(Nat::from(0u8))]).unwrap().len();
        let arg = encode_one(vec![route_of(nat_of(QUOTE_MANY_MAX_BYTES - base + 1))]).unwrap();
        assert_eq!(arg.len(), QUOTE_MANY_MAX_BYTES);
        let reply = measure(
            "quote_many's amount",
            LONG_NAT_4_KB_CAP,
            anyone,
            "quote_many",
            arg,
        );
        let reply: quote_many::Response = decode_one(&reply).unwrap();
        assert_eq!(reply, vec![Err(SwapFailure::AmountTooLarge)]);

        let list = vec![PauseTarget::Switch(PauseSwitch::Swaps)];
        let base = encode_args((&list, Nat::from(0u8))).unwrap().len();
        let arg = encode_args((&list, nat_of(MAX_INGRESS_ARG_BYTES - base + 1))).unwrap();
        assert_eq!(arg.len(), MAX_INGRESS_ARG_BYTES);
        let what = "a nat after a guardian's list";
        let reply = measure(what, LONG_NAT_4_KB_CAP, guardian(1), "guardian_pause", arg);
        let reply: Result<PauseState, GuardianError> = decode_one(&reply).unwrap();
        assert!(reply.unwrap().swaps);

        let routes = vec![route_of(Nat::from(1u8))];
        let answers = |depth: usize| {
            let arg = routes_then_nesting(&routes, depth);
            env.query_bytes(anyone, "quote_many", arg).is_ok()
        };
        let (mut deepest, mut refused) = (500, 4_000);
        assert!(answers(deepest) && !answers(refused));
        while refused - deepest > 1 {
            let middle = (deepest + refused) / 2;
            if answers(middle) {
                deepest = middle;
            } else {
                refused = middle;
            }
        }
        assert_eq!(deepest, 3_332);
        let reason = guard_refusal(env.query_bytes(
            anyone,
            "quote_many",
            routes_then_nesting(&routes, refused),
        ));
        assert!(
            reason.ends_with("Skipping cost exceeds the limit"),
            "{reason}"
        );
        let arg = routes_then_nesting(&routes, deepest);
        let what = "the deepest nesting after quote_many's routes";
        let reply = measure(what, DEEPEST_NESTING_CAP, anyone, "quote_many", arg);
        let reply: quote_many::Response = decode_one(&reply).unwrap();
        assert_eq!(reply.len(), 1);

        for (what, cost, cap) in costs {
            assert!(
                cost <= cap,
                "{what} costs {cost} instructions, over the cap of {cap}"
            );
        }
    });
}

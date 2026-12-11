//! The build items of the fix round, on PocketIC. The test hooks of an inttest build answer
//! only their caller: a canister call or a query never meets canister_inspect_message, so each
//! hook's own guard refuses everyone else (FR09).

use candid::{encode_args, Principal};

use crate::swapic_dex_suite::setup::custody::user;
use crate::swapic_dex_suite::setup::fake_ledger::{FakeLedger, OutgoingCall};
use crate::swapic_dex_suite::setup::ledgers::{install, LedgerCode};
use crate::swapic_dex_suite::setup::safety::guard_refusal;
use crate::swapic_dex_suite::setup::{guardian, with_installed_dex, DexEnv};

/// The test hooks of an inttest build.
const DEBUG_METHODS: [&str; 8] = [
    "debug_approve_token",
    "debug_custody",
    "debug_replace_config_bytes",
    "debug_set_paused",
    "debug_set_token_paused",
    "debug_state_dump",
    "lose_next_ledger_reply",
    "trap_after_next_ledger_call",
];

/// The test hooks that are queries.
const DEBUG_QUERIES: [&str; 2] = ["debug_custody", "debug_state_dump"];

/// A canister the DEX never approved, which calls the DEX as itself: a fake ledger.
fn stranger_canister(env: &DexEnv) -> FakeLedger {
    let id = install(&env.pic.borrow(), LedgerCode::Fake, user(9), 10);
    FakeLedger {
        pic: env.pic.clone(),
        id,
    }
}

/// What the guard of the test hook `method` answers `caller`.
fn guard_reason(env: &DexEnv, method: &str, caller: Principal) -> String {
    if method == "debug_replace_config_bytes" {
        format!("only a controller of the DEX may call this method, and {caller} is not one")
    } else {
        format!(
            "only SNS governance ({}) may call this method",
            env.sns.governance_id
        )
    }
}

/// Every test hook refuses a canister that is not its caller, and every hook that is a query
/// refuses a query from anyone but SNS governance, SNS root included. The argument is empty,
/// so a hook that let the call through would trap on it instead of answering the guard's
/// reason. Nothing is written.
#[test]
fn fix_inttest_debug_methods_refuse_other_callers_by_canister_call_and_query() {
    with_installed_dex(|env| {
        let events = env.config().event_count;
        let stranger = stranger_canister(env);
        let empty = || encode_args(()).unwrap();
        for method in DEBUG_METHODS {
            let call = OutgoingCall {
                canister: env.dex,
                method: method.to_string(),
                arg: empty(),
            };
            let error = stranger.call_as_ledger(call).expect_err(method);
            let reason = guard_reason(env, method, stranger.id);
            assert!(error.contains(&reason), "{method}: {error}");
        }
        for method in DEBUG_QUERIES {
            for sender in [
                Principal::anonymous(),
                user(1),
                guardian(1),
                env.sns.root_id,
            ] {
                let answer = env.query_bytes(sender, method, empty());
                assert_eq!(guard_refusal(answer), guard_reason(env, method, sender));
            }
            let answer = env.query_bytes(env.debug_caller(), method, empty());
            assert!(answer.is_ok(), "{method}: {answer:?}");
        }
        assert_eq!(env.config().event_count, events);
    });
}

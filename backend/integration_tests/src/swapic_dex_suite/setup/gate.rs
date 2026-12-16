//! The gate of canister_inspect_message as the tests see it: the door's refusals of a swap,
//! the refusal of a query sent by ingress, and calls from another canister, which never meet
//! the gate and which the DEX pays for.

use std::fmt::Debug;

use candid::{encode_one, CandidType};
use pocket_ic::RejectResponse;
use swapic_dex_api_canister::SwapFailure;

use crate::swapic_dex_suite::setup::custody::user;
use crate::swapic_dex_suite::setup::fake_ledger::{FakeLedger, OutgoingCall};
use crate::swapic_dex_suite::setup::ledgers::{install, LedgerCode};
use crate::swapic_dex_suite::setup::safety::inspect_refusal;
use crate::swapic_dex_suite::setup::trading::EXECUTION_CYCLES;
use crate::swapic_dex_suite::setup::DexEnv;

/// The door's reason for a swap it stopped checking at its instruction budget.
pub const OVER_BUDGET: &str =
    "swap: this swap needs more steps than one ingress swap can check; split it into smaller \
     swaps";

/// The door's reason for a swap that would fail with `failure`.
pub fn would_fail(failure: &SwapFailure) -> String {
    format!("swap: the swap would fail, so the DEX refused it before it ran: {failure:?}")
}

/// canister_inspect_message's reason for a query sent by ingress.
pub fn query_only(method: &str) -> String {
    format!(
        "{method} is a query: call it by a query call, which the DEX takes from anyone; the DEX \
         refuses it as an update"
    )
}

/// A refusal of the door, as an integration build gives it.
#[derive(Debug)]
pub struct DoorRefusal {
    /// The reason, as a release build gives it.
    pub reason: String,
    /// The instructions the door ran.
    pub ran: u64,
    /// The instructions the message had run when the door's meter was last asked; zero when
    /// the door refused the swap before its route.
    pub last_check: u64,
}

/// The door's refusal of a swap sent by ingress: canister_inspect_message trapped with it. An
/// integration build ends the reason with the instructions the door ran.
#[track_caller]
pub fn door_refusal<T: Debug>(answer: Result<T, RejectResponse>) -> DoorRefusal {
    let full = inspect_refusal(answer);
    let parsed = full
        .rsplit_once(" [the door ran ")
        .and_then(|(reason, rest)| {
            let (ran, rest) = rest.split_once(" instructions, ")?;
            let last_check = rest.strip_suffix(" at its last step check]")?;
            Some(DoorRefusal {
                reason: reason.to_string(),
                ran: ran.parse().ok()?,
                last_check: last_check.parse().ok()?,
            })
        });
    parsed.unwrap_or_else(|| panic!("not a refusal of the door: {full:?}"))
}

/// A canister the DEX never approved, which calls the DEX as itself: a fake ledger.
pub fn caller_canister(env: &DexEnv) -> FakeLedger {
    let id = install(&env.pic.borrow(), LedgerCode::Fake, user(9), 10);
    FakeLedger {
        pic: env.pic.clone(),
        id,
    }
}

/// The reject message of a call from a canister that the DEX rejected, from the error the
/// calling canister gives: `call rejected: <code> - <message>`. Panics on a reply.
#[track_caller]
pub fn rejected<T: Debug>(answer: Result<T, String>) -> (u32, String) {
    let error = answer.expect_err("the DEX answered the call");
    error
        .strip_prefix("call rejected: ")
        .and_then(|rest| rest.split_once(" - "))
        .and_then(|(code, message)| Some((code.parse().ok()?, message.to_string())))
        .unwrap_or_else(|| panic!("not a reject: {error}"))
}

/// The reject code of a canister that rejected a call: a guard's refusal.
pub const CANISTER_REJECT: u32 = 4;

impl DexEnv {
    /// `caller` calls `method` of the DEX with `arg` as itself. Returns the reply, or the
    /// calling canister's error, and what the call cost the DEX in instructions, as
    /// tests/cost.rs counts them: the cycles it was charged less the fee of one execution. A
    /// canister call has no ingress fee, and its sender pays for its bytes. A round runs
    /// first, so no charge for time that passed before falls inside the measurement.
    pub fn canister_call_cost(
        &self,
        caller: &FakeLedger,
        method: &str,
        arg: Vec<u8>,
    ) -> (Result<Vec<u8>, String>, u128) {
        self.pic.borrow().tick();
        let before = self.cycle_balance();
        let reply = caller.call_as_ledger(OutgoingCall {
            canister: self.dex,
            method: method.to_string(),
            arg,
        });
        let charged = before - self.cycle_balance();
        let cost = charged.checked_sub(EXECUTION_CYCLES).unwrap_or_else(|| {
            panic!("{method} cost {charged} cycles, less than one execution: it never ran")
        });
        (reply, cost)
    }

    /// `canister_call_cost` with a candid argument and reply.
    pub fn canister_call<A: CandidType, R: CandidType + serde::de::DeserializeOwned>(
        &self,
        caller: &FakeLedger,
        method: &str,
        arg: &A,
    ) -> (R, u128) {
        let (reply, cost) = self.canister_call_cost(caller, method, encode_one(arg).unwrap());
        let bytes = reply.unwrap_or_else(|error| panic!("{method}: {error}"));
        let reply = candid::decode_one(&bytes)
            .unwrap_or_else(|error| panic!("{method}'s reply does not decode: {error}"));
        (reply, cost)
    }
}

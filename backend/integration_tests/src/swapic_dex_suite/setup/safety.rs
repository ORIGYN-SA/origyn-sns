//! Calls with argument bytes of a test's choosing, for the tests of what a caller may send:
//! ingress messages, which canister_inspect_message sees first, and queries, which it never
//! sees; the two refusals that come before a method runs; and what a refused call costs the
//! DEX.

use std::fmt::Debug;
use std::path::Path;

use candid::{decode_one, encode_one, Principal};
use pocket_ic::{ErrorCode, RejectCode, RejectResponse};
use swapic_dex_api_canister::{GuardianError, PauseState, PauseTarget};

use crate::swapic_dex_suite::setup::trading::{
    EXECUTION_CYCLES, INGRESS_BYTE_CYCLES, INGRESS_CYCLES,
};
use crate::swapic_dex_suite::setup::DexEnv;

/// A reply, or the reject that refused the call.
pub type Answer = Result<Vec<u8>, RejectResponse>;

/// The longest argument canister_inspect_message lets through.
pub const MAX_INGRESS_ARG_BYTES: usize = 4_096;

/// The candid header of one nat argument: magic, no types in the table, one argument, `nat`.
const NAT_HEADER: &[u8] = b"DIDL\x00\x01\x7d";

/// The candid bytes of one nat argument, `bytes` long in all: its LEB128 digits have every
/// bit set, so the nat has seven bits for each byte after the header.
pub fn huge_nat(bytes: usize) -> Vec<u8> {
    assert!(bytes > NAT_HEADER.len(), "{bytes} bytes hold no nat");
    let mut arg = NAT_HEADER.to_vec();
    arg.resize(bytes - 1, 0xff);
    arg.push(0x7f);
    arg
}

/// Every method of the committed can.did, and whether it is a query.
pub fn interface() -> Vec<(String, bool)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../canisters/swapic_dex/api/can.did");
    let did = std::fs::read_to_string(&path).expect("can.did is readable");
    let (_, service) = did
        .split_once("\nservice : ")
        .expect("can.did has a service");
    service
        .lines()
        .skip(1)
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("//") && *line != "}")
        .map(|line| {
            let (name, signature) = line
                .split_once(" : ")
                .unwrap_or_else(|| panic!("not a method: {line}"));
            (name.to_string(), signature.ends_with(" query;"))
        })
        .collect()
}

impl DexEnv {
    /// Sends `arg` to `method` from `sender` by ingress: canister_inspect_message sees it first.
    pub fn ingress(&self, sender: Principal, method: &str, arg: Vec<u8>) -> Answer {
        self.pic.borrow().update_call(self.dex, sender, method, arg)
    }

    /// Sends `arg` to `method` from `sender` as a query, which canister_inspect_message never
    /// sees.
    pub fn query_bytes(&self, sender: Principal, method: &str, arg: Vec<u8>) -> Answer {
        self.pic.borrow().query_call(self.dex, sender, method, arg)
    }

    /// `guardian_pause` by ingress from `sender`: its reply, or the reject that refused it.
    pub fn try_guardian_pause(
        &self,
        sender: Principal,
        targets: Vec<PauseTarget>,
    ) -> Result<Result<PauseState, GuardianError>, RejectResponse> {
        let reply = self.ingress(sender, "guardian_pause", encode_one(targets).unwrap())?;
        Ok(decode_one(&reply).unwrap())
    }

    /// The DEX's cycle balance.
    pub fn cycle_balance(&self) -> u128 {
        self.pic.borrow().cycle_balance(self.dex)
    }

    /// Sends `arg` to `method` from `sender` by ingress, and returns the answer and the cycles
    /// the DEX paid for it. A round runs first, so no charge for time that passed before falls
    /// inside the measurement.
    pub fn ingress_cost(&self, sender: Principal, method: &str, arg: Vec<u8>) -> (Answer, u128) {
        self.pic.borrow().tick();
        let before = self.cycle_balance();
        let answer = self.ingress(sender, method, arg);
        (answer, before - self.cycle_balance())
    }
}

/// The instructions an ingress message ran, from the `cycles` it cost: less the ingress fee of
/// its method name and its `arg_bytes`, and the fee of one execution.
pub fn instructions(cycles: u128, method: &str, arg_bytes: usize) -> u128 {
    let bytes = u128::try_from(method.len() + arg_bytes).unwrap();
    let fixed = INGRESS_CYCLES + INGRESS_BYTE_CYCLES * bytes + EXECUTION_CYCLES;
    assert!(
        cycles >= fixed,
        "{cycles} cycles are less than the fixed fees of {fixed}: the message never ran"
    );
    cycles - fixed
}

/// The reason canister_inspect_message gave when it refused an ingress message. It traps
/// with the reason, so the message is never inducted and never runs. The reason is one line;
/// a sender that controls the DEX also gets a backtrace on the lines after it.
#[track_caller]
pub fn inspect_refusal<T: Debug>(answer: Result<T, RejectResponse>) -> String {
    let reject = answer.expect_err("the ingress message was accepted");
    assert_eq!(
        (reject.reject_code, reject.error_code),
        (RejectCode::CanisterError, ErrorCode::CanisterCalledTrap),
        "{reject:?}"
    );
    reject
        .reject_message
        .split_once("with message: '")
        .and_then(|(_, rest)| rest.lines().next())
        .and_then(|line| line.strip_suffix("'.").or_else(|| line.strip_suffix('\'')))
        .map(str::to_string)
        .unwrap_or_else(|| panic!("not a trap: {}", reject.reject_message))
}

/// The reason the decode guard of a method gave when it refused the call: the call ran, and
/// the guard rejected it before the method's code.
#[track_caller]
pub fn guard_refusal<T: Debug>(answer: Result<T, RejectResponse>) -> String {
    let reject = answer.expect_err("the call was accepted");
    assert_eq!(
        (reject.reject_code, reject.error_code),
        (
            RejectCode::CanisterReject,
            ErrorCode::CanisterRejectedMessage
        ),
        "{reject:?}"
    );
    reject.reject_message
}

/// What the decode guard of http_request answers an argument whose types name a nat or an int.
pub const NAT_OR_INT: &str = "the argument names a nat or an int, which this method never takes";

/// Whether `reason` is a refusal of the decode guard.
pub fn is_guard_reason(reason: &str) -> bool {
    (reason.starts_with("the argument has ")
        && reason.contains(" bytes; this method takes at most "))
        || reason.starts_with("the argument does not decode within this method's limits: ")
        || reason == NAT_OR_INT
}

//! The build items of the fix round, on PocketIC. The test hooks of an inttest build answer
//! only their caller: a canister call or a query never meets canister_inspect_message, so each
//! hook's own guard refuses everyone else (FR09). And the costliest `http_request` argument the
//! decode guard takes costs the DEX less than `quote_many` at its cap (FR10).

use candid::{decode_one, encode_args, encode_one, CandidType, Principal};
use types::HttpResponse;

use crate::swapic_dex_suite::setup::custody::user;
use crate::swapic_dex_suite::setup::fake_ledger::{FakeLedger, OutgoingCall};
use crate::swapic_dex_suite::setup::ledgers::{install, LedgerCode};
use crate::swapic_dex_suite::setup::safety::guard_refusal;
use crate::swapic_dex_suite::setup::trading::EXECUTION_CYCLES;
use crate::swapic_dex_suite::setup::{guardian, with_installed_dex, DexEnv};

/// quote_many at its cap, as tests/cost.rs records it: the costliest call of the cost tests
/// that any caller can make without funds, which only another canister can make the DEX pay
/// for.
const QUOTE_MANY_AT_ITS_CAP: u128 = 173_805_672;

/// The longest `http_request` argument, `limits::MAX_HTTP_REQUEST_BYTES` in the DEX.
const MAX_HTTP_REQUEST_BYTES: usize = 64 * 1024;

/// The test hooks of an inttest build.
const DEBUG_METHODS: [&str; 10] = [
    "debug_approve_token",
    "debug_custody",
    "debug_fill_ticks",
    "debug_replace_config_bytes",
    "debug_set_door_budget",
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

/// The candid type of `types::HttpRequest`.
#[derive(CandidType, Clone)]
struct Request {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

/// A request for the DEX's metrics with `headers`.
fn metrics_request(headers: Vec<(String, String)>) -> Request {
    Request {
        method: "GET".to_string(),
        url: "/metrics".to_string(),
        headers,
        body: Vec::new(),
    }
}

/// Appends `value` to `out` as LEB128.
fn append_leb(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = u8::try_from(value & 0x7f).unwrap();
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// Reads one LEB128 or SLEB128 number at `at`, and moves `at` past it.
fn read_leb(bytes: &[u8], at: &mut usize) -> u64 {
    let (mut value, mut shift) = (0, 0);
    loop {
        let byte = bytes[*at];
        *at += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return value;
        }
        shift += 7;
    }
}

/// The candid message `message` with `count` more entries in its type table, `entries`,
/// which no value uses. The message's own table holds only records and vectors.
fn with_unused_types(message: &[u8], count: usize, entries: &[u8]) -> Vec<u8> {
    let mut at = 4;
    let table = read_leb(message, &mut at);
    let start = at;
    for _ in 0..table {
        let opcode = message[at];
        at += 1;
        match opcode {
            // A vector: the type of its elements.
            0x6d => {
                read_leb(message, &mut at);
            }
            // A record: its fields, each an id and a type.
            0x6c => {
                for _ in 0..read_leb(message, &mut at) {
                    read_leb(message, &mut at);
                    read_leb(message, &mut at);
                }
            }
            other => panic!("the table has an entry of opcode {other:#x}"),
        }
    }
    let mut out = b"DIDL".to_vec();
    append_leb(&mut out, table + u64::try_from(count).unwrap());
    out.extend_from_slice(&message[start..at]);
    out.extend_from_slice(entries);
    out.extend_from_slice(&message[at..]);
    out
}

/// The metrics request whose type table also holds one unused `func` entry, whose argument
/// list repeats type 0 until the message is `total` bytes long.
fn unused_func_entry(total: usize) -> Vec<u8> {
    let base = encode_one(metrics_request(Vec::new())).unwrap();
    // The func opcode, the number of arguments, the arguments, no results and no modes.
    let entry = |arguments: usize| {
        let mut entry = vec![0x6a];
        append_leb(&mut entry, u64::try_from(arguments).unwrap());
        entry.resize(entry.len() + arguments, 0x00);
        entry.extend([0x00, 0x00]);
        entry
    };
    let fixed = with_unused_types(&base, 1, &entry(0)).len() - 1;
    (1..=4)
        .map(|count_bytes| with_unused_types(&base, 1, &entry(total - fixed - count_bytes)))
        .find(|message| message.len() == total)
        .unwrap_or_else(|| panic!("no func entry fills {total} bytes"))
}

/// The metrics request whose type table also holds unused records of 128 fields, every field
/// of type 0, as many as fit in `total` bytes.
fn unused_records(total: usize) -> Vec<u8> {
    let base = encode_one(metrics_request(Vec::new())).unwrap();
    let mut record = vec![0x6c];
    append_leb(&mut record, 128);
    for id in 0..128u8 {
        record.extend([id, 0x00]);
    }
    // The table's length takes one byte more.
    let count = (total - base.len() - 1) / record.len();
    let message = with_unused_types(&base, count, &record.repeat(count));
    assert!(message.len() <= total, "{} bytes", message.len());
    message
}

/// A valid metrics request of as many empty headers as fit in `total` bytes.
fn empty_headers(total: usize) -> Vec<u8> {
    let base = encode_one(metrics_request(Vec::new())).unwrap().len();
    // Each empty header takes two bytes, and the length of the headers two more.
    let count = (total - base - 2) / 2;
    let headers = vec![(String::new(), String::new()); count];
    let message = encode_one(metrics_request(headers)).unwrap();
    assert!(message.len() <= total, "{} bytes", message.len());
    message
}

/// The largest valid request of the DEX's limits tests, `total` bytes: an 8 KiB url, 32
/// headers of 80 bytes and a cookie header that takes the rest.
fn browser_request(total: usize) -> Vec<u8> {
    let mut headers: Vec<(String, String)> = (0..32)
        .map(|n| (format!("x-header-{n:06}"), "v".repeat(64)))
        .collect();
    headers.push(("cookie".to_string(), String::new()));
    let mut request = Request {
        method: "GET".to_string(),
        url: format!("/{}", "a".repeat(8 * 1024 - 1)),
        headers,
        body: Vec::new(),
    };
    // The cookie's length takes three bytes once it is 16 KiB long.
    let cookie = total - encode_one(&request).unwrap().len() - 2;
    request.headers.last_mut().unwrap().1 = "c".repeat(cookie);
    let message = encode_one(&request).unwrap();
    assert_eq!(message.len(), total);
    message
}

/// Another canister calls `http_request` with `arg`. Returns the reply, and what the call cost
/// the DEX in instructions, as tests/cost.rs counts them: the cycles it was charged less the
/// fee of one execution. A canister call has no ingress fee, and its sender pays for its
/// bytes. A round runs first, so no charge for time that passed before falls inside the
/// measurement.
fn http_request_cost(
    env: &DexEnv,
    caller: &FakeLedger,
    arg: &[u8],
) -> (Result<Vec<u8>, String>, u128) {
    env.pic.borrow().tick();
    let before = env.cycle_balance();
    let reply = caller.call_as_ledger(OutgoingCall {
        canister: env.dex,
        method: "http_request".to_string(),
        arg: arg.to_vec(),
    });
    let charged = before - env.cycle_balance();
    (reply, charged.checked_sub(EXECUTION_CYCLES).unwrap())
}

/// Any canister may call `http_request`, and the DEX pays for the call. The costliest arguments
/// the audit found that its guard takes, each at most 64 KiB: an unused func entry with as many
/// arguments as fit, unused records of 128 fields, a valid request of empty headers, and the
/// largest valid request. Each costs less than quote_many at its cap, and one byte more is
/// refused for its length. These are the costliest shapes found, not a proven worst case.
#[test]
fn fix_http_request_cost_stays_below_quote_many() {
    with_installed_dex(|env| {
        let caller = stranger_canister(env);
        let shapes = [
            (
                "an unused func entry",
                unused_func_entry(MAX_HTTP_REQUEST_BYTES),
                200,
            ),
            (
                "unused records of 128 fields",
                unused_records(MAX_HTTP_REQUEST_BYTES),
                200,
            ),
            ("empty headers", empty_headers(MAX_HTTP_REQUEST_BYTES), 200),
            // Its url names no page.
            (
                "the largest valid request",
                browser_request(MAX_HTTP_REQUEST_BYTES),
                404,
            ),
        ];
        let mut dearer = Vec::new();
        for (shape, arg, status) in shapes {
            let (reply, cost) = http_request_cost(env, &caller, &arg);
            println!(
                "cost: http_request with {shape}, {} bytes: {cost} instructions, {:.3} of \
                 quote_many at its cap ({QUOTE_MANY_AT_ITS_CAP})",
                arg.len(),
                cost as f64 / QUOTE_MANY_AT_ITS_CAP as f64
            );
            let reply = reply.unwrap_or_else(|error| panic!("{shape}: {error}"));
            let response: HttpResponse = decode_one(&reply).unwrap();
            assert_eq!(response.status_code, status, "{shape}");
            if cost >= QUOTE_MANY_AT_ITS_CAP {
                dearer.push(format!("{shape} costs {cost}"));
            }
        }
        assert!(dearer.is_empty(), "{dearer:?}");
        let over = unused_func_entry(MAX_HTTP_REQUEST_BYTES + 1);
        let (reply, cost) = http_request_cost(env, &caller, &over);
        println!("cost: http_request refused for its length: {cost} instructions");
        let error = reply.expect_err("an argument over the cap was taken");
        assert!(
            error.contains("the argument has 65537 bytes; this method takes at most 65536"),
            "{error}"
        );
    });
}

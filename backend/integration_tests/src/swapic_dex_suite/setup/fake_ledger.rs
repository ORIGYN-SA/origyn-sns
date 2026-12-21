//! The fake ICRC ledger of `backend/integration_tests/test_canisters/fake_icrc_ledger`: its
//! wasm, and its controls with types that mirror its candid interface.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use candid::{encode_one, CandidType, Nat, Principal};
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc1::transfer::TransferArg;
use icrc_ledger_types::icrc2::transfer_from::{TransferFromArgs, TransferFromError};
use pocket_ic::PocketIc;
use serde::de::DeserializeOwned;
use serde::Deserialize;

use crate::client::pocket::{execute_query, execute_update};

/// The fake ledger's wasm, built by `scripts/build-fake-ledger.sh`.
pub fn wasm() -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(
        "test_canisters/fake_icrc_ledger/target/wasm32-unknown-unknown/release/fake_icrc_ledger.wasm",
    );
    std::fs::read(&path).unwrap_or_else(|error| {
        panic!(
            "cannot read {}: {error}. Run scripts/build-fake-ledger.sh first.",
            path.display()
        )
    })
}

#[derive(CandidType, Deserialize, Clone, Debug)]
pub struct InitArgs {
    pub minting_account: Account,
    pub fee: Nat,
    pub symbol: String,
    pub decimals: u8,
}

#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Transfer,
    TransferFrom,
}

#[derive(CandidType, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Query {
    Fee,
    BalanceOf,
    Allowance,
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct OutgoingCall {
    pub canister: Principal,
    pub method: String,
    pub arg: Vec<u8>,
}

impl OutgoingCall {
    pub fn new(canister: Principal, method: &str, arg: impl CandidType) -> Self {
        Self {
            canister,
            method: method.to_string(),
            arg: encode_one(arg).unwrap(),
        }
    }
}

/// How one transfer call misbehaves.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Misbehaviour {
    /// Moves nothing and traps after an await.
    Trap,
    /// Executes the call, then answers a text.
    WrongType,
    /// Executes the call, then answers a blob of this many bytes.
    Oversized(u32),
    /// Executes the call, then answers `Ok` with this block index.
    BlockIndex(Nat),
    /// Moves nothing and answers `Ok` with this block index.
    FakeOk(Nat),
    /// Moves nothing and answers `Duplicate` of this block index.
    FakeDuplicate(Nat),
    /// Makes this call first, then serves the transfer as usual.
    Reenter(OutgoingCall),
}

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum ReceivedArg {
    Transfer(TransferArg),
    TransferFrom(TransferFromArgs),
}

/// A transfer call the fake ledger received.
#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Received {
    pub caller: Principal,
    pub time: u64,
    pub arg: ReceivedArg,
}

/// The subaccount of the DEX that an approval's ICRC-2 check asks 1 token from.
pub const APPROVAL_CHECK_SUBACCOUNT: [u8; 32] = [0xFF; 32];

impl Received {
    /// Whether this is the ICRC-2 check of an approval: a `icrc2_transfer_from` of 1 token
    /// from the DEX's check subaccount to the DEX.
    pub fn is_approval_check(&self) -> bool {
        match &self.arg {
            ReceivedArg::TransferFrom(arg) => {
                arg.amount == 1u8
                    && arg.from.owner == self.caller
                    && arg.from.subaccount == Some(APPROVAL_CHECK_SUBACCOUNT)
            }
            ReceivedArg::Transfer(_) => false,
        }
    }

    /// The `created_at_time` the caller set.
    pub fn created_at_time(&self) -> Option<u64> {
        match &self.arg {
            ReceivedArg::Transfer(arg) => arg.created_at_time,
            ReceivedArg::TransferFrom(arg) => arg.created_at_time,
        }
    }
}

#[derive(CandidType, Deserialize)]
struct MintArgs {
    to: Account,
    amount: Nat,
}

#[derive(CandidType, Deserialize)]
struct SetAllowanceArgs {
    owner: Account,
    spender: Account,
    amount: Nat,
}

#[derive(CandidType, Deserialize)]
struct FailNextArgs {
    method: Method,
    error: TransferFromError,
    count: u32,
}

#[derive(CandidType, Deserialize)]
struct MisbehaveNextArgs {
    method: Method,
    misbehaviour: Misbehaviour,
    count: u32,
}

#[derive(CandidType, Deserialize)]
struct SetAnswerArgs {
    query: Query,
    answer: Option<Nat>,
}

/// The controls of one fake ledger. Anyone may call them; the tests call them anonymously.
pub struct FakeLedger {
    pub pic: Rc<RefCell<PocketIc>>,
    pub id: Principal,
}

impl FakeLedger {
    fn update<A: CandidType, R: CandidType + DeserializeOwned>(&self, method: &str, args: &A) -> R {
        execute_update(
            &self.pic.borrow(),
            Principal::anonymous(),
            self.id,
            method,
            args,
        )
    }

    fn query<R: CandidType + DeserializeOwned>(&self, method: &str) -> R {
        execute_query(
            &self.pic.borrow(),
            Principal::anonymous(),
            self.id,
            method,
            &(),
        )
    }

    pub fn set_fee(&self, fee: u128) {
        self.update::<_, ()>("set_fee", &Nat::from(fee))
    }

    /// Adds `amount` to `to` and returns the block index.
    pub fn mint(&self, to: Account, amount: u128) -> Nat {
        let args = MintArgs {
            to,
            amount: Nat::from(amount),
        };
        self.update("mint", &args)
    }

    pub fn set_allowance(&self, owner: Account, spender: Account, amount: u128) {
        let args = SetAllowanceArgs {
            owner,
            spender,
            amount: Nat::from(amount),
        };
        self.update::<_, ()>("set_allowance", &args)
    }

    /// The next `count` calls of `method` move nothing and answer `error`.
    pub fn fail_next(&self, method: Method, error: TransferFromError, count: u32) {
        let args = FailNextArgs {
            method,
            error,
            count,
        };
        self.update::<_, ()>("fail_next", &args)
    }

    /// The next `count` calls of `method` misbehave as `misbehaviour` says.
    pub fn misbehave_next(&self, method: Method, misbehaviour: Misbehaviour, count: u32) {
        let args = MisbehaveNextArgs {
            method,
            misbehaviour,
            count,
        };
        self.update::<_, ()>("misbehave_next", &args)
    }

    /// The next `count` transfer calls that execute or refuse as planned keep their replies
    /// until `release`.
    pub fn hold_next(&self, count: u32) {
        self.update::<_, ()>("hold_next", &count)
    }

    pub fn release(&self) {
        self.update::<_, ()>("release", &())
    }

    /// `query` answers `answer` instead of the books, until it is set to `None`.
    pub fn set_answer(&self, query: Query, answer: Option<Nat>) {
        self.update::<_, ()>("set_answer", &SetAnswerArgs { query, answer })
    }

    /// The ledger calls `call` as itself.
    pub fn call_as_ledger(&self, call: OutgoingCall) -> Result<Vec<u8>, String> {
        self.update("call_as_ledger", &call)
    }

    /// Every transfer call received, in order, except the ICRC-2 checks of approvals (see
    /// `approval_checks`), so a test counts the calls of its deposits and withdrawals.
    pub fn received(&self) -> Vec<Received> {
        self.received_all()
            .into_iter()
            .filter(|received| !received.is_approval_check())
            .collect()
    }

    /// The ICRC-2 checks the DEX made when an approval proposal read this ledger: one in the
    /// executor; the validator reads no ledger.
    pub fn approval_checks(&self) -> Vec<Received> {
        self.received_all()
            .into_iter()
            .filter(Received::is_approval_check)
            .collect()
    }

    /// Every transfer call received, in order.
    pub fn received_all(&self) -> Vec<Received> {
        self.query("received_calls")
    }

    /// The transfer calls received through `method`.
    pub fn received_through(&self, method: Method) -> Vec<Received> {
        self.received()
            .into_iter()
            .filter(|received| match received.arg {
                ReceivedArg::Transfer(_) => method == Method::Transfer,
                ReceivedArg::TransferFrom(_) => method == Method::TransferFrom,
            })
            .collect()
    }

    /// The answers of the calls made by `Misbehaviour::Reenter`.
    pub fn reentries(&self) -> Vec<Result<Vec<u8>, String>> {
        self.query("reentries")
    }
}

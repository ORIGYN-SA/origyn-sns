//! A small ICRC-1 and ICRC-2 ledger for the Swapic DEX integration tests. It keeps its books
//! as the reference ledger does, and its controls make it refuse, trap, hold its replies or
//! lie on purpose, the way a ledger written to attack the DEX would. A test canister: it is
//! never deployed, and anyone may call its controls.

mod books;
mod controls;

use std::cell::RefCell;

use candid::{CandidType, Nat, Principal};
use ic_cdk::api::{msg_caller, msg_reply, time};
use ic_cdk::call::Call;
use ic_cdk::{init, query, trap, update};
use icrc_ledger_types::icrc::generic_metadata_value::MetadataValue;
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc1::transfer::{TransferArg, TransferError};
use icrc_ledger_types::icrc2::allowance::{Allowance, AllowanceArgs};
use icrc_ledger_types::icrc2::approve::{ApproveArgs, ApproveError};
use icrc_ledger_types::icrc2::transfer_from::{TransferFromArgs, TransferFromError};
use serde::Deserialize;

use books::{to_u128, Books, Transfer};
use controls::{Controls, Method, Misbehaviour, OutgoingCall, Plan, Query, Received, ReceivedArg};

thread_local! {
    static BOOKS: RefCell<Books> = RefCell::new(Books::default());
    static CONTROLS: RefCell<Controls> = RefCell::new(Controls::default());
    /// The symbol and the decimals.
    static INFO: RefCell<(String, u8)> = const { RefCell::new((String::new(), 0)) };
}

fn with_books<R>(f: impl FnOnce(&mut Books) -> R) -> R {
    BOOKS.with(|books| f(&mut books.borrow_mut()))
}

fn with_controls<R>(f: impl FnOnce(&mut Controls) -> R) -> R {
    CONTROLS.with(|controls| f(&mut controls.borrow_mut()))
}

#[derive(CandidType, Deserialize, Clone, Debug)]
pub struct InitArgs {
    pub minting_account: Account,
    pub fee: Nat,
    pub symbol: String,
    pub decimals: u8,
}

#[init]
fn init(args: InitArgs) {
    let fee = amount(&args.fee);
    with_books(|books| *books = Books::new(args.minting_account, fee));
    INFO.with(|info| *info.borrow_mut() = (args.symbol, args.decimals));
}

fn amount(value: &Nat) -> u128 {
    to_u128(value).unwrap_or_else(|_| trap("fake ledger: the number does not fit 128 bits"))
}

fn encode<T: CandidType>(value: &T) -> Vec<u8> {
    candid::encode_one(value).unwrap_or_else(|error| trap(format!("fake ledger: {error}")))
}

// The ICRC methods.

#[update(manual_reply = true)]
async fn icrc1_transfer(arg: TransferArg) {
    let caller = msg_caller();
    let transfer = Transfer {
        from: Account {
            owner: caller,
            subaccount: arg.from_subaccount,
        },
        to: arg.to,
        spender: None,
        amount: arg.amount.clone(),
        fee: arg.fee.clone(),
        created_at_time: arg.created_at_time,
        key: encode(&(caller, "icrc1_transfer", &arg)),
    };
    let plan = with_controls(|controls| controls.take(received(ReceivedArg::Transfer(arg))));
    msg_reply(serve(plan, transfer, transfer_error).await);
}

#[update(manual_reply = true)]
async fn icrc2_transfer_from(arg: TransferFromArgs) {
    let caller = msg_caller();
    let transfer = Transfer {
        from: arg.from,
        to: arg.to,
        spender: Some(Account {
            owner: caller,
            subaccount: arg.spender_subaccount,
        }),
        amount: arg.amount.clone(),
        fee: arg.fee.clone(),
        created_at_time: arg.created_at_time,
        key: encode(&(caller, "icrc2_transfer_from", &arg)),
    };
    let plan = with_controls(|controls| controls.take(received(ReceivedArg::TransferFrom(arg))));
    msg_reply(serve(plan, transfer, |error| error).await);
}

#[update]
fn icrc2_approve(arg: ApproveArgs) -> Result<Nat, ApproveError> {
    let owner = Account {
        owner: msg_caller(),
        subaccount: arg.from_subaccount,
    };
    let fee = arg.fee.as_ref().map(amount);
    with_books(|books| books.approve(owner, arg.spender, amount(&arg.amount), fee)).map(Nat::from)
}

#[query]
fn icrc2_allowance(args: AllowanceArgs) -> Allowance {
    let books = with_books(|books| books.allowance(&args.account, &args.spender));
    Allowance {
        allowance: answer_or(Query::Allowance, books),
        expires_at: None,
    }
}

#[query]
fn icrc1_balance_of(account: Account) -> Nat {
    answer_or(
        Query::BalanceOf,
        with_books(|books| books.balance(&account)),
    )
}

#[query]
fn icrc1_fee() -> Nat {
    answer_or(Query::Fee, with_books(|books| books.fee()))
}

#[query]
fn icrc1_minting_account() -> Option<Account> {
    with_books(|books| books.minting_account())
}

#[query]
fn icrc1_metadata() -> Vec<(String, MetadataValue)> {
    let fee = with_books(|books| books.fee());
    INFO.with(|info| {
        let (symbol, decimals) = &*info.borrow();
        vec![
            (
                "icrc1:symbol".to_string(),
                MetadataValue::from(symbol.as_str()),
            ),
            (
                "icrc1:name".to_string(),
                MetadataValue::from(symbol.as_str()),
            ),
            (
                "icrc1:decimals".to_string(),
                MetadataValue::from(u64::from(*decimals)),
            ),
            ("icrc1:fee".to_string(), MetadataValue::from(fee)),
        ]
    })
}

#[derive(CandidType, Deserialize, Clone, Debug)]
pub struct Standard {
    pub name: String,
    pub url: String,
}

#[query]
fn icrc1_supported_standards() -> Vec<Standard> {
    ["ICRC-1", "ICRC-2"]
        .into_iter()
        .map(|name| Standard {
            name: name.to_string(),
            url: format!("https://github.com/dfinity/ICRC-1/tree/main/standards/{name}"),
        })
        .collect()
}

fn answer_or(query: Query, books: u128) -> Nat {
    with_controls(|controls| controls.answer(query)).unwrap_or_else(|| Nat::from(books))
}

fn received(arg: ReceivedArg) -> Received {
    Received {
        caller: msg_caller(),
        time: time(),
        arg,
    }
}

fn transfer_error(error: TransferFromError) -> TransferError {
    match error {
        TransferFromError::BadFee { expected_fee } => TransferError::BadFee { expected_fee },
        TransferFromError::BadBurn { min_burn_amount } => {
            TransferError::BadBurn { min_burn_amount }
        }
        TransferFromError::InsufficientFunds { balance } => {
            TransferError::InsufficientFunds { balance }
        }
        TransferFromError::TooOld => TransferError::TooOld,
        TransferFromError::CreatedInFuture { ledger_time } => {
            TransferError::CreatedInFuture { ledger_time }
        }
        TransferFromError::Duplicate { duplicate_of } => TransferError::Duplicate { duplicate_of },
        TransferFromError::TemporarilyUnavailable => TransferError::TemporarilyUnavailable,
        TransferFromError::GenericError {
            error_code,
            message,
        } => TransferError::GenericError {
            error_code,
            message,
        },
        TransferFromError::InsufficientAllowance { allowance } => TransferError::GenericError {
            error_code: Nat::from(0u8),
            message: format!("insufficient allowance {allowance}"),
        },
    }
}

/// The reply bytes of one transfer call: its planned answer, or the books' answer.
async fn serve<E: CandidType>(
    plan: Option<Plan>,
    transfer: Transfer,
    refuse: fn(TransferFromError) -> E,
) -> Vec<u8> {
    let execute = move || -> Result<Nat, E> {
        with_books(|books| books.transfer(transfer, time()))
            .map(Nat::from)
            .map_err(refuse)
    };
    let misbehaviour = match plan {
        None => return answer_after_hold(&execute()).await,
        Some(Plan::Fail(error)) => return answer_after_hold(&Err::<Nat, E>(refuse(error))).await,
        Some(Plan::Misbehave(misbehaviour)) => misbehaviour,
    };
    match misbehaviour {
        Misbehaviour::Trap => {
            pause().await;
            trap("fake ledger: trapped on purpose")
        }
        Misbehaviour::FakeOk(block) => encode(&Ok::<Nat, E>(block)),
        Misbehaviour::FakeDuplicate(block) => {
            encode(&Err::<Nat, E>(refuse(TransferFromError::Duplicate {
                duplicate_of: block,
            })))
        }
        Misbehaviour::Reenter(call) => {
            let reply = call_out(call).await;
            with_controls(|controls| controls.record_reentry(reply));
            answer_after_hold(&execute()).await
        }
        Misbehaviour::WrongType => {
            let _ = execute();
            answer_after_hold(&"this is not a transfer result").await
        }
        Misbehaviour::Oversized(bytes) => {
            let _ = execute();
            answer_after_hold(&vec![7u8; bytes as usize]).await
        }
        Misbehaviour::BlockIndex(block) => {
            let _ = execute();
            answer_after_hold(&Ok::<Nat, E>(block)).await
        }
    }
}

/// Encodes `answer`, then holds the reply if a hold is left.
async fn answer_after_hold<T: CandidType>(answer: &T) -> Vec<u8> {
    let bytes = encode(answer);
    if let Some(epoch) = with_controls(|controls| controls.start_hold()) {
        while with_controls(|controls| controls.held(epoch)) {
            pause().await;
        }
    }
    bytes
}

/// Waits about one round. A method that has not replied must have a call of its own
/// outstanding, or the IC rejects it at once; `raw_rand` is that call.
async fn pause() {
    if let Err(error) = Call::unbounded_wait(Principal::management_canister(), "raw_rand").await {
        trap(format!("fake ledger: raw_rand failed: {error}"));
    }
}

async fn call_out(call: OutgoingCall) -> Result<Vec<u8>, String> {
    Call::unbounded_wait(call.canister, &call.method)
        .with_raw_args(&call.arg)
        .await
        .map(|response| response.into_bytes())
        .map_err(|error| error.to_string())
}

// The controls.

#[update]
fn set_fee(fee: Nat) {
    with_books(|books| books.set_fee(amount(&fee)));
}

#[derive(CandidType, Deserialize, Clone, Debug)]
pub struct MintArgs {
    pub to: Account,
    pub amount: Nat,
}

/// Adds tokens to an account and returns the block index.
#[update]
fn mint(args: MintArgs) -> Nat {
    Nat::from(with_books(|books| {
        books.mint(args.to, amount(&args.amount))
    }))
}

#[derive(CandidType, Deserialize, Clone, Debug)]
pub struct SetAllowanceArgs {
    pub owner: Account,
    pub spender: Account,
    pub amount: Nat,
}

/// Sets an allowance without a fee, for an owner that cannot call `icrc2_approve`: the ledger
/// itself.
#[update]
fn set_allowance(args: SetAllowanceArgs) {
    with_books(|books| books.set_allowance(args.owner, args.spender, amount(&args.amount)));
}

#[derive(CandidType, Deserialize, Clone, Debug)]
pub struct FailNextArgs {
    pub method: Method,
    pub error: TransferFromError,
    pub count: u32,
}

/// The next `count` calls of `method` move nothing and answer `error`.
#[update]
fn fail_next(args: FailNextArgs) {
    with_controls(|controls| controls.plan(args.method, Plan::Fail(args.error), args.count));
}

#[derive(CandidType, Deserialize, Clone, Debug)]
pub struct MisbehaveNextArgs {
    pub method: Method,
    pub misbehaviour: Misbehaviour,
    pub count: u32,
}

/// The next `count` calls of `method` misbehave as `misbehaviour` says.
#[update]
fn misbehave_next(args: MisbehaveNextArgs) {
    with_controls(|controls| {
        controls.plan(args.method, Plan::Misbehave(args.misbehaviour), args.count)
    });
}

/// The next `count` transfer calls that execute or refuse as planned keep their replies until
/// `release`.
#[update]
fn hold_next(count: u32) {
    with_controls(|controls| controls.hold_next(count));
}

/// Lets every held reply go out.
#[update]
fn release() {
    with_controls(|controls| controls.release());
}

#[derive(CandidType, Deserialize, Clone, Debug)]
pub struct SetAnswerArgs {
    pub query: Query,
    pub answer: Option<Nat>,
}

/// `query` answers `answer` instead of the books, until it is set to `None`.
#[update]
fn set_answer(args: SetAnswerArgs) {
    with_controls(|controls| controls.set_answer(args.query, args.answer));
}

/// The ledger calls another canister as itself, as the owner of its own accounts.
#[update]
async fn call_as_ledger(call: OutgoingCall) -> Result<Vec<u8>, String> {
    call_out(call).await
}

/// Every transfer call received, in order.
#[query]
fn received_calls() -> Vec<Received> {
    with_controls(|controls| controls.received().to_vec())
}

/// The answers of the calls made by `Reenter`, in order.
#[query]
fn reentries() -> Vec<Result<Vec<u8>, String>> {
    with_controls(|controls| controls.reentries().to_vec())
}

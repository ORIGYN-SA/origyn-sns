//! Approval texts: one exact text per method and variant, every field changes the text, and
//! the refusals.

use candid::{CandidType, Encode, Nat, Principal};
use icrc_ledger_types::icrc21::errors::{ErrorInfo, Icrc21Error};
use icrc_ledger_types::icrc21::requests::{
    ConsentMessageMetadata, ConsentMessageRequest, ConsentMessageSpec, DisplayMessageType,
};
use icrc_ledger_types::icrc21::responses::{ConsentInfo, ConsentMessage, FieldsDisplay, Value};
use swapic_dex_api_canister as api;
use swapic_dex_api_canister::add_liquidity::AddLiquidityArgs;
use swapic_dex_api_canister::collect_fees::CollectFeesArgs;
use swapic_dex_api_canister::create_pool::CreatePoolArgs;
use swapic_dex_api_canister::deposit::Args as DepositArgs;
use swapic_dex_api_canister::open_position::OpenPositionArgs;
use swapic_dex_api_canister::remove_liquidity::RemoveLiquidityArgs;
use swapic_dex_api_canister::swap::SwapArgs;
use swapic_dex_api_canister::withdraw::Args as WithdrawArgs;
use swapic_dex_core::types::{Account, PauseSwitch, TokenInfo};

use super::*;
use crate::flows;
use crate::flows::checks::MAX_SWAP_AMOUNT;
use crate::flows::testkit::{
    amounts, approve_info, fund, pause_token, run, set_paused, setup, store_rows, PRICE_ONE,
};
use crate::state::read_state;
use crate::testing::{ledger, token_info, user, DEX, START};
use crate::wire::nat_from_u256;

const ICP: u8 = 1;
const CKUSDC: u8 = 2;
const CKBTC: u8 = 3;
const CKETH: u8 = 4;
const CKUSDT: u8 = 5;

/// 2026-12-08 10:00:00 UTC.
const DEADLINE: u64 = 1_796_724_000_000_000_000;

/// A subaccount of the caller.
const SUB: [u8; 32] = [7; 32];

const TOKENS: [(u8, &str, u8, u128); 5] = [
    (ICP, "ICP", 8, 10_000),
    (CKUSDC, "ckUSDC", 6, 10_000),
    (CKBTC, "ckBTC", 8, 10),
    (CKETH, "ckETH", 18, 2_000_000_000_000),
    (CKUSDT, "ckUSDT", 6, 10_000),
];

/// Every pool of the fixture, at price 1: enough that each token and fee of a route can be
/// changed alone and still name pools that exist. ICP/ckETH has none, for `create_pool`.
const POOLS: [(u8, u8, u32); 10] = [
    (ICP, CKUSDC, 3_000),
    (ICP, CKUSDC, 500),
    (CKUSDC, CKBTC, 500),
    (CKUSDC, CKBTC, 3_000),
    (ICP, CKBTC, 3_000),
    (ICP, CKUSDT, 3_000),
    (CKBTC, CKUSDT, 500),
    (CKUSDC, CKUSDT, 500),
    (CKBTC, CKETH, 10_000),
    (CKUSDC, CKETH, 3_000),
];

/// ICP (8 decimals, fee 0.0001), ckUSDC (6, fee 0.01), ckBTC (8, fee 0.0000001), ckETH (18,
/// fee 0.000002) and ckUSDT (6, fee 0.01), as `ledger(1)` to `ledger(5)`; the pools of
/// `POOLS`; and two positions of alice (`user(1)`, the caller) in ICP/ckUSDC 0.3% over ticks
/// -600 to 600: `#0` of her default account and `#1` of her subaccount `SUB`. Returns the
/// test env, whose state the texts read, and the two position numbers.
fn fixture() -> (crate::testing::TestEnv, [u64; 2]) {
    let (custody, env, _icrc) = setup();
    let tokens = TOKENS.map(|(byte, symbol, decimals, fee)| {
        approve_info(
            &env,
            TokenInfo {
                symbol: symbol.to_string(),
                decimals,
                fee,
                ..token_info(ledger(byte))
            },
        )
    });
    for (a, b, fee) in POOLS {
        let args = CreatePoolArgs {
            pool: pool_key(a, b, fee),
            sqrt_price_x96: nat_from_u256(PRICE_ONE),
        };
        flows::create_pool(&custody, &args).unwrap();
    }
    let positions = [None, Some(SUB)].map(|subaccount| {
        let owner = Account::new(user(1), subaccount);
        fund(&env, owner, tokens[0], 1_000_000_000);
        fund(&env, owner, tokens[1], 1_000_000_000);
        let args = OpenPositionArgs {
            pool: pool_key(ICP, CKUSDC, 3_000),
            tick_lower: -600,
            tick_upper: 600,
            amounts: amounts(100_000_000, 100_000_000),
            from: api::Source::DexBalance {
                subaccount: subaccount.map(|bytes| bytes.to_vec()),
            },
            deadline: None,
        };
        run(flows::open_position(&custody, &args))
            .unwrap()
            .position_id
    });
    (env, positions)
}

fn pool_key(a: u8, b: u8, fee: u32) -> api::PoolKey {
    api::PoolKey {
        token0: ledger(a),
        token1: ledger(b),
        fee,
    }
}

fn request(
    method: &str,
    arg: Vec<u8>,
    device: Option<DisplayMessageType>,
) -> ConsentMessageRequest {
    request_in("en", method, arg, device)
}

fn request_in(
    language: &str,
    method: &str,
    arg: Vec<u8>,
    device: Option<DisplayMessageType>,
) -> ConsentMessageRequest {
    ConsentMessageRequest {
        method: method.to_string(),
        arg,
        user_preferences: ConsentMessageSpec {
            metadata: ConsentMessageMetadata {
                language: language.to_string(),
                utc_offset_minutes: Some(120),
            },
            device_spec: device,
        },
    }
}

fn ask_as(caller: Principal, request: &ConsentMessageRequest) -> Result<ConsentInfo, Icrc21Error> {
    read_state(|state| consent_message(&state.store, caller, DEX, START, request))
}

fn encode<A: CandidType>(args: &A) -> Vec<u8> {
    Encode!(args).unwrap()
}

fn markdown_bytes(caller: Principal, method: &str, arg: Vec<u8>) -> String {
    let request = request(method, arg, Some(DisplayMessageType::GenericDisplay));
    match ask_as(caller, &request).unwrap().consent_message {
        ConsentMessage::GenericDisplayMessage(text) => text,
        other => panic!("not markdown: {other:?}"),
    }
}

fn fields_bytes(caller: Principal, method: &str, arg: Vec<u8>) -> FieldsDisplay {
    let request = request(method, arg, Some(DisplayMessageType::FieldsDisplay));
    match ask_as(caller, &request).unwrap().consent_message {
        ConsentMessage::FieldsDisplayMessage(fields) => fields,
        other => panic!("not fields: {other:?}"),
    }
}

/// The markdown text alice's wallet shows for `method` with `args`.
fn markdown<A: CandidType>(method: &str, args: &A) -> String {
    markdown_bytes(user(1), method, encode(args))
}

fn fields<A: CandidType>(method: &str, args: &A) -> FieldsDisplay {
    fields_bytes(user(1), method, encode(args))
}

/// The refusal alice gets for `method` with `args`.
fn refusal<A: CandidType>(method: &str, args: &A) -> Icrc21Error {
    ask_as(user(1), &request(method, encode(args), None)).unwrap_err()
}

fn unavailable(description: &str) -> Icrc21Error {
    Icrc21Error::ConsentMessageUnavailable(ErrorInfo {
        description: description.to_string(),
    })
}

fn unsupported(description: &str) -> Icrc21Error {
    Icrc21Error::UnsupportedCanisterCall(ErrorInfo {
        description: description.to_string(),
    })
}

fn nat(value: u128) -> Nat {
    Nat::from(value)
}

fn sub() -> Option<Vec<u8>> {
    Some(SUB.to_vec())
}

fn account_of(owner: Principal, subaccount: Option<Vec<u8>>) -> Option<api::Account> {
    Some(api::Account { owner, subaccount })
}

fn bob(subaccount: Option<Vec<u8>>) -> Option<api::Account> {
    account_of(user(2), subaccount)
}

fn deposit_args(subaccount: Option<Vec<u8>>) -> DepositArgs {
    DepositArgs {
        token: ledger(CKUSDC),
        amount: nat(100_000_000),
        subaccount,
    }
}

fn withdraw_args(subaccount: Option<Vec<u8>>, to: Option<api::Account>) -> WithdrawArgs {
    WithdrawArgs {
        token: ledger(CKUSDC),
        amount: nat(100_000_000),
        subaccount,
        to,
    }
}

/// ICP to ckUSDC (0.3%) to ckBTC (0.05%), exact input: 12.5 ICP in, at least 0.9821 ckBTC
/// out.
fn exact_input(from: api::Source, to: api::Destination) -> SwapArgs {
    SwapArgs {
        route: api::SwapRoute::ExactInput(api::ExactInputParams {
            token_in: ledger(ICP),
            path: vec![path_key(CKUSDC, 3_000), path_key(CKBTC, 500)],
            amount_in: nat(1_250_000_000),
            amount_out_minimum: nat(98_210_000),
        }),
        from,
        to,
        deadline: Some(DEADLINE),
    }
}

/// The same route, exact output: exactly 1 ckBTC out, at most 13 ICP in.
fn exact_output(from: api::Source, to: api::Destination) -> SwapArgs {
    SwapArgs {
        route: api::SwapRoute::ExactOutput(api::ExactOutputParams {
            token_out: ledger(CKBTC),
            path: vec![path_key(ICP, 3_000), path_key(CKUSDC, 500)],
            amount_out: nat(100_000_000),
            amount_in_maximum: nat(1_300_000_000),
        }),
        from,
        to,
        deadline: Some(DEADLINE),
    }
}

fn path_key(ledger_byte: u8, fee: u32) -> api::PathKey {
    api::PathKey {
        intermediary_token: ledger(ledger_byte),
        fee,
    }
}

fn dex_source(subaccount: Option<Vec<u8>>) -> api::Source {
    api::Source::DexBalance { subaccount }
}

fn wallet_source(subaccount: Option<Vec<u8>>) -> api::Source {
    api::Source::Wallet { subaccount }
}

fn to_dex(account: Option<api::Account>) -> api::Destination {
    api::Destination::DexBalance { account }
}

fn to_wallet(account: Option<api::Account>) -> api::Destination {
    api::Destination::Wallet { account }
}

/// ICP/ckETH 0.05% at 1 ICP = 0.002 ckETH.
fn create_pool_args() -> CreatePoolArgs {
    CreatePoolArgs {
        pool: pool_key(ICP, CKETH, 500),
        sqrt_price_x96: nat(354_319_114_228_591_420_592_203_432_321_453),
    }
}

/// ckUSDC/ckBTC 0.3%, ticks -1200 to 1800: up to 1000 ckUSDC and 0.1 ckBTC.
fn open_args(from: api::Source) -> OpenPositionArgs {
    OpenPositionArgs {
        pool: pool_key(CKUSDC, CKBTC, 3_000),
        tick_lower: -1_200,
        tick_upper: 1_800,
        amounts: api::LiquidityAmounts {
            amount0_desired: nat(1_000_000_000),
            amount1_desired: nat(10_000_000),
            amount0_min: nat(900_000_000),
            amount1_min: nat(9_000_000),
        },
        from,
        deadline: Some(DEADLINE),
    }
}

/// Up to 10 ICP and 10 ckUSDC.
fn add_args(position_id: u64, from: api::Source) -> AddLiquidityArgs {
    AddLiquidityArgs {
        position_id,
        amounts: api::LiquidityAmounts {
            amount0_desired: nat(1_000_000_000),
            amount1_desired: nat(10_000_000),
            amount0_min: nat(900_000_000),
            amount1_min: nat(9_000_000),
        },
        from,
        deadline: Some(DEADLINE),
    }
}

fn remove_args(
    position_id: u64,
    liquidity: Option<u128>,
    to: api::Destination,
) -> RemoveLiquidityArgs {
    RemoveLiquidityArgs {
        position_id,
        liquidity: liquidity.map(nat),
        amount0_min: nat(50_000_000),
        amount1_min: nat(500_000),
        to,
        deadline: Some(DEADLINE),
    }
}

/// The liquidity of each position of the fixture.
const POSITION_LIQUIDITY: u128 = 3_383_749_980;

/// `amounts` with the desired and minimum amounts of every token but `token`, 0 or 1, at 0:
/// a wallet source then deposits `token` alone.
fn only_token(token: usize, amounts: &api::LiquidityAmounts) -> api::LiquidityAmounts {
    let mut only = amounts.clone();
    if token == 0 {
        only.amount1_desired = nat(0);
        only.amount1_min = nat(0);
    } else {
        only.amount0_desired = nat(0);
        only.amount0_min = nat(0);
    }
    only
}

fn collect_args(position_id: u64, to: api::Destination) -> CollectFeesArgs {
    CollectFeesArgs { position_id, to }
}

/// One text of each method and variant: every source and destination, own and named
/// accounts, default and other subaccounts, both swap modes.
fn variants(positions: [u64; 2]) -> Vec<(&'static str, &'static str, Vec<u8>)> {
    let [own, sub_position] = positions;
    let no_deadline = |mut args: SwapArgs| {
        args.deadline = None;
        args
    };
    let mut second_token_only = open_args(wallet_source(None));
    second_token_only.amounts = only_token(1, &second_token_only.amounts);
    let mut first_token_only = add_args(own, wallet_source(None));
    first_token_only.amounts = only_token(0, &first_token_only.amounts);
    vec![
        ("deposit", "deposit", encode(&deposit_args(None))),
        (
            "deposit from a subaccount",
            "deposit",
            encode(&deposit_args(sub())),
        ),
        ("withdraw", "withdraw", encode(&withdraw_args(None, None))),
        (
            "withdraw from a subaccount",
            "withdraw",
            encode(&withdraw_args(sub(), None)),
        ),
        (
            "withdraw to another account",
            "withdraw",
            encode(&withdraw_args(sub(), bob(sub()))),
        ),
        (
            "exact input, DEX balance to own DEX balance",
            "swap",
            encode(&exact_input(dex_source(None), to_dex(None))),
        ),
        (
            "exact input, DEX balance to another wallet",
            "swap",
            encode(&exact_input(dex_source(None), to_wallet(bob(sub())))),
        ),
        (
            "exact input, wallet to own wallet",
            "swap",
            encode(&exact_input(wallet_source(sub()), to_wallet(None))),
        ),
        (
            "exact input, wallet to another DEX balance, no deadline",
            "swap",
            encode(&no_deadline(exact_input(
                wallet_source(None),
                to_dex(bob(None)),
            ))),
        ),
        (
            "exact output, DEX balance to own wallet",
            "swap",
            encode(&exact_output(dex_source(sub()), to_wallet(None))),
        ),
        (
            "exact output, DEX balance to another DEX balance",
            "swap",
            encode(&exact_output(dex_source(None), to_dex(bob(sub())))),
        ),
        (
            "exact output, wallet to own DEX balance",
            "swap",
            encode(&exact_output(wallet_source(None), to_dex(None))),
        ),
        (
            "exact output, wallet to another wallet",
            "swap",
            encode(&exact_output(wallet_source(sub()), to_wallet(bob(None)))),
        ),
        ("create pool", "create_pool", encode(&create_pool_args())),
        (
            "open from the DEX balance",
            "open_position",
            encode(&open_args(dex_source(None))),
        ),
        (
            "open from a wallet subaccount",
            "open_position",
            encode(&open_args(wallet_source(sub()))),
        ),
        (
            "open from the wallet with the second token only",
            "open_position",
            encode(&second_token_only),
        ),
        (
            "add from a DEX balance subaccount",
            "add_liquidity",
            encode(&add_args(own, dex_source(sub()))),
        ),
        (
            "add from the wallet",
            "add_liquidity",
            encode(&add_args(sub_position, wallet_source(None))),
        ),
        (
            "add from the wallet with the first token only",
            "add_liquidity",
            encode(&first_token_only),
        ),
        (
            "remove all to own wallet",
            "remove_liquidity",
            encode(&remove_args(own, None, to_wallet(None))),
        ),
        (
            "remove some to another DEX balance",
            "remove_liquidity",
            encode(&remove_args(sub_position, Some(1_000), to_dex(bob(None)))),
        ),
        (
            "remove all to own DEX balance",
            "remove_liquidity",
            encode(&remove_args(sub_position, None, to_dex(None))),
        ),
        (
            "remove some to another wallet",
            "remove_liquidity",
            encode(&remove_args(own, Some(1_000), to_wallet(bob(sub())))),
        ),
        (
            "remove all, named by its amount, to own DEX balance",
            "remove_liquidity",
            encode(&remove_args(own, Some(POSITION_LIQUIDITY), to_dex(None))),
        ),
        (
            "collect to own DEX balance",
            "collect_fees",
            encode(&collect_args(sub_position, to_dex(None))),
        ),
        (
            "collect to another wallet",
            "collect_fees",
            encode(&collect_args(own, to_wallet(bob(sub())))),
        ),
        (
            "collect to own wallet",
            "collect_fees",
            encode(&collect_args(sub_position, to_wallet(None))),
        ),
        (
            "collect to another DEX balance",
            "collect_fees",
            encode(&collect_args(own, to_dex(bob(None)))),
        ),
    ]
}

/// The expected markdown of each variant, one paragraph per line.
const EXPECTED: [(&str, &[&str]); 29] = [
    (
        "deposit",
        &[
            r"# Deposit to Swapic DEX",
            r"**You deposit:** 100 ckUSDC",
            r"**Token:** ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\)",
            r"**From:** your wallet \(the account you sign with\)",
            r"**Into:** your Swapic DEX balance \(the account you sign with\)",
            r"**Ledger fee, charged on top:** 0\.01 ckUSDC",
        ],
    ),
    (
        "deposit from a subaccount",
        &[
            r"# Deposit to Swapic DEX",
            r"**You deposit:** 100 ckUSDC",
            r"**Token:** ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\)",
            r"**From:** your wallet \(the account you sign with\, subaccount 0707070707070707070707070707070707070707070707070707070707070707\)",
            r"**Into:** your Swapic DEX balance \(the account you sign with\, subaccount 0707070707070707070707070707070707070707070707070707070707070707\)",
            r"**Ledger fee, charged on top:** 0\.01 ckUSDC",
        ],
    ),
    (
        "withdraw",
        &[
            r"# Withdraw from Swapic DEX",
            r"**The recipient receives exactly:** 100 ckUSDC",
            r"**Token:** ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\)",
            r"**Recipient:** your wallet \(the account you sign with\)",
            r"**Your Swapic DEX balance pays:** 100\.01 ckUSDC",
            r"**Paid from:** your Swapic DEX balance \(the account you sign with\)",
            r"**Ledger fee, part of what your balance pays:** 0\.01 ckUSDC",
        ],
    ),
    (
        "withdraw from a subaccount",
        &[
            r"# Withdraw from Swapic DEX",
            r"**The recipient receives exactly:** 100 ckUSDC",
            r"**Token:** ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\)",
            r"**Recipient:** your wallet \(the account you sign with\, subaccount 0707070707070707070707070707070707070707070707070707070707070707\)",
            r"**Your Swapic DEX balance pays:** 100\.01 ckUSDC",
            r"**Paid from:** your Swapic DEX balance \(the account you sign with\, subaccount 0707070707070707070707070707070707070707070707070707070707070707\)",
            r"**Ledger fee, part of what your balance pays:** 0\.01 ckUSDC",
        ],
    ),
    (
        "withdraw to another account",
        &[
            r"# Withdraw from Swapic DEX",
            r"**The recipient receives exactly:** 100 ckUSDC",
            r"**Token:** ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\)",
            r"**Recipient:** the wallet of uduew\-qycai\-baeaq\-caiba\-eaqca\-ibaea\-qcaib\-aeaqc\-aibae\-aqcai\-bae\, subaccount 0707070707070707070707070707070707070707070707070707070707070707",
            r"**Your Swapic DEX balance pays:** 100\.01 ckUSDC",
            r"**Paid from:** your Swapic DEX balance \(the account you sign with\, subaccount 0707070707070707070707070707070707070707070707070707070707070707\)",
            r"**Ledger fee, part of what your balance pays:** 0\.01 ckUSDC",
        ],
    ),
    (
        "exact input, DEX balance to own DEX balance",
        &[
            r"# Swap on Swapic DEX",
            r"**You pay:** 12\.5 ICP",
            r"**Paid from:** your Swapic DEX balance \(the account you sign with\)",
            r"**You receive at least:** 0\.9821 ckBTC",
            r"**Sent to:** your Swapic DEX balance \(the account you sign with\)",
            r"**Route:** ICP \(kcyov\-mibae\-aqcai\-baeaq\-cai\) → 0\.3\% pool → ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\) → 0\.05\% pool → ckBTC \(5w2os\-7qdam\-bqgay\-dambq\-gay\)",
            r"**Expires:** 2026\-12\-08 10\:00\:00 UTC",
        ],
    ),
    (
        "exact input, DEX balance to another wallet",
        &[
            r"# Swap on Swapic DEX",
            r"**You pay:** 12\.5 ICP",
            r"**Paid from:** your Swapic DEX balance \(the account you sign with\)",
            r"**You receive at least:** 0\.9821 ckBTC",
            r"**Sent to:** the wallet of uduew\-qycai\-baeaq\-caiba\-eaqca\-ibaea\-qcaib\-aeaqc\-aibae\-aqcai\-bae\, subaccount 0707070707070707070707070707070707070707070707070707070707070707",
            r"**Route:** ICP \(kcyov\-mibae\-aqcai\-baeaq\-cai\) → 0\.3\% pool → ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\) → 0\.05\% pool → ckBTC \(5w2os\-7qdam\-bqgay\-dambq\-gay\)",
            r"**Ledger fee of the delivery, taken from the swap output:** 0\.0000001 ckBTC",
            r"**Expires:** 2026\-12\-08 10\:00\:00 UTC",
        ],
    ),
    (
        "exact input, wallet to own wallet",
        &[
            r"# Swap on Swapic DEX",
            r"**You pay:** 12\.5 ICP",
            r"**Paid from:** your wallet \(the account you sign with\, subaccount 0707070707070707070707070707070707070707070707070707070707070707\)",
            r"**You receive at least:** 0\.9821 ckBTC",
            r"**Sent to:** your wallet \(the account you sign with\, subaccount 0707070707070707070707070707070707070707070707070707070707070707\)",
            r"**Route:** ICP \(kcyov\-mibae\-aqcai\-baeaq\-cai\) → 0\.3\% pool → ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\) → 0\.05\% pool → ckBTC \(5w2os\-7qdam\-bqgay\-dambq\-gay\)",
            r"**Ledger fee of your deposit, charged on top:** 0\.0001 ICP",
            r"**Ledger fee of the delivery, taken from the swap output:** 0\.0000001 ckBTC",
            r"**If the swap cannot run after your deposit arrives:** your deposit goes back to the wallet it came from\, minus the ledger fee of 0\.0001 ICP\; it stays in your Swapic DEX balance when it cannot be sent",
            r"**Expires:** 2026\-12\-08 10\:00\:00 UTC",
        ],
    ),
    (
        "exact input, wallet to another DEX balance, no deadline",
        &[
            r"# Swap on Swapic DEX",
            r"**You pay:** 12\.5 ICP",
            r"**Paid from:** your wallet \(the account you sign with\)",
            r"**You receive at least:** 0\.9821 ckBTC",
            r"**Sent to:** the Swapic DEX balance of uduew\-qycai\-baeaq\-caiba\-eaqca\-ibaea\-qcaib\-aeaqc\-aibae\-aqcai\-bae",
            r"**Route:** ICP \(kcyov\-mibae\-aqcai\-baeaq\-cai\) → 0\.3\% pool → ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\) → 0\.05\% pool → ckBTC \(5w2os\-7qdam\-bqgay\-dambq\-gay\)",
            r"**Ledger fee of your deposit, charged on top:** 0\.0001 ICP",
            r"**If the swap cannot run after your deposit arrives:** your deposit goes back to the wallet it came from\, minus the ledger fee of 0\.0001 ICP\; it stays in your Swapic DEX balance when it cannot be sent",
            r"**Expires:** never",
        ],
    ),
    (
        "exact output, DEX balance to own wallet",
        &[
            r"# Swap on Swapic DEX",
            r"**You pay at most:** 13 ICP",
            r"**Paid from:** your Swapic DEX balance \(the account you sign with\, subaccount 0707070707070707070707070707070707070707070707070707070707070707\)",
            r"**You receive exactly:** 1 ckBTC",
            r"**Sent to:** your wallet \(the account you sign with\, subaccount 0707070707070707070707070707070707070707070707070707070707070707\)",
            r"**Route:** ICP \(kcyov\-mibae\-aqcai\-baeaq\-cai\) → 0\.3\% pool → ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\) → 0\.05\% pool → ckBTC \(5w2os\-7qdam\-bqgay\-dambq\-gay\)",
            r"**Ledger fee of the delivery, taken from the swap output:** 0\.0000001 ckBTC",
            r"**Anything unused:** stays in your Swapic DEX balance",
            r"**Expires:** 2026\-12\-08 10\:00\:00 UTC",
        ],
    ),
    (
        "exact output, DEX balance to another DEX balance",
        &[
            r"# Swap on Swapic DEX",
            r"**You pay at most:** 13 ICP",
            r"**Paid from:** your Swapic DEX balance \(the account you sign with\)",
            r"**You receive exactly:** 1 ckBTC",
            r"**Sent to:** the Swapic DEX balance of uduew\-qycai\-baeaq\-caiba\-eaqca\-ibaea\-qcaib\-aeaqc\-aibae\-aqcai\-bae\, subaccount 0707070707070707070707070707070707070707070707070707070707070707",
            r"**Route:** ICP \(kcyov\-mibae\-aqcai\-baeaq\-cai\) → 0\.3\% pool → ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\) → 0\.05\% pool → ckBTC \(5w2os\-7qdam\-bqgay\-dambq\-gay\)",
            r"**Anything unused:** stays in your Swapic DEX balance",
            r"**Expires:** 2026\-12\-08 10\:00\:00 UTC",
        ],
    ),
    (
        "exact output, wallet to own DEX balance",
        &[
            r"# Swap on Swapic DEX",
            r"**You pay at most:** 13 ICP",
            r"**Paid from:** your wallet \(the account you sign with\)",
            r"**You receive exactly:** 1 ckBTC",
            r"**Sent to:** your Swapic DEX balance \(the account you sign with\)",
            r"**Route:** ICP \(kcyov\-mibae\-aqcai\-baeaq\-cai\) → 0\.3\% pool → ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\) → 0\.05\% pool → ckBTC \(5w2os\-7qdam\-bqgay\-dambq\-gay\)",
            r"**Ledger fee of your deposit, charged on top:** 0\.0001 ICP",
            r"**Anything unused:** goes back to the wallet it came from\, minus the ledger fee of 0\.0001 ICP\; it stays in your Swapic DEX balance when it cannot be sent",
            r"**If the swap cannot run after your deposit arrives:** your deposit goes back to the wallet it came from\, minus the ledger fee of 0\.0001 ICP\; it stays in your Swapic DEX balance when it cannot be sent",
            r"**Expires:** 2026\-12\-08 10\:00\:00 UTC",
        ],
    ),
    (
        "exact output, wallet to another wallet",
        &[
            r"# Swap on Swapic DEX",
            r"**You pay at most:** 13 ICP",
            r"**Paid from:** your wallet \(the account you sign with\, subaccount 0707070707070707070707070707070707070707070707070707070707070707\)",
            r"**You receive exactly:** 1 ckBTC",
            r"**Sent to:** the wallet of uduew\-qycai\-baeaq\-caiba\-eaqca\-ibaea\-qcaib\-aeaqc\-aibae\-aqcai\-bae",
            r"**Route:** ICP \(kcyov\-mibae\-aqcai\-baeaq\-cai\) → 0\.3\% pool → ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\) → 0\.05\% pool → ckBTC \(5w2os\-7qdam\-bqgay\-dambq\-gay\)",
            r"**Ledger fee of your deposit, charged on top:** 0\.0001 ICP",
            r"**Ledger fee of the delivery, taken from the swap output:** 0\.0000001 ckBTC",
            r"**Anything unused:** goes back to the wallet it came from\, minus the ledger fee of 0\.0001 ICP\; it stays in your Swapic DEX balance when it cannot be sent",
            r"**If the swap cannot run after your deposit arrives:** your deposit goes back to the wallet it came from\, minus the ledger fee of 0\.0001 ICP\; it stays in your Swapic DEX balance when it cannot be sent",
            r"**Expires:** 2026\-12\-08 10\:00\:00 UTC",
        ],
    ),
    (
        "create pool",
        &[
            r"# Create a pool on Swapic DEX",
            r"**Pool:** ICP \(kcyov\-mibae\-aqcai\-baeaq\-cai\) \/ ckETH \(ilzwt\-kieaq\-caiba\-eaqca\-iba\)",
            r"**Fee tier:** 0\.05\%",
            r"**Starting price, for display:** 1 ICP \= about 0\.002 ckETH",
            r"**Exact starting price, as a Q64.96 square root:** 354319114228591420592203432321453",
            r"**Starting tick:** 168120",
            r"**Tick spacing:** 10",
        ],
    ),
    (
        "open from the DEX balance",
        &[
            r"# Open a position on Swapic DEX",
            r"**Pool:** ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\) \/ ckBTC \(5w2os\-7qdam\-bqgay\-dambq\-gay\)",
            r"**Fee tier:** 0\.3\%",
            r"**Price range:** about 0\.00886925 to 0\.011972 ckBTC per ckUSDC \(ticks \-1200 to 1800\)",
            r"**The new position belongs to:** the account you sign with",
            r"**First token added, up to:** 1000 ckUSDC",
            r"**Second token added, up to:** 0\.1 ckBTC",
            r"**First token added, at least:** 900 ckUSDC",
            r"**Second token added, at least:** 0\.09 ckBTC",
            r"**Paid from:** your Swapic DEX balance \(the account you sign with\)",
            r"**Anything unused:** stays in your Swapic DEX balance",
            r"**Expires:** 2026\-12\-08 10\:00\:00 UTC",
        ],
    ),
    (
        "open from a wallet subaccount",
        &[
            r"# Open a position on Swapic DEX",
            r"**Pool:** ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\) \/ ckBTC \(5w2os\-7qdam\-bqgay\-dambq\-gay\)",
            r"**Fee tier:** 0\.3\%",
            r"**Price range:** about 0\.00886925 to 0\.011972 ckBTC per ckUSDC \(ticks \-1200 to 1800\)",
            r"**The new position belongs to:** the account you sign with\, subaccount 0707070707070707070707070707070707070707070707070707070707070707",
            r"**First token added, up to:** 1000 ckUSDC",
            r"**Second token added, up to:** 0\.1 ckBTC",
            r"**First token added, at least:** 900 ckUSDC",
            r"**Second token added, at least:** 0\.09 ckBTC",
            r"**Paid from:** your wallet \(the account you sign with\, subaccount 0707070707070707070707070707070707070707070707070707070707070707\)",
            r"**Ledger fees of your deposits, charged on top:** 0\.01 ckUSDC and 0\.0000001 ckBTC",
            r"**Anything unused:** goes back to the wallet it came from\, minus the ledger fee of 0\.01 ckUSDC and 0\.0000001 ckBTC\; it stays in your Swapic DEX balance when it cannot be sent",
            r"**Expires:** 2026\-12\-08 10\:00\:00 UTC",
        ],
    ),
    (
        "open from the wallet with the second token only",
        &[
            r"# Open a position on Swapic DEX",
            r"**Pool:** ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\) \/ ckBTC \(5w2os\-7qdam\-bqgay\-dambq\-gay\)",
            r"**Fee tier:** 0\.3\%",
            r"**Price range:** about 0\.00886925 to 0\.011972 ckBTC per ckUSDC \(ticks \-1200 to 1800\)",
            r"**The new position belongs to:** the account you sign with",
            r"**First token added, up to:** 0 ckUSDC",
            r"**Second token added, up to:** 0\.1 ckBTC",
            r"**First token added, at least:** 0 ckUSDC",
            r"**Second token added, at least:** 0\.09 ckBTC",
            r"**Paid from:** your wallet \(the account you sign with\)",
            r"**Ledger fee of your deposit, charged on top:** 0\.0000001 ckBTC",
            r"**Anything unused:** goes back to the wallet it came from\, minus the ledger fee of 0\.0000001 ckBTC\; it stays in your Swapic DEX balance when it cannot be sent",
            r"**Expires:** 2026\-12\-08 10\:00\:00 UTC",
        ],
    ),
    (
        "add from a DEX balance subaccount",
        &[
            r"# Add liquidity on Swapic DEX",
            r"**Position:** \#0",
            r"**Pool:** ICP \(kcyov\-mibae\-aqcai\-baeaq\-cai\) \/ ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\)",
            r"**Fee tier:** 0\.3\%",
            r"**Price range:** about 94\.1767 to 106\.183 ckUSDC per ICP \(ticks \-600 to 600\)",
            r"**Position owner:** the account you sign with",
            r"**First token added, up to:** 10 ICP",
            r"**Second token added, up to:** 10 ckUSDC",
            r"**First token added, at least:** 9 ICP",
            r"**Second token added, at least:** 9 ckUSDC",
            r"**Paid from:** your Swapic DEX balance \(the account you sign with\, subaccount 0707070707070707070707070707070707070707070707070707070707070707\)",
            r"**Anything unused:** stays in your Swapic DEX balance",
            r"**Expires:** 2026\-12\-08 10\:00\:00 UTC",
        ],
    ),
    (
        "add from the wallet",
        &[
            r"# Add liquidity on Swapic DEX",
            r"**Position:** \#1",
            r"**Pool:** ICP \(kcyov\-mibae\-aqcai\-baeaq\-cai\) \/ ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\)",
            r"**Fee tier:** 0\.3\%",
            r"**Price range:** about 94\.1767 to 106\.183 ckUSDC per ICP \(ticks \-600 to 600\)",
            r"**Position owner:** the account you sign with\, subaccount 0707070707070707070707070707070707070707070707070707070707070707",
            r"**First token added, up to:** 10 ICP",
            r"**Second token added, up to:** 10 ckUSDC",
            r"**First token added, at least:** 9 ICP",
            r"**Second token added, at least:** 9 ckUSDC",
            r"**Paid from:** your wallet \(the account you sign with\)",
            r"**Ledger fees of your deposits, charged on top:** 0\.0001 ICP and 0\.01 ckUSDC",
            r"**Anything unused:** goes back to the wallet it came from\, minus the ledger fee of 0\.0001 ICP and 0\.01 ckUSDC\; it stays in your Swapic DEX balance when it cannot be sent",
            r"**Expires:** 2026\-12\-08 10\:00\:00 UTC",
        ],
    ),
    (
        "add from the wallet with the first token only",
        &[
            r"# Add liquidity on Swapic DEX",
            r"**Position:** \#0",
            r"**Pool:** ICP \(kcyov\-mibae\-aqcai\-baeaq\-cai\) \/ ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\)",
            r"**Fee tier:** 0\.3\%",
            r"**Price range:** about 94\.1767 to 106\.183 ckUSDC per ICP \(ticks \-600 to 600\)",
            r"**Position owner:** the account you sign with",
            r"**First token added, up to:** 10 ICP",
            r"**Second token added, up to:** 0 ckUSDC",
            r"**First token added, at least:** 9 ICP",
            r"**Second token added, at least:** 0 ckUSDC",
            r"**Paid from:** your wallet \(the account you sign with\)",
            r"**Ledger fee of your deposit, charged on top:** 0\.0001 ICP",
            r"**Anything unused:** goes back to the wallet it came from\, minus the ledger fee of 0\.0001 ICP\; it stays in your Swapic DEX balance when it cannot be sent",
            r"**Expires:** 2026\-12\-08 10\:00\:00 UTC",
        ],
    ),
    (
        "remove all to own wallet",
        &[
            r"# Remove liquidity on Swapic DEX",
            r"**Position:** \#0",
            r"**Pool:** ICP \(kcyov\-mibae\-aqcai\-baeaq\-cai\) \/ ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\)",
            r"**Fee tier:** 0\.3\%",
            r"**Price range:** about 94\.1767 to 106\.183 ckUSDC per ICP \(ticks \-600 to 600\)",
            r"**Position owner:** the account you sign with",
            r"**Liquidity removed:** all of it\, 3383749980\: the position closes",
            r"**Earned fees:** every unclaimed fee of the position goes with it",
            r"**First token received, at least:** 0\.5 ICP",
            r"**Second token received, at least:** 0\.5 ckUSDC",
            r"**Sent to:** your wallet \(the account you sign with\)",
            r"**Ledger fees, taken from what is sent:** 0\.0001 ICP and 0\.01 ckUSDC\; an amount too small to pay its fee goes to the position owner\'s Swapic DEX balance instead",
            r"**Expires:** 2026\-12\-08 10\:00\:00 UTC",
        ],
    ),
    (
        "remove some to another DEX balance",
        &[
            r"# Remove liquidity on Swapic DEX",
            r"**Position:** \#1",
            r"**Pool:** ICP \(kcyov\-mibae\-aqcai\-baeaq\-cai\) \/ ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\)",
            r"**Fee tier:** 0\.3\%",
            r"**Price range:** about 94\.1767 to 106\.183 ckUSDC per ICP \(ticks \-600 to 600\)",
            r"**Position owner:** the account you sign with\, subaccount 0707070707070707070707070707070707070707070707070707070707070707",
            r"**Liquidity removed:** 1000 of the position\'s 3383749980",
            r"**Earned fees:** every unclaimed fee of the position goes with it",
            r"**First token received, at least:** 0\.5 ICP",
            r"**Second token received, at least:** 0\.5 ckUSDC",
            r"**Sent to:** the Swapic DEX balance of uduew\-qycai\-baeaq\-caiba\-eaqca\-ibaea\-qcaib\-aeaqc\-aibae\-aqcai\-bae",
            r"**Expires:** 2026\-12\-08 10\:00\:00 UTC",
        ],
    ),
    (
        "remove all to own DEX balance",
        &[
            r"# Remove liquidity on Swapic DEX",
            r"**Position:** \#1",
            r"**Pool:** ICP \(kcyov\-mibae\-aqcai\-baeaq\-cai\) \/ ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\)",
            r"**Fee tier:** 0\.3\%",
            r"**Price range:** about 94\.1767 to 106\.183 ckUSDC per ICP \(ticks \-600 to 600\)",
            r"**Position owner:** the account you sign with\, subaccount 0707070707070707070707070707070707070707070707070707070707070707",
            r"**Liquidity removed:** all of it\, 3383749980\: the position closes",
            r"**Earned fees:** every unclaimed fee of the position goes with it",
            r"**First token received, at least:** 0\.5 ICP",
            r"**Second token received, at least:** 0\.5 ckUSDC",
            r"**Sent to:** your Swapic DEX balance \(the account you sign with\, subaccount 0707070707070707070707070707070707070707070707070707070707070707\)",
            r"**Expires:** 2026\-12\-08 10\:00\:00 UTC",
        ],
    ),
    (
        "remove some to another wallet",
        &[
            r"# Remove liquidity on Swapic DEX",
            r"**Position:** \#0",
            r"**Pool:** ICP \(kcyov\-mibae\-aqcai\-baeaq\-cai\) \/ ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\)",
            r"**Fee tier:** 0\.3\%",
            r"**Price range:** about 94\.1767 to 106\.183 ckUSDC per ICP \(ticks \-600 to 600\)",
            r"**Position owner:** the account you sign with",
            r"**Liquidity removed:** 1000 of the position\'s 3383749980",
            r"**Earned fees:** every unclaimed fee of the position goes with it",
            r"**First token received, at least:** 0\.5 ICP",
            r"**Second token received, at least:** 0\.5 ckUSDC",
            r"**Sent to:** the wallet of uduew\-qycai\-baeaq\-caiba\-eaqca\-ibaea\-qcaib\-aeaqc\-aibae\-aqcai\-bae\, subaccount 0707070707070707070707070707070707070707070707070707070707070707",
            r"**Ledger fees, taken from what is sent:** 0\.0001 ICP and 0\.01 ckUSDC\; an amount too small to pay its fee goes to the position owner\'s Swapic DEX balance instead",
            r"**Expires:** 2026\-12\-08 10\:00\:00 UTC",
        ],
    ),
    (
        "remove all, named by its amount, to own DEX balance",
        &[
            r"# Remove liquidity on Swapic DEX",
            r"**Position:** \#0",
            r"**Pool:** ICP \(kcyov\-mibae\-aqcai\-baeaq\-cai\) \/ ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\)",
            r"**Fee tier:** 0\.3\%",
            r"**Price range:** about 94\.1767 to 106\.183 ckUSDC per ICP \(ticks \-600 to 600\)",
            r"**Position owner:** the account you sign with",
            r"**Liquidity removed:** all of it\, 3383749980\: the position closes",
            r"**Earned fees:** every unclaimed fee of the position goes with it",
            r"**First token received, at least:** 0\.5 ICP",
            r"**Second token received, at least:** 0\.5 ckUSDC",
            r"**Sent to:** your Swapic DEX balance \(the account you sign with\)",
            r"**Expires:** 2026\-12\-08 10\:00\:00 UTC",
        ],
    ),
    (
        "collect to own DEX balance",
        &[
            r"# Collect fees on Swapic DEX",
            r"**Position:** \#1",
            r"**Pool:** ICP \(kcyov\-mibae\-aqcai\-baeaq\-cai\) \/ ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\)",
            r"**Fee tier:** 0\.3\%",
            r"**Price range:** about 94\.1767 to 106\.183 ckUSDC per ICP \(ticks \-600 to 600\)",
            r"**Position owner:** the account you sign with\, subaccount 0707070707070707070707070707070707070707070707070707070707070707",
            r"**Collects:** every unclaimed fee of the position",
            r"**Sent to:** your Swapic DEX balance \(the account you sign with\, subaccount 0707070707070707070707070707070707070707070707070707070707070707\)",
        ],
    ),
    (
        "collect to another wallet",
        &[
            r"# Collect fees on Swapic DEX",
            r"**Position:** \#0",
            r"**Pool:** ICP \(kcyov\-mibae\-aqcai\-baeaq\-cai\) \/ ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\)",
            r"**Fee tier:** 0\.3\%",
            r"**Price range:** about 94\.1767 to 106\.183 ckUSDC per ICP \(ticks \-600 to 600\)",
            r"**Position owner:** the account you sign with",
            r"**Collects:** every unclaimed fee of the position",
            r"**Sent to:** the wallet of uduew\-qycai\-baeaq\-caiba\-eaqca\-ibaea\-qcaib\-aeaqc\-aibae\-aqcai\-bae\, subaccount 0707070707070707070707070707070707070707070707070707070707070707",
            r"**Ledger fees, taken from what is sent:** 0\.0001 ICP and 0\.01 ckUSDC\; an amount too small to pay its fee goes to the position owner\'s Swapic DEX balance instead",
        ],
    ),
    (
        "collect to own wallet",
        &[
            r"# Collect fees on Swapic DEX",
            r"**Position:** \#1",
            r"**Pool:** ICP \(kcyov\-mibae\-aqcai\-baeaq\-cai\) \/ ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\)",
            r"**Fee tier:** 0\.3\%",
            r"**Price range:** about 94\.1767 to 106\.183 ckUSDC per ICP \(ticks \-600 to 600\)",
            r"**Position owner:** the account you sign with\, subaccount 0707070707070707070707070707070707070707070707070707070707070707",
            r"**Collects:** every unclaimed fee of the position",
            r"**Sent to:** your wallet \(the account you sign with\, subaccount 0707070707070707070707070707070707070707070707070707070707070707\)",
            r"**Ledger fees, taken from what is sent:** 0\.0001 ICP and 0\.01 ckUSDC\; an amount too small to pay its fee goes to the position owner\'s Swapic DEX balance instead",
        ],
    ),
    (
        "collect to another DEX balance",
        &[
            r"# Collect fees on Swapic DEX",
            r"**Position:** \#0",
            r"**Pool:** ICP \(kcyov\-mibae\-aqcai\-baeaq\-cai\) \/ ckUSDC \(l2hgx\-oicai\-baeaq\-caiba\-eaq\)",
            r"**Fee tier:** 0\.3\%",
            r"**Price range:** about 94\.1767 to 106\.183 ckUSDC per ICP \(ticks \-600 to 600\)",
            r"**Position owner:** the account you sign with",
            r"**Collects:** every unclaimed fee of the position",
            r"**Sent to:** the Swapic DEX balance of uduew\-qycai\-baeaq\-caiba\-eaqca\-ibaea\-qcaib\-aeaqc\-aibae\-aqcai\-bae",
        ],
    ),
];

#[test]
fn every_method_and_variant_has_its_exact_text() {
    let (_env, positions) = fixture();
    let variants = variants(positions);
    assert_eq!(variants.len(), EXPECTED.len());
    for ((name, method, arg), (expected_name, paragraphs)) in variants.into_iter().zip(EXPECTED) {
        assert_eq!(name, expected_name);
        let text = markdown_bytes(user(1), method, arg);
        assert_eq!(text, paragraphs.join("\n\n"), "{name}");
    }
}

#[test]
fn every_covered_method_has_a_variant() {
    let (_env, positions) = fixture();
    for method in COVERED_METHODS {
        assert!(
            variants(positions)
                .iter()
                .any(|(_, covered, _)| *covered == method),
            "{method}"
        );
    }
}

/// What markdown shows for a value: escaped as `escape` does.
fn shown(value: &Value) -> String {
    match value {
        Value::TokenAmount {
            decimals,
            amount,
            symbol,
        } => escape(&format::amount(u128::from(*amount), *decimals, symbol)),
        Value::Text { content } => escape(content),
        other => panic!("the texts use no {other:?}"),
    }
}

#[test]
fn both_displays_carry_every_field() {
    let (_env, positions) = fixture();
    for (name, method, arg) in variants(positions) {
        let text = markdown_bytes(user(1), method, arg.clone());
        let fields = fields_bytes(user(1), method, arg);
        let mut paragraphs = text.split("\n\n");
        assert_eq!(
            paragraphs.next(),
            Some(format!("# {}", fields.intent).as_str()),
            "{name}"
        );
        let paragraphs: Vec<&str> = paragraphs.collect();
        assert_eq!(paragraphs.len(), fields.fields.len(), "{name}");
        for (paragraph, (label, value)) in paragraphs.iter().zip(&fields.fields) {
            assert_eq!(
                *paragraph,
                format!("**{label}:** {}", shown(value)),
                "{name}"
            );
        }
    }
}

#[test]
fn fields_show_amounts_as_token_amounts_and_the_rest_as_text() {
    let (_env, _) = fixture();
    let fields = fields("swap", &exact_input(wallet_source(None), to_wallet(None)));
    let text = |content: &str| Value::Text {
        content: content.to_string(),
    };
    let amount = |amount: u64, decimals: u8, symbol: &str| Value::TokenAmount {
        decimals,
        amount,
        symbol: symbol.to_string(),
    };
    let refund = "your deposit goes back to the wallet it came from, minus the ledger fee of 0.0001 ICP; it stays in your Swapic DEX balance when it cannot be sent";
    let expected = FieldsDisplay {
        intent: "Swap on Swapic DEX".to_string(),
        fields: vec![
            ("You pay".to_string(), amount(1_250_000_000, 8, "ICP")),
            (
                "Paid from".to_string(),
                text("your wallet (the account you sign with)"),
            ),
            (
                "You receive at least".to_string(),
                amount(98_210_000, 8, "ckBTC"),
            ),
            (
                "Sent to".to_string(),
                text("your wallet (the account you sign with)"),
            ),
            (
                "Route".to_string(),
                text("ICP (kcyov-mibae-aqcai-baeaq-cai) → 0.3% pool → ckUSDC (l2hgx-oicai-baeaq-caiba-eaq) → 0.05% pool → ckBTC (5w2os-7qdam-bqgay-dambq-gay)"),
            ),
            (
                "Ledger fee of your deposit, charged on top".to_string(),
                amount(10_000, 8, "ICP"),
            ),
            (
                "Ledger fee of the delivery, taken from the swap output".to_string(),
                amount(10, 8, "ckBTC"),
            ),
            (
                "If the swap cannot run after your deposit arrives".to_string(),
                text(refund),
            ),
            ("Expires".to_string(), text("2026-12-08 10:00:00 UTC")),
        ],
    };
    assert_eq!(fields, expected);
}

#[test]
fn an_amount_above_u64_shows_as_its_exact_text() {
    let (env, _) = fixture();
    // 20 ckETH is 2 * 10^19 smallest units, above u64::MAX; 18 ckETH still fits.
    for (raw, expected) in [
        (
            20_000_000_000_000_000_000u128,
            Value::Text {
                content: "20 ckETH".to_string(),
            },
        ),
        (
            18_000_000_000_000_000_000u128,
            Value::TokenAmount {
                decimals: 18,
                amount: 18_000_000_000_000_000_000,
                symbol: "ckETH".to_string(),
            },
        ),
    ] {
        let args = DepositArgs {
            token: ledger(CKETH),
            amount: nat(raw),
            subaccount: None,
        };
        let fields = fields("deposit", &args);
        assert_eq!(fields.fields[0], ("You deposit".to_string(), expected));
        assert!(markdown("deposit", &args).contains(&format!(
            "**You deposit:** {} ckETH",
            raw / 1_000_000_000_000_000_000
        )));
    }
    drop(env);
}

/// Asserts that each change of one argument field changes both displays.
fn assert_every_field_shows<A: CandidType>(method: &str, changes: Vec<(&str, A, A)>) {
    for (field, before, after) in changes {
        assert_ne!(
            markdown(method, &before),
            markdown(method, &after),
            "{method}: changing {field} leaves the markdown as it was"
        );
        assert_ne!(
            fields(method, &before),
            fields(method, &after),
            "{method}: changing {field} leaves the fields as they were"
        );
    }
}

fn changed<A: Clone>(base: &A, change: impl FnOnce(&mut A)) -> A {
    let mut args = base.clone();
    change(&mut args);
    args
}

fn input(args: &mut SwapArgs) -> &mut api::ExactInputParams {
    match &mut args.route {
        api::SwapRoute::ExactInput(params) => params,
        api::SwapRoute::ExactOutput(_) => panic!("an exact output swap"),
    }
}

fn output(args: &mut SwapArgs) -> &mut api::ExactOutputParams {
    match &mut args.route {
        api::SwapRoute::ExactOutput(params) => params,
        api::SwapRoute::ExactInput(_) => panic!("an exact input swap"),
    }
}

fn path_at(path: &mut [api::PathKey], index: usize) -> &mut api::PathKey {
    path.get_mut(index).expect("the route has this hop")
}

#[test]
fn finding_c5_consent_shows_every_field() {
    let (_env, _) = fixture();
    let base = exact_input(dex_source(None), to_dex(None));
    let named = changed(&base, |args| args.to = to_dex(bob(None)));
    let to_named_wallet = changed(&base, |args| args.to = to_wallet(bob(None)));
    let input_changes = vec![
        ("the recipient", base.clone(), named.clone()),
        (
            "the recipient's principal",
            named.clone(),
            changed(&named, |args| args.to = to_dex(account_of(user(9), None))),
        ),
        (
            "the recipient's subaccount",
            named.clone(),
            changed(&named, |args| args.to = to_dex(bob(sub()))),
        ),
        (
            "the recipient's own account, named",
            base.clone(),
            changed(&base, |args| args.to = to_dex(account_of(user(1), None))),
        ),
        (
            "the delivery to a wallet",
            base.clone(),
            changed(&base, |args| args.to = to_wallet(None)),
        ),
        (
            "the delivery of a named account to a wallet",
            named.clone(),
            to_named_wallet,
        ),
        (
            "the source",
            base.clone(),
            changed(&base, |args| args.from = wallet_source(None)),
        ),
        (
            "the source subaccount",
            base.clone(),
            changed(&base, |args| args.from = dex_source(sub())),
        ),
        (
            "the first route token",
            base.clone(),
            changed(&base, |args| input(args).token_in = ledger(CKETH)),
        ),
        (
            "the middle route token",
            base.clone(),
            changed(&base, |args| {
                path_at(&mut input(args).path, 0).intermediary_token = ledger(CKUSDT);
            }),
        ),
        (
            "the last route token",
            base.clone(),
            changed(&base, |args| {
                path_at(&mut input(args).path, 1).intermediary_token = ledger(CKUSDT);
            }),
        ),
        (
            "the first pool fee",
            base.clone(),
            changed(&base, |args| path_at(&mut input(args).path, 0).fee = 500),
        ),
        (
            "the second pool fee",
            base.clone(),
            changed(&base, |args| path_at(&mut input(args).path, 1).fee = 3_000),
        ),
        (
            "the amount",
            base.clone(),
            changed(&base, |args| input(args).amount_in = nat(1_250_000_001)),
        ),
        (
            "the limit",
            base.clone(),
            changed(&base, |args| {
                input(args).amount_out_minimum = nat(98_210_001)
            }),
        ),
        (
            "the deadline",
            base.clone(),
            changed(&base, |args| args.deadline = Some(DEADLINE + 1)),
        ),
        (
            "no deadline",
            base.clone(),
            changed(&base, |args| args.deadline = None),
        ),
        (
            "the mode",
            base.clone(),
            changed(&base, |args| {
                args.route = api::SwapRoute::ExactOutput(api::ExactOutputParams {
                    token_out: ledger(CKBTC),
                    path: vec![path_key(ICP, 3_000), path_key(CKUSDC, 500)],
                    amount_out: nat(1_250_000_000),
                    amount_in_maximum: nat(98_210_000),
                });
            }),
        ),
    ];
    assert_every_field_shows("swap", input_changes);

    let base = exact_output(dex_source(None), to_dex(None));
    let output_changes = vec![
        (
            "the last route token",
            base.clone(),
            changed(&base, |args| output(args).token_out = ledger(CKUSDT)),
        ),
        (
            "the first route token",
            base.clone(),
            changed(&base, |args| {
                path_at(&mut output(args).path, 0).intermediary_token = ledger(CKETH);
            }),
        ),
        (
            "the middle route token",
            base.clone(),
            changed(&base, |args| {
                path_at(&mut output(args).path, 1).intermediary_token = ledger(CKUSDT);
            }),
        ),
        (
            "the first pool fee",
            base.clone(),
            changed(&base, |args| path_at(&mut output(args).path, 0).fee = 500),
        ),
        (
            "the second pool fee",
            base.clone(),
            changed(&base, |args| path_at(&mut output(args).path, 1).fee = 3_000),
        ),
        (
            "the amount",
            base.clone(),
            changed(&base, |args| output(args).amount_out = nat(100_000_001)),
        ),
        (
            "the limit",
            base.clone(),
            changed(&base, |args| {
                output(args).amount_in_maximum = nat(1_300_000_001)
            }),
        ),
    ];
    assert_every_field_shows("swap", output_changes);
}

#[test]
fn every_deposit_field_shows() {
    let (_env, _) = fixture();
    let base = deposit_args(None);
    assert_every_field_shows(
        "deposit",
        vec![
            (
                "the token",
                base.clone(),
                changed(&base, |args| args.token = ledger(ICP)),
            ),
            (
                "the amount",
                base.clone(),
                changed(&base, |args| args.amount = nat(100_000_001)),
            ),
            (
                "the subaccount",
                base.clone(),
                changed(&base, |args| args.subaccount = sub()),
            ),
            (
                "another subaccount",
                deposit_args(sub()),
                deposit_args(Some(vec![8; 32])),
            ),
        ],
    );
}

#[test]
fn every_withdraw_field_shows() {
    let (_env, _) = fixture();
    let base = withdraw_args(None, None);
    let named = withdraw_args(None, bob(None));
    assert_every_field_shows(
        "withdraw",
        vec![
            (
                "the token",
                base.clone(),
                changed(&base, |args| args.token = ledger(ICP)),
            ),
            (
                "the amount",
                base.clone(),
                changed(&base, |args| args.amount = nat(100_000_001)),
            ),
            (
                "the subaccount",
                base.clone(),
                changed(&base, |args| args.subaccount = sub()),
            ),
            ("the recipient", base.clone(), named.clone()),
            (
                "the recipient's principal",
                named.clone(),
                changed(&named, |args| args.to = account_of(user(9), None)),
            ),
            (
                "the recipient's subaccount",
                named.clone(),
                changed(&named, |args| args.to = bob(sub())),
            ),
            (
                "the own account, named",
                base.clone(),
                changed(&base, |args| args.to = account_of(user(1), None)),
            ),
        ],
    );
}

#[test]
fn every_create_pool_field_shows() {
    let (_env, _) = fixture();
    let base = create_pool_args();
    assert_every_field_shows(
        "create_pool",
        vec![
            (
                "token0",
                base.clone(),
                changed(&base, |args| args.pool.token0 = ledger(CKUSDC)),
            ),
            (
                "token1",
                base.clone(),
                changed(&base, |args| args.pool.token1 = ledger(CKBTC)),
            ),
            (
                "the fee",
                base.clone(),
                changed(&base, |args| args.pool.fee = 3_000),
            ),
            (
                "the price",
                base.clone(),
                changed(&base, |args| {
                    args.sqrt_price_x96 = nat(354_319_114_228_591_420_592_203_432_321_454);
                }),
            ),
        ],
    );
}

fn liquidity_amount_changes<A: Clone>(
    base: &A,
    amounts: impl Fn(&mut A) -> &mut api::LiquidityAmounts,
) -> Vec<(&'static str, A, A)> {
    let one_more = |value: &mut Nat| *value += 1u8;
    vec![
        (
            "amount0_desired",
            base.clone(),
            changed(base, |args| one_more(&mut amounts(args).amount0_desired)),
        ),
        (
            "amount1_desired",
            base.clone(),
            changed(base, |args| one_more(&mut amounts(args).amount1_desired)),
        ),
        (
            "amount0_min",
            base.clone(),
            changed(base, |args| one_more(&mut amounts(args).amount0_min)),
        ),
        (
            "amount1_min",
            base.clone(),
            changed(base, |args| one_more(&mut amounts(args).amount1_min)),
        ),
    ]
}

#[test]
fn every_open_position_field_shows() {
    let (_env, _) = fixture();
    let base = open_args(dex_source(None));
    let mut changes = vec![
        (
            "token0",
            base.clone(),
            changed(&base, |args| args.pool.token0 = ledger(ICP)),
        ),
        (
            "token1",
            base.clone(),
            changed(&base, |args| args.pool.token1 = ledger(CKETH)),
        ),
        (
            "the fee",
            base.clone(),
            changed(&base, |args| args.pool.fee = 500),
        ),
        (
            "tick_lower",
            base.clone(),
            changed(&base, |args| args.tick_lower = -1_260),
        ),
        (
            "tick_upper",
            base.clone(),
            changed(&base, |args| args.tick_upper = 1_860),
        ),
        (
            "the source",
            base.clone(),
            changed(&base, |args| args.from = wallet_source(None)),
        ),
        (
            "the source subaccount",
            base.clone(),
            changed(&base, |args| args.from = dex_source(sub())),
        ),
        (
            "the deadline",
            base.clone(),
            changed(&base, |args| args.deadline = Some(DEADLINE + 1)),
        ),
        (
            "no deadline",
            base.clone(),
            changed(&base, |args| args.deadline = None),
        ),
    ];
    changes.extend(liquidity_amount_changes(&base, |args| &mut args.amounts));
    assert_every_field_shows("open_position", changes);
}

#[test]
fn every_add_liquidity_field_shows() {
    let (_env, [own, sub_position]) = fixture();
    let base = add_args(own, dex_source(None));
    let mut changes = vec![
        (
            "the position",
            base.clone(),
            changed(&base, |args| args.position_id = sub_position),
        ),
        (
            "the source",
            base.clone(),
            changed(&base, |args| args.from = wallet_source(None)),
        ),
        (
            "the source subaccount",
            base.clone(),
            changed(&base, |args| args.from = dex_source(sub())),
        ),
        (
            "the deadline",
            base.clone(),
            changed(&base, |args| args.deadline = Some(DEADLINE + 1)),
        ),
        (
            "no deadline",
            base.clone(),
            changed(&base, |args| args.deadline = None),
        ),
    ];
    changes.extend(liquidity_amount_changes(&base, |args| &mut args.amounts));
    assert_every_field_shows("add_liquidity", changes);
}

#[test]
fn every_remove_liquidity_field_shows() {
    let (_env, [own, sub_position]) = fixture();
    let base = remove_args(own, Some(1_000), to_dex(None));
    let named = changed(&base, |args| args.to = to_dex(bob(None)));
    assert_every_field_shows(
        "remove_liquidity",
        vec![
            (
                "the position",
                base.clone(),
                changed(&base, |args| args.position_id = sub_position),
            ),
            (
                "the liquidity",
                base.clone(),
                changed(&base, |args| args.liquidity = Some(nat(1_001))),
            ),
            (
                "all the liquidity",
                base.clone(),
                changed(&base, |args| args.liquidity = None),
            ),
            (
                "amount0_min",
                base.clone(),
                changed(&base, |args| args.amount0_min = nat(50_000_001)),
            ),
            (
                "amount1_min",
                base.clone(),
                changed(&base, |args| args.amount1_min = nat(500_001)),
            ),
            (
                "the delivery to a wallet",
                base.clone(),
                changed(&base, |args| args.to = to_wallet(None)),
            ),
            ("the recipient", base.clone(), named.clone()),
            (
                "the recipient's principal",
                named.clone(),
                changed(&named, |args| args.to = to_dex(account_of(user(9), None))),
            ),
            (
                "the recipient's subaccount",
                named.clone(),
                changed(&named, |args| args.to = to_dex(bob(sub()))),
            ),
            (
                "the deadline",
                base.clone(),
                changed(&base, |args| args.deadline = Some(DEADLINE + 1)),
            ),
            (
                "no deadline",
                base.clone(),
                changed(&base, |args| args.deadline = None),
            ),
        ],
    );
}

#[test]
fn every_collect_fees_field_shows() {
    let (_env, [own, sub_position]) = fixture();
    let base = collect_args(own, to_dex(None));
    let named = collect_args(own, to_dex(bob(None)));
    assert_every_field_shows(
        "collect_fees",
        vec![
            (
                "the position",
                base.clone(),
                collect_args(sub_position, to_dex(None)),
            ),
            (
                "the delivery to a wallet",
                base.clone(),
                collect_args(own, to_wallet(None)),
            ),
            ("the recipient", base.clone(), named.clone()),
            (
                "the recipient's principal",
                named.clone(),
                collect_args(own, to_dex(account_of(user(9), None))),
            ),
            (
                "the recipient's subaccount",
                named,
                collect_args(own, to_dex(bob(sub()))),
            ),
        ],
    );
}

/// The paragraph of `label` in a markdown text.
fn paragraph<'a>(text: &'a str, label: &str) -> &'a str {
    let start = format!("**{label}:** ");
    text.split("\n\n")
        .find(|paragraph| paragraph.starts_with(&start))
        .unwrap_or_else(|| panic!("no {label} in {text}"))
}

#[test]
fn hardening_53_deposit_and_liquidity_texts_show_the_fee_tier_and_the_source_subaccount() {
    let (_env, [own, _]) = fixture();
    let sub_hex = "subaccount 0707070707070707070707070707070707070707070707070707070707070707";
    // Deposit: the wallet the deposit comes from, with its subaccount.
    let text = markdown("deposit", &deposit_args(sub()));
    assert!(paragraph(&text, "From").contains(sub_hex));
    assert!(!markdown("deposit", &deposit_args(None)).contains(sub_hex));
    // Open and add: the fee tier and the paying subaccount.
    let open = markdown("open_position", &open_args(wallet_source(sub())));
    assert_eq!(paragraph(&open, "Fee tier"), r"**Fee tier:** 0\.3\%");
    assert!(paragraph(&open, "Paid from").contains(sub_hex));
    let mut cheaper = open_args(wallet_source(sub()));
    cheaper.pool.fee = 500;
    let cheaper = markdown("open_position", &cheaper);
    assert_eq!(paragraph(&cheaper, "Fee tier"), r"**Fee tier:** 0\.05\%");
    let add = markdown("add_liquidity", &add_args(own, dex_source(sub())));
    assert_eq!(paragraph(&add, "Fee tier"), r"**Fee tier:** 0\.3\%");
    assert!(paragraph(&add, "Paid from").contains(sub_hex));
    let add_default = markdown("add_liquidity", &add_args(own, dex_source(None)));
    assert!(!paragraph(&add_default, "Paid from").contains("subaccount"));
    // Remove and collect: the fee tier.
    for text in [
        markdown("remove_liquidity", &remove_args(own, None, to_dex(None))),
        markdown("collect_fees", &collect_args(own, to_dex(None))),
    ] {
        assert_eq!(paragraph(&text, "Fee tier"), r"**Fee tier:** 0\.3\%");
    }
}

#[test]
fn hardening_54_the_withdraw_text_states_what_lands_and_what_the_balance_pays() {
    let (_env, _) = fixture();
    let args = withdraw_args(None, bob(None));
    let text = markdown("withdraw", &args);
    assert_eq!(
        paragraph(&text, "The recipient receives exactly"),
        "**The recipient receives exactly:** 100 ckUSDC"
    );
    assert_eq!(
        paragraph(&text, "Your Swapic DEX balance pays"),
        r"**Your Swapic DEX balance pays:** 100\.01 ckUSDC"
    );
    let fields = fields("withdraw", &args);
    let amount = |label: &str| {
        fields
            .fields
            .iter()
            .find(|(field, _)| field == label)
            .map(|(_, value)| value.clone())
    };
    let ckusdc = |amount: u64| Value::TokenAmount {
        decimals: 6,
        amount,
        symbol: "ckUSDC".to_string(),
    };
    assert_eq!(
        amount("The recipient receives exactly"),
        Some(ckusdc(100_000_000))
    );
    assert_eq!(
        amount("Your Swapic DEX balance pays"),
        Some(ckusdc(100_010_000))
    );
    // The text is the withdraw arguments' own: the recipient they name, decoded as a
    // withdrawal. Swap arguments sent as a withdrawal do not decode.
    assert!(paragraph(&text, "Recipient").contains(r"uduew\-qycai"));
    let swap_bytes = encode(&exact_input(dex_source(None), to_dex(None)));
    let refused = ask_as(user(1), &request("withdraw", swap_bytes, None)).unwrap_err();
    assert!(
        matches!(&refused, Icrc21Error::UnsupportedCanisterCall(info)
            if info.description.starts_with("withdraw: the argument does not decode")),
        "{refused:?}"
    );
}

#[test]
fn hardening_55_liquidity_texts_say_where_unused_amounts_go() {
    let (_env, [own, _]) = fixture();
    let kept = "**Anything unused:** stays in your Swapic DEX balance";
    let sent_back = r"**Anything unused:** goes back to the wallet it came from\, minus the ledger fee of 0\.01 ckUSDC and 0\.0000001 ckBTC\; it stays in your Swapic DEX balance when it cannot be sent";
    assert_eq!(
        paragraph(
            &markdown("open_position", &open_args(dex_source(None))),
            "Anything unused"
        ),
        kept
    );
    assert_eq!(
        paragraph(
            &markdown("open_position", &open_args(wallet_source(None))),
            "Anything unused"
        ),
        sent_back
    );
    assert_eq!(
        paragraph(
            &markdown("add_liquidity", &add_args(own, dex_source(None))),
            "Anything unused"
        ),
        kept
    );
    assert!(paragraph(
        &markdown("add_liquidity", &add_args(own, wallet_source(None))),
        "Anything unused"
    )
    .contains("goes back to the wallet it came from"));
    let fields = fields("open_position", &open_args(wallet_source(None)));
    assert!(fields
        .fields
        .iter()
        .any(|(label, _)| label == "Anything unused"));
}

/// A wallet source deposits only the tokens whose desired amount is above 0, so an open or an
/// add names the ledger fees of those alone: in the fee line and in "Anything unused". A call
/// that deposits nothing names no fee and nothing unused.
#[test]
fn liquidity_texts_name_only_the_ledger_fees_of_the_deposited_tokens() {
    let (_env, [own, _]) = fixture();
    let ckbtc_fee = r"0\.0000001 ckBTC";
    let icp_fee = r"0\.0001 ICP";
    let fee_line = |fee: &str| format!(r"**Ledger fee of your deposit, charged on top:** {fee}");
    let unused_line = |fee: &str| {
        format!(
            r"**Anything unused:** goes back to the wallet it came from\, minus the ledger fee of {fee}\; it stays in your Swapic DEX balance when it cannot be sent"
        )
    };
    let mut open = open_args(wallet_source(None));
    open.amounts = only_token(1, &open.amounts);
    let text = markdown("open_position", &open);
    assert_eq!(
        paragraph(&text, "Ledger fee of your deposit, charged on top"),
        fee_line(ckbtc_fee)
    );
    assert_eq!(paragraph(&text, "Anything unused"), unused_line(ckbtc_fee));
    assert!(
        !text.contains("ckUSDC and") && !text.contains("Ledger fees"),
        "{text}"
    );
    let mut add = add_args(own, wallet_source(None));
    add.amounts = only_token(0, &add.amounts);
    let text = markdown("add_liquidity", &add);
    assert_eq!(
        paragraph(&text, "Ledger fee of your deposit, charged on top"),
        fee_line(icp_fee)
    );
    assert_eq!(paragraph(&text, "Anything unused"), unused_line(icp_fee));
    assert!(
        !text.contains("and 0") && !text.contains("Ledger fees"),
        "{text}"
    );
    // A desired amount of 0 deposits nothing, whatever the minimum.
    let mut zero_desired = add_args(own, wallet_source(None));
    zero_desired.amounts.amount1_desired = nat(0);
    assert_eq!(
        paragraph(&markdown("add_liquidity", &zero_desired), "Anything unused"),
        unused_line(icp_fee)
    );
    let mut nothing = add_args(own, wallet_source(None));
    nothing.amounts.amount0_desired = nat(0);
    nothing.amounts.amount1_desired = nat(0);
    let text = markdown("add_liquidity", &nothing);
    assert!(
        !text.contains("Ledger fee") && !text.contains("Anything unused"),
        "{text}"
    );
    // From the DEX balance nothing reaches a ledger, and what is unused stays.
    let mut balance = add_args(own, dex_source(None));
    balance.amounts = only_token(0, &balance.amounts);
    assert_eq!(
        paragraph(&markdown("add_liquidity", &balance), "Anything unused"),
        "**Anything unused:** stays in your Swapic DEX balance"
    );
    // The one fee shows as a token amount, as a swap's deposit fee does.
    let fields = fields("open_position", &open);
    assert!(fields.fields.contains(&(
        "Ledger fee of your deposit, charged on top".to_string(),
        Value::TokenAmount {
            decimals: 8,
            amount: 10,
            symbol: "ckBTC".to_string(),
        }
    )));
}

/// Naming all of a position's liquidity closes it, as naming none does, and the text says so.
#[test]
fn removing_all_the_liquidity_by_its_amount_closes_the_position() {
    let (_env, [own, _]) = fixture();
    let owned = read_state(|state| state.store.position(PositionId(own)).unwrap().liquidity);
    assert_eq!(owned, POSITION_LIQUIDITY);
    let removed = |liquidity: Option<u128>| {
        let text = markdown(
            "remove_liquidity",
            &remove_args(own, liquidity, to_dex(None)),
        );
        paragraph(&text, "Liquidity removed").to_string()
    };
    let closes = format!(r"**Liquidity removed:** all of it\, {owned}\: the position closes");
    assert_eq!(removed(None), closes);
    assert_eq!(removed(Some(owned)), closes);
    assert_eq!(
        removed(Some(owned - 1)),
        format!(
            r"**Liquidity removed:** {} of the position\'s {owned}",
            owned - 1
        )
    );
}

#[test]
fn hardening_57_a_request_in_any_language_gets_the_english_text() {
    let (_env, _) = fixture();
    let arg = encode(&exact_input(dex_source(None), to_dex(None)));
    let english = ask_as(user(1), &request_in("en", "swap", arg.clone(), None)).unwrap();
    assert_eq!(english.metadata.language, "en");
    for language in ["en-US", "en-GB", "de", "fr-FR", "zh-Hans", "", "xx-invalid"] {
        let info = ask_as(user(1), &request_in(language, "swap", arg.clone(), None)).unwrap();
        assert_eq!(info, english, "{language}");
    }
    // Times are UTC whatever offset the wallet asks for; the metadata says no offset.
    assert_eq!(english.metadata.utc_offset_minutes, None);
}

/// OISY sends no device spec and shows only the generic display: every text a request
/// without one gets is the markdown.
#[test]
fn a_request_without_a_device_gets_markdown() {
    let (_env, positions) = fixture();
    for (name, method, arg) in variants(positions) {
        let info = ask_as(user(1), &request(method, arg.clone(), None)).unwrap();
        assert_eq!(
            info.consent_message,
            ConsentMessage::GenericDisplayMessage(markdown_bytes(user(1), method, arg)),
            "{name}"
        );
    }
}

/// OISY shows the first line of a text as a plain title, with the leading "#" and spaces cut,
/// and renders the rest as markdown. Every first line is "# " and a title of letters, digits
/// and single spaces: no backslash and no other markdown, so the plain title reads as the
/// intent.
#[test]
fn the_first_line_of_every_text_is_a_plain_title() {
    let (_env, positions) = fixture();
    for (name, method, arg) in variants(positions) {
        let text = markdown_bytes(user(1), method, arg.clone());
        let (first, rest) = text.split_once('\n').unwrap();
        assert!(rest.starts_with('\n'), "{name}");
        let title = first.strip_prefix("# ").unwrap();
        assert!(
            title
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == ' '),
            "{name}: {title}"
        );
        assert!(!title.is_empty() && !title.starts_with(' ') && !title.ends_with(' '));
        assert!(!title.contains("  "), "{name}: {title}");
        let shown = first.trim_start_matches(|character| character == '#' || character == ' ');
        assert_eq!(shown, fields_bytes(user(1), method, arg).intent, "{name}");
    }
}

#[test]
fn hardening_59_methods_outside_the_covered_list_are_unsupported() {
    let (_env, _) = fixture();
    let old_names = [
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
    let ours = [
        "guardian_pause",
        "validate_safety_actions",
        "safety_actions",
        "validate_settings_actions",
        "settings_actions",
        "validate_treasury_actions",
        "treasury_actions",
        "debug_approve_token",
        "debug_set_paused",
        "debug_state_dump",
        "lose_next_ledger_reply",
        "icrc21_canister_call_consent_message",
        "icrc10_supported_standards",
        "quote",
        "get_pool",
        "http_request",
    ];
    let odd = ["", "Swap", "swap ", " deposit", "swap\0", "deposit\u{202e}"];
    // A valid swap argument, so only the method name can be refused.
    let arg = encode(&exact_input(dex_source(None), to_dex(None)));
    for method in old_names.iter().chain(&ours).chain(&odd) {
        let refused = ask_as(Principal::anonymous(), &request(method, arg.clone(), None));
        let expected = unsupported(&format!(
            "Swapic DEX has no approval text for the method {method:?}; it has one for deposit, withdraw, swap, create_pool, open_position, add_liquidity, remove_liquidity, collect_fees"
        ));
        assert_eq!(refused, Err(expected), "{method:?}");
    }
}

#[test]
fn a_long_unknown_method_name_is_cut() {
    let (_env, _) = fixture();
    let method = "x".repeat(1_000);
    let refused = ask_as(user(1), &request(&method, Vec::new(), None)).unwrap_err();
    let shown = format!("{:?}", "x".repeat(64));
    assert_eq!(
        refused,
        unsupported(&format!(
            "Swapic DEX has no approval text for the method {shown}; it has one for deposit, withdraw, swap, create_pool, open_position, add_liquidity, remove_liquidity, collect_fees"
        ))
    );
}

#[test]
fn an_argument_the_method_would_not_decode_gets_no_text() {
    let (_env, _) = fixture();
    let limit = crate::limits::ArgClass::User.limits().max_bytes;
    let too_long = vec![0; limit + 1];
    assert_eq!(
        ask_as(user(1), &request("swap", too_long, None)),
        Err(unsupported(&format!(
            "swap: the argument has {} bytes; this method takes at most {limit}",
            limit + 1
        )))
    );
    for (method, arg) in [
        ("swap", b"DIDL".to_vec()),
        ("deposit", Vec::new()),
        ("collect_fees", encode(&deposit_args(None))),
    ] {
        let refused = ask_as(user(1), &request(method, arg, None)).unwrap_err();
        assert!(
            matches!(&refused, Icrc21Error::UnsupportedCanisterCall(info)
                if info.description.starts_with(&format!("{method}: the argument does not decode within this method's limits: "))),
            "{method}: {refused:?}"
        );
    }
}

#[test]
fn a_call_the_checks_refuse_gets_the_refusal_and_no_text() {
    let (env, [own, _]) = fixture();
    let ckusdc = r#"principal "l2hgx-oicai-baeaq-caiba-eaq""#;
    let mut zero = exact_input(dex_source(None), to_dex(None));
    input(&mut zero).amount_in = nat(0);
    assert_eq!(
        refusal("swap", &zero),
        unavailable("Swapic DEX would refuse this swap call: amount_in is zero")
    );
    let mut late = exact_input(dex_source(None), to_dex(None));
    late.deadline = Some(START - 1);
    assert_eq!(
        refusal("swap", &late),
        unavailable(
            "Swapic DEX would refuse this swap call: variant { DeadlinePassed = record { now = 1_700_000_000_000_000_000 : nat64; deadline = 1_699_999_999_999_999_999 : nat64 } }"
        )
    );
    assert_eq!(
        refusal("withdraw", &withdraw_args(None, account_of(DEX, None))),
        unavailable(
            r#"Swapic DEX would refuse this withdraw call: variant { RecipientNotAllowed = record { recipient = record { owner = principal "awqxz-tyaaa-aaaag-qaaaq-cai"; subaccount = null } } }"#
        )
    );
    assert_eq!(
        refusal("create_pool", &CreatePoolArgs {
            pool: pool_key(ICP, CKUSDC, 3_000),
            sqrt_price_x96: nat_from_u256(PRICE_ONE),
        }),
        unavailable(
            "Swapic DEX would refuse this create_pool call: variant { PoolAlreadyInitialized = record { pool_id = 0 : nat32 } }"
        )
    );
    let bobs = ask_as(
        user(2),
        &request(
            "add_liquidity",
            encode(&add_args(own, dex_source(None))),
            None,
        ),
    );
    assert!(
        matches!(&bobs, Err(Icrc21Error::ConsentMessageUnavailable(info))
            if info.description.starts_with("Swapic DEX would refuse this add_liquidity call: variant { NotOwner = record {")),
        "{bobs:?}"
    );
    pause_token(
        &env,
        read_state(|state| state.store.token_by_ledger(&ledger(CKUSDC))).unwrap(),
        true,
    );
    assert_eq!(
        refusal("swap", &exact_input(dex_source(None), to_dex(None))),
        unavailable(&format!(
            "Swapic DEX would refuse this swap call: variant {{ TokenPaused = record {{ token = {ckusdc} }} }}"
        ))
    );
    assert_eq!(
        refusal("deposit", &deposit_args(None)),
        unavailable(&format!(
            "Swapic DEX would refuse this deposit call: variant {{ TokenPaused = record {{ token = {ckusdc} }} }}"
        ))
    );
    set_paused(&env, PauseSwitch::Withdrawals, true);
    assert_eq!(
        refusal("withdraw", &withdraw_args(None, None)),
        unavailable(
            "Swapic DEX would refuse this withdraw call: variant { Paused = variant { Withdrawals } }"
        )
    );
}

/// An amount the checks refuse, zero or too large, is named by its candid argument: every
/// amount argument of the covered methods.
#[test]
fn an_amount_refusal_names_its_argument() {
    let (_env, [own, _]) = fixture();
    let over_swap = || nat(MAX_SWAP_AMOUNT) + nat(1);
    let over_u128 = || nat(u128::MAX) + nat(1);
    let input_swap = exact_input(dex_source(None), to_dex(None));
    let output_swap = exact_output(dex_source(None), to_dex(None));
    let open = open_args(dex_source(None));
    let cases = [
        (
            "swap",
            encode(&changed(&input_swap, |args| input(args).amount_in = nat(0))),
            "amount_in is zero",
        ),
        (
            "swap",
            encode(&changed(&input_swap, |args| {
                input(args).amount_out_minimum = over_swap()
            })),
            "amount_out_minimum is too large",
        ),
        (
            "swap",
            encode(&changed(&output_swap, |args| {
                output(args).amount_out = nat(0)
            })),
            "amount_out is zero",
        ),
        (
            "swap",
            encode(&changed(&output_swap, |args| {
                output(args).amount_in_maximum = over_swap()
            })),
            "amount_in_maximum is too large",
        ),
        (
            "open_position",
            encode(&changed(&open, |args| {
                args.amounts.amount0_desired = over_u128()
            })),
            "amount0_desired is too large",
        ),
        (
            "open_position",
            encode(&changed(&open, |args| {
                args.amounts.amount1_desired = over_u128()
            })),
            "amount1_desired is too large",
        ),
        (
            "open_position",
            encode(&changed(&open, |args| {
                args.amounts.amount0_min = over_u128()
            })),
            "amount0_min is too large",
        ),
        (
            "open_position",
            encode(&changed(&open, |args| {
                args.amounts.amount1_min = over_u128()
            })),
            "amount1_min is too large",
        ),
        (
            "remove_liquidity",
            encode(&remove_args(own, Some(0), to_dex(None))),
            "liquidity is zero",
        ),
    ];
    for (method, arg, reason) in cases {
        assert_eq!(
            ask_as(user(1), &request(method, arg, None)),
            Err(unavailable(&format!(
                "Swapic DEX would refuse this {method} call: {reason}"
            ))),
        );
    }
}

#[test]
fn the_consent_message_is_open_to_anonymous_callers_and_names_no_caller() {
    let (_env, [own, sub_position]) = fixture();
    let anonymous = Principal::anonymous();
    for (name, method, arg) in variants([own, sub_position]) {
        let as_anonymous = markdown_bytes(anonymous, method, arg.clone());
        assert_eq!(as_anonymous, markdown_bytes(user(1), method, arg), "{name}");
        assert!(!as_anonymous.contains(r"aaaaa\-aa"), "{name}");
        assert!(!as_anonymous.contains(r"wmzac\-nabae"), "{name}");
    }
    // A position that does not exist has no owner to stand in for.
    let refused = ask_as(
        anonymous,
        &request(
            "collect_fees",
            encode(&collect_args(99, to_dex(None))),
            None,
        ),
    );
    assert_eq!(
        refused,
        Err(unavailable(
            "Swapic DEX would refuse this collect_fees call: variant { PositionNotFound = record { position_id = 99 : nat64 } }"
        ))
    );
}

#[test]
fn symbols_cannot_format_the_markdown_or_hide_characters() {
    let (env, _) = fixture();
    let symbol = "*ck*_BTC_[x](https://a.b)<b>`#|\u{202e}";
    approve_info(
        &env,
        TokenInfo {
            symbol: symbol.to_string(),
            ..token_info(ledger(9))
        },
    );
    let args = DepositArgs {
        token: ledger(9),
        amount: nat(100_000_000),
        subaccount: None,
    };
    let text = markdown("deposit", &args);
    assert_eq!(
        paragraph(&text, "You deposit"),
        r"**You deposit:** 1 \*ck\*\_BTC\_\[x\]\(https\:\/\/a\.b\)\<b\>\`\#\|U\+202E"
    );
    let fields = fields("deposit", &args);
    assert_eq!(
        fields.fields[0].1,
        Value::TokenAmount {
            decimals: 8,
            amount: 100_000_000,
            symbol: "*ck*_BTC_[x](https://a.b)<b>`#|U+202E".to_string(),
        }
    );
}

#[test]
fn escape_puts_a_backslash_before_every_ascii_punctuation_character() {
    assert_eq!(escape("plain text 123 ünï"), "plain text 123 ünï");
    assert_eq!(escape("a.b-c"), r"a\.b\-c");
    let punctuation: String = (0u8..128)
        .map(char::from)
        .filter(char::is_ascii_punctuation)
        .collect();
    let escaped = escape(&punctuation);
    assert_eq!(escaped.len(), punctuation.len() * 2);
    assert!(escaped
        .chars()
        .step_by(2)
        .all(|character| character == '\\'));
}

#[test]
fn asking_for_a_text_changes_nothing() {
    let (_env, positions) = fixture();
    let before = store_rows();
    let events = read_state(|state| state.log.len());
    for (_, method, arg) in variants(positions) {
        markdown_bytes(Principal::anonymous(), method, arg.clone());
        fields_bytes(user(1), method, arg);
    }
    assert_eq!(store_rows(), before);
    assert_eq!(read_state(|state| state.log.len()), events);
}

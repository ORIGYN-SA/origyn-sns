//! The approval text of each covered method, built only from the values its checks return,
//! and the two ways a wallet shows it: markdown, or an intent and fields.

use alloy_primitives::U256;
use candid::{CandidType, Principal};
use icrc_ledger_types::icrc21::responses::{FieldsDisplay, Value};
use swapic_dex_api_canister as api;
use swapic_dex_api_canister::create_pool::CreatePoolArgs;
use swapic_dex_api_canister::deposit::Args as DepositArgs;
use swapic_dex_api_canister::open_position::OpenPositionArgs;
use swapic_dex_api_canister::swap::SwapArgs;
use swapic_dex_api_canister::withdraw::Args as WithdrawArgs;
use swapic_dex_core::events::Source;
use swapic_dex_core::governance::is_hidden;
use swapic_dex_core::math::tick_math::get_sqrt_price_at_tick;
use swapic_dex_core::ops::{self, Commit, Destination, LiquidityAmounts};
use swapic_dex_core::route::{SwapMode, ValidatedRoute};
use swapic_dex_core::store::{Overlay, Store};
use swapic_dex_core::types::{
    Account, EventId, PoolId, PoolState, PositionId, PositionState, TokenId, TokenInfo,
};

pub use swapic_dex_api_canister::add_liquidity::AddLiquidityArgs;
pub use swapic_dex_api_canister::collect_fees::CollectFeesArgs;
pub use swapic_dex_api_canister::remove_liquidity::RemoveLiquidityArgs;

use super::format;
use crate::custody::{check_deposit, check_withdraw};
use crate::flows::checks::{
    check_add_liquidity, check_collect_fees, check_create_pool, check_open_position,
    check_remove_liquidity, check_swap, AmountArgument, AmountError, AmountProblem, CheckedAdd,
    Refusal,
};
use crate::wire::create_pool_failure;

/// An approval text: what the call does, then every value it uses, one field each.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub intent: &'static str,
    pub fields: Vec<Field>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub label: &'static str,
    pub value: FieldValue,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldValue {
    /// `raw` smallest units of a token.
    Amount {
        raw: u128,
        decimals: u8,
        symbol: String,
    },
    Text(String),
}

impl FieldValue {
    /// The value as text. An amount is written by `format::amount`, the one place amounts
    /// get their text.
    pub fn text(&self) -> String {
        match self {
            Self::Amount {
                raw,
                decimals,
                symbol,
            } => format::amount(*raw, *decimals, symbol),
            Self::Text(text) => text.clone(),
        }
    }

    /// The value as an ICRC-21 field: an amount that fits a `u64` as a token amount the
    /// wallet writes, a larger one as the exact text.
    fn icrc21(&self) -> Value {
        match self {
            Self::Amount {
                raw,
                decimals,
                symbol,
            } => match u64::try_from(*raw) {
                Ok(amount) => Value::TokenAmount {
                    decimals: *decimals,
                    amount,
                    symbol: symbol.clone(),
                },
                Err(_) => Value::Text {
                    content: self.text(),
                },
            },
            Self::Text(text) => Value::Text {
                content: text.clone(),
            },
        }
    }
}

impl Message {
    /// The text as markdown: the intent as a heading, then one paragraph per field. Every
    /// value is escaped, so a token symbol or a principal shows as written and can never
    /// format the text.
    pub fn markdown(&self) -> String {
        let mut text = format!("# {}", self.intent);
        for field in &self.fields {
            text.push_str("\n\n**");
            text.push_str(field.label);
            text.push_str(":** ");
            text.push_str(&escape(&field.value.text()));
        }
        text
    }

    /// The text as an intent and fields.
    pub fn fields_display(&self) -> FieldsDisplay {
        FieldsDisplay {
            intent: self.intent.to_string(),
            fields: self
                .fields
                .iter()
                .map(|field| (field.label.to_string(), field.value.icrc21()))
                .collect(),
        }
    }
}

/// `text` with a backslash before every ASCII punctuation character, so markdown shows it as
/// written: no emphasis, link, heading, list, code or HTML can start inside it.
pub fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len().saturating_mul(2));
    for character in text.chars() {
        if character.is_ascii_punctuation() {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

/// `text` with every hidden character written as its code point: "ckBTC\u{3164}" becomes
/// "ckBTCU+3164". Governance already refuses such symbols; this keeps a text honest even so.
fn visible(text: &str) -> String {
    text.chars()
        .map(|character| {
            if is_hidden(character) {
                format!("U+{:04X}", u32::from(character))
            } else {
                character.to_string()
            }
        })
        .collect()
}

/// Why the checks refused a call, for the wallet to show.
pub type Reason = String;

/// The width a refusal is written in: wide enough for one line.
const ONE_LINE: usize = 10_000;

/// The most elements of a vector a refusal writes out.
const MAX_ELEMENTS_SHOWN: usize = 10;

/// The reply a refused call would get, in candid text on one line:
/// `variant { TokenPaused = record { token = principal "ryjl3-tyaaa-aaaaa-aaaba-cai" } }`.
fn reason<T: CandidType>(failure: &T) -> Reason {
    match candid::IDLValue::try_from_candid_type(failure) {
        Ok(value) => candid::pretty::candid::value::pp_value(MAX_ELEMENTS_SHOWN, &value)
            .pretty(ONE_LINE)
            .to_string(),
        Err(error) => format!("a refusal that could not be written: {error}"),
    }
}

/// A refusal of the trading checks. An amount refusal names its argument, which the reply
/// itself does not.
fn refusal<F: CandidType>(refusal: Refusal<F>) -> Reason {
    match refusal {
        Refusal::Amount(AmountError { argument, problem }) => {
            let problem = match problem {
                AmountProblem::Zero => "zero",
                AmountProblem::TooLarge => "too large",
            };
            format!("{} is {problem}", argument_name(argument))
        }
        Refusal::Failure(failure) => reason(&failure),
    }
}

/// An amount argument by its candid name.
fn argument_name(argument: AmountArgument) -> &'static str {
    match argument {
        AmountArgument::AmountIn => "amount_in",
        AmountArgument::AmountOutMinimum => "amount_out_minimum",
        AmountArgument::AmountOut => "amount_out",
        AmountArgument::AmountInMaximum => "amount_in_maximum",
        AmountArgument::Amount0Desired => "amount0_desired",
        AmountArgument::Amount1Desired => "amount1_desired",
        AmountArgument::Amount0Min => "amount0_min",
        AmountArgument::Amount1Min => "amount1_min",
        AmountArgument::Liquidity => "liquidity",
    }
}

/// A token as the texts show it.
struct Token {
    ledger: Principal,
    symbol: String,
    decimals: u8,
    fee: u128,
}

impl Token {
    fn of(info: &TokenInfo) -> Self {
        Self {
            ledger: info.ledger,
            symbol: visible(&info.symbol),
            decimals: info.decimals,
            fee: info.fee,
        }
    }

    /// The symbol and the ledger: two approved tokens may share a symbol, never a ledger.
    fn name(&self) -> String {
        format!("{} ({})", self.symbol, self.ledger)
    }

    fn amount(&self, raw: u128) -> FieldValue {
        FieldValue::Amount {
            raw,
            decimals: self.decimals,
            symbol: self.symbol.clone(),
        }
    }

    /// The ledger fee, the approved token's current one.
    fn fee(&self) -> FieldValue {
        self.amount(self.fee)
    }

    fn fee_text(&self) -> String {
        self.fee().text()
    }
}

fn token(store: &impl Store, token: TokenId) -> Result<Token, Reason> {
    store
        .token(token)
        .map(|info| Token::of(&info))
        .ok_or_else(|| format!("the DEX has no row for token {}", token.0))
}

fn pool(store: &impl Store, pool: PoolId) -> Result<PoolState, Reason> {
    store
        .pool(pool)
        .ok_or_else(|| format!("the DEX has no row for pool {}", pool.0))
}

fn position(store: &impl Store, position: PositionId) -> Result<PositionState, Reason> {
    store
        .position(position)
        .ok_or_else(|| format!("the DEX has no position #{}", position.0))
}

fn field(label: &'static str, value: FieldValue) -> Field {
    Field { label, value }
}

fn text(label: &'static str, text: String) -> Field {
    field(label, FieldValue::Text(text))
}

/// An account: the signer's own reads "the account you sign with"; another reads as its
/// principal. Both add the subaccount in hex when it is not the default one.
fn account(account: &Account, own: bool) -> String {
    let owner = if own {
        "the account you sign with".to_string()
    } else {
        account.owner.to_text()
    };
    match account.wire_subaccount() {
        Some(subaccount) => format!("{owner}, subaccount {}", format::hex(&subaccount)),
        None => owner,
    }
}

/// Where a call pays from: always one of the signer's own accounts.
fn source(source: Source, from: &Account) -> String {
    match source {
        Source::DexBalance => format!("your Swapic DEX balance ({})", account(from, true)),
        Source::Wallet => format!("your wallet ({})", account(from, true)),
    }
}

/// Where a call delivers. `own` when the call names no account, so the signer's own gets it.
fn destination(to: &Destination, own: bool) -> String {
    match to {
        Destination::DexBalance(to) if own => {
            format!("your Swapic DEX balance ({})", account(to, true))
        }
        Destination::DexBalance(to) => {
            format!("the Swapic DEX balance of {}", account(to, false))
        }
        Destination::Wallet(to) if own => format!("your wallet ({})", account(to, true)),
        Destination::Wallet(to) => format!("the wallet of {}", account(to, false)),
    }
}

/// Whether a wire destination names no account.
fn names_no_account(to: &api::Destination) -> bool {
    matches!(
        to,
        api::Destination::DexBalance { account: None } | api::Destination::Wallet { account: None }
    )
}

fn expires(deadline: Option<u64>) -> Field {
    text(
        "Expires",
        deadline.map_or_else(|| "never".to_string(), format::utc),
    )
}

/// A pool's two tokens, token0 first.
fn pair(store: &impl Store, pool: &PoolState) -> Result<[Token; 2], Reason> {
    Ok([token(store, pool.token0)?, token(store, pool.token1)?])
}

/// The fields every text about a pool or a position starts with.
fn pool_fields(fields: &mut Vec<Field>, pool: &PoolState, [token0, token1]: &[Token; 2]) {
    fields.push(text(
        "Pool",
        format!("{} / {}", token0.name(), token1.name()),
    ));
    fields.push(text("Fee tier", format::percent(pool.fee.pips())));
}

/// A position's price range: the prices at its two ticks, and the ticks.
fn range(lower: i32, upper: i32, [token0, token1]: &[Token; 2]) -> Result<Field, Reason> {
    let price = |tick: i32| {
        get_sqrt_price_at_tick(tick)
            .map(|sqrt_price| {
                format::price(U256::from(sqrt_price), token0.decimals, token1.decimals)
            })
            .map_err(|error| format!("tick {tick} has no price: {error:?}"))
    };
    Ok(text(
        "Price range",
        format!(
            "about {} to {} {} per {} (ticks {lower} to {upper})",
            price(lower)?,
            price(upper)?,
            token1.symbol,
            token0.symbol
        ),
    ))
}

/// The route in swap order, its tokens and pools one after the other.
fn route(store: &impl Store, route: &ValidatedRoute) -> Result<Field, Reason> {
    let mut text_route = token(store, route.token_in())?.name();
    for hop in route.hops() {
        let fee = pool(store, hop.pool)?.fee.pips();
        let token_out = token(store, hop.token_out)?;
        text_route.push_str(&format!(
            " → {} pool → {}",
            format::percent(fee),
            token_out.name()
        ));
    }
    Ok(text("Route", text_route))
}

/// What happens to tokens sent to a wallet that the DEX cannot send: they stay in the DEX
/// balance of the account they came from.
const KEPT_WHEN_NOT_SENT: &str = "it stays in your Swapic DEX balance when it cannot be sent";

/// Where the unused part of what a call takes goes.
fn unused(source: Source, fees: &str) -> String {
    match source {
        Source::DexBalance => "stays in your Swapic DEX balance".to_string(),
        Source::Wallet => {
            format!("goes back to the wallet it came from, minus the ledger fee of {fees}; {KEPT_WHEN_NOT_SENT}")
        }
    }
}

/// The ledger fees of a pool's two tokens.
fn fees([token0, token1]: &[Token; 2]) -> String {
    format!("{} and {}", token0.fee_text(), token1.fee_text())
}

/// The tokens an open or an add deposits from a wallet: those whose desired amount is above
/// 0, as the flow deposits them.
fn deposited<'a>(amounts: &LiquidityAmounts, [token0, token1]: &'a [Token; 2]) -> Vec<&'a Token> {
    [
        (token0, amounts.amount0_desired),
        (token1, amounts.amount1_desired),
    ]
    .into_iter()
    .filter(|(_, desired)| *desired > 0)
    .map(|(token, _)| token)
    .collect()
}

pub fn deposit(
    store: &impl Store,
    caller: Principal,
    args: &DepositArgs,
) -> Result<Message, Reason> {
    let checked = check_deposit(store, caller, args).map_err(|error| reason(&error))?;
    let token = Token::of(&checked.info);
    Ok(Message {
        intent: "Deposit to Swapic DEX",
        fields: vec![
            field("You deposit", token.amount(checked.amount.get())),
            text("Token", token.name()),
            text(
                "From",
                format!("your wallet ({})", account(&checked.from, true)),
            ),
            text("Into", source(Source::DexBalance, &checked.from)),
            field("Ledger fee, charged on top", token.fee()),
        ],
    })
}

pub fn withdraw(
    store: &impl Store,
    caller: Principal,
    dex: Principal,
    args: &WithdrawArgs,
) -> Result<Message, Reason> {
    let checked = check_withdraw(store, caller, dex, args).map_err(|error| reason(&error))?;
    let token = Token::of(&checked.info);
    let to = Destination::Wallet(checked.to);
    Ok(Message {
        intent: "Withdraw from Swapic DEX",
        fields: vec![
            field(
                "The recipient receives exactly",
                token.amount(checked.amounts.amount),
            ),
            text("Token", token.name()),
            text("Recipient", destination(&to, args.to.is_none())),
            field(
                "Your Swapic DEX balance pays",
                token.amount(checked.required),
            ),
            text("Paid from", source(Source::DexBalance, &checked.from)),
            field("Ledger fee, part of what your balance pays", token.fee()),
        ],
    })
}

pub fn swap(
    store: &impl Store,
    caller: Principal,
    dex: Principal,
    now: u64,
    args: &SwapArgs,
) -> Result<Message, Reason> {
    let checked = check_swap(store, caller, dex, now, args).map_err(refusal)?;
    let swap = &checked.args;
    let token_in = token(store, checked.route.token_in())?;
    let token_out = token(store, checked.route.token_out())?;
    let mode = checked.route.mode();
    let (pay, receive) = match mode {
        SwapMode::ExactInput => (
            field("You pay", token_in.amount(swap.amount)),
            field("You receive at least", token_out.amount(swap.limit)),
        ),
        SwapMode::ExactOutput => (
            field("You pay at most", token_in.amount(swap.limit)),
            field("You receive exactly", token_out.amount(swap.amount)),
        ),
    };
    let mut fields = vec![
        pay,
        text("Paid from", source(swap.source, &swap.from)),
        receive,
        text("Sent to", destination(&swap.to, names_no_account(&args.to))),
        route(store, &checked.route)?,
    ];
    if swap.source == Source::Wallet {
        fields.push(field(
            "Ledger fee of your deposit, charged on top",
            token_in.fee(),
        ));
    }
    if matches!(swap.to, Destination::Wallet(_)) {
        fields.push(field(
            "Ledger fee of the delivery, taken from the swap output",
            token_out.fee(),
        ));
    }
    if mode == SwapMode::ExactOutput {
        fields.push(text(
            "Anything unused",
            unused(swap.source, &token_in.fee_text()),
        ));
    }
    if swap.source == Source::Wallet {
        fields.push(text(
            "If the swap cannot run after your deposit arrives",
            format!(
                "your deposit goes back to the wallet it came from, minus the ledger fee of {}; {KEPT_WHEN_NOT_SENT}",
                token_in.fee_text()
            ),
        ));
    }
    fields.push(expires(swap.deadline));
    Ok(Message {
        intent: "Swap on Swapic DEX",
        fields,
    })
}

pub fn create_pool(store: &impl Store, now: u64, args: &CreatePoolArgs) -> Result<Message, Reason> {
    let pool_args = check_create_pool(args).map_err(|error| reason(&error))?;
    // The pool the call would create, on a throwaway overlay: the same checks, the same
    // starting tick.
    let mut overlay = Overlay::new(store);
    let commit = Commit {
        now,
        event: EventId(0),
    };
    let created = ops::create_pool(&mut overlay, &pool_args, commit)
        .map_err(|failure| reason(&create_pool_failure(failure, store)))?;
    let state = created.state;
    let tokens = pair(store, &state)?;
    let [token0, token1] = &tokens;
    let mut fields = Vec::new();
    pool_fields(&mut fields, &state, &tokens);
    fields.push(text(
        "Starting price, for display",
        format!(
            "1 {} = about {} {}",
            token0.symbol,
            format::price(state.sqrt_price_x96, token0.decimals, token1.decimals),
            token1.symbol
        ),
    ));
    fields.push(text(
        "Exact starting price, as a Q64.96 square root",
        state.sqrt_price_x96.to_string(),
    ));
    fields.push(text("Starting tick", state.tick.to_string()));
    fields.push(text("Tick spacing", state.tick_spacing.get().to_string()));
    Ok(Message {
        intent: "Create a pool on Swapic DEX",
        fields,
    })
}

/// The fields of an open or an add after the pool's: the amounts, the source, where unused
/// amounts go, the deadline. A wallet source names the ledger fees of the tokens it deposits
/// only, and names none when it deposits nothing.
fn add_fields(
    fields: &mut Vec<Field>,
    amounts: &LiquidityAmounts,
    paying: Source,
    from: &Account,
    deadline: Option<u64>,
    tokens: &[Token; 2],
) {
    let [token0, token1] = tokens;
    fields.push(field(
        "First token added, up to",
        token0.amount(amounts.amount0_desired),
    ));
    fields.push(field(
        "Second token added, up to",
        token1.amount(amounts.amount1_desired),
    ));
    fields.push(field(
        "First token added, at least",
        token0.amount(amounts.amount0_min),
    ));
    fields.push(field(
        "Second token added, at least",
        token1.amount(amounts.amount1_min),
    ));
    fields.push(text("Paid from", source(paying, from)));
    match (paying, deposited(amounts, tokens).as_slice()) {
        (Source::DexBalance, _) => fields.push(text("Anything unused", unused(paying, ""))),
        (Source::Wallet, []) => {}
        (Source::Wallet, [token]) => {
            fields.push(field(
                "Ledger fee of your deposit, charged on top",
                token.fee(),
            ));
            fields.push(text("Anything unused", unused(paying, &token.fee_text())));
        }
        (Source::Wallet, _) => {
            fields.push(text(
                "Ledger fees of your deposits, charged on top",
                fees(tokens),
            ));
            fields.push(text("Anything unused", unused(paying, &fees(tokens))));
        }
    }
    fields.push(expires(deadline));
}

pub fn open_position(
    store: &impl Store,
    caller: Principal,
    now: u64,
    args: &OpenPositionArgs,
) -> Result<Message, Reason> {
    let checked = check_open_position(store, caller, now, args).map_err(refusal)?;
    let CheckedAdd::Open(open) = checked.add else {
        return Err("the checks of open_position returned an add".to_string());
    };
    let state = pool(store, open.pool)?;
    let tokens = pair(store, &state)?;
    let mut fields = Vec::new();
    pool_fields(&mut fields, &state, &tokens);
    fields.push(range(open.tick_lower, open.tick_upper, &tokens)?);
    fields.push(text(
        "The new position belongs to",
        account(&open.owner, true),
    ));
    add_fields(
        &mut fields,
        &open.amounts,
        open.source,
        &open.owner,
        open.deadline,
        &tokens,
    );
    Ok(Message {
        intent: "Open a position on Swapic DEX",
        fields,
    })
}

/// The fields of a text about an existing position: its number, pool, fee tier, range and
/// owner.
fn position_fields(store: &impl Store, id: PositionId) -> Result<(Vec<Field>, [Token; 2]), Reason> {
    let held = position(store, id)?;
    let state = pool(store, held.pool)?;
    let tokens = pair(store, &state)?;
    let mut fields = vec![text("Position", format!("#{}", id.0))];
    pool_fields(&mut fields, &state, &tokens);
    fields.push(range(held.tick_lower, held.tick_upper, &tokens)?);
    fields.push(text("Position owner", account(&held.owner, true)));
    Ok((fields, tokens))
}

pub fn add_liquidity(
    store: &impl Store,
    caller: Principal,
    now: u64,
    args: &AddLiquidityArgs,
) -> Result<Message, Reason> {
    let checked = check_add_liquidity(store, caller, now, args).map_err(refusal)?;
    let CheckedAdd::Add(add) = checked.add else {
        return Err("the checks of add_liquidity returned an open".to_string());
    };
    let (mut fields, tokens) = position_fields(store, add.position)?;
    add_fields(
        &mut fields,
        &add.amounts,
        add.source,
        &add.from,
        add.deadline,
        &tokens,
    );
    Ok(Message {
        intent: "Add liquidity on Swapic DEX",
        fields,
    })
}

/// The fields of a delivery to `to`: where it goes, and the ledger fees a wallet delivery
/// takes from what is sent.
fn delivery_fields(fields: &mut Vec<Field>, to: &Destination, own: bool, tokens: &[Token; 2]) {
    fields.push(text("Sent to", destination(to, own)));
    if matches!(to, Destination::Wallet(_)) {
        fields.push(text(
            "Ledger fees, taken from what is sent",
            format!(
                "{}; an amount too small to pay its fee goes to the position owner's Swapic DEX balance instead",
                fees(tokens)
            ),
        ));
    }
}

pub fn remove_liquidity(
    store: &impl Store,
    caller: Principal,
    dex: Principal,
    now: u64,
    args: &RemoveLiquidityArgs,
) -> Result<Message, Reason> {
    let checked = check_remove_liquidity(store, caller, dex, now, args).map_err(refusal)?;
    let (mut fields, tokens) = position_fields(store, checked.position)?;
    let [token0, token1] = &tokens;
    let owned = position(store, checked.position)?.liquidity;
    fields.push(text(
        "Liquidity removed",
        match checked.liquidity {
            Some(liquidity) if liquidity != owned => {
                format!("{liquidity} of the position's {owned}")
            }
            None | Some(_) => format!("all of it, {owned}: the position closes"),
        },
    ));
    fields.push(text(
        "Earned fees",
        "every unclaimed fee of the position goes with it".to_string(),
    ));
    fields.push(field(
        "First token received, at least",
        token0.amount(checked.amount0_min),
    ));
    fields.push(field(
        "Second token received, at least",
        token1.amount(checked.amount1_min),
    ));
    delivery_fields(
        &mut fields,
        &checked.to,
        names_no_account(&args.to),
        &tokens,
    );
    fields.push(expires(checked.deadline));
    Ok(Message {
        intent: "Remove liquidity on Swapic DEX",
        fields,
    })
}

pub fn collect_fees(
    store: &impl Store,
    caller: Principal,
    dex: Principal,
    args: &CollectFeesArgs,
) -> Result<Message, Reason> {
    let checked = check_collect_fees(store, caller, dex, args).map_err(refusal)?;
    let (mut fields, tokens) = position_fields(store, checked.position)?;
    fields.push(text(
        "Collects",
        "every unclaimed fee of the position".to_string(),
    ));
    delivery_fields(
        &mut fields,
        &checked.to,
        names_no_account(&args.to),
        &tokens,
    );
    Ok(Message {
        intent: "Collect fees on Swapic DEX",
        fields,
    })
}

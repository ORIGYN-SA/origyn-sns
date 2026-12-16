//! The checks of every trading call: wire arguments in; the core arguments, or the refusal
//! the reply names, out. They read the stored state, change nothing and call no canister,
//! so a flow runs them before anything moves and again on fresh state after an await, and a
//! wallet approval text can show what a call would do.
//!
//! The order is the same for every call: the deadline, the pause switches and paused tokens,
//! then the arguments one by one.

use alloy_primitives::U256;
use candid::{Nat, Principal};
use swapic_dex_api_canister as api;
use swapic_dex_api_canister::add_liquidity::AddLiquidityArgs;
use swapic_dex_api_canister::collect_fees::CollectFeesArgs;
use swapic_dex_api_canister::create_pool::{CreatePoolArgs, CreatePoolError};
use swapic_dex_api_canister::open_position::OpenPositionArgs;
use swapic_dex_api_canister::remove_liquidity::RemoveLiquidityArgs;
use swapic_dex_api_canister::swap::SwapArgs;
use swapic_dex_api_canister::{CommonError, LiquidityFailure, QuoteArgs, SwapFailure};
use swapic_dex_core::events::{DepositReceipt, Source};
use swapic_dex_core::journal::check_recipient;
use swapic_dex_core::ops::{self, Destination, LiquidityAmounts};
use swapic_dex_core::pool;
use swapic_dex_core::route::{self, PathKey, RouteRequest, SwapMode, ValidatedRoute};
use swapic_dex_core::store::Store;
use swapic_dex_core::types::{
    Account, Config, PauseSwitch, PoolId, PoolState, PositionId, PositionState, TokenId,
};

use crate::custody::MAX_AMOUNT;
use crate::wire::{
    account_from_wire, account_to_wire, internal_error, liquidity_failure, nat_from_u128,
    pause_switch_to_wire, pool_key_failure, route_error, u128_from_nat,
};

/// The largest swap amount, as the API states: `i128::MAX`, as Uniswap's signed amounts.
pub const MAX_SWAP_AMOUNT: u128 = MAX_AMOUNT;

/// An amount argument, by its name in the call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AmountArgument {
    AmountIn,
    AmountOutMinimum,
    AmountOut,
    AmountInMaximum,
    Amount0Desired,
    Amount1Desired,
    Amount0Min,
    Amount1Min,
    Liquidity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AmountProblem {
    Zero,
    TooLarge,
}

/// An amount argument the call refuses. It names the argument, so one argument's error is
/// never reported as another's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AmountError {
    pub argument: AmountArgument,
    pub problem: AmountProblem,
}

/// Why a call's checks refused it: an amount argument, or any other refusal as the reply
/// names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal<F> {
    Amount(AmountError),
    Failure(F),
}

impl From<SwapFailure> for Refusal<SwapFailure> {
    fn from(failure: SwapFailure) -> Self {
        Self::Failure(failure)
    }
}

impl From<LiquidityFailure> for Refusal<LiquidityFailure> {
    fn from(failure: LiquidityFailure) -> Self {
        Self::Failure(failure)
    }
}

impl<F> From<AmountError> for Refusal<F> {
    fn from(error: AmountError) -> Self {
        Self::Amount(error)
    }
}

impl<F: From<CommonError>> Refusal<F> {
    /// The refusal as the reply names it. The reply names no argument: `AmountZero` or
    /// `AmountTooLarge`.
    pub fn into_failure(self) -> F {
        match self {
            Self::Amount(AmountError { problem, .. }) => match problem {
                AmountProblem::Zero => CommonError::AmountZero.into(),
                AmountProblem::TooLarge => CommonError::AmountTooLarge.into(),
            },
            Self::Failure(failure) => failure,
        }
    }
}

fn common<F: From<CommonError>>(error: CommonError) -> Refusal<F> {
    Refusal::Failure(error.into())
}

/// A swap that passed its checks: the validated route with the ledgers of its ends, and the
/// core arguments, without a deposit receipt yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedSwap {
    pub route: ValidatedRoute,
    pub ledger_in: Principal,
    pub ledger_out: Principal,
    pub args: ops::SwapArgs,
}

impl CheckedSwap {
    /// What a wallet source deposits: the input of an exact input swap, the most an exact
    /// output swap may take.
    pub fn deposit_amount(&self) -> u128 {
        match self.route.mode() {
            SwapMode::ExactInput => self.args.amount,
            SwapMode::ExactOutput => self.args.limit,
        }
    }
}

/// A route to price that passed its checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedQuote {
    pub route: ValidatedRoute,
    /// Exact input: what enters the route. Exact output: what it must produce.
    pub amount: u128,
}

/// An `open_position` or an `add_liquidity` that passed its checks, without deposit receipts
/// yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckedAdd {
    Open(ops::OpenPositionArgs),
    Add(ops::AddLiquidityArgs),
}

/// A pool's two tokens with their ledgers, token0 first.
pub type PoolTokens = [(TokenId, Principal); 2];

/// A checked add with the pool it adds to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CheckedLiquidity {
    pub add: CheckedAdd,
    pub tokens: PoolTokens,
}

impl CheckedAdd {
    pub fn source(&self) -> Source {
        match self {
            Self::Open(args) => args.source,
            Self::Add(args) => args.source,
        }
    }

    /// The account that pays: the new position's owner, or the account adding.
    pub fn from(&self) -> Account {
        match self {
            Self::Open(args) => args.owner,
            Self::Add(args) => args.from,
        }
    }

    pub fn amounts(&self) -> LiquidityAmounts {
        match self {
            Self::Open(args) => args.amounts,
            Self::Add(args) => args.amounts,
        }
    }

    /// The same add, paid by these deposit receipts (per pool token).
    pub fn with_deposits(self, deposits: [Option<DepositReceipt>; 2]) -> Self {
        match self {
            Self::Open(args) => Self::Open(ops::OpenPositionArgs { deposits, ..args }),
            Self::Add(args) => Self::Add(ops::AddLiquidityArgs { deposits, ..args }),
        }
    }
}

/// The checks of `swap`: the deadline, the swaps switch, the route's paused tokens, the
/// deposits and withdrawals switches a wallet needs, the amounts, the accounts, the
/// recipient, the route, then an exact output's maximum input.
pub fn check_swap(
    store: &impl Store,
    caller: Principal,
    dex: Principal,
    now: u64,
    args: &SwapArgs,
) -> Result<CheckedSwap, Refusal<SwapFailure>> {
    deadline(args.deadline, now)?;
    let config = store.config();
    switch(&config, PauseSwitch::Swaps)?;
    let wire = WireRoute::of_swap(&args.route);
    wire.paused_token(store)?;
    if matches!(args.from, api::Source::Wallet { .. }) {
        switch(&config, PauseSwitch::Deposits)?;
    }
    if matches!(args.to, api::Destination::Wallet { .. }) {
        switch(&config, PauseSwitch::Withdrawals)?;
    }
    let (amount, limit) = swap_amounts(&args.route)?;
    let (source, from) = source(caller, &args.from)?;
    let to = destination(from, &args.to)?;
    let (ledger_in, ledger_out) = wire.ends();
    let minting_account = store
        .token_by_ledger(&ledger_out)
        .and_then(|token| store.token(token))
        .and_then(|info| info.minting_account);
    recipient(&to, dex, &[minting_account])?;
    let route = wire.validate(store)?;
    zero_maximum(&route, limit)?;
    Ok(CheckedSwap {
        route,
        ledger_in,
        ledger_out,
        args: ops::SwapArgs {
            from,
            source,
            to,
            amount,
            limit,
            deadline: args.deadline,
            deposit: None,
        },
    })
}

/// The checks of `quote` and of each route of `quote_many`: the swaps switch, the route's
/// paused tokens, the amount, then the route, as `check_swap` checks them.
pub fn check_quote(
    store: &impl Store,
    args: &QuoteArgs,
) -> Result<CheckedQuote, Refusal<SwapFailure>> {
    switch(&store.config(), PauseSwitch::Swaps)?;
    let wire = WireRoute::of_quote(args);
    wire.paused_token(store)?;
    let amount = match args {
        QuoteArgs::ExactInput { amount_in, .. } => {
            nonzero(AmountArgument::AmountIn, amount_in, MAX_SWAP_AMOUNT)?
        }
        QuoteArgs::ExactOutput { amount_out, .. } => {
            nonzero(AmountArgument::AmountOut, amount_out, MAX_SWAP_AMOUNT)?
        }
    };
    let route = wire.validate(store)?;
    Ok(CheckedQuote { route, amount })
}

/// The arguments of `create_pool`. The core operation checks the rest in Uniswap's order:
/// the switch, the key's order, the tokens, the tier, an existing pool, the price.
pub fn check_create_pool(args: &CreatePoolArgs) -> Result<ops::CreatePoolArgs, CreatePoolError> {
    let sqrt_price_x96 =
        u256_from_nat(&args.sqrt_price_x96).ok_or_else(|| CreatePoolError::InvalidSqrtPrice {
            sqrt_price_x96: args.sqrt_price_x96.clone(),
        })?;
    Ok(ops::CreatePoolArgs {
        token0: args.pool.token0,
        token1: args.pool.token1,
        fee: args.pool.fee,
        sqrt_price_x96,
    })
}

/// The checks of `open_position`: the deadline, the add switch, the pool, its paused tokens,
/// the deposits switch for a wallet, the ticks, the amounts, then the owner's account.
pub fn check_open_position(
    store: &impl Store,
    caller: Principal,
    now: u64,
    args: &OpenPositionArgs,
) -> Result<CheckedLiquidity, Refusal<LiquidityFailure>> {
    deadline(args.deadline, now)?;
    let config = store.config();
    switch(&config, PauseSwitch::AddLiquidity)?;
    let key = args.pool;
    let pool = ops::pool_for_key(store, key.token0, key.token1, key.fee)
        .map_err(|failure| pool_key_failure(failure, key))?;
    let (state, tokens) = pool_tokens(store, pool)?;
    if matches!(args.from, api::Source::Wallet { .. }) {
        switch(&config, PauseSwitch::Deposits)?;
    }
    pool::check_ticks(args.tick_lower, args.tick_upper, state.tick_spacing)
        .map_err(|ticks| liquidity_failure(ops::LiquidityFailure::from(ticks), store, None))?;
    let amounts = liquidity_amounts(&args.amounts)?;
    let (source, owner) = source(caller, &args.from)?;
    let add = CheckedAdd::Open(ops::OpenPositionArgs {
        owner,
        source,
        pool,
        tick_lower: args.tick_lower,
        tick_upper: args.tick_upper,
        amounts,
        deadline: args.deadline,
        deposits: [None, None],
    });
    Ok(CheckedLiquidity { add, tokens })
}

/// The checks of `add_liquidity`: the deadline, the add switch, the position and its owner,
/// the pool's paused tokens, the deposits switch for a wallet, the amounts, then the paying
/// account.
pub fn check_add_liquidity(
    store: &impl Store,
    caller: Principal,
    now: u64,
    args: &AddLiquidityArgs,
) -> Result<CheckedLiquidity, Refusal<LiquidityFailure>> {
    deadline(args.deadline, now)?;
    let config = store.config();
    switch(&config, PauseSwitch::AddLiquidity)?;
    let position = PositionId(args.position_id);
    let held = owned(store, caller, position)?;
    let (_, tokens) = pool_tokens(store, held.pool)?;
    if matches!(args.from, api::Source::Wallet { .. }) {
        switch(&config, PauseSwitch::Deposits)?;
    }
    let amounts = liquidity_amounts(&args.amounts)?;
    let (source, from) = source(caller, &args.from)?;
    let add = CheckedAdd::Add(ops::AddLiquidityArgs {
        from,
        source,
        position,
        amounts,
        deadline: args.deadline,
        deposits: [None, None],
    });
    Ok(CheckedLiquidity { add, tokens })
}

/// The checks of `remove_liquidity`: the deadline, the remove switch, the withdrawals switch
/// for a wallet, the position and its owner, the pool's paused tokens, the liquidity, the
/// minimums, then the destination and its recipient.
pub fn check_remove_liquidity(
    store: &impl Store,
    caller: Principal,
    dex: Principal,
    now: u64,
    args: &RemoveLiquidityArgs,
) -> Result<ops::RemoveLiquidityArgs, Refusal<LiquidityFailure>> {
    deadline(args.deadline, now)?;
    let position = PositionId(args.position_id);
    let (held, minting) = delivery_checks(store, caller, position, &args.to)?;
    let liquidity = match &args.liquidity {
        None => None,
        Some(liquidity) => Some(nonzero(AmountArgument::Liquidity, liquidity, u128::MAX)?),
    };
    if let Some(liquidity) = liquidity.filter(|liquidity| *liquidity > held.liquidity) {
        return Err(LiquidityFailure::LiquidityAboveOwned {
            liquidity: nat_from_u128(liquidity),
            owned: nat_from_u128(held.liquidity),
        }
        .into());
    }
    let amount0_min = amount(AmountArgument::Amount0Min, &args.amount0_min, u128::MAX)?;
    let amount1_min = amount(AmountArgument::Amount1Min, &args.amount1_min, u128::MAX)?;
    let to = destination(held.owner, &args.to)?;
    recipient(&to, dex, &minting)?;
    Ok(ops::RemoveLiquidityArgs {
        caller,
        position,
        liquidity,
        amount0_min,
        amount1_min,
        to,
        deadline: args.deadline,
    })
}

/// The checks of `collect_fees`: the remove switch, the withdrawals switch for a wallet, the
/// position and its owner, the pool's paused tokens, then the destination and its recipient.
pub fn check_collect_fees(
    store: &impl Store,
    caller: Principal,
    dex: Principal,
    args: &CollectFeesArgs,
) -> Result<ops::CollectFeesArgs, Refusal<LiquidityFailure>> {
    let position = PositionId(args.position_id);
    let (held, minting) = delivery_checks(store, caller, position, &args.to)?;
    let to = destination(held.owner, &args.to)?;
    recipient(&to, dex, &minting)?;
    Ok(ops::CollectFeesArgs {
        caller,
        position,
        to,
    })
}

/// A stand-in for a wallet deposit not made yet, so that the liquidity add's dry run credits
/// what the deposit will.
pub fn provisional_receipt(token: TokenId, from: Account, amount: u128) -> DepositReceipt {
    DepositReceipt {
        token,
        from,
        amount,
        memo: [0; 16],
        block_index: 0,
    }
}

/// The checks before a position's tokens are delivered, up to its pool's paused tokens. Also
/// the minting accounts of the pool's tokens.
fn delivery_checks(
    store: &impl Store,
    caller: Principal,
    position: PositionId,
    to: &api::Destination,
) -> Result<(PositionState, [Option<Account>; 2]), Refusal<LiquidityFailure>> {
    let config = store.config();
    switch(&config, PauseSwitch::RemoveLiquidity)?;
    if matches!(to, api::Destination::Wallet { .. }) {
        switch(&config, PauseSwitch::Withdrawals)?;
    }
    let held = owned(store, caller, position)?;
    let (state, _) = pool_tokens(store, held.pool)?;
    let minting = [state.token0, state.token1]
        .map(|token| store.token(token).and_then(|info| info.minting_account));
    Ok((held, minting))
}

/// The position, if `caller`'s principal owns it.
fn owned(
    store: &impl Store,
    caller: Principal,
    position: PositionId,
) -> Result<PositionState, Refusal<LiquidityFailure>> {
    let held = store
        .position(position)
        .ok_or(LiquidityFailure::PositionNotFound {
            position_id: position.0,
        })?;
    if held.owner.owner != caller {
        return Err(LiquidityFailure::NotOwner {
            position_id: position.0,
            owner: account_to_wire(&held.owner),
        }
        .into());
    }
    Ok(held)
}

/// The pool's row and its tokens with their ledgers; refused when either token is paused,
/// token0 first.
fn pool_tokens(
    store: &impl Store,
    pool: PoolId,
) -> Result<(PoolState, PoolTokens), Refusal<LiquidityFailure>> {
    let state = store
        .pool(pool)
        .ok_or_else(|| internal_error::<LiquidityFailure>(&("no pool row", pool)))?;
    let token0 = usable_token(store, state.token0)?;
    let token1 = usable_token(store, state.token1)?;
    Ok((state, [token0, token1]))
}

/// A pool token with its ledger; refused while it is paused.
fn usable_token(
    store: &impl Store,
    token: TokenId,
) -> Result<(TokenId, Principal), Refusal<LiquidityFailure>> {
    let info = store
        .token(token)
        .ok_or_else(|| internal_error::<LiquidityFailure>(&("no token row", token)))?;
    if info.paused {
        return Err(common(CommonError::TokenPaused { token: info.ledger }));
    }
    Ok((token, info.ledger))
}

fn deadline<F: From<CommonError>>(deadline: Option<u64>, now: u64) -> Result<(), Refusal<F>> {
    match deadline {
        Some(deadline) if now > deadline => {
            Err(common(CommonError::DeadlinePassed { deadline, now }))
        }
        _ => Ok(()),
    }
}

fn switch<F: From<CommonError>>(config: &Config, switch: PauseSwitch) -> Result<(), Refusal<F>> {
    if config.paused.is_paused(switch) {
        Err(common(CommonError::Paused(pause_switch_to_wire(switch))))
    } else {
        Ok(())
    }
}

/// `value` as an amount of at most `max`; zero allowed.
fn amount(argument: AmountArgument, value: &Nat, max: u128) -> Result<u128, AmountError> {
    u128_from_nat(value)
        .filter(|amount| *amount <= max)
        .ok_or(AmountError {
            argument,
            problem: AmountProblem::TooLarge,
        })
}

/// `value` as an amount of 1 to `max`.
fn nonzero(argument: AmountArgument, value: &Nat, max: u128) -> Result<u128, AmountError> {
    match amount(argument, value, max)? {
        0 => Err(AmountError {
            argument,
            problem: AmountProblem::Zero,
        }),
        amount => Ok(amount),
    }
}

/// An exact output takes at least 1 of its input, so a maximum input of 0 can never run: it is
/// refused with `TooMuchRequested` before any deposit, admission or math. From a wallet
/// nothing could be deposited (`deposit_amount` would be 0), and from a DEX balance the route
/// would be walked with no tokens. The route is not walked, so `amount_in` is that least
/// input, 1. Exact input's deposit is its input, which `swap_amounts` refuses at 0.
fn zero_maximum(route: &ValidatedRoute, limit: u128) -> Result<(), Refusal<SwapFailure>> {
    match (route.mode(), limit) {
        (SwapMode::ExactOutput, 0) => Err(Refusal::Failure(SwapFailure::TooMuchRequested {
            amount_in: nat_from_u128(1),
            amount_in_maximum: nat_from_u128(0),
        })),
        _ => Ok(()),
    }
}

/// A swap's fixed amount and its limit: exact input's input and minimum output, exact
/// output's output and maximum input.
fn swap_amounts(route: &api::SwapRoute) -> Result<(u128, u128), AmountError> {
    use AmountArgument::{AmountIn, AmountInMaximum, AmountOut, AmountOutMinimum};
    match route {
        api::SwapRoute::ExactInput(params) => Ok((
            nonzero(AmountIn, &params.amount_in, MAX_SWAP_AMOUNT)?,
            amount(
                AmountOutMinimum,
                &params.amount_out_minimum,
                MAX_SWAP_AMOUNT,
            )?,
        )),
        api::SwapRoute::ExactOutput(params) => Ok((
            nonzero(AmountOut, &params.amount_out, MAX_SWAP_AMOUNT)?,
            amount(AmountInMaximum, &params.amount_in_maximum, MAX_SWAP_AMOUNT)?,
        )),
    }
}

/// The amounts of an add, each at most `MAX_AMOUNT` as swap amounts are: the desired amounts
/// are what a wallet source deposits.
fn liquidity_amounts(amounts: &api::LiquidityAmounts) -> Result<LiquidityAmounts, AmountError> {
    use AmountArgument::{Amount0Desired, Amount0Min, Amount1Desired, Amount1Min};
    Ok(LiquidityAmounts {
        amount0_desired: amount(Amount0Desired, &amounts.amount0_desired, MAX_AMOUNT)?,
        amount1_desired: amount(Amount1Desired, &amounts.amount1_desired, MAX_AMOUNT)?,
        amount0_min: amount(Amount0Min, &amounts.amount0_min, MAX_AMOUNT)?,
        amount1_min: amount(Amount1Min, &amounts.amount1_min, MAX_AMOUNT)?,
    })
}

/// Where the caller pays from, and the account: always the caller's own.
fn source<F: From<CommonError>>(
    caller: Principal,
    source: &api::Source,
) -> Result<(Source, Account), Refusal<F>> {
    let (kind, subaccount) = match source {
        api::Source::DexBalance { subaccount } => (Source::DexBalance, subaccount),
        api::Source::Wallet { subaccount } => (Source::Wallet, subaccount),
    };
    let account = Account::from_wire(caller, subaccount.as_deref())
        .map_err(|_| common(CommonError::InvalidSubaccount))?;
    Ok((kind, account))
}

/// Where the output goes: the named account, or `own` when the call names none.
fn destination<F: From<CommonError>>(
    own: Account,
    to: &api::Destination,
) -> Result<Destination, Refusal<F>> {
    let (wallet, named) = match to {
        api::Destination::DexBalance { account } => (false, account),
        api::Destination::Wallet { account } => (true, account),
    };
    let account = match named {
        None => own,
        Some(named) => {
            account_from_wire(named).map_err(|_| common(CommonError::InvalidSubaccount))?
        }
    };
    Ok(if wallet {
        Destination::Wallet(account)
    } else {
        Destination::DexBalance(account)
    })
}

/// Refuses a destination no one could ever use: the anonymous principal, the DEX itself, or
/// the minting account of a token it would receive.
fn recipient<F: From<CommonError>>(
    to: &Destination,
    dex: Principal,
    minting_accounts: &[Option<Account>],
) -> Result<(), Refusal<F>> {
    let (Destination::DexBalance(account) | Destination::Wallet(account)) = to;
    for minting_account in minting_accounts {
        check_recipient(account, &dex, minting_account.as_ref()).map_err(|_| {
            common(CommonError::RecipientNotAllowed {
                recipient: account_to_wire(account),
            })
        })?;
    }
    Ok(())
}

/// A route as the wire gives it: the core request and its ledgers in swap order.
struct WireRoute {
    request: RouteRequest,
    ledgers: Vec<Principal>,
}

impl WireRoute {
    fn of_swap(route: &api::SwapRoute) -> Self {
        match route {
            api::SwapRoute::ExactInput(params) => Self::exact_input(params.token_in, &params.path),
            api::SwapRoute::ExactOutput(params) => {
                Self::exact_output(params.token_out, &params.path)
            }
        }
    }

    fn of_quote(args: &QuoteArgs) -> Self {
        match args {
            QuoteArgs::ExactInput { token_in, path, .. } => Self::exact_input(*token_in, path),
            QuoteArgs::ExactOutput {
                token_out, path, ..
            } => Self::exact_output(*token_out, path),
        }
    }

    fn exact_input(token_in: Principal, path: &[api::PathKey]) -> Self {
        let ledgers = std::iter::once(token_in)
            .chain(path.iter().map(|key| key.intermediary_token))
            .collect();
        let request = RouteRequest::ExactInput {
            token_in,
            path: path_keys(path),
        };
        Self { request, ledgers }
    }

    fn exact_output(token_out: Principal, path: &[api::PathKey]) -> Self {
        let ledgers = path
            .iter()
            .map(|key| key.intermediary_token)
            .chain(std::iter::once(token_out))
            .collect();
        let request = RouteRequest::ExactOutput {
            token_out,
            path: path_keys(path),
        };
        Self { request, ledgers }
    }

    /// The ledgers of the route's first and last tokens: what it takes and what it delivers.
    fn ends(&self) -> (Principal, Principal) {
        let first = self.ledgers.first().copied();
        let last = self.ledgers.last().copied();
        let end = |ledger: Option<Principal>| ledger.unwrap_or_else(Principal::anonymous);
        (end(first), end(last))
    }

    /// Refuses the route when one of its approved tokens is paused, the first in swap order.
    fn paused_token(&self, store: &impl Store) -> Result<(), Refusal<SwapFailure>> {
        let paused = self.ledgers.iter().find(|ledger| {
            store
                .token_by_ledger(ledger)
                .and_then(|token| store.token(token))
                .is_some_and(|info| info.paused)
        });
        match paused {
            Some(token) => Err(common(CommonError::TokenPaused { token: *token })),
            None => Ok(()),
        }
    }

    fn validate(&self, store: &impl Store) -> Result<ValidatedRoute, Refusal<SwapFailure>> {
        route::validate(&self.request, store).map_err(|error| Refusal::Failure(route_error(error)))
    }
}

fn path_keys(path: &[api::PathKey]) -> Vec<PathKey> {
    path.iter()
        .map(|key| PathKey {
            intermediary_token: key.intermediary_token,
            fee: key.fee,
        })
        .collect()
}

/// `value` as a 256-bit number, or `None` when it does not fit.
fn u256_from_nat(value: &Nat) -> Option<U256> {
    U256::try_from_be_slice(&value.0.to_bytes_be())
}

#[cfg(test)]
mod tests;

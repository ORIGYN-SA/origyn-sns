//! Swaps along validated routes, and quotes.

use alloy_primitives::U256;

use super::{
    credit, deadline_passed, paused, paused_token, send_back, token, withdraw_to_wallet, Commit,
    Destination, Unexpected,
};
use crate::events::{Delivery, DepositReceipt, HopRecord, Source, Swapped};
use crate::journal::{Purpose, WithdrawalAmounts};
use crate::math::MathError;
use crate::pool::{self, HopOutcome, PoolError, StepBudget, SwapAmount};
use crate::route::{Hop, SwapMode, ValidatedRoute};
use crate::store::{Overlay, OverlayError, Store};
use crate::types::{Account, PauseSwitch, PoolId, TokenId};

/// A swap's caller side. The route says which amount is fixed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwapArgs {
    /// The caller's account that pays: its DEX balance, or the DEX balance a wallet deposit
    /// was credited to.
    pub from: Account,
    pub source: Source,
    pub to: Destination,
    /// Exact input: what enters the route. Exact output: what lands at `to`.
    pub amount: u128,
    /// Exact input: the least that must land at `to`. Exact output: the most the route may
    /// take; with a wallet source it is also what was deposited.
    pub limit: u128,
    pub deadline: Option<u64>,
    /// The landed wallet deposit that pays for a wallet source, credited to `from` in this
    /// commit: the route input (exact input) or the most the route may take (exact output),
    /// from `from`, in the route's input token. `None` for a DEX balance source.
    pub deposit: Option<DepositReceipt>,
}

/// A route as it ran: what entered it, what it produced, and each hop in swap order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteRun {
    pub amount_in: u128,
    pub amount_out: u128,
    pub hops: Vec<HopRecord>,
}

/// A quote: route amounts, without any ledger fee.
pub type Quote = RouteRun;

/// Why a swap or a quote refused. Nothing was written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwapFailure {
    DeadlinePassed {
        deadline: u64,
        now: u64,
    },
    Paused(PauseSwitch),
    TokenPaused(TokenId),
    AmountZero,
    /// Exact input: what would land is below the minimum.
    TooLittleReceived {
        amount_out: u128,
        amount_out_minimum: u128,
    },
    /// Exact output: the route needs more than the maximum.
    TooMuchRequested {
        amount_in: u128,
        amount_in_maximum: u128,
    },
    /// A hop could not swap its whole amount (also: its pool sits at the edge of the price
    /// range in the hop's direction).
    NotEnoughLiquidity {
        pool: PoolId,
    },
    ZeroOutput {
        pool: PoolId,
    },
    TooManySteps {
        limit: u32,
    },
    InsufficientDexBalance {
        token: TokenId,
        balance: u128,
        required: u128,
    },
    /// An output to a wallet at or below the output token's fee would deliver nothing.
    AmountOutBelowFee {
        amount_out: u128,
        fee: u128,
    },
    ReserveShortfall {
        pool: PoolId,
    },
    /// An amount past `u128`.
    AmountTooLarge,
    Unexpected(Box<Unexpected>),
}

impl From<OverlayError> for SwapFailure {
    fn from(error: OverlayError) -> Self {
        match error {
            OverlayError::InsufficientBalance {
                token,
                balance,
                required,
                ..
            } => Self::InsufficientDexBalance {
                token,
                balance,
                required,
            },
            OverlayError::BalanceOverflow { .. } | OverlayError::ProtocolFeesOverflow { .. } => {
                Self::AmountTooLarge
            }
            error => Self::Unexpected(Box::new(Unexpected::Overlay(error))),
        }
    }
}

impl From<Unexpected> for SwapFailure {
    fn from(error: Unexpected) -> Self {
        match error {
            Unexpected::Overlay(error) => error.into(),
            error => Self::Unexpected(Box::new(error)),
        }
    }
}

/// A hop's engine error as a route failure.
pub(super) fn hop_failure(error: PoolError, pool: PoolId) -> SwapFailure {
    match error {
        PoolError::PriceLimitAlreadyExceeded { .. } | PoolError::PriceLimitOutOfBounds { .. } => {
            SwapFailure::NotEnoughLiquidity { pool }
        }
        PoolError::TooManySteps { limit } => SwapFailure::TooManySteps { limit },
        PoolError::ReserveShortfall(pool) => SwapFailure::ReserveShortfall { pool },
        PoolError::AmountOverflow | PoolError::ReserveOverflow(_) => SwapFailure::AmountTooLarge,
        PoolError::Overlay(error) => error.into(),
        error => SwapFailure::Unexpected(Box::new(Unexpected::Pool(error))),
    }
}

/// Swaps along `route` (validated, so no token repeats) for the caller.
///
/// Checks the deadline and the switches (swaps; deposits for a wallet source; withdrawals for
/// a wallet destination) and that no route token is paused. A wallet source's landed deposit
/// is credited to `from` first. Then it debits the route input from `from`'s DEX balance,
/// runs the hops on this overlay with a fresh budget of `max_swap_steps`, checks slippage on
/// what lands, and delivers: a DEX balance credit, or a withdrawal to the wallet, owned by
/// `from`, that lands `amount_out` and pays the output token's fee on top. An exact output
/// with a wallet source sends the unused input back to the wallet when it is above the fee
/// and nothing is paused; otherwise it stays in the DEX balance.
pub fn swap<S: Store>(
    ov: &mut Overlay<'_, S>,
    route: &ValidatedRoute,
    args: &SwapArgs,
    commit: Commit,
) -> Result<Swapped, SwapFailure> {
    swap_metered(ov, route, args, commit, None)
}

/// `swap`, with its step budget metered by `meter` (`StepBudget::metered`): a meter that says
/// stop ends the swap with `TooManySteps`, and changes nothing else.
pub fn swap_metered<S: Store>(
    ov: &mut Overlay<'_, S>,
    route: &ValidatedRoute,
    args: &SwapArgs,
    commit: Commit,
    meter: Option<fn() -> bool>,
) -> Result<Swapped, SwapFailure> {
    if let Some((deadline, now)) = deadline_passed(args.deadline, commit.now) {
        return Err(SwapFailure::DeadlinePassed { deadline, now });
    }
    let config = ov.config();
    let deposits = (args.source == Source::Wallet).then_some(PauseSwitch::Deposits);
    let withdrawals = matches!(args.to, Destination::Wallet(_)).then_some(PauseSwitch::Withdrawals);
    if let Some(switch) = paused(&config, [Some(PauseSwitch::Swaps), deposits, withdrawals]) {
        return Err(SwapFailure::Paused(switch));
    }
    if let Some(token) = paused_token(ov, route.tokens())? {
        return Err(SwapFailure::TokenPaused(token));
    }
    if args.amount == 0 {
        return Err(SwapFailure::AmountZero);
    }
    credit_wallet_deposit(ov, route, args)?;
    let out_fee = token(ov, route.token_out())?.fee;
    let mut budget = StepBudget::metered(config.limits.max_swap_steps, meter);
    let divisor = config.protocol_fee_divisor;
    let (run, landed) = match route.mode() {
        SwapMode::ExactInput => exact_input(ov, route, args, divisor, out_fee, &mut budget)?,
        SwapMode::ExactOutput => exact_output(ov, route, args, divisor, out_fee, &mut budget)?,
    };
    let delivery = match args.to {
        Destination::DexBalance(account) => {
            ov.add_balance(&account, route.token_out(), run.amount_out)?;
            Delivery::DexBalance {
                account,
                token: route.token_out(),
                amount: run.amount_out,
            }
        }
        Destination::Wallet(to) => withdraw_to_wallet(
            ov,
            route.token_out(),
            to,
            args.from,
            WithdrawalAmounts {
                amount: landed,
                fee: out_fee,
            },
            Purpose::Swap,
            commit,
        )?,
    };
    let leftover = leftover(ov, route, args, run.amount_in, commit)?;
    Ok(Swapped {
        from: args.from,
        source: args.source,
        mode: route.mode(),
        token_in: route.token_in(),
        token_out: route.token_out(),
        amount_in: run.amount_in,
        amount_out: landed,
        amount_limit: args.limit,
        hops: run.hops,
        delivery,
        leftover,
        deposit: args.deposit,
    })
}

/// Credits the landed deposit of a wallet source to `from`, after checking that it pays for
/// exactly this swap. A DEX balance source takes none.
fn credit_wallet_deposit<S: Store>(
    ov: &mut Overlay<'_, S>,
    route: &ValidatedRoute,
    args: &SwapArgs,
) -> Result<(), SwapFailure> {
    let deposited = match route.mode() {
        SwapMode::ExactInput => args.amount,
        SwapMode::ExactOutput => args.limit,
    };
    match (args.source, args.deposit) {
        (Source::DexBalance, None) => Ok(()),
        (Source::Wallet, Some(deposit))
            if deposit.token == route.token_in()
                && deposit.from == args.from
                && deposit.amount == deposited =>
        {
            Ok(credit(ov, &deposit)?)
        }
        _ => Err(SwapFailure::Unexpected(Box::new(
            Unexpected::DepositMismatch,
        ))),
    }
}

/// Exact input: debit the input, run the route, and check what lands against the minimum.
fn exact_input<S: Store>(
    ov: &mut Overlay<'_, S>,
    route: &ValidatedRoute,
    args: &SwapArgs,
    divisor: u8,
    out_fee: u128,
    budget: &mut StepBudget,
) -> Result<(RouteRun, u128), SwapFailure> {
    ov.sub_balance(&args.from, route.token_in(), args.amount)?;
    let run = swap_route(ov, route, args.amount, divisor, budget)?;
    let below_fee = SwapFailure::AmountOutBelowFee {
        amount_out: run.amount_out,
        fee: out_fee,
    };
    let landed = match args.to {
        Destination::DexBalance(_) => run.amount_out,
        Destination::Wallet(_) => run
            .amount_out
            .checked_sub(out_fee)
            .filter(|landed| *landed > 0)
            .ok_or(below_fee)?,
    };
    if landed < args.limit {
        return Err(SwapFailure::TooLittleReceived {
            amount_out: landed,
            amount_out_minimum: args.limit,
        });
    }
    Ok((run, landed))
}

/// Exact output: the caller's DEX balance must hold the maximum input before any math runs,
/// as exact input debits its input first, so a caller without the tokens cannot make the DEX
/// walk the route. The route then produces the amount plus the fee for a wallet, must stay
/// within the maximum input, and only then is the input debited.
fn exact_output<S: Store>(
    ov: &mut Overlay<'_, S>,
    route: &ValidatedRoute,
    args: &SwapArgs,
    divisor: u8,
    out_fee: u128,
    budget: &mut StepBudget,
) -> Result<(RouteRun, u128), SwapFailure> {
    let balance = ov.balance(&args.from, route.token_in());
    if balance < args.limit {
        return Err(SwapFailure::InsufficientDexBalance {
            token: route.token_in(),
            balance,
            required: args.limit,
        });
    }
    let produce = match args.to {
        Destination::DexBalance(_) => args.amount,
        Destination::Wallet(_) => args
            .amount
            .checked_add(out_fee)
            .ok_or(SwapFailure::AmountTooLarge)?,
    };
    let run = swap_route(ov, route, produce, divisor, budget)?;
    if run.amount_in > args.limit {
        return Err(SwapFailure::TooMuchRequested {
            amount_in: run.amount_in,
            amount_in_maximum: args.limit,
        });
    }
    ov.sub_balance(&args.from, route.token_in(), run.amount_in)?;
    Ok((run, args.amount))
}

/// The unused input of an exact output swap paid from the wallet.
fn leftover<S: Store>(
    ov: &mut Overlay<'_, S>,
    route: &ValidatedRoute,
    args: &SwapArgs,
    amount_in: u128,
    commit: Commit,
) -> Result<Option<Delivery>, SwapFailure> {
    if args.source != Source::Wallet || route.mode() != SwapMode::ExactOutput {
        return Ok(None);
    }
    let unused = args
        .limit
        .checked_sub(amount_in)
        .ok_or(Unexpected::Pool(PoolError::Math(MathError::Overflow)))?;
    if unused == 0 {
        return Ok(None);
    }
    Ok(Some(send_back(
        ov,
        args.from,
        route.token_in(),
        unused,
        Purpose::Swap,
        commit,
    )?))
}

/// Runs a validated route on `ov` without moving any balance: exact input hop by hop
/// forward, each hop spending the previous hop's whole output; exact output from the last hop
/// back, each hop producing exactly what the next one needs. Every hop must be filled.
pub fn swap_route<S: Store>(
    ov: &mut Overlay<'_, S>,
    route: &ValidatedRoute,
    amount: u128,
    protocol_divisor: u8,
    budget: &mut StepBudget,
) -> Result<RouteRun, SwapFailure> {
    run_hops(
        ov,
        route.hops(),
        route.mode(),
        amount,
        protocol_divisor,
        budget,
    )
}

/// `swap_route` on hops that skipped validation, for tests of the hop loop.
pub(crate) fn run_hops<S: Store>(
    ov: &mut Overlay<'_, S>,
    hops: &[Hop],
    mode: SwapMode,
    amount: u128,
    protocol_divisor: u8,
    budget: &mut StepBudget,
) -> Result<RouteRun, SwapFailure> {
    let mut records = Vec::with_capacity(hops.len());
    let mut carried = amount;
    match mode {
        SwapMode::ExactInput => {
            for hop in hops {
                let wanted = SwapAmount::ExactIn(carried);
                let outcome = hop_swap(ov, hop, wanted, protocol_divisor, budget)?;
                if outcome.amount_out == 0 {
                    return Err(SwapFailure::ZeroOutput { pool: hop.pool });
                }
                carried = outcome.amount_out;
                records.push(record(hop, &outcome));
            }
            Ok(RouteRun {
                amount_in: amount,
                amount_out: carried,
                hops: records,
            })
        }
        SwapMode::ExactOutput => {
            for hop in hops.iter().rev() {
                let wanted = SwapAmount::ExactOut(carried);
                let outcome = hop_swap(ov, hop, wanted, protocol_divisor, budget)?;
                carried = outcome.amount_in;
                records.push(record(hop, &outcome));
            }
            records.reverse();
            Ok(RouteRun {
                amount_in: carried,
                amount_out: amount,
                hops: records,
            })
        }
    }
}

fn hop_swap<S: Store>(
    ov: &mut Overlay<'_, S>,
    hop: &Hop,
    amount: SwapAmount,
    protocol_divisor: u8,
    budget: &mut StepBudget,
) -> Result<HopOutcome, SwapFailure> {
    let swapped = pool::swap(
        ov,
        hop.pool,
        hop.zero_for_one,
        amount,
        None,
        protocol_divisor,
        budget,
    );
    let outcome = swapped.map_err(|error| hop_failure(error, hop.pool))?;
    if !outcome.filled {
        return Err(SwapFailure::NotEnoughLiquidity { pool: hop.pool });
    }
    Ok(outcome)
}

fn record(hop: &Hop, outcome: &HopOutcome) -> HopRecord {
    HopRecord {
        pool: hop.pool,
        zero_for_one: hop.zero_for_one,
        amount_in: outcome.amount_in,
        amount_out: outcome.amount_out,
        lp_fee: outcome.lp_fee,
        protocol_fee: outcome.protocol_fee,
        sqrt_price_after: U256::from(outcome.sqrt_price_after),
        tick_after: outcome.tick_after,
        liquidity_after: outcome.liquidity_after,
        steps: outcome.steps,
        initialized_ticks_crossed: outcome.initialized_ticks_crossed,
    }
}

/// Quotes `route` for `amount` on a throwaway overlay with the caller's budget (one quote:
/// `max_swap_steps`; several quotes share `max_quote_steps`). Refuses what a swap would
/// refuse for the route itself: swaps paused, a paused token, a zero amount.
pub fn quote<S: Store>(
    store: &S,
    route: &ValidatedRoute,
    amount: u128,
    budget: &mut StepBudget,
) -> Result<Quote, SwapFailure> {
    let config = store.config();
    if let Some(switch) = paused(&config, [Some(PauseSwitch::Swaps)]) {
        return Err(SwapFailure::Paused(switch));
    }
    if let Some(token) = paused_token(store, route.tokens())? {
        return Err(SwapFailure::TokenPaused(token));
    }
    if amount == 0 {
        return Err(SwapFailure::AmountZero);
    }
    let mut throwaway = Overlay::new(store);
    swap_route(
        &mut throwaway,
        route,
        amount,
        config.protocol_fee_divisor,
        budget,
    )
}

//! Opening positions, adding and removing liquidity, collecting fees.

use alloy_primitives::U256;
use candid::Principal;

use super::{
    credit, deadline_passed, owns, paused, paused_token, send_back, token, withdraw_to_wallet,
    Commit, Destination, Unexpected,
};
use crate::events::{
    Delivery, DepositReceipt, DesiredAmounts, FeesCollected, LiquidityAdded, LiquidityRemoved,
    Minimums, Source,
};
use crate::journal::{Purpose, WithdrawalAmounts};
use crate::math::liquidity_amounts::get_liquidity_for_amounts;
use crate::math::safe_cast::to_u160;
use crate::math::tick_math::get_sqrt_price_at_tick;
use crate::math::MathError;
use crate::pool::{self, InvalidTicks, PoolError};
use crate::store::{Overlay, OverlayError, Store};
use crate::tick::TickError;
use crate::types::{Account, PauseSwitch, PoolId, PoolState, PositionId, PositionState, TokenId};

/// The amounts of an add: the most the caller pays of each token, and the least each must be
/// for the call to go through (price protection).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiquidityAmounts {
    pub amount0_desired: u128,
    pub amount1_desired: u128,
    pub amount0_min: u128,
    pub amount1_min: u128,
}

/// A new position of `owner`, paid from the same account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenPositionArgs {
    pub owner: Account,
    pub source: Source,
    pub pool: PoolId,
    pub tick_lower: i32,
    pub tick_upper: i32,
    pub amounts: LiquidityAmounts,
    pub deadline: Option<u64>,
    /// The landed wallet deposits that pay for a wallet source, credited in this commit:
    /// per pool token (token0, token1), the desired amount from the paying account, or `None`
    /// when that amount is zero. Both `None` for a DEX balance source.
    pub deposits: [Option<DepositReceipt>; 2],
}

/// More liquidity for a position, paid by `from`, an account of the owner's principal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AddLiquidityArgs {
    pub from: Account,
    pub source: Source,
    pub position: PositionId,
    pub amounts: LiquidityAmounts,
    pub deadline: Option<u64>,
    /// As `OpenPositionArgs::deposits`.
    pub deposits: [Option<DepositReceipt>; 2],
}

/// Takes `liquidity` (all of it when `None`) out of a position and pays the principal and
/// every unclaimed fee to `to`. The minimums count what lands per token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemoveLiquidityArgs {
    pub caller: Principal,
    pub position: PositionId,
    pub liquidity: Option<u128>,
    pub amount0_min: u128,
    pub amount1_min: u128,
    pub to: Destination,
    pub deadline: Option<u64>,
}

/// Pays every unclaimed fee of a position to `to`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CollectFeesArgs {
    pub caller: Principal,
    pub position: PositionId,
    pub to: Destination,
}

/// Why a liquidity operation refused. Nothing was written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiquidityFailure {
    DeadlinePassed {
        deadline: u64,
        now: u64,
    },
    Paused(PauseSwitch),
    TokenPaused(TokenId),
    /// Removing zero liquidity.
    AmountZero,
    PoolNotInitialized(PoolId),
    /// `tick_lower` is not below `tick_upper`.
    TicksMisordered {
        tick_lower: i32,
        tick_upper: i32,
    },
    /// `tick_lower` is below `MIN_TICK`.
    TickLowerOutOfBounds {
        tick_lower: i32,
    },
    /// `tick_upper` is above `MAX_TICK`.
    TickUpperOutOfBounds {
        tick_upper: i32,
    },
    /// `tick` is not a multiple of the pool's spacing.
    TickMisaligned {
        tick: i32,
        tick_spacing: i32,
    },
    /// The amounts buy no liquidity at the current price.
    ZeroLiquidity,
    /// Adding: the amounts that enter the pool. Removing: the amounts that land.
    PriceSlippageCheck {
        amount0: u128,
        amount1: u128,
        amount0_min: u128,
        amount1_min: u128,
    },
    /// The tick's liquidity would pass the most one tick may hold.
    TickLiquidityOverflow {
        tick: i32,
    },
    InsufficientDexBalance {
        token: TokenId,
        balance: u128,
        required: u128,
    },
    PositionNotFound(PositionId),
    NotOwner {
        position: PositionId,
        owner: Account,
    },
    LiquidityAboveOwned {
        owned: u128,
    },
    /// A fee collection with nothing owed, once the position's fees are brought up to date.
    /// Uniswap's collect then does nothing; the DEX refuses it, so a call that moves nothing
    /// adds no event to the log.
    NothingToCollect(PositionId),
    ReserveShortfall(PoolId),
    /// An amount past `u128`.
    AmountTooLarge,
    Unexpected(Box<Unexpected>),
}

impl From<PoolError> for LiquidityFailure {
    fn from(error: PoolError) -> Self {
        match error {
            PoolError::PoolNotInitialized(pool) => Self::PoolNotInitialized(pool),
            PoolError::PositionNotFound(position) => Self::PositionNotFound(position),
            PoolError::InvalidTicks(invalid) => invalid.into(),
            PoolError::ZeroLiquidity => Self::ZeroLiquidity,
            PoolError::Tick(TickError::TickLiquidityOverflow { tick }) => {
                Self::TickLiquidityOverflow { tick }
            }
            PoolError::ReserveShortfall(pool) => Self::ReserveShortfall(pool),
            PoolError::AmountOverflow | PoolError::ReserveOverflow(_) => Self::AmountTooLarge,
            PoolError::Overlay(error) => error.into(),
            error => Self::Unexpected(Box::new(Unexpected::Pool(error))),
        }
    }
}

impl From<InvalidTicks> for LiquidityFailure {
    fn from(invalid: InvalidTicks) -> Self {
        match invalid {
            InvalidTicks::TicksMisordered {
                tick_lower,
                tick_upper,
            } => Self::TicksMisordered {
                tick_lower,
                tick_upper,
            },
            InvalidTicks::TickLowerOutOfBounds { tick_lower } => {
                Self::TickLowerOutOfBounds { tick_lower }
            }
            InvalidTicks::TickUpperOutOfBounds { tick_upper } => {
                Self::TickUpperOutOfBounds { tick_upper }
            }
            InvalidTicks::TickMisaligned { tick, tick_spacing } => {
                Self::TickMisaligned { tick, tick_spacing }
            }
        }
    }
}

impl From<OverlayError> for LiquidityFailure {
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

impl From<Unexpected> for LiquidityFailure {
    fn from(error: Unexpected) -> Self {
        match error {
            Unexpected::Pool(error) => error.into(),
            Unexpected::Overlay(error) => error.into(),
            error => Self::Unexpected(Box::new(error)),
        }
    }
}

impl From<MathError> for LiquidityFailure {
    fn from(error: MathError) -> Self {
        Self::Unexpected(Box::new(Unexpected::Pool(PoolError::Math(error))))
    }
}

/// Opens a position: the largest liquidity both desired amounts pay for at the current price,
/// paid from the owner's DEX balance. The position gets the next number, never reused.
/// With a wallet source the landed deposits of the desired amounts are credited to that DEX
/// balance first; the unused part goes back to the wallet when it is above the fee and nothing
/// is paused, and stays in the DEX balance otherwise. Fees the position earns stay on it until
/// collected.
pub fn open_position<S: Store>(
    ov: &mut Overlay<'_, S>,
    args: &OpenPositionArgs,
    commit: Commit,
) -> Result<LiquidityAdded, LiquidityFailure> {
    add(ov, AddRequest::Open(args), commit)
}

/// Adds liquidity to a position, as `open_position` does for a new one. Earned fees stay on
/// the position. Only accounts of the owner's principal may add.
pub fn add_liquidity<S: Store>(
    ov: &mut Overlay<'_, S>,
    args: &AddLiquidityArgs,
    commit: Commit,
) -> Result<LiquidityAdded, LiquidityFailure> {
    add(ov, AddRequest::Add(args), commit)
}

/// An open or an add.
#[derive(Clone, Copy, Debug)]
enum AddRequest<'a> {
    Open(&'a OpenPositionArgs),
    Add(&'a AddLiquidityArgs),
}

/// Where new liquidity goes.
struct Target {
    owner: Account,
    pool: PoolId,
    tick_lower: i32,
    tick_upper: i32,
    existing: Option<PositionId>,
}

fn add<S: Store>(
    ov: &mut Overlay<'_, S>,
    request: AddRequest<'_>,
    commit: Commit,
) -> Result<LiquidityAdded, LiquidityFailure> {
    let (from, source, amounts, deadline, receipts) = match request {
        AddRequest::Open(args) => (
            args.owner,
            args.source,
            args.amounts,
            args.deadline,
            args.deposits,
        ),
        AddRequest::Add(args) => (
            args.from,
            args.source,
            args.amounts,
            args.deadline,
            args.deposits,
        ),
    };
    if let Some((deadline, now)) = deadline_passed(deadline, commit.now) {
        return Err(LiquidityFailure::DeadlinePassed { deadline, now });
    }
    let deposits = (source == Source::Wallet).then_some(PauseSwitch::Deposits);
    if let Some(switch) = paused(&ov.config(), [Some(PauseSwitch::AddLiquidity), deposits]) {
        return Err(LiquidityFailure::Paused(switch));
    }
    let target = target(ov, request)?;
    let state = ov
        .pool(target.pool)
        .ok_or(LiquidityFailure::PoolNotInitialized(target.pool))?;
    if let Some(token) = paused_token(ov, &[state.token0, state.token1])? {
        return Err(LiquidityFailure::TokenPaused(token));
    }
    if target.existing.is_none() {
        pool::check_ticks(target.tick_lower, target.tick_upper, state.tick_spacing)
            .map_err(LiquidityFailure::from)?;
    }
    let liquidity = liquidity_for(&state, &target, &amounts)?;
    if liquidity == 0 {
        return Err(LiquidityFailure::ZeroLiquidity);
    }
    // A change of liquidity is signed: liquidity past `i128::MAX` cannot enter a pool.
    let delta = i128::try_from(liquidity).map_err(|_| LiquidityFailure::AmountTooLarge)?;
    let (position, result) = match target.existing {
        Some(id) => (id, pool::modify_liquidity(ov, id, delta)?),
        None => pool::open_position(
            ov,
            target.owner,
            target.pool,
            target.tick_lower,
            target.tick_upper,
            delta,
        )?,
    };
    let amount0 = paid_in(result.amount0)?;
    let amount1 = paid_in(result.amount1)?;
    if amount0 < amounts.amount0_min || amount1 < amounts.amount1_min {
        return Err(LiquidityFailure::PriceSlippageCheck {
            amount0,
            amount1,
            amount0_min: amounts.amount0_min,
            amount1_min: amounts.amount1_min,
        });
    }
    credit_wallet_deposits(ov, &state, from, source, &amounts, receipts)?;
    ov.sub_balance(&from, state.token0, amount0)?;
    ov.sub_balance(&from, state.token1, amount1)?;
    let mut returned = Vec::new();
    if source == Source::Wallet {
        let unused = [
            (state.token0, amounts.amount0_desired, amount0),
            (state.token1, amounts.amount1_desired, amount1),
        ];
        for (token, desired, used) in unused {
            let unused = desired.checked_sub(used).ok_or(MathError::Overflow)?;
            if unused > 0 {
                let purpose = Purpose::AddLiquidity;
                returned.push(send_back(ov, from, token, unused, purpose, commit)?);
            }
        }
    }
    let after = ov
        .position(position)
        .ok_or(LiquidityFailure::PositionNotFound(position))?;
    Ok(LiquidityAdded {
        position,
        opened: target.existing.is_none(),
        owner: target.owner,
        from,
        source,
        pool: target.pool,
        tick_lower: target.tick_lower,
        tick_upper: target.tick_upper,
        liquidity_added: liquidity,
        liquidity_after: after.liquidity,
        amount0,
        amount1,
        fees_owed0: after.tokens_owed0,
        fees_owed1: after.tokens_owed1,
        minimums: Minimums {
            amount0: amounts.amount0_min,
            amount1: amounts.amount1_min,
        },
        returned,
        deposits: receipts.into_iter().flatten().collect(),
        desired: DesiredAmounts {
            amount0: amounts.amount0_desired,
            amount1: amounts.amount1_desired,
        },
    })
}

/// Credits the landed deposits of a wallet source to `from`, after checking that they pay
/// for exactly this add: per pool token, the desired amount from `from`, none for a zero
/// amount. A DEX balance source takes none.
fn credit_wallet_deposits<S: Store>(
    ov: &mut Overlay<'_, S>,
    state: &PoolState,
    from: Account,
    source: Source,
    amounts: &LiquidityAmounts,
    deposits: [Option<DepositReceipt>; 2],
) -> Result<(), LiquidityFailure> {
    let desired = [
        (state.token0, amounts.amount0_desired),
        (state.token1, amounts.amount1_desired),
    ];
    for ((token, desired), deposit) in desired.into_iter().zip(deposits) {
        match (source, deposit) {
            (Source::DexBalance, None) => {}
            (Source::Wallet, None) if desired == 0 => {}
            (Source::Wallet, Some(deposit))
                if deposit.token == token && deposit.from == from && deposit.amount == desired =>
            {
                credit(ov, &deposit)?;
            }
            _ => {
                let mismatch = Box::new(Unexpected::DepositMismatch);
                return Err(LiquidityFailure::Unexpected(mismatch));
            }
        }
    }
    Ok(())
}

/// The position the liquidity goes to: a new one, or an existing one the caller owns.
fn target<S: Store>(store: &S, request: AddRequest<'_>) -> Result<Target, LiquidityFailure> {
    match request {
        AddRequest::Open(args) => Ok(Target {
            owner: args.owner,
            pool: args.pool,
            tick_lower: args.tick_lower,
            tick_upper: args.tick_upper,
            existing: None,
        }),
        AddRequest::Add(args) => {
            let held = owned(store, args.from.owner, args.position)?;
            Ok(Target {
                owner: held.owner,
                pool: held.pool,
                tick_lower: held.tick_lower,
                tick_upper: held.tick_upper,
                existing: Some(args.position),
            })
        }
    }
}

/// The position, if `caller` owns it.
fn owned<S: Store>(
    store: &S,
    caller: Principal,
    position: PositionId,
) -> Result<PositionState, LiquidityFailure> {
    let held = store
        .position(position)
        .ok_or(LiquidityFailure::PositionNotFound(position))?;
    if !owns(&held.owner, caller) {
        return Err(LiquidityFailure::NotOwner {
            position,
            owner: held.owner,
        });
    }
    Ok(held)
}

/// The largest liquidity both desired amounts pay for at the pool's price (v3-periphery's
/// formula).
fn liquidity_for(
    state: &PoolState,
    target: &Target,
    amounts: &LiquidityAmounts,
) -> Result<u128, LiquidityFailure> {
    let price = to_u160(state.sqrt_price_x96)?;
    let lower = get_sqrt_price_at_tick(target.tick_lower)?;
    let upper = get_sqrt_price_at_tick(target.tick_upper)?;
    let amount0 = U256::from(amounts.amount0_desired);
    let amount1 = U256::from(amounts.amount1_desired);
    get_liquidity_for_amounts(price, lower, upper, amount0, amount1).map_err(liquidity_math_failure)
}

/// A liquidity math error as a failure. Liquidity past `u128` means the desired amounts are
/// too large; the other errors cannot happen on a valid range, so they are unexpected.
pub(super) fn liquidity_math_failure(error: MathError) -> LiquidityFailure {
    match error {
        MathError::LiquidityTooLarge => LiquidityFailure::AmountTooLarge,
        error => error.into(),
    }
}

/// An amount an add paid into the pool; adding never takes tokens out.
fn paid_in(amount: i128) -> Result<u128, LiquidityFailure> {
    Ok(u128::try_from(amount).map_err(|_| MathError::CastOverflow)?)
}

/// Removes liquidity and pays the principal and every unclaimed fee to the destination: a
/// DEX balance credit, or a withdrawal to the wallet when the token's total is above its fee
/// (the wallet gets the total minus the fee); a total at or below the fee goes to the owner's
/// DEX balance.
/// The minimums count what lands per token: the whole total in a DEX balance, the total
/// minus the fee in a wallet. A position left with no liquidity is deleted; its number is
/// never used again.
pub fn remove_liquidity<S: Store>(
    ov: &mut Overlay<'_, S>,
    args: &RemoveLiquidityArgs,
    commit: Commit,
) -> Result<LiquidityRemoved, LiquidityFailure> {
    if let Some((deadline, now)) = deadline_passed(args.deadline, commit.now) {
        return Err(LiquidityFailure::DeadlinePassed { deadline, now });
    }
    let (held, state) = delivery_checks(ov, args.caller, args.position, args.to)?;
    let liquidity = match args.liquidity {
        None => held.liquidity,
        Some(0) => return Err(LiquidityFailure::AmountZero),
        Some(liquidity) => liquidity,
    };
    let above_owned = LiquidityFailure::LiquidityAboveOwned {
        owned: held.liquidity,
    };
    if liquidity > held.liquidity {
        return Err(above_owned);
    }
    let delta = i128::try_from(liquidity)
        .ok()
        .and_then(i128::checked_neg)
        .ok_or(above_owned)?;
    let result = pool::modify_liquidity(ov, args.position, delta)?;
    let (amount0, amount1) = (result.amount0.unsigned_abs(), result.amount1.unsigned_abs());
    let (fees0, fees1) = pool::take_owed(ov, args.position)?;
    let after = ov
        .position(args.position)
        .ok_or(LiquidityFailure::PositionNotFound(args.position))?;
    let closed = after.liquidity == 0;
    if closed {
        ov.set_position(args.position, None);
    }
    let totals = [total(amount0, fees0)?, total(amount1, fees1)?];
    let plans = plan(ov, &state, args.to, held.owner, totals)?;
    let landed = [plans[0].landed(), plans[1].landed()];
    if landed[0] < args.amount0_min || landed[1] < args.amount1_min {
        return Err(LiquidityFailure::PriceSlippageCheck {
            amount0: landed[0],
            amount1: landed[1],
            amount0_min: args.amount0_min,
            amount1_min: args.amount1_min,
        });
    }
    let purpose = Purpose::RemoveLiquidity;
    let deliveries = deliver(ov, &state, plans, held.owner, purpose, commit)?;
    Ok(LiquidityRemoved {
        position: args.position,
        owner: held.owner,
        pool: held.pool,
        tick_lower: held.tick_lower,
        tick_upper: held.tick_upper,
        liquidity_removed: liquidity,
        liquidity_after: after.liquidity,
        closed,
        amount0,
        amount1,
        fees0,
        fees1,
        minimums: Minimums {
            amount0: args.amount0_min,
            amount1: args.amount1_min,
        },
        deliveries,
    })
}

/// Pays every unclaimed fee of a position to the destination, as `remove_liquidity` pays.
/// Refuses with `NothingToCollect` when no fee is owed once the fees are brought up to date.
pub fn collect_fees<S: Store>(
    ov: &mut Overlay<'_, S>,
    args: &CollectFeesArgs,
    commit: Commit,
) -> Result<FeesCollected, LiquidityFailure> {
    let (held, state) = delivery_checks(ov, args.caller, args.position, args.to)?;
    pool::modify_liquidity(ov, args.position, 0)?;
    let (fees0, fees1) = pool::take_owed(ov, args.position)?;
    if fees0 == 0 && fees1 == 0 {
        return Err(LiquidityFailure::NothingToCollect(args.position));
    }
    let plans = plan(ov, &state, args.to, held.owner, [fees0, fees1])?;
    let purpose = Purpose::CollectFees;
    let deliveries = deliver(ov, &state, plans, held.owner, purpose, commit)?;
    Ok(FeesCollected {
        position: args.position,
        owner: held.owner,
        pool: held.pool,
        tick_lower: held.tick_lower,
        tick_upper: held.tick_upper,
        fees0,
        fees1,
        deliveries,
    })
}

/// The checks before a position's tokens are delivered: removing is on (withdrawals too for
/// a wallet), the caller owns the position, and neither pool token is paused.
fn delivery_checks<S: Store>(
    store: &S,
    caller: Principal,
    position: PositionId,
    to: Destination,
) -> Result<(PositionState, PoolState), LiquidityFailure> {
    let withdrawals = matches!(to, Destination::Wallet(_)).then_some(PauseSwitch::Withdrawals);
    if let Some(switch) = paused(
        &store.config(),
        [Some(PauseSwitch::RemoveLiquidity), withdrawals],
    ) {
        return Err(LiquidityFailure::Paused(switch));
    }
    let held = owned(store, caller, position)?;
    let state = store
        .pool(held.pool)
        .ok_or(LiquidityFailure::PoolNotInitialized(held.pool))?;
    if let Some(token) = paused_token(store, &[state.token0, state.token1])? {
        return Err(LiquidityFailure::TokenPaused(token));
    }
    Ok((held, state))
}

fn total(principal: u128, fees: u128) -> Result<u128, LiquidityFailure> {
    principal
        .checked_add(fees)
        .ok_or(LiquidityFailure::AmountTooLarge)
}

/// How one token's total lands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Landing {
    Nothing,
    Credit {
        account: Account,
        amount: u128,
    },
    /// A withdrawal to the wallet `to`: it receives `amounts.amount`, and the books pay
    /// `amount + fee`.
    Wallet {
        to: Account,
        amounts: WithdrawalAmounts,
    },
}

impl Landing {
    /// What arrives: a credit in full, a withdrawal's amount.
    fn landed(&self) -> u128 {
        match self {
            Self::Nothing => 0,
            Self::Credit { amount, .. } => *amount,
            Self::Wallet { amounts, .. } => amounts.amount,
        }
    }
}

/// How each token's total lands at `to`: a withdrawal to the wallet when above the token's
/// fee, the owner's DEX balance otherwise.
fn plan<S: Store>(
    store: &S,
    state: &PoolState,
    to: Destination,
    owner: Account,
    totals: [u128; 2],
) -> Result<[Landing; 2], LiquidityFailure> {
    let fees = [
        token(store, state.token0)?.fee,
        token(store, state.token1)?.fee,
    ];
    let landing = |total: u128, fee: u128| match to {
        _ if total == 0 => Landing::Nothing,
        Destination::DexBalance(account) => Landing::Credit {
            account,
            amount: total,
        },
        Destination::Wallet(wallet) if total > fee => Landing::Wallet {
            to: wallet,
            amounts: WithdrawalAmounts {
                amount: total.saturating_sub(fee),
                fee,
            },
        },
        Destination::Wallet(_) => Landing::Credit {
            account: owner,
            amount: total,
        },
    };
    Ok([landing(totals[0], fees[0]), landing(totals[1], fees[1])])
}

/// Writes the planned landings; a withdrawal's owner is the position's owner, and its
/// purpose is the call's.
fn deliver<S: Store>(
    ov: &mut Overlay<'_, S>,
    state: &PoolState,
    plans: [Landing; 2],
    owner: Account,
    purpose: Purpose,
    commit: Commit,
) -> Result<Vec<Delivery>, LiquidityFailure> {
    let mut deliveries = Vec::new();
    for (token, landing) in [(state.token0, plans[0]), (state.token1, plans[1])] {
        match landing {
            Landing::Nothing => {}
            Landing::Credit { account, amount } => {
                ov.add_balance(&account, token, amount)?;
                deliveries.push(Delivery::DexBalance {
                    account,
                    token,
                    amount,
                });
            }
            Landing::Wallet { to, amounts } => {
                let delivery = withdraw_to_wallet(ov, token, to, owner, amounts, purpose, commit)?;
                deliveries.push(delivery);
            }
        }
    }
    Ok(deliveries)
}

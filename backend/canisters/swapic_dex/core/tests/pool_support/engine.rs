//! One pool driven the way Uniswap v3's tests drive their test pool: mint and burn exact
//! liquidity per owner and range, poke, collect, and swap with a price limit, straight on the
//! engine. Every call commits through an overlay; a failed call writes nothing.

use std::collections::BTreeMap;

use alloy_primitives::{aliases::U160, U256};
use swapic_dex_core::invariants::{self, Violation};
use swapic_dex_core::ops::{self, Commit, CreatePoolArgs, CreatePoolFailure};
use swapic_dex_core::pool::{self, HopOutcome, ModifyResult, PoolError, StepBudget, SwapAmount};
use swapic_dex_core::store::{apply, MemStore, Overlay, Store};
use swapic_dex_core::types::{
    Account, Config, EventId, Fee, FeeTier, Limits, PoolId, PoolState, PositionId, PositionState,
    TickInfo, TickSpacing,
};

use super::{ledger, token_info, START};

/// Steps for one engine swap: more than any test needs, so only budget tests run out.
pub const BUDGET: u32 = 1_000_000;

pub struct Engine {
    pub store: MemStore,
    pub pool: PoolId,
    /// The protocol share of swaps: `1 / divisor` of each step's fee, 0 for none.
    pub divisor: u8,
    positions: BTreeMap<(Account, i32, i32), PositionId>,
}

impl Engine {
    /// Two approved tokens, one fee tier and one pool at `sqrt_price_x96`.
    pub fn new(fee: u32, tick_spacing: i32, sqrt_price_x96: U256) -> Self {
        Self::try_new(fee, tick_spacing, sqrt_price_x96).unwrap()
    }

    pub fn try_new(
        fee: u32,
        tick_spacing: i32,
        sqrt_price_x96: U256,
    ) -> Result<Self, CreatePoolFailure> {
        let mut store = MemStore::default();
        let mut ov = Overlay::new(&store);
        ov.set_config(Config {
            fee_tiers: vec![FeeTier {
                fee: Fee::new(fee).unwrap(),
                tick_spacing: TickSpacing::new(tick_spacing).unwrap(),
            }],
            limits: Limits {
                max_swap_steps: BUDGET,
                ..Limits::default()
            },
            ..Config::default()
        });
        for index in 1..=2 {
            let id = ov.alloc_token_id().unwrap();
            ov.set_token(id, token_info(ledger(index), 0));
        }
        let args = CreatePoolArgs {
            token0: ledger(1),
            token1: ledger(2),
            fee,
            sqrt_price_x96,
        };
        let commit = Commit {
            now: START,
            event: EventId(0),
        };
        let created = ops::create_pool(&mut ov, &args, commit)?;
        let changes = ov.into_changes();
        apply(&mut store, &changes).unwrap();
        Ok(Self {
            store,
            pool: created.pool,
            divisor: 0,
            positions: BTreeMap::new(),
        })
    }

    /// Runs `write` on an overlay and applies its rows when it succeeds.
    pub fn run<T>(
        &mut self,
        write: impl FnOnce(&mut Overlay<'_, MemStore>) -> Result<T, PoolError>,
    ) -> Result<T, PoolError> {
        let mut ov = Overlay::new(&self.store);
        let out = write(&mut ov)?;
        let changes = ov.into_changes();
        apply(&mut self.store, &changes).unwrap();
        Ok(out)
    }

    pub fn state(&self) -> PoolState {
        self.store.pool(self.pool).unwrap()
    }

    pub fn tick(&self, tick: i32) -> Option<TickInfo> {
        self.store.tick(self.pool, tick)
    }

    /// The `liquidity_gross` of a tick, zero when it has no row.
    pub fn liquidity_gross(&self, tick: i32) -> u128 {
        self.tick(tick).map_or(0, |info| info.liquidity_gross)
    }

    pub fn id(&self, owner: Account, lower: i32, upper: i32) -> Option<PositionId> {
        self.positions.get(&(owner, lower, upper)).copied()
    }

    pub fn position(&self, owner: Account, lower: i32, upper: i32) -> Option<PositionState> {
        self.id(owner, lower, upper)
            .and_then(|id| self.store.position(id))
    }

    pub fn reserves(&self) -> (u128, u128) {
        let state = self.state();
        (state.reserve0, state.reserve1)
    }

    pub fn protocol_fees(&self) -> (u128, u128) {
        let state = self.state();
        (
            self.store.protocol_fees(state.token0),
            self.store.protocol_fees(state.token1),
        )
    }

    pub fn max_liquidity_per_tick(&self) -> u128 {
        swapic_dex_core::tick::max_liquidity_per_tick(self.state().tick_spacing.get()).unwrap()
    }

    /// v3's `mint`: adds `liquidity` to the owner's position on the range, opening it the
    /// first time. Returns what the pool took in.
    pub fn mint(
        &mut self,
        owner: Account,
        lower: i32,
        upper: i32,
        liquidity: u128,
    ) -> Result<(u128, u128), PoolError> {
        let delta = i128::try_from(liquidity).unwrap();
        let existing = self.id(owner, lower, upper);
        let pool = self.pool;
        let (id, result) = self.run(|ov| match existing {
            Some(id) => Ok((id, pool::modify_liquidity(ov, id, delta)?)),
            None => pool::open_position(ov, owner, pool, lower, upper, delta),
        })?;
        self.positions.insert((owner, lower, upper), id);
        Ok(paid(result))
    }

    /// v3's `burn`: takes `liquidity` out of the owner's position. Returns the principal the
    /// pool paid out (v3 adds it to the owed amounts until `collect`).
    pub fn burn(
        &mut self,
        owner: Account,
        lower: i32,
        upper: i32,
        liquidity: u128,
    ) -> Result<(u128, u128), PoolError> {
        let id = self.id(owner, lower, upper).unwrap_or(PositionId(u64::MAX));
        let delta = -i128::try_from(liquidity).unwrap();
        let result = self.run(|ov| pool::modify_liquidity(ov, id, delta))?;
        Ok((result.amount0.unsigned_abs(), result.amount1.unsigned_abs()))
    }

    /// v3's `burn` of zero: books the fees earned so far as owed.
    pub fn poke(&mut self, owner: Account, lower: i32, upper: i32) -> Result<(), PoolError> {
        self.burn(owner, lower, upper, 0).map(|_| ())
    }

    /// v3's `collect` of everything owed.
    pub fn collect(
        &mut self,
        owner: Account,
        lower: i32,
        upper: i32,
    ) -> Result<(u128, u128), PoolError> {
        let id = self.id(owner, lower, upper).unwrap_or(PositionId(u64::MAX));
        self.run(|ov| pool::take_owed(ov, id))
    }

    pub fn swap(
        &mut self,
        zero_for_one: bool,
        amount: SwapAmount,
        limit: Option<U160>,
    ) -> Result<HopOutcome, PoolError> {
        let (pool, divisor) = (self.pool, self.divisor);
        let mut budget = StepBudget::new(BUDGET);
        self.run(|ov| pool::swap(ov, pool, zero_for_one, amount, limit, divisor, &mut budget))
    }

    /// The swap's outcome without writing anything.
    pub fn simulate(
        &self,
        zero_for_one: bool,
        amount: SwapAmount,
        limit: Option<U160>,
    ) -> Result<HopOutcome, PoolError> {
        let mut ov = Overlay::new(&self.store);
        let mut budget = StepBudget::new(BUDGET);
        pool::swap(
            &mut ov,
            self.pool,
            zero_for_one,
            amount,
            limit,
            self.divisor,
            &mut budget,
        )
    }

    pub fn swap_exact0_for1(&mut self, amount: u128) -> HopOutcome {
        self.swap(true, SwapAmount::ExactIn(amount), None).unwrap()
    }

    pub fn swap_exact1_for0(&mut self, amount: u128) -> HopOutcome {
        self.swap(false, SwapAmount::ExactIn(amount), None).unwrap()
    }

    pub fn swap0_for_exact1(&mut self, amount: u128) -> HopOutcome {
        self.swap(true, SwapAmount::ExactOut(amount), None).unwrap()
    }

    pub fn swap1_for_exact0(&mut self, amount: u128) -> HopOutcome {
        self.swap(false, SwapAmount::ExactOut(amount), None)
            .unwrap()
    }

    /// v3's `swapToLowerPrice`: as much input as it takes to reach `price`.
    pub fn swap_to_lower_price(&mut self, price: U160) -> HopOutcome {
        self.swap(true, SwapAmount::ExactIn(u128::MAX), Some(price))
            .unwrap()
    }

    pub fn swap_to_higher_price(&mut self, price: U160) -> HopOutcome {
        self.swap(false, SwapAmount::ExactIn(u128::MAX), Some(price))
            .unwrap()
    }

    /// v3's test hooks `setFeeGrowthGlobal0X128` and `setFeeGrowthGlobal1X128`.
    pub fn set_fee_growth(&mut self, token0: Option<U256>, token1: Option<U256>) {
        let pool = self.pool;
        let state = self.state();
        self.run(|ov| {
            ov.set_pool(
                pool,
                PoolState {
                    fee_growth_global0_x128: token0.unwrap_or(state.fee_growth_global0_x128),
                    fee_growth_global1_x128: token1.unwrap_or(state.fee_growth_global1_x128),
                    ..state
                },
            );
            Ok(())
        })
        .unwrap();
    }

    /// Every invariant of the store. The engine keeps a position at zero liquidity, as v3
    /// does; only the operations delete it, so that one rule is left out here.
    pub fn check(&self) {
        assert_eq!(invariants::check(&self.store), Vec::new());
        let pools: Vec<Violation> = invariants::check_pools(&self.store)
            .into_iter()
            .filter(|violation| !matches!(violation, Violation::PositionWithoutLiquidity { .. }))
            .collect();
        assert_eq!(pools, Vec::new());
    }
}

/// What an add paid in.
pub fn paid(result: ModifyResult) -> (u128, u128) {
    (
        u128::try_from(result.amount0).unwrap(),
        u128::try_from(result.amount1).unwrap(),
    )
}

//! Differential test against Uniswap v4's Pool library: 300 seeded scenarios
//! (`tests/fixtures/pool/v4_pool.json`, from the oracle repository's `tools/pool_oracle.py`),
//! each one pool and 32 steps of liquidity changes by three owners with two salts each, and
//! swaps with random amounts and price limits. Every step must give v4's amounts and fees, or
//! fail where v4 fails, and leave the same state: the pool, the position and its two ticks
//! (compared through the digest v4's state gave).
//!
//! A v4 salt is one of our numbered positions: the first add of an (owner, salt, range) opens
//! a position, later changes modify it. v4 pays a position's fees at every change; the engine
//! reports the same amounts as `fees_earned` and books them as owed.
//!
//! Known differences, checked as such:
//! - A change of a position we never opened fails here with `PositionNotFound`; v4 fails it
//!   with `CannotUpdateEmptyPosition`, `SafeCastOverflow` (liquidity below zero) or a tick
//!   range error, whichever it checks first.
//! - Swap amounts are `u128` here and `int128` in v4: v4's `SafeCastOverflow` may be a success
//!   here, with an amount of at least 2^127. The test then undoes the swap, so the rest of the
//!   scenario runs on the state v4 kept.
//! - A swap of zero: v4's Pool library returns zero amounts, the engine refuses it with
//!   `SwapAmountCannotBeZero` as v4's manager does before the library runs. Neither changes
//!   the state.

mod pool_support;

use std::collections::BTreeMap;

use alloy_primitives::{aliases::U160, U256};
use pool_support::account;
use pool_support::engine::Engine;
use serde_json::Value;
use sha2::{Digest, Sha256};
use swapic_dex_core::pool::{self, InvalidTicks, ModifyResult, PoolError, SwapAmount};
use swapic_dex_core::position::PositionError;
use swapic_dex_core::store::Store;
use swapic_dex_core::tick::TickError;
use swapic_dex_core::types::{PositionId, TickInfo};

const FIXTURE: &str = include_str!("fixtures/pool/v4_pool.json");

/// A fixture number: hex with a leading '-' when negative.
fn number(text: &str) -> (bool, U256) {
    let (negative, digits) = text
        .strip_prefix('-')
        .map_or((false, text), |rest| (true, rest));
    (negative, U256::from_str_radix(digits, 16).unwrap())
}

fn signed_i128(text: &str) -> i128 {
    let (negative, magnitude) = number(text);
    let magnitude = i128::try_from(magnitude).unwrap();
    if negative {
        -magnitude
    } else {
        magnitude
    }
}

/// What v4 did: its return values, or the name of its error.
enum V4 {
    Ok(Vec<i128>),
    Err(String),
}

fn v4_result(text: &str) -> V4 {
    match text.strip_prefix('!') {
        Some(error) => V4::Err(error.to_owned()),
        None => V4::Ok(text.split(',').map(signed_i128).collect()),
    }
}

/// The v4 errors that `error` stands for.
fn same_error(v4: &str, error: &PoolError) -> bool {
    match v4 {
        "TicksMisordered" => matches!(
            error,
            PoolError::InvalidTicks(InvalidTicks::TicksMisordered { .. })
        ),
        "TickLowerOutOfBounds" => matches!(
            error,
            PoolError::InvalidTicks(InvalidTicks::TickLowerOutOfBounds { .. })
        ),
        "TickUpperOutOfBounds" => matches!(
            error,
            PoolError::InvalidTicks(InvalidTicks::TickUpperOutOfBounds { .. })
        ),
        "TickMisaligned" => matches!(
            error,
            PoolError::InvalidTicks(InvalidTicks::TickMisaligned { .. })
        ),
        "TickLiquidityOverflow" => {
            matches!(
                error,
                PoolError::Tick(TickError::TickLiquidityOverflow { .. })
            )
        }
        "CannotUpdateEmptyPosition" => matches!(error, PoolError::PositionNotFound(_)),
        "SafeCastOverflow" => matches!(
            error,
            PoolError::AmountOverflow
                | PoolError::ReserveOverflow(_)
                | PoolError::Tick(TickError::LiquidityGross { .. })
                | PoolError::Tick(TickError::LiquidityNetOverflow { .. })
                | PoolError::Position(PositionError::Liquidity(_))
        ),
        "PriceLimitAlreadyExceeded" => {
            matches!(error, PoolError::PriceLimitAlreadyExceeded { .. })
        }
        "PriceLimitOutOfBounds" => matches!(error, PoolError::PriceLimitOutOfBounds { .. }),
        _ => false,
    }
}

fn tick_text(info: Option<TickInfo>) -> String {
    let info = info.unwrap_or(TickInfo {
        liquidity_gross: 0,
        liquidity_net: 0,
        fee_growth_outside0_x128: U256::ZERO,
        fee_growth_outside1_x128: U256::ZERO,
    });
    format!(
        "{} {} {} {}",
        info.liquidity_gross,
        info.liquidity_net,
        info.fee_growth_outside0_x128,
        info.fee_growth_outside1_x128
    )
}

/// The digest of the oracle: the first 16 hex digits of the SHA-256 of the state text.
fn digest(parts: &[String]) -> String {
    let hash = Sha256::digest(parts.join(" | ").as_bytes());
    hash.iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

struct Run {
    engine: Engine,
    positions: BTreeMap<(u8, u8, i32, i32), PositionId>,
}

impl Run {
    fn pool_text(&self) -> String {
        let state = self.engine.state();
        format!(
            "{} {} {} {} {}",
            state.sqrt_price_x96,
            state.tick,
            state.liquidity,
            state.fee_growth_global0_x128,
            state.fee_growth_global1_x128
        )
    }

    fn modify(&mut self, key: (u8, u8, i32, i32), delta: i128) -> Result<ModifyResult, PoolError> {
        let (owner, _, lower, upper) = key;
        let pool = self.engine.pool;
        match self.positions.get(&key).copied() {
            Some(id) => self.engine.run(|ov| pool::modify_liquidity(ov, id, delta)),
            None if delta > 0 => {
                let (id, result) = self
                    .engine
                    .run(|ov| pool::open_position(ov, account(owner), pool, lower, upper, delta))?;
                self.positions.insert(key, id);
                Ok(result)
            }
            None => Err(PoolError::PositionNotFound(PositionId(u64::MAX))),
        }
    }

    fn modify_step(&mut self, action: &[&str], v4: V4, name: &str) -> Vec<String> {
        let owner: u8 = action[1].parse().unwrap();
        let salt: u8 = action[2].parse().unwrap();
        let lower: i32 = action[3].parse().unwrap();
        let upper: i32 = action[4].parse().unwrap();
        let delta = signed_i128(action[5]);
        let key = (owner, salt, lower, upper);
        let opened = self.positions.contains_key(&key);
        match (self.modify(key, delta), v4) {
            (Ok(result), V4::Ok(values)) => {
                let ours = [
                    -result.amount0,
                    -result.amount1,
                    i128::try_from(result.fees_earned0).unwrap(),
                    i128::try_from(result.fees_earned1).unwrap(),
                ];
                assert_eq!(ours.to_vec(), values, "{name}");
            }
            (Err(error), V4::Err(v4)) => {
                let missing = !opened && matches!(error, PoolError::PositionNotFound(_));
                let excused = missing
                    && matches!(
                        v4.as_str(),
                        "CannotUpdateEmptyPosition"
                            | "SafeCastOverflow"
                            | "TicksMisordered"
                            | "TickLowerOutOfBounds"
                            | "TickUpperOutOfBounds"
                            | "TickMisaligned"
                    );
                assert!(
                    excused || same_error(&v4, &error),
                    "{name}: ours {error:?}, v4 {v4}"
                );
            }
            (ours, V4::Ok(values)) => panic!("{name}: ours {ours:?}, v4 {values:?}"),
            (ours, V4::Err(v4)) => panic!("{name}: ours {ours:?}, v4 {v4}"),
        }
        let position = self
            .positions
            .get(&key)
            .and_then(|id| self.engine.store.position(*id))
            .map_or("0 0 0".to_owned(), |held| {
                format!(
                    "{} {} {}",
                    held.liquidity,
                    held.fee_growth_inside0_last_x128,
                    held.fee_growth_inside1_last_x128
                )
            });
        vec![
            self.pool_text(),
            position,
            tick_text(self.engine.tick(lower)),
            tick_text(self.engine.tick(upper)),
        ]
    }

    fn swap_step(&mut self, action: &[&str], v4: V4, name: &str) -> Vec<String> {
        let zero_for_one = action[1] == "1";
        let (negative, magnitude) = number(action[2]);
        let magnitude = u128::try_from(magnitude).unwrap();
        let amount = if negative {
            SwapAmount::ExactIn(magnitude)
        } else {
            SwapAmount::ExactOut(magnitude)
        };
        let limit = U160::from(number(action[3]).1);
        let before = self.engine.store.clone();
        match (self.engine.swap(zero_for_one, amount, Some(limit)), v4) {
            (Ok(outcome), V4::Ok(values)) => {
                let paid = -i128::try_from(outcome.amount_in).unwrap();
                let got = i128::try_from(outcome.amount_out).unwrap();
                let ours = if zero_for_one {
                    [paid, got]
                } else {
                    [got, paid]
                };
                assert_eq!(ours.to_vec(), values, "{name}");
            }
            (Err(error), V4::Err(v4)) => {
                assert!(same_error(&v4, &error), "{name}: ours {error:?}, v4 {v4}");
            }
            (Err(PoolError::SwapAmountCannotBeZero), V4::Ok(values)) if magnitude == 0 => {
                assert_eq!(values, [0, 0], "{name}");
            }
            (Ok(outcome), V4::Err(v4)) => {
                let wide = 1u128 << 127;
                assert!(
                    v4 == "SafeCastOverflow"
                        && (outcome.amount_in >= wide || outcome.amount_out >= wide),
                    "{name}: ours {outcome:?}, v4 {v4}"
                );
                self.engine.store = before;
            }
            (Err(error), V4::Ok(values)) => panic!("{name}: ours {error:?}, v4 {values:?}"),
        }
        vec![self.pool_text()]
    }
}

fn run_scenario(index: usize, scenario: &Value) -> usize {
    let fee = u32::try_from(scenario["fee"].as_u64().unwrap()).unwrap();
    let spacing = i32::try_from(scenario["spacing"].as_i64().unwrap()).unwrap();
    let price = number(scenario["price"].as_str().unwrap()).1;
    let engine = Engine::new(fee, spacing, price);
    let tick = scenario["tick"].as_str().unwrap();
    assert_eq!(
        engine.state().tick,
        i32::try_from(signed_i128(tick)).unwrap(),
        "scenario {index}"
    );
    let mut run = Run {
        engine,
        positions: BTreeMap::new(),
    };
    let steps = scenario["steps"].as_array().unwrap();
    for (number, step) in steps.iter().enumerate() {
        let name = format!("scenario {index} step {number}: {}", step.as_str().unwrap());
        let mut parts = step.as_str().unwrap().split('|');
        let action: Vec<&str> = parts.next().unwrap().split(' ').collect();
        let v4 = v4_result(parts.next().unwrap());
        let expected = parts.next().unwrap();
        let state = match action[0] {
            "m" => run.modify_step(&action, v4, &name),
            "s" => run.swap_step(&action, v4, &name),
            other => panic!("{name}: unknown action {other}"),
        };
        assert_eq!(digest(&state), expected, "{name}: state {state:?}");
    }
    run.engine.check();
    steps.len()
}

#[test]
fn every_scenario_matches_the_v4_pool_library() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let scenarios = fixture["scenarios"].as_array().unwrap();
    assert_eq!(scenarios.len(), 300);
    let steps: usize = scenarios
        .iter()
        .enumerate()
        .map(|(index, scenario)| run_scenario(index, scenario))
        .sum();
    assert_eq!(steps, 300 * 32);
}

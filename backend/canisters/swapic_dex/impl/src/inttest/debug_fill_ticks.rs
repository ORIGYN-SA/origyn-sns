use std::collections::BTreeMap;

use alloy_primitives::U256;
use candid::{CandidType, Deserialize};
use ic_cdk::update;
use swapic_dex_core::math::tick_math::MAX_TICK;
use swapic_dex_core::store::{Store, StoreMut};
use swapic_dex_core::tick_bitmap::position;
use swapic_dex_core::types::{PoolId, TickInfo};

use crate::state::mutate_state;

/// Tick rows to write straight into the stored maps, or to take out again.
#[derive(CandidType, Deserialize, Clone, Debug)]
pub struct DebugFillTicksArgs {
    /// A pool id no pool has: the rows belong to no pool, so no call reads them.
    pub pool: u32,
    /// At least zero.
    pub first_tick: i32,
    pub count: u32,
    /// Takes the rows out and clears their bits instead.
    pub remove: bool,
}

/// Writes `count` tick rows of a pool that does not exist, from `first_tick` up with spacing
/// 1, and sets their bits; returns `count`. A test fills the tick map with them to measure
/// what a crowded map costs a swap. It writes no event, so the test takes the rows out again
/// before the state is compared with the log.
#[update(hidden = true, guard = "crate::guards::caller_is_sns_governance")]
fn debug_fill_ticks(args: DebugFillTicksArgs) -> Result<u64, String> {
    let pool = PoolId(args.pool);
    let row = TickInfo {
        liquidity_gross: 1,
        liquidity_net: 1,
        fee_growth_outside0_x128: U256::MAX,
        fee_growth_outside1_x128: U256::MAX,
    };
    let info = (!args.remove).then_some(row);
    let last = u32::try_from(args.first_tick)
        .ok()
        .and_then(|first| first.checked_add(args.count))
        .filter(|end| i64::from(*end) <= i64::from(MAX_TICK))
        .ok_or("the ticks are not between zero and the largest tick")?;
    mutate_state(|state| {
        if state.store.pool(pool).is_some() {
            return Err(format!("pool {} exists", args.pool));
        }
        let mut words = BTreeMap::new();
        for tick in args.first_tick..last.cast_signed() {
            let (word, bit) = position(tick).ok_or("the tick has no bit")?;
            let value: &mut U256 = words
                .entry(word)
                .or_insert_with(|| state.store.bitmap_word(pool, word));
            value.set_bit(usize::from(bit), !args.remove);
            state.store.write_tick(pool, tick, info);
        }
        for (word, value) in words {
            state.store.write_word(pool, word, value);
        }
        Ok(u64::from(args.count))
    })
}

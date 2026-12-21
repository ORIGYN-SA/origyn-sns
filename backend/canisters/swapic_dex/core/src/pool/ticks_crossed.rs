//! Initialized ticks a swap crossed, after v3-periphery `PoolTicksCounter`.

use alloy_primitives::U256;

use crate::math::shr;
use crate::tick_bitmap::{position, TickBitmapError};

/// The initialized ticks a swap from `tick_before` to `tick_after` crossed, counted as
/// v3-periphery's `PoolTicksCounter.countInitializedTicksCrossed` counts them for QuoterV2.
/// Reads the pool's bitmap words through `word_at`.
///
/// Uniswap's rules, kept exactly. A tick maps to its bit through Solidity's `/`, which
/// rounds toward zero, so a tick between two multiples of the spacing maps to the multiple
/// nearer zero. Every set bit from the lower of the two bits to the higher counts, both
/// included. Then a swap that moved up does not count the tick it started on, and a swap
/// that moved down does not count the tick it ended on, when that tick is a multiple of the
/// spacing and initialized. Near ticks that are not multiples of the spacing the count can
/// differ by one from the ticks the swap really crossed, as in Uniswap.
pub fn count_initialized_ticks_crossed(
    tick_spacing: i32,
    tick_before: i32,
    tick_after: i32,
    mut word_at: impl FnMut(i16) -> U256,
) -> Result<u32, TickBitmapError> {
    if tick_spacing <= 0 {
        return Err(TickBitmapError::InvalidTickSpacing(tick_spacing));
    }
    let before = bit_of(tick_before, tick_spacing)?;
    let after = bit_of(tick_after, tick_spacing)?;
    let mut initialized = |tick: i32, (word, bit): (i16, u8)| {
        tick.checked_rem(tick_spacing) == Some(0) && word_at(word).bit(usize::from(bit))
    };
    let uncounted = if tick_before > tick_after {
        initialized(tick_after, after)
    } else if tick_before < tick_after {
        initialized(tick_before, before)
    } else {
        false
    };
    let (lower, higher) = if before <= after {
        (before, after)
    } else {
        (after, before)
    };
    let mut ones: usize = 0;
    // The first word counts from the lower bit up, the last word up to the higher bit.
    let mut mask = U256::MAX.wrapping_shl(usize::from(lower.1));
    for word in lower.0..=higher.0 {
        if word == higher.0 {
            mask &= shr(U256::MAX, usize::from(!higher.1));
        }
        ones = ones.saturating_add((word_at(word) & mask).count_ones());
        mask = U256::MAX;
    }
    // An uncounted tick's bit is inside the range, so the count is at least one then.
    let crossed = u32::try_from(ones).unwrap_or(u32::MAX);
    Ok(crossed.saturating_sub(u32::from(uncounted)))
}

/// The word and bit of `tick` for the count: Solidity's `/` rounds toward zero, where the
/// bitmap's own `compress` rounds down.
fn bit_of(tick: i32, tick_spacing: i32) -> Result<(i16, u8), TickBitmapError> {
    tick.checked_div(tick_spacing)
        .and_then(position)
        .ok_or(TickBitmapError::TickOutOfRange { tick, tick_spacing })
}

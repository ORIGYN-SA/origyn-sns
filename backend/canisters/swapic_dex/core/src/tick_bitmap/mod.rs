//! Tick bitmap, after Uniswap v4 `TickBitmap` (MIT).
//!
//! A pool keeps one bit per compressed tick (`tick / tick_spacing`, rounded down), 256 bits to a
//! word. A set bit means the tick holds liquidity. These functions are pure: the caller reads
//! and writes the words.
//!
//! `compress` and `position` are used by `store::apply` to keep the bitmap in step with the
//! tick rows. Keep their signatures.

use alloy_primitives::U256;

use crate::math::{bit_math, shr};

/// Why a bitmap function refused its input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TickBitmapError {
    /// The tick spacing is zero or negative. Uniswap pools always have a positive spacing.
    InvalidTickSpacing(i32),
    /// The tick is not a multiple of the spacing (Uniswap `TickMisaligned`).
    TickMisaligned { tick: i32, tick_spacing: i32 },
    /// The compressed tick or the result is outside the range a bitmap word index can address.
    TickOutOfRange { tick: i32, tick_spacing: i32 },
}

/// The tick found by `next_initialized_tick_within_one_word`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NextTick {
    /// The initialized tick, or the last tick of the word in the search direction.
    pub tick: i32,
    /// Whether `tick` holds liquidity.
    pub initialized: bool,
}

/// Floor of `tick / tick_spacing` (v4 `compress` rounds toward negative infinity).
///
/// `tick_spacing` is positive for every pool. Returns `None` for a zero or negative spacing.
pub fn compress(tick: i32, tick_spacing: i32) -> Option<i32> {
    if tick_spacing <= 0 {
        return None;
    }
    tick.checked_div_euclid(tick_spacing)
}

/// Word index and bit index of a compressed tick (v4 `position`: `tick >> 8` and `tick & 0xff`).
pub fn position(compressed: i32) -> Option<(i16, u8)> {
    let word = i16::try_from(compressed.checked_shr(8)?).ok()?;
    let bit = u8::try_from(compressed & 0xff).ok()?;
    Some((word, bit))
}

/// Word index and bit index of `tick`, which must be a multiple of `tick_spacing`: the bit
/// that v4 `flipTick` flips for it.
pub fn tick_position(tick: i32, tick_spacing: i32) -> Result<(i16, u8), TickBitmapError> {
    let compressed =
        compress(tick, tick_spacing).ok_or(TickBitmapError::InvalidTickSpacing(tick_spacing))?;
    // `compress` only fails for a spacing below one, so the remainder exists here.
    if tick.checked_rem(tick_spacing) != Some(0) {
        return Err(TickBitmapError::TickMisaligned { tick, tick_spacing });
    }
    position(compressed).ok_or(TickBitmapError::TickOutOfRange { tick, tick_spacing })
}

/// `word` with bit `bit_pos` flipped: v4 `flipTick` applied to one word.
pub fn flip_tick(word: U256, bit_pos: u8) -> U256 {
    let mut word = word;
    let index = usize::from(bit_pos);
    word.set_bit(index, !word.bit(index));
    word
}

/// The next initialized tick in the word of `tick`, searching down (`lte`, the current tick
/// included) or up (`!lte`, from the next compressed tick on), with v4's exact results.
///
/// Reads one bitmap word through `word_at`. When no bit is set in the search direction, the
/// result is the last tick of the word that way, not initialized. Near the tick range ends this
/// tick can lie beyond `MIN_TICK` or `MAX_TICK`: callers clamp it, as Uniswap does.
pub fn next_initialized_tick_within_one_word(
    tick: i32,
    tick_spacing: i32,
    lte: bool,
    word_at: impl FnOnce(i16) -> U256,
) -> Result<NextTick, TickBitmapError> {
    let out_of_range = TickBitmapError::TickOutOfRange { tick, tick_spacing };
    let mut compressed =
        compress(tick, tick_spacing).ok_or(TickBitmapError::InvalidTickSpacing(tick_spacing))?;
    if !lte {
        compressed = compressed.checked_add(1).ok_or(out_of_range)?;
    }
    let (word_pos, bit_pos) = position(compressed).ok_or(out_of_range)?;
    let word = word_at(word_pos);
    let found = if lte {
        bit_math::most_significant_bit(word & ones_at_or_below(bit_pos)).ok()
    } else {
        bit_math::least_significant_bit(word & !ones_below(bit_pos)).ok()
    };
    let edge = if lte { 0 } else { u8::MAX };
    let next = i32::from(word_pos)
        .checked_mul(256)
        .and_then(|first| first.checked_add(i32::from(found.unwrap_or(edge))))
        .and_then(|next| next.checked_mul(tick_spacing))
        .ok_or(out_of_range)?;
    Ok(NextTick {
        tick: next,
        initialized: found.is_some(),
    })
}

/// Ones at bit `bit` and every bit below it (`!bit` is `255 - bit`).
fn ones_at_or_below(bit: u8) -> U256 {
    shr(U256::MAX, usize::from(!bit))
}

/// Ones at every bit below `bit`.
fn ones_below(bit: u8) -> U256 {
    shr(ones_at_or_below(bit), 1)
}

#[cfg(test)]
mod tests;

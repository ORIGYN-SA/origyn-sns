//! Tick bitmap, after Uniswap v4 `TickBitmap` (MIT).
//!
//! `compress` and `position` are used by `store::apply` to keep the bitmap in step with the
//! tick rows. Keep their signatures.

/// Floor of `tick / tick_spacing` (v4 `compress` rounds toward negative infinity).
///
/// `tick_spacing` is positive for every pool. Returns `None` for a zero spacing.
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

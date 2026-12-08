//! Ports of v4 `TickBitmap.t.sol`, v3 `TickBitmap.spec.ts` and `TickBitmapEchidnaTest.sol`, plus
//! our own checks. The gas tests run the calls they measure and check v4's results, from the
//! oracle; gas itself does not apply.
//!
//! The Uniswap tests keep the bitmap in contract storage. Here `Bitmap` keeps the words in a
//! map and drives the pure functions the way a pool's store does.

use std::collections::BTreeMap;

use alloy_primitives::U256;
use proptest::prelude::*;

use super::*;
use crate::math::tick_math::{MAX_TICK, MAX_TICK_SPACING, MIN_TICK, MIN_TICK_SPACING};

const INT24_MIN: i32 = -(1 << 23);
const INT24_MAX: i32 = (1 << 23) - 1;
const CASES: u32 = 1_000;

#[derive(Default)]
struct Bitmap(BTreeMap<i16, U256>);

impl Bitmap {
    fn with_ticks(ticks: &[i32]) -> Self {
        let mut bitmap = Self::default();
        for &tick in ticks {
            bitmap.flip(tick);
        }
        bitmap
    }

    fn word(&self, word_pos: i16) -> U256 {
        self.0.get(&word_pos).copied().unwrap_or_default()
    }

    /// v4 `flipTick(tick, tickSpacing)`.
    fn flip_spaced(&mut self, tick: i32, tick_spacing: i32) -> Result<(), TickBitmapError> {
        let (word_pos, bit_pos) = tick_position(tick, tick_spacing)?;
        let word = flip_tick(self.word(word_pos), bit_pos);
        self.0.insert(word_pos, word);
        Ok(())
    }

    fn flip(&mut self, tick: i32) {
        self.flip_spaced(tick, 1).unwrap();
    }

    /// The v4 test helper `isInitialized(tick, tickSpacing)`: reads the bit directly.
    fn is_initialized_spaced(&self, tick: i32, tick_spacing: i32) -> bool {
        if tick % tick_spacing != 0 {
            return false;
        }
        let (word_pos, bit_pos) = position(tick / tick_spacing).unwrap();
        self.word(word_pos).bit(usize::from(bit_pos))
    }

    fn is_initialized(&self, tick: i32) -> bool {
        self.is_initialized_spaced(tick, 1)
    }

    fn next_spaced(&self, tick: i32, tick_spacing: i32, lte: bool) -> NextTick {
        next_initialized_tick_within_one_word(tick, tick_spacing, lte, |word_pos| {
            self.word(word_pos)
        })
        .unwrap()
    }

    fn next(&self, tick: i32, lte: bool) -> (i32, bool) {
        let next = self.next_spaced(tick, 1, lte);
        (next.tick, next.initialized)
    }

    /// The Echidna helper `isInitialized`: asks `next_initialized_tick_within_one_word`.
    fn is_initialized_echidna(&self, tick: i32) -> bool {
        let (next, initialized) = self.next(tick, true);
        next == tick && initialized
    }
}

/// The v4 `setUp` bitmap.
fn set_up() -> Bitmap {
    Bitmap::with_ticks(&[-10000, -200, -55, -4, 70, 78, 84, 139, 240])
}

/// The v3 `#nextInitializedTickWithinOneWord` bitmap.
fn v3_set_up() -> Bitmap {
    Bitmap::with_ticks(&[-200, -55, -4, 70, 78, 84, 139, 240, 535])
}

#[test]
fn test_is_initialized_is_false_at_first() {
    assert!(!set_up().is_initialized(1));
}

#[test]
fn test_is_initialized_is_flipped_by_flip_tick() {
    let mut bitmap = set_up();
    bitmap.flip(1);
    assert!(bitmap.is_initialized(1));
}

#[test]
fn test_is_initialized_is_flipped_back_by_flip_tick() {
    let mut bitmap = set_up();
    bitmap.flip(1);
    bitmap.flip(1);
    assert!(!bitmap.is_initialized(1));
}

#[test]
fn test_is_initialized_is_not_changed_by_another_flip_to_a_different_tick() {
    let mut bitmap = set_up();
    bitmap.flip(2);
    assert!(!bitmap.is_initialized(1));
}

#[test]
fn test_is_initialized_is_not_changed_by_another_flip_to_a_different_tick_on_another_word() {
    let mut bitmap = set_up();
    bitmap.flip(1 + 256);
    assert!(bitmap.is_initialized(257));
    assert!(!bitmap.is_initialized(1));
}

fn flips_only_the_specified_tick(mut bitmap: Bitmap) {
    bitmap.flip(-230);
    assert!(bitmap.is_initialized(-230));
    for tick in [-231, -229, -230 + 256, -230 - 256] {
        assert!(!bitmap.is_initialized(tick));
    }
    bitmap.flip(-230);
    for tick in [-230, -231, -229, -230 + 256, -230 - 256, 1] {
        assert!(!bitmap.is_initialized(tick));
    }
}

#[test]
fn test_flip_tick_flips_only_the_specified_tick() {
    flips_only_the_specified_tick(set_up());
}

fn reverts_only_itself(mut bitmap: Bitmap) {
    for tick in [-230, -259, -229, 500, -259, -229, -259] {
        bitmap.flip(tick);
    }
    assert!(bitmap.is_initialized(-259));
    assert!(!bitmap.is_initialized(-229));
}

#[test]
fn test_flip_tick_reverts_only_itself() {
    reverts_only_itself(set_up());
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_false_returns_tick_to_right_if_at_initialized_tick(
) {
    assert_eq!(set_up().next(78, false), (84, true));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_false_returns_tick_to_right_if_at_initialized_tick2(
) {
    assert_eq!(set_up().next(-55, false), (-4, true));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_false_returns_the_tick_directly_to_the_right() {
    assert_eq!(set_up().next(77, false), (78, true));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_false_returns_the_tick_directly_to_the_right2() {
    assert_eq!(set_up().next(-56, false), (-55, true));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_false_returns_the_next_words_initialized_tick_if_on_the_right_boundary(
) {
    assert_eq!(set_up().next(255, false), (511, false));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_false_returns_the_next_words_initialized_tick_if_on_the_right_boundary2(
) {
    assert_eq!(set_up().next(-257, false), (-200, true));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_false_returns_the_next_initialized_tick_from_the_next_word(
) {
    let mut bitmap = set_up();
    bitmap.flip(340);
    assert_eq!(bitmap.next(328, false), (340, true));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_false_does_not_exceed_boundary() {
    assert_eq!(set_up().next(508, false), (511, false));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_false_skips_entire_word() {
    assert_eq!(set_up().next(255, false), (511, false));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_false_skips_half_word() {
    assert_eq!(set_up().next(383, false), (511, false));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_true_returns_same_tick_if_initialized() {
    assert_eq!(set_up().next(78, true), (78, true));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_true_returns_tick_directly_to_the_left_of_input_tick_if_not_initialized(
) {
    assert_eq!(set_up().next(79, true), (78, true));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_true_will_not_exceed_the_word_boundary() {
    assert_eq!(set_up().next(258, true), (256, false));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_true_at_the_word_boundary() {
    assert_eq!(set_up().next(256, true), (256, false));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_true_word_boundary_less1next_initialized_tick_in_next_word(
) {
    assert_eq!(set_up().next(72, true), (70, true));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_true_word_boundary() {
    assert_eq!(set_up().next(-257, true), (-512, false));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_true_entire_empty_word() {
    assert_eq!(set_up().next(1023, true), (768, false));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_true_halfway_through_empty_word() {
    assert_eq!(set_up().next(900, true), (768, false));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_true_boundary_is_initialized() {
    let mut bitmap = set_up();
    bitmap.flip(329);
    assert_eq!(bitmap.next(456, true), (329, true));
}

// v3 TickBitmap.spec.ts. Its `#isInitialized` and `#flipTick` tests start from an empty bitmap.

#[test]
fn v3_is_initialized_is_false_at_first() {
    assert!(!Bitmap::default().is_initialized(1));
}

#[test]
fn v3_is_initialized_is_flipped_by_flip_tick() {
    let mut bitmap = Bitmap::default();
    bitmap.flip(1);
    assert!(bitmap.is_initialized(1));
}

#[test]
fn v3_is_initialized_is_flipped_back_by_flip_tick() {
    let mut bitmap = Bitmap::default();
    bitmap.flip(1);
    bitmap.flip(1);
    assert!(!bitmap.is_initialized(1));
}

#[test]
fn v3_is_initialized_is_not_changed_by_another_flip_to_a_different_tick() {
    let mut bitmap = Bitmap::default();
    bitmap.flip(2);
    assert!(!bitmap.is_initialized(1));
}

#[test]
fn v3_is_initialized_is_not_changed_by_another_flip_to_a_different_tick_on_another_word() {
    let mut bitmap = Bitmap::default();
    bitmap.flip(1 + 256);
    assert!(bitmap.is_initialized(257));
    assert!(!bitmap.is_initialized(1));
}

#[test]
fn v3_flip_tick_flips_only_the_specified_tick() {
    flips_only_the_specified_tick(Bitmap::default());
}

#[test]
fn v3_flip_tick_reverts_only_itself() {
    reverts_only_itself(Bitmap::default());
}

#[test]
fn v3_lte_false_returns_tick_to_right_if_at_initialized_tick() {
    assert_eq!(v3_set_up().next(78, false), (84, true));
}

#[test]
fn v3_lte_false_returns_tick_to_right_if_at_initialized_tick_2() {
    assert_eq!(v3_set_up().next(-55, false), (-4, true));
}

#[test]
fn v3_lte_false_returns_the_tick_directly_to_the_right() {
    assert_eq!(v3_set_up().next(77, false), (78, true));
}

#[test]
fn v3_lte_false_returns_the_tick_directly_to_the_right_2() {
    assert_eq!(v3_set_up().next(-56, false), (-55, true));
}

#[test]
fn v3_lte_false_returns_the_next_words_initialized_tick_if_on_the_right_boundary() {
    assert_eq!(v3_set_up().next(255, false), (511, false));
}

#[test]
fn v3_lte_false_returns_the_next_words_initialized_tick_if_on_the_right_boundary_2() {
    assert_eq!(v3_set_up().next(-257, false), (-200, true));
}

#[test]
fn v3_lte_false_returns_the_next_initialized_tick_from_the_next_word() {
    let mut bitmap = v3_set_up();
    bitmap.flip(340);
    assert_eq!(bitmap.next(328, false), (340, true));
}

#[test]
fn v3_lte_false_does_not_exceed_boundary() {
    assert_eq!(v3_set_up().next(508, false), (511, false));
}

#[test]
fn v3_lte_false_skips_entire_word() {
    assert_eq!(v3_set_up().next(255, false), (511, false));
}

#[test]
fn v3_lte_false_skips_half_word() {
    assert_eq!(v3_set_up().next(383, false), (511, false));
}

#[test]
fn v3_lte_true_returns_same_tick_if_initialized() {
    assert_eq!(v3_set_up().next(78, true), (78, true));
}

#[test]
fn v3_lte_true_returns_tick_directly_to_the_left_of_input_tick_if_not_initialized() {
    assert_eq!(v3_set_up().next(79, true), (78, true));
}

#[test]
fn v3_lte_true_will_not_exceed_the_word_boundary() {
    assert_eq!(v3_set_up().next(258, true), (256, false));
}

#[test]
fn v3_lte_true_at_the_word_boundary() {
    assert_eq!(v3_set_up().next(256, true), (256, false));
}

#[test]
fn v3_lte_true_word_boundary_less_1_next_initialized_tick_in_next_word() {
    assert_eq!(v3_set_up().next(72, true), (70, true));
}

#[test]
fn v3_lte_true_word_boundary() {
    assert_eq!(v3_set_up().next(-257, true), (-512, false));
}

#[test]
fn v3_lte_true_entire_empty_word() {
    assert_eq!(v3_set_up().next(1023, true), (768, false));
}

#[test]
fn v3_lte_true_halfway_through_empty_word() {
    assert_eq!(v3_set_up().next(900, true), (768, false));
}

#[test]
fn v3_lte_true_boundary_is_initialized() {
    let mut bitmap = v3_set_up();
    bitmap.flip(329);
    assert_eq!(bitmap.next(456, true), (329, true));
}

// Our own edge cases.

#[test]
fn compress_rounds_toward_negative_infinity() {
    assert_eq!(compress(0, 1), Some(0));
    assert_eq!(compress(1, 2), Some(0));
    assert_eq!(compress(-1, 2), Some(-1));
    assert_eq!(compress(-2, 2), Some(-1));
    assert_eq!(compress(-3, 2), Some(-2));
    assert_eq!(compress(MIN_TICK, MAX_TICK_SPACING), Some(-28));
    assert_eq!(compress(MAX_TICK, MAX_TICK_SPACING), Some(27));
    assert_eq!(compress(i32::MIN, 1), Some(i32::MIN));
    assert_eq!(compress(i32::MAX, i32::MAX), Some(1));
    assert_eq!(compress(1, 0), None);
    assert_eq!(compress(1, -1), None);
    assert_eq!(compress(i32::MIN, i32::MIN), None);
}

#[test]
fn position_splits_word_and_bit() {
    assert_eq!(position(0), Some((0, 0)));
    assert_eq!(position(255), Some((0, 255)));
    assert_eq!(position(256), Some((1, 0)));
    assert_eq!(position(-1), Some((-1, 255)));
    assert_eq!(position(-256), Some((-1, 0)));
    assert_eq!(position(-257), Some((-2, 255)));
    assert_eq!(position(MIN_TICK), Some((-3466, 24)));
    assert_eq!(position(MAX_TICK), Some((3465, 232)));
    assert_eq!(position(INT24_MIN), Some((i16::MIN, 0)));
    assert_eq!(position(INT24_MAX), Some((i16::MAX, 255)));
    assert_eq!(position(INT24_MIN - 1), None);
    assert_eq!(position(INT24_MAX + 1), None);
    assert_eq!(position(i32::MIN), None);
    assert_eq!(position(i32::MAX), None);
}

#[test]
fn tick_position_checks_spacing_alignment_and_range() {
    assert_eq!(tick_position(-230, 1), Ok((-1, 26)));
    assert_eq!(tick_position(120, 60), Ok((0, 2)));
    assert_eq!(tick_position(-120, 60), Ok((-1, 254)));
    assert_eq!(tick_position(MIN_TICK, 1), Ok((-3466, 24)));
    assert_eq!(tick_position(MAX_TICK, 1), Ok((3465, 232)));
    assert_eq!(
        tick_position(1, 0),
        Err(TickBitmapError::InvalidTickSpacing(0))
    );
    assert_eq!(
        tick_position(1, -1),
        Err(TickBitmapError::InvalidTickSpacing(-1))
    );
    assert_eq!(
        tick_position(61, 60),
        Err(TickBitmapError::TickMisaligned {
            tick: 61,
            tick_spacing: 60
        })
    );
    assert_eq!(
        tick_position(-61, 60),
        Err(TickBitmapError::TickMisaligned {
            tick: -61,
            tick_spacing: 60
        })
    );
    assert_eq!(
        tick_position(INT24_MAX + 1, 1),
        Err(TickBitmapError::TickOutOfRange {
            tick: INT24_MAX + 1,
            tick_spacing: 1
        })
    );
    assert_eq!(
        tick_position(i32::MIN, 1),
        Err(TickBitmapError::TickOutOfRange {
            tick: i32::MIN,
            tick_spacing: 1
        })
    );
}

#[test]
fn flip_tick_flips_one_bit() {
    assert_eq!(flip_tick(U256::ZERO, 0), U256::ONE);
    assert_eq!(flip_tick(U256::ZERO, 255), U256::ONE << 255);
    assert_eq!(flip_tick(U256::MAX, 0), U256::MAX - U256::ONE);
    assert_eq!(flip_tick(U256::MAX, 255), U256::MAX >> 1);
    assert_eq!(flip_tick(U256::ONE << 255, 255), U256::ZERO);
}

#[test]
fn next_tick_at_the_tick_range_ends() {
    let empty = Bitmap::default();
    // Searches end at the word edge, past MIN_TICK and MAX_TICK; callers clamp.
    assert_eq!(empty.next(MIN_TICK, true), (-887296, false));
    assert_eq!(empty.next(MAX_TICK, false), (887295, false));
    assert_eq!(empty.next(MIN_TICK, false), (-887041, false));
    assert_eq!(empty.next(MAX_TICK, true), (887040, false));
    let spaced = |tick, lte| empty.next_spaced(tick, MAX_TICK_SPACING, lte);
    assert_eq!(
        spaced(MIN_TICK, true),
        NextTick {
            tick: -256 * MAX_TICK_SPACING,
            initialized: false
        }
    );
    assert_eq!(
        spaced(MAX_TICK, false),
        NextTick {
            tick: 255 * MAX_TICK_SPACING,
            initialized: false
        }
    );
    // The range ends themselves, once initialized.
    let ends = Bitmap::with_ticks(&[MIN_TICK, MAX_TICK]);
    assert_eq!(ends.next(MIN_TICK, true), (MIN_TICK, true));
    assert_eq!(ends.next(MIN_TICK - 1, false), (MIN_TICK, true));
    assert_eq!(ends.next(MAX_TICK, true), (MAX_TICK, true));
    assert_eq!(ends.next(MAX_TICK - 1, false), (MAX_TICK, true));
    assert_eq!(ends.next(MAX_TICK, false), (887295, false));
}

#[test]
fn next_tick_at_the_int24_ends() {
    let full = |_| U256::MAX;
    let lowest = next_initialized_tick_within_one_word(INT24_MIN, 1, true, full);
    assert_eq!(
        lowest,
        Ok(NextTick {
            tick: INT24_MIN,
            initialized: true
        })
    );
    let highest = next_initialized_tick_within_one_word(INT24_MAX - 1, 1, false, full);
    assert_eq!(
        highest,
        Ok(NextTick {
            tick: INT24_MAX,
            initialized: true
        })
    );
    // v4 wraps int24 here; this port refuses.
    let wrapped = next_initialized_tick_within_one_word(INT24_MAX, 1, false, full);
    assert_eq!(
        wrapped,
        Err(TickBitmapError::TickOutOfRange {
            tick: INT24_MAX,
            tick_spacing: 1
        })
    );
}

#[test]
fn next_tick_refuses_bad_input() {
    let empty = |_| U256::ZERO;
    for spacing in [0, -1, i32::MIN] {
        assert_eq!(
            next_initialized_tick_within_one_word(0, spacing, true, empty),
            Err(TickBitmapError::InvalidTickSpacing(spacing))
        );
    }
    let out_of_range =
        |tick, tick_spacing| Err(TickBitmapError::TickOutOfRange { tick, tick_spacing });
    // The next compressed tick does not exist.
    assert_eq!(
        next_initialized_tick_within_one_word(i32::MAX, 1, false, empty),
        out_of_range(i32::MAX, 1)
    );
    // The word index does not fit in 16 bits.
    assert_eq!(
        next_initialized_tick_within_one_word(i32::MIN, 1, true, empty),
        out_of_range(i32::MIN, 1)
    );
    // The next tick does not fit in 32 bits.
    let (tick, spacing) = (1 << 30, 1 << 24);
    assert_eq!(
        next_initialized_tick_within_one_word(tick, spacing, false, empty),
        out_of_range(tick, spacing)
    );
}

/// A tick inside int24.
fn int24() -> impl Strategy<Value = i32> {
    prop_oneof![
        1 => prop::sample::select(vec![INT24_MIN, INT24_MIN + 1, -1, 0, 1, INT24_MAX - 1, INT24_MAX]),
        6 => INT24_MIN..=INT24_MAX,
    ]
}

/// A tick spacing as the v4 fuzz tests bound it, small spacings often.
fn int24_spacing() -> impl Strategy<Value = i32> {
    prop_oneof![1..=4, 1..=INT24_MAX]
}

/// Ticks to flip: clustered near zero so words fill up, plus a few anywhere in int24.
fn flips() -> impl Strategy<Value = Vec<i32>> {
    prop::collection::vec(prop_oneof![4 => -1024..1024, 1 => int24()], 0..64)
}

/// A query tick: near the flips or anywhere in int24.
fn query_tick() -> impl Strategy<Value = i32> {
    prop_oneof![-1300..1300, int24()]
}

/// The next tick found by checking one bit at a time.
fn reference_next(word: U256, tick: i32, tick_spacing: i32, lte: bool) -> NextTick {
    let mut compressed = tick.div_euclid(tick_spacing);
    if !lte {
        compressed += 1;
    }
    let (word_pos, bit_pos) = (compressed >> 8, compressed & 0xff);
    let bits: Vec<i32> = if lte {
        (0..=bit_pos).rev().collect()
    } else {
        (bit_pos..=255).collect()
    };
    let found = bits.into_iter().find(|&bit| word.bit(bit as usize));
    let edge = if lte { 0 } else { 255 };
    NextTick {
        tick: (word_pos * 256 + found.unwrap_or(edge)) * tick_spacing,
        initialized: found.is_some(),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(CASES))]

    #[test]
    fn test_fuzz_compress(tick in int24(), tick_spacing in int24_spacing()) {
        let mut compressed = tick / tick_spacing;
        if tick < 0 && tick % tick_spacing != 0 {
            compressed -= 1;
        }
        prop_assert_eq!(compress(tick, tick_spacing), Some(compressed));
    }

    #[test]
    fn test_fuzz_position(tick in int24()) {
        let (word_pos, bit_pos) = position(tick).unwrap();
        prop_assert_eq!(i32::from(word_pos), tick >> 8);
        prop_assert_eq!(bit_pos, (tick % 256) as i8 as u8);
    }

    #[test]
    fn test_fuzz_flip_tick(tick in int24(), tick_spacing in int24_spacing()) {
        let mut bitmap = set_up();
        if tick % tick_spacing != 0 {
            prop_assert_eq!(
                bitmap.flip_spaced(tick, tick_spacing),
                Err(TickBitmapError::TickMisaligned { tick, tick_spacing })
            );
        } else {
            let initialized = bitmap.is_initialized_spaced(tick, tick_spacing);
            bitmap.flip_spaced(tick, tick_spacing).unwrap();
            prop_assert_eq!(bitmap.is_initialized_spaced(tick, tick_spacing), !initialized);
            bitmap.flip_spaced(tick, tick_spacing).unwrap();
            prop_assert_eq!(bitmap.is_initialized_spaced(tick, tick_spacing), initialized);
        }
    }

    #[test]
    fn test_fuzz_next_initialized_tick_within_one_word(
        tick in prop_oneof![-10300..600, int24()],
        lte in any::<bool>(),
    ) {
        prop_assume!(if lte { tick >= -8388352 } else { tick < 8388351 });
        let bitmap = set_up();
        check_next_tick(&bitmap, tick, lte, 256)?;
    }

    #[test]
    fn test_fuzz_next_initialized_tick_within_one_word_on_empty_bitmap(
        tick in MIN_TICK..=MAX_TICK,
        tick_spacing in MIN_TICK_SPACING..=MAX_TICK_SPACING,
        next_bit_pos in any::<u8>(),
        lte in any::<bool>(),
    ) {
        let mut compressed = compress(tick, tick_spacing).unwrap();
        if !lte {
            compressed += 1;
        }
        let (word_pos, bit_pos) = position(compressed).unwrap();
        let (next_bit_pos, bit_pos) = (u16::from(next_bit_pos), u16::from(bit_pos));
        let next_bit_pos = if lte {
            next_bit_pos % (bit_pos + 1)
        } else {
            bit_pos + next_bit_pos % (256 - bit_pos)
        };
        // Choose the next initialized tick within one word at random and flip it.
        let next_initialized_tick =
            ((i32::from(word_pos) << 8) + i32::from(next_bit_pos)) * tick_spacing;
        let mut empty = Bitmap::default();
        empty.flip_spaced(next_initialized_tick, tick_spacing).unwrap();
        let next = empty.next_spaced(tick, tick_spacing, lte);
        prop_assert!(next.initialized);
        prop_assert_eq!(next.tick, next_initialized_tick);
    }

    /// Echidna `isInitialized`: the helper that asks the search agrees with the bit itself.
    #[test]
    fn echidna_is_initialized(ticks in flips(), tick in query_tick()) {
        let bitmap = Bitmap::with_ticks(&ticks);
        prop_assert_eq!(bitmap.is_initialized_echidna(tick), bitmap.is_initialized(tick));
    }

    /// Echidna `flipTick`: every flip changes the tick's state, seen through the search.
    #[test]
    fn echidna_flip_tick(ticks in flips()) {
        let mut bitmap = Bitmap::default();
        for tick in ticks {
            let before = bitmap.is_initialized_echidna(tick);
            bitmap.flip(tick);
            prop_assert_eq!(bitmap.is_initialized_echidna(tick), !before);
        }
    }

    /// Echidna `checkNextInitializedTickWithinOneWordInvariants`, on bitmaps the flips build.
    #[test]
    fn echidna_check_next_initialized_tick_within_one_word_invariants(
        ticks in flips(),
        tick in query_tick(),
        lte in any::<bool>(),
    ) {
        prop_assume!(if lte { tick >= -8388352 } else { tick < 8388351 });
        let bitmap = Bitmap::with_ticks(&ticks);
        check_next_tick(&bitmap, tick, lte, 255)?;
    }

    /// Every pool tick and spacing gives v4's result, checked one bit at a time.
    #[test]
    fn next_tick_matches_a_bit_by_bit_search(
        tick in MIN_TICK..=MAX_TICK,
        tick_spacing in MIN_TICK_SPACING..=MAX_TICK_SPACING,
        word in any::<[u64; 4]>().prop_map(U256::from_limbs),
        sparse in any::<bool>(),
        lte in any::<bool>(),
    ) {
        // A sparse word often has no bit in the search direction.
        let word = if sparse { word & (word >> 1) & (word >> 2) & (word >> 3) } else { word };
        let next = next_initialized_tick_within_one_word(tick, tick_spacing, lte, |_| word).unwrap();
        prop_assert_eq!(next, reference_next(word, tick, tick_spacing, lte));
        if lte {
            prop_assert!(next.tick <= tick);
        } else {
            prop_assert!(next.tick > tick);
        }
        prop_assert!(next.tick.abs_diff(tick) <= 256 * tick_spacing.unsigned_abs());
    }

    /// One bit, and only that bit, changes.
    #[test]
    fn flip_tick_changes_only_its_bit(
        word in any::<[u64; 4]>().prop_map(U256::from_limbs),
        bit_pos in any::<u8>(),
    ) {
        let flipped = flip_tick(word, bit_pos);
        prop_assert_eq!(flipped ^ word, U256::ONE << usize::from(bit_pos));
        prop_assert_eq!(flip_tick(flipped, bit_pos), word);
    }

    /// Never panics, whatever the tick, spacing and word.
    #[test]
    fn never_panics(
        tick in any::<i32>(),
        tick_spacing in prop_oneof![any::<i32>(), 1..=MAX_TICK_SPACING],
        word in any::<[u64; 4]>().prop_map(U256::from_limbs),
        lte in any::<bool>(),
    ) {
        let _ = compress(tick, tick_spacing);
        let _ = position(tick);
        let _ = tick_position(tick, tick_spacing);
        let _ = next_initialized_tick_within_one_word(tick, tick_spacing, lte, |_| word);
    }
}

/// The invariants shared by v4's fuzz test and the Echidna property: the result is in reach,
/// every tick passed on the way is clear, and `initialized` tells the truth.
fn check_next_tick(
    bitmap: &Bitmap,
    tick: i32,
    lte: bool,
    max_distance: i32,
) -> Result<(), TestCaseError> {
    let (next, initialized) = bitmap.next(tick, lte);
    if lte {
        prop_assert!(next <= tick);
        prop_assert!(tick - next <= max_distance);
        for passed in next + 1..=tick {
            prop_assert!(!bitmap.is_initialized(passed));
        }
    } else {
        prop_assert!(next > tick);
        prop_assert!(next - tick <= 256);
        for passed in tick + 1..next {
            prop_assert!(!bitmap.is_initialized(passed));
        }
    }
    prop_assert_eq!(bitmap.is_initialized(next), initialized);
    Ok(())
}

// Gas tests: the measured calls on the same bitmaps, at tick spacing 1. A flip's result is the
// word's position and its new value; a search's is the tick found.

/// A word with the given bits set.
fn bits(positions: &[usize]) -> U256 {
    positions
        .iter()
        .fold(U256::ZERO, |word, &bit| word | (U256::ONE << bit))
}

fn gas_flip(bitmap: &mut Bitmap, tick: i32) -> Result<(i16, U256), TickBitmapError> {
    let (word_pos, _) = tick_position(tick, 1)?;
    bitmap.flip_spaced(tick, 1)?;
    Ok((word_pos, bitmap.word(word_pos)))
}

fn gas_next(bitmap: &Bitmap, tick: i32, lte: bool) -> Result<NextTick, TickBitmapError> {
    next_initialized_tick_within_one_word(tick, 1, lte, |word_pos| bitmap.word(word_pos))
}

fn found(tick: i32, initialized: bool) -> Result<NextTick, TickBitmapError> {
    Ok(NextTick { tick, initialized })
}

#[test]
fn test_flip_tick_flipping_first_tick_in_word_to_initialized_gas() {
    assert_eq!(gas_flip(&mut set_up(), 10_000), Ok((39, bits(&[16]))));
}

#[test]
fn test_flip_tick_flipping_second_tick_in_word_to_initialized_gas() {
    assert_eq!(
        gas_flip(&mut set_up(), 71),
        Ok((0, bits(&[70, 71, 78, 84, 139, 240])))
    );
}

#[test]
fn test_flip_tick_flipping_a_tick_that_results_in_deleting_a_word_gas() {
    assert_eq!(gas_flip(&mut set_up(), -10_000), Ok((-40, U256::ZERO)));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_false_on_boundary_gas() {
    assert_eq!(gas_next(&set_up(), 255, false), found(511, false));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_false_just_below_boundary_gas() {
    assert_eq!(gas_next(&set_up(), 254, false), found(255, false));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_false_for_entire_word_gas() {
    assert_eq!(gas_next(&set_up(), 768, false), found(1023, false));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_true_on_boundary_gas() {
    assert_eq!(gas_next(&set_up(), 256, true), found(256, false));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_true_just_below_boundary_gas() {
    assert_eq!(gas_next(&set_up(), 255, true), found(240, true));
}

#[test]
fn test_next_initialized_tick_within_one_word_lte_true_for_entire_word_gas() {
    assert_eq!(gas_next(&set_up(), 1024, true), found(1024, false));
}

// v3's gas cases, each with its snapshot entry.

#[test]
fn v3_flip_tick_gas_cost_of_flipping_first_tick_in_word_to_initialized() {
    assert_eq!(gas_flip(&mut Bitmap::default(), 1), Ok((0, bits(&[1]))));
}

#[test]
fn v3_flip_tick_gas_cost_of_flipping_second_tick_in_word_to_initialized() {
    assert_eq!(
        gas_flip(&mut Bitmap::with_ticks(&[0]), 1),
        Ok((0, bits(&[0, 1])))
    );
}

#[test]
fn v3_flip_tick_gas_cost_of_flipping_a_tick_that_results_in_deleting_a_word() {
    assert_eq!(
        gas_flip(&mut Bitmap::with_ticks(&[0]), 0),
        Ok((0, U256::ZERO))
    );
}

#[test]
fn v3_next_initialized_tick_within_one_word_lte_false_gas_cost_on_boundary() {
    assert_eq!(gas_next(&v3_set_up(), 255, false), found(511, false));
}

#[test]
fn v3_next_initialized_tick_within_one_word_lte_false_gas_cost_just_below_boundary() {
    assert_eq!(gas_next(&v3_set_up(), 254, false), found(255, false));
}

#[test]
fn v3_next_initialized_tick_within_one_word_lte_false_gas_cost_for_entire_word() {
    assert_eq!(gas_next(&v3_set_up(), 768, false), found(1023, false));
}

#[test]
fn v3_next_initialized_tick_within_one_word_lte_true_gas_cost_on_boundary() {
    assert_eq!(gas_next(&v3_set_up(), 256, true), found(256, false));
}

#[test]
fn v3_next_initialized_tick_within_one_word_lte_true_gas_cost_just_below_boundary() {
    assert_eq!(gas_next(&v3_set_up(), 255, true), found(240, true));
}

#[test]
fn v3_next_initialized_tick_within_one_word_lte_true_gas_cost_for_entire_word() {
    assert_eq!(gas_next(&v3_set_up(), 1024, true), found(1024, false));
}

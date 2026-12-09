use std::collections::BTreeMap;

use proptest::prelude::*;

use super::*;
use crate::math::tests::any_u256;
use crate::math::MathError;
use crate::store::OverlayError;
use crate::types::IdKind;

#[test]
fn math_and_overlay_errors_keep_their_cause() {
    let math = MathError::MulDivOverflow;
    assert_eq!(PoolError::from(math), PoolError::Math(math));
    let overlay = OverlayError::IdsExhausted(IdKind::Position);
    assert_eq!(PoolError::from(overlay), PoolError::Overlay(overlay));
    let tick = TickError::LiquidityNetOverflow { tick: 60 };
    assert_eq!(PoolError::from(tick), PoolError::Tick(tick));
}

// v3-periphery `PoolTicksCounter.spec.ts`: each case runs for the spec's three spacings.

const SPACINGS: [i32; 3] = [200, 60, 10];

/// The count for each of the spec's spacings over a bitmap of `words` (every other word
/// empty), from the tick of `before` to the tick of `after`, each given as (bit, word) as the
/// spec's `bitIdxToTick` takes them.
fn count(words: &[(i16, u128)], before: (i32, i32), after: (i32, i32)) -> [u32; 3] {
    SPACINGS.map(|spacing| {
        let tick = |(bit, page): (i32, i32)| bit * spacing + page * 256 * spacing;
        let word_at = |index: i16| {
            words
                .iter()
                .find(|(word, _)| *word == index)
                .map_or(U256::ZERO, |(_, value)| U256::from(*value))
        };
        count_initialized_ticks_crossed(spacing, tick(before), tick(after), word_at).unwrap()
    })
}

/// A full word, which the spec's `MaxUint256` mocks.
fn count_full(full: i16, before: (i32, i32), after: (i32, i32)) -> [u32; 3] {
    SPACINGS.map(|spacing| {
        let tick = |(bit, page): (i32, i32)| bit * spacing + page * 256 * spacing;
        let word_at = |index: i16| if index == full { U256::MAX } else { U256::ZERO };
        count_initialized_ticks_crossed(spacing, tick(before), tick(after), word_at).unwrap()
    })
}

const SPREAD: u128 = 0b1111000100001111;

#[test]
fn tick_after_is_bigger_same_tick_initialized() {
    assert_eq!(count(&[(0, 0b1100)], (2, 0), (2, 0)), [1; 3]);
}

#[test]
fn tick_after_is_bigger_same_tick_not_initialized() {
    assert_eq!(count(&[(0, 0b1100)], (1, 0), (1, 0)), [0; 3]);
}

#[test]
fn tick_after_is_bigger_same_page() {
    assert_eq!(count(&[(0, 0b1100)], (0, 0), (255, 0)), [2; 3]);
}

#[test]
fn tick_after_is_bigger_multiple_pages() {
    assert_eq!(count(&[(0, 0b1100), (1, 0b1101)], (0, 0), (255, 1)), [5; 3]);
}

/// The starting tick is initialized and not counted, as the swap moves up from it.
#[test]
fn tick_after_is_bigger_counts_all_ticks_in_a_page_except_ending_tick() {
    assert_eq!(count_full(0, (0, 0), (255, 1)), [255; 3]);
}

#[test]
fn tick_after_is_bigger_counts_ticks_to_left_of_start_and_right_of_end_on_same_page() {
    assert_eq!(count(&[(0, SPREAD)], (8, 0), (255, 0)), [4; 3]);
}

#[test]
fn tick_after_is_bigger_counts_ticks_to_left_of_start_and_right_of_end_across_on_multiple_pages() {
    assert_eq!(count(&[(0, SPREAD), (1, SPREAD)], (8, 0), (8, 1)), [9; 3]);
}

#[test]
fn tick_after_is_bigger_counts_ticks_when_before_and_after_are_initialized_on_same_page() {
    let words = [(0, 0b11111100)];
    assert_eq!(count(&words, (2, 0), (255, 0)), [5; 3]);
    assert_eq!(count(&words, (0, 0), (3, 0)), [2; 3]);
    assert_eq!(count(&words, (2, 0), (5, 0)), [3; 3]);
}

#[test]
fn tick_after_is_bigger_counts_ticks_when_before_and_after_are_initialized_on_multiple_page() {
    let words = [(0, 0b11111100), (1, 0b11111100)];
    assert_eq!(count(&words, (2, 0), (255, 0)), [5; 3]);
    assert_eq!(count(&words, (0, 0), (3, 1)), [8; 3]);
    assert_eq!(count(&words, (2, 0), (5, 1)), [9; 3]);
}

#[test]
fn tick_after_is_bigger_counts_ticks_with_lots_of_pages() {
    let words = [
        (0, 0b11111100),
        (1, 0b11111111),
        (2, 0),
        (3, 0),
        (4, 0b11111100),
    ];
    assert_eq!(count(&words, (4, 0), (5, 4)), [15; 3]);
}

#[test]
fn tick_after_is_smaller_same_page() {
    assert_eq!(count(&[(0, 0b1100)], (255, 0), (0, 0)), [2; 3]);
}

#[test]
fn tick_after_is_smaller_multiple_pages() {
    assert_eq!(
        count(&[(0, 0b1100), (-1, 0b1100)], (255, 0), (0, -1)),
        [4; 3]
    );
}

#[test]
fn tick_after_is_smaller_counts_all_ticks_in_a_page() {
    assert_eq!(count_full(0, (255, 0), (0, -1)), [256; 3]);
}

#[test]
fn tick_after_is_smaller_counts_ticks_to_right_of_start_and_left_of_end_on_same_page() {
    assert_eq!(count(&[(0, SPREAD)], (15, 0), (2, 0)), [6; 3]);
}

#[test]
fn tick_after_is_smaller_counts_ticks_to_right_of_start_and_left_of_end_on_multiple_pages() {
    assert_eq!(count(&[(0, SPREAD), (-1, SPREAD)], (8, 0), (8, -1)), [9; 3]);
}

#[test]
fn tick_after_is_smaller_counts_ticks_when_before_and_after_are_initialized_on_same_page() {
    let words = [(0, 0b11111100)];
    assert_eq!(count(&words, (3, 0), (0, 0)), [2; 3]);
    assert_eq!(count(&words, (255, 0), (2, 0)), [5; 3]);
    assert_eq!(count(&words, (5, 0), (2, 0)), [3; 3]);
}

#[test]
fn tick_after_is_smaller_counts_ticks_when_before_and_after_are_initialized_on_multiple_page() {
    let words = [(0, 0b11111100), (-1, 0b11111100)];
    assert_eq!(count(&words, (2, 0), (3, -1)), [5; 3]);
    assert_eq!(count(&words, (5, 0), (255, -1)), [4; 3]);
    assert_eq!(count(&words, (2, 0), (5, -1)), [3; 3]);
}

#[test]
fn tick_after_is_smaller_counts_ticks_with_lots_of_pages() {
    let words = [
        (0, 0b11111100),
        (-1, 0xff),
        (-2, 0),
        (-3, 0),
        (-4, 0b11111100),
    ];
    assert_eq!(count(&words, (3, 0), (6, -4)), [11; 3]);
}

/// A tick between two multiples of the spacing maps to the multiple nearer zero, as
/// Solidity's `/` rounds: from 3 down to -15 with spacing 10 the count covers ticks 0 and
/// -10, not -20, and neither end is a multiple of the spacing, so both count.
#[test]
fn ticks_off_the_spacing_round_toward_zero() {
    let below_zero = (U256::ONE << 255) | (U256::ONE << 254);
    let word_at = |index: i16| match index {
        0 => U256::ONE,
        -1 => below_zero,
        _ => U256::ZERO,
    };
    assert_eq!(count_initialized_ticks_crossed(10, 3, -15, word_at), Ok(2));
    assert_eq!(count_initialized_ticks_crossed(10, -15, 3, word_at), Ok(2));
    // From -25 up to -15 the bits are those of -20 and -10, so both count, though such a
    // swap crosses only -20.
    assert_eq!(
        count_initialized_ticks_crossed(10, -25, -15, word_at),
        Ok(2)
    );
}

#[test]
fn the_count_refuses_a_bad_spacing_or_a_tick_past_the_bitmap() {
    let word_at = |_| U256::MAX;
    for spacing in [0, -60] {
        assert_eq!(
            count_initialized_ticks_crossed(spacing, 0, 60, word_at),
            Err(TickBitmapError::InvalidTickSpacing(spacing))
        );
    }
    let past = TickBitmapError::TickOutOfRange {
        tick: i32::MAX,
        tick_spacing: 1,
    };
    assert_eq!(
        count_initialized_ticks_crossed(1, i32::MAX, 0, word_at),
        Err(past)
    );
    assert_eq!(
        count_initialized_ticks_crossed(1, 0, i32::MAX, word_at),
        Err(past)
    );
}

/// The count by its definition, one bit at a time over the stored words: the set bits from
/// the lower of the two positions to the higher, less the starting tick of a swap up or the
/// ending tick of a swap down when it is a multiple of the spacing and initialized.
fn count_by_bits(spacing: i32, before: i32, after: i32, words: &BTreeMap<i16, U256>) -> u32 {
    let at = |tick: i32| {
        let compressed = tick / spacing;
        ((compressed >> 8) as i16, (compressed & 0xff) as u8)
    };
    let set = |(word, bit): (i16, u8)| words.get(&word).is_some_and(|w| w.bit(usize::from(bit)));
    let (lower, higher) = (at(before).min(at(after)), at(before).max(at(after)));
    let mut count = 0;
    for (word, value) in words {
        for bit in 0..=u8::MAX {
            let here = (*word, bit);
            if lower <= here && here <= higher && value.bit(usize::from(bit)) {
                count += 1;
            }
        }
    }
    let initialized = |tick: i32| tick % spacing == 0 && set(at(tick));
    if (before < after && initialized(before)) || (before > after && initialized(after)) {
        count -= 1;
    }
    count
}

fn any_spacing() -> impl Strategy<Value = i32> {
    prop_oneof![prop::sample::select(vec![1, 10, 60, 200]), 1..=1_000_i32,]
}

/// A tick within three words of zero: on the spacing or anywhere.
fn any_tick(spacing: i32) -> impl Strategy<Value = i32> {
    let reach = 3 * 256;
    prop_oneof![
        (-reach..reach).prop_map(move |compressed| compressed * spacing),
        (-reach * spacing..reach * spacing),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_000))]

    /// The word masks count exactly the bits between the two positions, and the count does
    /// not depend on the direction: each direction leaves out the same tick, the lower one.
    #[test]
    fn the_count_matches_the_bits_between_the_ticks(
        (spacing, before, after) in any_spacing().prop_flat_map(|spacing| {
            (Just(spacing), any_tick(spacing), any_tick(spacing))
        }),
        words in prop::collection::btree_map(-4_i16..=3, any_u256(), 0..=8),
    ) {
        let word_at = |index: i16| words.get(&index).copied().unwrap_or_default();
        let counted = count_initialized_ticks_crossed(spacing, before, after, word_at).unwrap();
        prop_assert_eq!(counted, count_by_bits(spacing, before, after, &words));
        let reversed = count_initialized_ticks_crossed(spacing, after, before, word_at).unwrap();
        prop_assert_eq!(reversed, counted);
    }
}

use super::*;

#[test]
fn q96_is_two_to_the_resolution() {
    assert_eq!(Q96, U256::from(1) << RESOLUTION);
    assert_eq!(RESOLUTION, 96);
}

#[test]
fn q128_is_two_to_the_128() {
    assert_eq!(Q128, U256::from(1) << 128);
    assert_eq!(Q128, Q96 << 32);
}

use alloy_primitives::U256;
use candid::Principal;
use minicbor::decode::{self, Decoder};
use minicbor::Encoder;
use proptest::prelude::*;

use super::*;
use crate::types::TickInfo;

fn encode_with(write: impl FnOnce(&mut Encoder<Vec<u8>>)) -> Vec<u8> {
    let mut e = Encoder::new(Vec::new());
    write(&mut e);
    e.into_writer()
}

fn enc_u128(v: u128) -> Vec<u8> {
    encode_with(|e| uint128::encode(&v, e, &mut ()).unwrap())
}

fn dec_u128(bytes: &[u8]) -> Result<u128, decode::Error> {
    uint128::decode(&mut Decoder::new(bytes), &mut ())
}

fn enc_opt_u128(v: Option<u128>) -> Vec<u8> {
    encode_with(|e| opt_uint128::encode(&v, e, &mut ()).unwrap())
}

fn dec_opt_u128(bytes: &[u8]) -> Result<Option<u128>, decode::Error> {
    opt_uint128::decode(&mut Decoder::new(bytes), &mut ())
}

fn enc_i128(v: i128) -> Vec<u8> {
    encode_with(|e| int128::encode(&v, e, &mut ()).unwrap())
}

fn dec_i128(bytes: &[u8]) -> Result<i128, decode::Error> {
    int128::decode(&mut Decoder::new(bytes), &mut ())
}

fn enc_u256(v: U256) -> Vec<u8> {
    encode_with(|e| uint256::encode(&v, e, &mut ()).unwrap())
}

fn dec_u256(bytes: &[u8]) -> Result<U256, decode::Error> {
    uint256::decode(&mut Decoder::new(bytes), &mut ())
}

fn enc_principal(v: Principal) -> Vec<u8> {
    encode_with(|e| principal::encode(&v, e, &mut ()).unwrap())
}

fn dec_principal(bytes: &[u8]) -> Result<Principal, decode::Error> {
    principal::decode(&mut Decoder::new(bytes), &mut ())
}

fn enc_principals(v: &[Principal]) -> Vec<u8> {
    encode_with(|e| principals::encode(v, e, &mut ()).unwrap())
}

fn dec_principals(bytes: &[u8]) -> Result<Vec<Principal>, decode::Error> {
    principals::decode(&mut Decoder::new(bytes), &mut ())
}

fn enc_subaccount(v: [u8; 32]) -> Vec<u8> {
    encode_with(|e| subaccount::encode(&v, e, &mut ()).unwrap())
}

fn dec_subaccount(bytes: &[u8]) -> Result<[u8; 32], decode::Error> {
    subaccount::decode(&mut Decoder::new(bytes), &mut ())
}

/// A positive bignum (tag 2) with these digits.
fn bignum(digits: &[u8]) -> Vec<u8> {
    encode_with(|e| {
        e.tag(Tag::new(2)).unwrap().bytes(digits).unwrap();
    })
}

/// A negative bignum (tag 3) with these digits.
fn negative_bignum(digits: &[u8]) -> Vec<u8> {
    encode_with(|e| {
        e.tag(Tag::new(3)).unwrap().bytes(digits).unwrap();
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

const TWO_POW_64: u128 = 1 << 64;

#[test]
fn u128_uses_the_shortest_standard_form() {
    assert_eq!(hex(&enc_u128(0)), "00");
    assert_eq!(hex(&enc_u128(1)), "01");
    assert_eq!(hex(&enc_u128(u128::from(u64::MAX))), "1bffffffffffffffff");
    // 2^64 needs nine bytes: tag 2, then a 9-byte string 01 00 .. 00.
    assert_eq!(hex(&enc_u128(TWO_POW_64)), "c249010000000000000000");
    assert_eq!(
        hex(&enc_u128(u128::MAX)),
        format!("c250{}", "ff".repeat(16))
    );
}

#[test]
fn u128_decode_accepts_leading_zeros_and_small_bignums() {
    assert_eq!(dec_u128(&bignum(&[0, 0, 1])).unwrap(), 1);
    assert_eq!(dec_u128(&bignum(&[])).unwrap(), 0);
    let mut padded = vec![0u8; 20];
    padded.extend_from_slice(&u128::MAX.to_be_bytes());
    assert_eq!(dec_u128(&bignum(&padded)).unwrap(), u128::MAX);
}

#[test]
fn u128_decode_refuses_what_does_not_fit() {
    assert!(dec_u128(&bignum(&[1; 17])).is_err());
    assert!(dec_u128(&negative_bignum(&[1])).is_err());
    assert!(dec_u128(&enc_i128(-1)).is_err());
    assert!(dec_u128(&encode_with(|e| {
        e.str("1").unwrap();
    }))
    .is_err());
    assert!(dec_u128(&encode_with(|e| {
        e.tag(Tag::new(2)).unwrap().u8(1).unwrap();
    }))
    .is_err());
    assert!(dec_u128(&[]).is_err());
}

#[test]
fn opt_u128_uses_null_for_none() {
    assert_eq!(hex(&enc_opt_u128(None)), "f6");
    assert_eq!(hex(&enc_opt_u128(Some(5))), "05");
    assert_eq!(dec_opt_u128(&enc_opt_u128(None)).unwrap(), None);
    for v in [0, 1, u128::MAX - 1, u128::MAX] {
        assert_eq!(dec_opt_u128(&enc_opt_u128(Some(v))).unwrap(), Some(v));
    }
    assert!(dec_opt_u128(&[]).is_err());
    assert!(dec_opt_u128(&enc_i128(-1)).is_err());
}

/// Every stored number type at its minimum, its maximum, their neighbours and the edges of
/// the shorter CBOR forms. The crate's tests run in debug and in release, so this checks
/// both kinds of arithmetic.
#[test]
fn hardening_90_boundary_tables_round_trip() {
    let unsigned = [
        0,
        1,
        23,
        24,
        u128::from(u32::MAX),
        u128::from(u32::MAX) + 1,
        u128::from(u64::MAX) - 1,
        u128::from(u64::MAX),
        TWO_POW_64,
        TWO_POW_64 + 1,
        u128::MAX - 1,
        u128::MAX,
    ];
    for v in unsigned {
        assert_eq!(dec_u128(&enc_u128(v)).unwrap(), v, "{v}");
    }
    let signed = [
        i128::MIN,
        i128::MIN + 1,
        -(1 << 64) - 1,
        -(1 << 64),
        -(1 << 64) + 1,
        i128::from(i64::MIN) - 1,
        i128::from(i64::MIN),
        i128::from(i64::MIN) + 1,
        i128::from(i32::MIN) - 1,
        i128::from(i32::MIN),
        -25,
        -24,
        -1,
        0,
        1,
        i128::from(i32::MAX),
        i128::from(i32::MAX) + 1,
        i128::from(i64::MAX),
        i128::from(i64::MAX) + 1,
        (1 << 64) - 1,
        1 << 64,
        i128::MAX - 1,
        i128::MAX,
    ];
    for v in signed {
        assert_eq!(dec_i128(&enc_i128(v)).unwrap(), v, "{v}");
    }
    let wide = [
        U256::ZERO,
        U256::ONE,
        U256::from(u64::MAX),
        U256::from(TWO_POW_64),
        U256::from(u128::MAX),
        U256::from_limbs([0, 0, 1, 0]),
        U256::from_limbs([u64::MAX, u64::MAX, u64::from(u32::MAX), 0]),
        U256::from_limbs([0, 0, 1 << 32, 0]),
        U256::from_limbs([0, 0, 0, 1 << 63]),
        U256::MAX - U256::ONE,
        U256::MAX,
    ];
    for v in wide {
        assert_eq!(dec_u256(&enc_u256(v)).unwrap(), v, "{v}");
    }
}

/// The old signed codec kept only the low 32 bits of values below i32::MIN. These are the
/// values it got wrong; each one reads back exactly, alone and inside a tick row. (No signed
/// 256-bit value is stored; the tick's net liquidity is the widest signed field.)
#[test]
fn hardening_88_signed_values_keep_their_full_range() {
    let values = [
        i128::from(i32::MIN) - 1,
        -(1 << 32),
        -(1 << 32) - 1,
        -1_000_000_000_000_000_000,
        i128::from(i64::MIN),
        i128::from(i64::MIN) - 1,
        -(1 << 100),
        i128::MIN + 1,
    ];
    for v in values {
        assert_eq!(dec_i128(&enc_i128(v)).unwrap(), v, "{v}");
        let tick = TickInfo {
            liquidity_gross: v.unsigned_abs(),
            liquidity_net: v,
            fee_growth_outside0_x128: U256::ZERO,
            fee_growth_outside1_x128: U256::MAX,
        };
        assert_eq!(
            minicbor::decode::<TickInfo>(&minicbor::to_vec(tick).unwrap()).unwrap(),
            tick
        );
    }
}

/// i128::MIN has no positive counterpart, so code that takes its absolute value overflows.
/// The codec never does: it writes tag 3 holding i128::MAX, and a tick row with that net
/// liquidity reads back unchanged.
#[test]
fn hardening_89_i128_min_round_trips() {
    let bytes = enc_i128(i128::MIN);
    assert_eq!(hex(&bytes), format!("c3507f{}", "ff".repeat(15)));
    assert_eq!(dec_i128(&bytes).unwrap(), i128::MIN);
    let tick = TickInfo {
        liquidity_gross: i128::MIN.unsigned_abs(),
        liquidity_net: i128::MIN,
        fee_growth_outside0_x128: U256::MAX,
        fee_growth_outside1_x128: U256::ZERO,
    };
    assert_eq!(
        minicbor::decode::<TickInfo>(&minicbor::to_vec(tick).unwrap()).unwrap(),
        tick
    );
}

/// Each decoder's errors describe its own type. Two old decoders had copied messages that
/// named the wrong type.
#[test]
fn hardening_91_decoder_errors_name_no_other_type() {
    let u128_error = dec_u128(&bignum(&[1; 17])).unwrap_err().to_string();
    let i128_error = dec_i128(&bignum(&[0x80; 16])).unwrap_err().to_string();
    let u256_error = dec_u256(&bignum(&[1; 33])).unwrap_err().to_string();
    let principal_error = dec_principal(&encode_with(|e| {
        e.bytes(&[1; 30]).unwrap();
    }))
    .unwrap_err()
    .to_string();
    let subaccount_error = dec_subaccount(&encode_with(|e| {
        e.bytes(&[1; 31]).unwrap();
    }))
    .unwrap_err()
    .to_string();
    let named = ["u128", "i128", "u256", "principal", "subaccount"];
    let errors = [
        (u128_error, "u128"),
        (i128_error, "i128"),
        (u256_error, "u256"),
        (principal_error, "principal"),
        (subaccount_error, "subaccount"),
    ];
    for (error, own) in &errors {
        for other in named.iter().filter(|name| *name != own) {
            assert!(!error.contains(other), "{error}");
        }
    }
    assert!(
        errors[1].0.contains("i128")
            && errors[3].0.contains("principal")
            && errors[4].0.contains("subaccount")
    );
}

/// Negative values use CBOR's own negative forms: major type 1 down to -2^64, then tag 3
/// (negative bignum, which holds -1 - n). Tag 2 is only for positive values, so the old
/// layout (two's complement under tag 2) is never read as a negative number.
#[test]
fn hardening_92_negatives_use_the_negative_bignum_tag() {
    assert_eq!(hex(&enc_i128(-1)), "20");
    assert_eq!(hex(&enc_i128(i128::from(i64::MIN))), "3b7fffffffffffffff");
    // -2^64 is the smallest plain CBOR integer: major type 1 with argument 2^64 - 1.
    assert_eq!(hex(&enc_i128(-(1 << 64))), "3bffffffffffffffff");
    // -2^64 - 1 needs tag 3 holding 2^64.
    assert_eq!(hex(&enc_i128(-(1 << 64) - 1)), "c349010000000000000000");
    assert_eq!(
        hex(&enc_i128(i128::MIN)),
        format!("c3507f{}", "ff".repeat(15))
    );
    assert_eq!(
        hex(&enc_i128(i128::MAX)),
        format!("c2507f{}", "ff".repeat(15))
    );
    for v in [-(1 << 64) - 1, -(1 << 100), i128::MIN] {
        assert_eq!(enc_i128(v)[0], 0xc3, "{v}");
    }
    // The old layout of i64::MIN: tag 2 over 16 two's-complement bytes. Read as the positive
    // number it says it is, it is far above i128::MAX, so it is refused.
    let mut old = [0xff_u8; 16];
    old[8..].copy_from_slice(&[0x80, 0, 0, 0, 0, 0, 0, 0]);
    assert!(dec_i128(&bignum(&old)).is_err());
}

#[test]
fn i128_decode_refuses_what_does_not_fit() {
    // 2^127 is one above i128::MAX.
    let mut two_pow_127 = [0u8; 16];
    two_pow_127[0] = 0x80;
    assert!(dec_i128(&bignum(&two_pow_127)).is_err());
    // -1 - 2^127 is one below i128::MIN.
    assert!(dec_i128(&negative_bignum(&two_pow_127)).is_err());
    assert_eq!(
        dec_i128(&negative_bignum(&i128::MAX.to_be_bytes())).unwrap(),
        i128::MIN
    );
    assert!(dec_i128(&bignum(&[1; 17])).is_err());
    let other_tag = encode_with(|e| {
        e.tag(Tag::new(4)).unwrap().bytes(&[1]).unwrap();
    });
    assert!(dec_i128(&other_tag).is_err());
    assert!(dec_i128(&encode_with(|e| {
        e.bool(true).unwrap();
    }))
    .is_err());
    assert!(dec_i128(&[]).is_err());
}

#[test]
fn u256_full_value_takes_35_bytes() {
    let bytes = enc_u256(U256::MAX);
    assert_eq!(bytes.len(), 35);
    assert_eq!(hex(&bytes), format!("c25820{}", "ff".repeat(32)));
    assert_eq!(hex(&enc_u256(U256::ZERO)), "00");
}

#[test]
fn u256_decode_refuses_what_does_not_fit() {
    assert!(dec_u256(&bignum(&[1; 33])).is_err());
    assert!(dec_u256(&negative_bignum(&[1])).is_err());
    assert!(dec_u256(&enc_i128(-5)).is_err());
    assert_eq!(dec_u256(&bignum(&[0; 40])).unwrap(), U256::ZERO);
}

#[test]
fn principals_of_0_to_29_bytes_round_trip() {
    for len in [0usize, 1, 10, 28, 29] {
        let p = Principal::from_slice(&vec![0xA5; len]);
        let bytes = enc_principal(p);
        assert_eq!(bytes.len(), len + 1 + usize::from(len >= 24));
        assert_eq!(dec_principal(&bytes).unwrap(), p);
    }
}

#[test]
fn principal_of_30_bytes_is_refused() {
    let bytes = encode_with(|e| {
        e.bytes(&[1; 30]).unwrap();
    });
    let err = dec_principal(&bytes).unwrap_err();
    assert!(err.to_string().contains("at most 29 bytes"), "{err}");
    assert!(dec_principal(&enc_u128(1)).is_err());
}

#[test]
fn principal_lists_round_trip_and_refuse_a_bad_entry() {
    let list = vec![
        Principal::management_canister(),
        Principal::anonymous(),
        Principal::from_slice(&[0xFF; 29]),
    ];
    assert_eq!(dec_principals(&enc_principals(&list)).unwrap(), list);
    assert_eq!(
        dec_principals(&enc_principals(&[])).unwrap(),
        Vec::<Principal>::new()
    );
    let bad = encode_with(|e| {
        e.array(2)
            .unwrap()
            .bytes(&[1])
            .unwrap()
            .bytes(&[2; 30])
            .unwrap();
    });
    assert!(dec_principals(&bad).is_err());
}

#[test]
fn default_subaccount_is_an_empty_byte_string() {
    assert_eq!(hex(&enc_subaccount(DEFAULT_SUBACCOUNT)), "40");
    assert_eq!(dec_subaccount(&[0x40]).unwrap(), DEFAULT_SUBACCOUNT);
    let other = [0xFF; 32];
    assert_eq!(dec_subaccount(&enc_subaccount(other)).unwrap(), other);
    let mut one = [0u8; 32];
    one[31] = 1;
    assert_eq!(dec_subaccount(&enc_subaccount(one)).unwrap(), one);
}

#[test]
fn subaccount_of_31_or_33_bytes_is_refused() {
    for len in [1usize, 31, 33] {
        let bytes = encode_with(|e| {
            e.bytes(&vec![7; len]).unwrap();
        });
        assert!(dec_subaccount(&bytes).is_err(), "{len}");
    }
    // 32 zero bytes are the default subaccount, written the long way.
    let long_default = encode_with(|e| {
        e.bytes(&[0; 32]).unwrap();
    });
    assert_eq!(dec_subaccount(&long_default).unwrap(), DEFAULT_SUBACCOUNT);
    assert!(dec_subaccount(&enc_u128(0)).is_err());
}

fn any_u256() -> impl Strategy<Value = U256> {
    any::<[u8; 32]>().prop_map(U256::from_be_bytes)
}

/// Numbers with any count of significant bytes, so every length of the encoding shows up.
fn any_short_u256() -> impl Strategy<Value = U256> {
    (any_u256(), 0usize..=256).prop_map(|(v, bits)| v >> bits)
}

proptest! {
    #[test]
    fn u128_round_trips(v in any::<u128>(), shift in 0u32..128) {
        let v = v >> shift;
        prop_assert_eq!(dec_u128(&enc_u128(v)).unwrap(), v);
    }

    #[test]
    fn i128_round_trips(v in any::<i128>(), shift in 0u32..128) {
        let v = v >> shift;
        prop_assert_eq!(dec_i128(&enc_i128(v)).unwrap(), v);
    }

    #[test]
    fn u256_round_trips_without_leading_zeros(v in any_short_u256()) {
        let bytes = enc_u256(v);
        prop_assert_eq!(dec_u256(&bytes).unwrap(), v);
        if v > U256::from(u64::MAX) {
            // Tag 2, a byte string header, then digits whose first byte is not zero.
            let digits = &bytes[bytes.len() - v.byte_len()..];
            prop_assert_ne!(digits[0], 0);
        }
    }

    #[test]
    fn decoders_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..64)) {
        let _ = dec_u128(&bytes);
        let _ = dec_opt_u128(&bytes);
        let _ = dec_i128(&bytes);
        let _ = dec_u256(&bytes);
        let _ = dec_principal(&bytes);
        let _ = dec_principals(&bytes);
        let _ = dec_subaccount(&bytes);
    }
}

//! CBOR encodings for the types minicbor does not cover, used through `#[cbor(with = ...)]`.
//!
//! Wide integers (`u128`, `i128`, `U256`) use the standard CBOR forms of RFC 8949: a plain
//! CBOR integer when the value fits in 64 bits (one to nine bytes), otherwise tag 2 (positive
//! bignum) or tag 3 (negative bignum, which holds -1 - n) followed by a byte string with the
//! big-endian value. The encoder writes no leading zero bytes. So small amounts stay small,
//! a full 256-bit fee growth costs 35 bytes, and any CBOR tool reads the numbers correctly.
//!
//! A principal is a byte string with its raw bytes (0 to 29). A subaccount is a byte string
//! of 32 bytes, or an empty byte string for the default (all-zero) subaccount, which most
//! accounts use.
//!
//! Decoding never panics: wrong types, values that do not fit and principals longer than
//! 29 bytes are errors.

use alloy_primitives::U256;
use candid::Principal;
use minicbor::data::{Int, Tag, Type};
use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};

use super::DEFAULT_SUBACCOUNT;

/// CBOR tag of a positive bignum.
const POSITIVE_BIGNUM: u64 = 2;
/// CBOR tag of a negative bignum.
const NEGATIVE_BIGNUM: u64 = 3;

/// `u128` fields.
pub mod uint128 {
    use super::*;

    pub fn encode<Ctx, W: Write>(
        v: &u128,
        e: &mut Encoder<W>,
        _: &mut Ctx,
    ) -> Result<(), encode::Error<W::Error>> {
        write_unsigned(e, &v.to_be_bytes())
    }

    pub fn decode<Ctx>(d: &mut Decoder<'_>, _: &mut Ctx) -> Result<u128, decode::Error> {
        read_unsigned::<16>(d).map(u128::from_be_bytes)
    }
}

/// `Option<u128>` fields; `None` is CBOR null.
pub mod opt_uint128 {
    use super::*;

    pub fn encode<Ctx, W: Write>(
        v: &Option<u128>,
        e: &mut Encoder<W>,
        ctx: &mut Ctx,
    ) -> Result<(), encode::Error<W::Error>> {
        match v {
            Some(v) => uint128::encode(v, e, ctx),
            None => {
                e.null()?;
                Ok(())
            }
        }
    }

    pub fn decode<Ctx>(d: &mut Decoder<'_>, ctx: &mut Ctx) -> Result<Option<u128>, decode::Error> {
        if d.datatype()? == Type::Null {
            d.null()?;
            return Ok(None);
        }
        uint128::decode(d, ctx).map(Some)
    }
}

/// `i128` fields.
pub mod int128 {
    use super::*;

    pub fn encode<Ctx, W: Write>(
        v: &i128,
        e: &mut Encoder<W>,
        _: &mut Ctx,
    ) -> Result<(), encode::Error<W::Error>> {
        if let Ok(small) = Int::try_from(*v) {
            e.int(small)?;
            return Ok(());
        }
        if v.is_negative() {
            // Tag 3 holds -1 - n, which is the bitwise complement of n.
            write_bignum(e, NEGATIVE_BIGNUM, &(!*v).to_be_bytes())
        } else {
            write_bignum(e, POSITIVE_BIGNUM, &v.to_be_bytes())
        }
    }

    pub fn decode<Ctx>(d: &mut Decoder<'_>, _: &mut Ctx) -> Result<i128, decode::Error> {
        if d.datatype()? != Type::Tag {
            return Ok(i128::from(d.int()?));
        }
        let tag = d.tag()?.as_u64();
        let magnitude = i128::try_from(u128::from_be_bytes(read_digits::<16>(d)?))
            .map_err(|_| decode::Error::message("integer does not fit in i128"))?;
        match tag {
            POSITIVE_BIGNUM => Ok(magnitude),
            // -1 - magnitude, which fits because magnitude is at most i128::MAX.
            NEGATIVE_BIGNUM => Ok(!magnitude),
            _ => Err(decode::Error::message("expected a bignum tag")),
        }
    }
}

/// `U256` fields.
pub mod uint256 {
    use super::*;

    pub fn encode<Ctx, W: Write>(
        v: &U256,
        e: &mut Encoder<W>,
        _: &mut Ctx,
    ) -> Result<(), encode::Error<W::Error>> {
        write_unsigned(e, &v.to_be_bytes::<32>())
    }

    pub fn decode<Ctx>(d: &mut Decoder<'_>, _: &mut Ctx) -> Result<U256, decode::Error> {
        read_unsigned::<32>(d).map(U256::from_be_bytes)
    }
}

/// `Principal` fields.
pub mod principal {
    use super::*;

    pub fn encode<Ctx, W: Write>(
        v: &Principal,
        e: &mut Encoder<W>,
        ctx: &mut Ctx,
    ) -> Result<(), encode::Error<W::Error>> {
        PrincipalBytes(*v).encode(e, ctx)
    }

    pub fn decode<Ctx>(d: &mut Decoder<'_>, ctx: &mut Ctx) -> Result<Principal, decode::Error> {
        PrincipalBytes::decode(d, ctx).map(|p| p.0)
    }
}

/// `Vec<Principal>` fields: an array of byte strings.
pub mod principals {
    use super::*;

    pub fn encode<Ctx, W: Write>(
        v: &[Principal],
        e: &mut Encoder<W>,
        ctx: &mut Ctx,
    ) -> Result<(), encode::Error<W::Error>> {
        v.iter()
            .copied()
            .map(PrincipalBytes)
            .collect::<Vec<_>>()
            .encode(e, ctx)
    }

    pub fn decode<Ctx>(
        d: &mut Decoder<'_>,
        ctx: &mut Ctx,
    ) -> Result<Vec<Principal>, decode::Error> {
        Vec::<PrincipalBytes>::decode(d, ctx).map(|v| v.into_iter().map(|p| p.0).collect())
    }
}

/// The 32-byte subaccount of an `Account`: empty bytes stand for the default subaccount.
pub mod subaccount {
    use super::*;

    pub fn encode<Ctx, W: Write>(
        v: &[u8; 32],
        e: &mut Encoder<W>,
        _: &mut Ctx,
    ) -> Result<(), encode::Error<W::Error>> {
        let bytes: &[u8] = if *v == DEFAULT_SUBACCOUNT { &[] } else { v };
        e.bytes(bytes)?;
        Ok(())
    }

    pub fn decode<Ctx>(d: &mut Decoder<'_>, _: &mut Ctx) -> Result<[u8; 32], decode::Error> {
        let bytes = d.bytes()?;
        if bytes.is_empty() {
            return Ok(DEFAULT_SUBACCOUNT);
        }
        <[u8; 32]>::try_from(bytes).map_err(|_| decode::Error::message("a subaccount has 32 bytes"))
    }
}

/// A principal as a byte string, so that vectors of principals can use minicbor's own
/// container encodings.
struct PrincipalBytes(Principal);

impl<C> Encode<C> for PrincipalBytes {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        _: &mut C,
    ) -> Result<(), encode::Error<W::Error>> {
        e.bytes(self.0.as_slice())?;
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for PrincipalBytes {
    fn decode(d: &mut Decoder<'b>, _: &mut C) -> Result<Self, decode::Error> {
        Principal::try_from_slice(d.bytes()?)
            .map(Self)
            .map_err(|_| decode::Error::message("a principal has at most 29 bytes"))
    }
}

/// Writes a non-negative number given as big-endian bytes, in the shortest standard form.
fn write_unsigned<W: Write>(e: &mut Encoder<W>, be: &[u8]) -> Result<(), encode::Error<W::Error>> {
    let digits = without_leading_zeros(be);
    if digits.len() <= 8 {
        e.u64(u64::from_be_bytes(right_aligned(digits)))?;
        Ok(())
    } else {
        write_bignum(e, POSITIVE_BIGNUM, digits)
    }
}

fn write_bignum<W: Write>(
    e: &mut Encoder<W>,
    tag: u64,
    be: &[u8],
) -> Result<(), encode::Error<W::Error>> {
    e.tag(Tag::new(tag))?.bytes(without_leading_zeros(be))?;
    Ok(())
}

/// Reads a non-negative number of at most `N` bytes as big-endian bytes.
fn read_unsigned<const N: usize>(d: &mut Decoder<'_>) -> Result<[u8; N], decode::Error> {
    const { assert!(N >= 8) };
    if d.datatype()? != Type::Tag {
        return Ok(right_aligned(&d.u64()?.to_be_bytes()));
    }
    if d.tag()?.as_u64() != POSITIVE_BIGNUM {
        return Err(decode::Error::message("expected a positive bignum"));
    }
    read_digits(d)
}

/// Reads the byte string of a bignum, which must fit in `N` bytes.
fn read_digits<const N: usize>(d: &mut Decoder<'_>) -> Result<[u8; N], decode::Error> {
    let digits = without_leading_zeros(d.bytes()?);
    if digits.len() > N {
        return Err(decode::Error::message("integer too large"));
    }
    Ok(right_aligned(digits))
}

fn without_leading_zeros(be: &[u8]) -> &[u8] {
    let start = be.iter().position(|b| *b != 0).unwrap_or(be.len());
    be.get(start..).unwrap_or_default()
}

/// Copies `digits` into the low end of an `N`-byte big-endian buffer. Callers check that
/// `digits` fits.
fn right_aligned<const N: usize>(digits: &[u8]) -> [u8; N] {
    let mut out = [0u8; N];
    out.iter_mut()
        .rev()
        .zip(digits.iter().rev())
        .for_each(|(slot, digit)| *slot = *digit);
    out
}

#[cfg(test)]
mod tests;

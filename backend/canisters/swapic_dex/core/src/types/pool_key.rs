use std::cmp::Ordering;

use candid::Principal;
use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};

use super::TokenId;

/// A swap fee in pips (millionths). It is always below 1,000,000 pips (100%).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Fee(u32);

/// A fee of 1,000,000 pips or more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeeError {
    pub pips: u32,
}

impl Fee {
    /// 100% in pips. Every fee is below it.
    pub const DENOMINATOR: u32 = 1_000_000;

    pub fn new(pips: u32) -> Result<Self, FeeError> {
        if pips < Self::DENOMINATOR {
            Ok(Self(pips))
        } else {
            Err(FeeError { pips })
        }
    }

    pub fn pips(self) -> u32 {
        self.0
    }
}

impl<C> Encode<C> for Fee {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        _: &mut C,
    ) -> Result<(), encode::Error<W::Error>> {
        e.u32(self.0)?;
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for Fee {
    fn decode(d: &mut Decoder<'b>, _: &mut C) -> Result<Self, decode::Error> {
        Self::new(d.u32()?)
            .map_err(|_| decode::Error::message("a fee must be below 1,000,000 pips"))
    }
}

/// The distance between usable ticks of a pool: 1 to 16,383.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TickSpacing(i32);

/// A tick spacing outside 1 to 16,383.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TickSpacingError {
    pub spacing: i32,
}

impl TickSpacing {
    pub const MIN: i32 = 1;
    pub const MAX: i32 = 16_383;

    pub fn new(spacing: i32) -> Result<Self, TickSpacingError> {
        if (Self::MIN..=Self::MAX).contains(&spacing) {
            Ok(Self(spacing))
        } else {
            Err(TickSpacingError { spacing })
        }
    }

    pub fn get(self) -> i32 {
        self.0
    }
}

impl<C> Encode<C> for TickSpacing {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        _: &mut C,
    ) -> Result<(), encode::Error<W::Error>> {
        e.i32(self.0)?;
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for TickSpacing {
    fn decode(d: &mut Decoder<'b>, _: &mut C) -> Result<Self, decode::Error> {
        Self::new(d.i32()?)
            .map_err(|_| decode::Error::message("a tick spacing must be 1 to 16,383"))
    }
}

/// The identity of a pool: two tokens and a fee tier. `token0` is the token whose ledger
/// principal sorts first (principal order), so one pair and fee name exactly one pool.
///
/// The derived order (token0, token1, fee) is the byte order of `keys::PoolKeyBytes`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PoolKey {
    pub token0: TokenId,
    pub token1: TokenId,
    pub fee: Fee,
}

/// Why two tokens do not make a pool key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoolKeyError {
    /// Both sides are the same token.
    SameToken,
    /// The tokens were given in the wrong order.
    NotSorted,
}

impl PoolKey {
    /// The key of a pool whose tokens are given in canonical order: the first token's ledger
    /// must sort before the second's. Each token comes with its ledger principal.
    pub fn new(
        token0: (TokenId, Principal),
        token1: (TokenId, Principal),
        fee: Fee,
    ) -> Result<Self, PoolKeyError> {
        match token0.1.cmp(&token1.1) {
            Ordering::Less if token0.0 != token1.0 => Ok(Self {
                token0: token0.0,
                token1: token1.0,
                fee,
            }),
            Ordering::Greater => Err(PoolKeyError::NotSorted),
            _ => Err(PoolKeyError::SameToken),
        }
    }

    /// The key of the pool between two tokens given in any order.
    pub fn sorted(
        a: (TokenId, Principal),
        b: (TokenId, Principal),
        fee: Fee,
    ) -> Result<Self, PoolKeyError> {
        if b.1 < a.1 {
            Self::new(b, a, fee)
        } else {
            Self::new(a, b, fee)
        }
    }
}

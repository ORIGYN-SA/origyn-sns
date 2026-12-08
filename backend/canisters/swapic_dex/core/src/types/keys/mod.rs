//! Fixed-size byte keys for the canister's stable maps.
//!
//! Every number is big-endian, and signed numbers have their sign bit flipped, so the byte
//! order of two keys is the order of the values they encode. Range scans over a prefix
//! (one pool's ticks, one principal's accounts) therefore walk exactly the wanted rows.
//!
//! The canister stores the inner byte arrays; `decode` turns stored bytes back into values
//! and refuses bytes that no value encodes to.

use candid::Principal;

use super::{Account, Fee, PoolId, PoolKey, PositionId, TokenId, TransferId};

/// Why stored key bytes do not decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyError {
    /// The length byte of a principal is above 29.
    PrincipalTooLong { len: u8 },
    /// A byte after the principal's last byte is not zero.
    PaddingNotZero,
    /// The fee of a pool key is 1,000,000 pips or more.
    InvalidFee { pips: u32 },
    /// A pool key names the same token twice.
    SameToken,
}

/// A principal: its length, then its bytes padded with zeros to 29 (30 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PrincipalKey(pub [u8; 30]);

/// An account: the owner's `PrincipalKey`, then the 32-byte subaccount (62 bytes). All
/// accounts of one principal sit next to each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AccountKey(pub [u8; 62]);

/// A tick of a pool: pool id, then the tick with its sign bit flipped (8 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TickKey(pub [u8; 8]);

/// A bitmap word of a pool: pool id, then the word index with its sign bit flipped (6 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WordKey(pub [u8; 6]);

/// A pool key: token0, token1 and fee in pips (12 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PoolKeyBytes(pub [u8; 12]);

/// A balance row: `AccountKey`, then the token id (66 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BalanceKey(pub [u8; 66]);

/// A position owner index entry: `AccountKey`, then the position number (70 bytes), so one
/// account's positions are one range in opening order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PositionOwnerKey(pub [u8; 70]);

/// A transfer owner index entry: `AccountKey`, then the transfer id (70 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TransferOwnerKey(pub [u8; 70]);

impl PrincipalKey {
    pub fn new(principal: &Principal) -> Self {
        let bytes = principal.as_slice();
        // A principal has at most 29 bytes, so its length always fits in one byte.
        let len = u8::try_from(bytes.len()).unwrap_or(u8::MAX);
        Self(concat(&[&[len], bytes]))
    }

    pub fn decode(&self) -> Result<Principal, KeyError> {
        let mut bytes = self.0.iter().copied();
        let [len] = take::<1>(&mut bytes);
        let data = take::<29>(&mut bytes);
        let (used, padding) = data
            .split_at_checked(usize::from(len))
            .ok_or(KeyError::PrincipalTooLong { len })?;
        if padding.iter().any(|b| *b != 0) {
            return Err(KeyError::PaddingNotZero);
        }
        Principal::try_from_slice(used).map_err(|_| KeyError::PrincipalTooLong { len })
    }
}

impl AccountKey {
    pub fn new(account: &Account) -> Self {
        Self(concat(&[
            &PrincipalKey::new(&account.owner).0,
            &account.subaccount,
        ]))
    }

    pub fn decode(&self) -> Result<Account, KeyError> {
        let mut bytes = self.0.iter().copied();
        let owner = PrincipalKey(take(&mut bytes)).decode()?;
        Ok(Account {
            owner,
            subaccount: take(&mut bytes),
        })
    }
}

impl TickKey {
    pub fn new(pool: PoolId, tick: i32) -> Self {
        Self(concat(&[&pool.0.to_be_bytes(), &flip_i32(tick)]))
    }

    pub fn decode(&self) -> (PoolId, i32) {
        let mut bytes = self.0.iter().copied();
        let pool = PoolId(u32::from_be_bytes(take(&mut bytes)));
        (pool, unflip_i32(take(&mut bytes)))
    }
}

impl WordKey {
    pub fn new(pool: PoolId, word: i16) -> Self {
        Self(concat(&[&pool.0.to_be_bytes(), &flip_i16(word)]))
    }

    pub fn decode(&self) -> (PoolId, i16) {
        let mut bytes = self.0.iter().copied();
        let pool = PoolId(u32::from_be_bytes(take(&mut bytes)));
        (pool, unflip_i16(take(&mut bytes)))
    }
}

impl PoolKeyBytes {
    pub fn new(key: &PoolKey) -> Self {
        Self(concat(&[
            &key.token0.0.to_be_bytes(),
            &key.token1.0.to_be_bytes(),
            &key.fee.pips().to_be_bytes(),
        ]))
    }

    pub fn decode(&self) -> Result<PoolKey, KeyError> {
        let mut bytes = self.0.iter().copied();
        let token0 = TokenId(u32::from_be_bytes(take(&mut bytes)));
        let token1 = TokenId(u32::from_be_bytes(take(&mut bytes)));
        let pips = u32::from_be_bytes(take(&mut bytes));
        let fee = Fee::new(pips).map_err(|_| KeyError::InvalidFee { pips })?;
        if token0 == token1 {
            return Err(KeyError::SameToken);
        }
        Ok(PoolKey {
            token0,
            token1,
            fee,
        })
    }
}

impl BalanceKey {
    pub fn new(account: &Account, token: TokenId) -> Self {
        Self(concat(&[
            &AccountKey::new(account).0,
            &token.0.to_be_bytes(),
        ]))
    }

    pub fn decode(&self) -> Result<(Account, TokenId), KeyError> {
        let mut bytes = self.0.iter().copied();
        let account = AccountKey(take(&mut bytes)).decode()?;
        Ok((account, TokenId(u32::from_be_bytes(take(&mut bytes)))))
    }
}

impl PositionOwnerKey {
    pub fn new(owner: &Account, position: PositionId) -> Self {
        Self(concat(&[
            &AccountKey::new(owner).0,
            &position.0.to_be_bytes(),
        ]))
    }

    pub fn decode(&self) -> Result<(Account, PositionId), KeyError> {
        let mut bytes = self.0.iter().copied();
        let owner = AccountKey(take(&mut bytes)).decode()?;
        Ok((owner, PositionId(u64::from_be_bytes(take(&mut bytes)))))
    }
}

impl TransferOwnerKey {
    pub fn new(owner: &Account, transfer: TransferId) -> Self {
        Self(concat(&[
            &AccountKey::new(owner).0,
            &transfer.0.to_be_bytes(),
        ]))
    }

    pub fn decode(&self) -> Result<(Account, TransferId), KeyError> {
        let mut bytes = self.0.iter().copied();
        let owner = AccountKey(take(&mut bytes)).decode()?;
        Ok((owner, TransferId(u64::from_be_bytes(take(&mut bytes)))))
    }
}

/// The big-endian bytes of `tick` with the sign bit flipped, so negative ticks sort first.
fn flip_i32(tick: i32) -> [u8; 4] {
    (u32::from_be_bytes(tick.to_be_bytes()) ^ 0x8000_0000).to_be_bytes()
}

fn unflip_i32(bytes: [u8; 4]) -> i32 {
    i32::from_be_bytes((u32::from_be_bytes(bytes) ^ 0x8000_0000).to_be_bytes())
}

fn flip_i16(word: i16) -> [u8; 2] {
    (u16::from_be_bytes(word.to_be_bytes()) ^ 0x8000).to_be_bytes()
}

fn unflip_i16(bytes: [u8; 2]) -> i16 {
    i16::from_be_bytes((u16::from_be_bytes(bytes) ^ 0x8000).to_be_bytes())
}

/// Joins `parts` into one `N`-byte array. Every caller passes parts that add up to `N`.
fn concat<const N: usize>(parts: &[&[u8]]) -> [u8; N] {
    let mut out = [0u8; N];
    out.iter_mut()
        .zip(parts.iter().flat_map(|part| part.iter()))
        .for_each(|(slot, byte)| *slot = *byte);
    out
}

/// The next `N` bytes of `bytes`. Every caller reads exactly the bytes of its key.
fn take<const N: usize>(bytes: &mut impl Iterator<Item = u8>) -> [u8; N] {
    let mut out = [0u8; N];
    out.iter_mut()
        .zip(bytes)
        .for_each(|(slot, byte)| *slot = byte);
    out
}

#[cfg(test)]
mod tests;

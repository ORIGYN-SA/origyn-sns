//! A SHA-256 hash: a canister's module hash or the tip of the event log, shown as hex.

use std::fmt;
use std::str::FromStr;

use serde::{Serialize, Serializer};

#[cfg(test)]
mod tests;

/// 32 bytes, written as 64 lowercase hex digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Hash256(pub [u8; 32]);

/// Why text or bytes are not a hash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HashError {
    /// The text is not hex.
    NotHex { text: String },
    /// The hash has `len` bytes instead of 32.
    Length { len: usize },
}

impl Hash256 {
    /// The hash in `bytes`, which must be 32 long.
    pub fn from_slice(bytes: &[u8]) -> Result<Self, HashError> {
        <[u8; 32]>::try_from(bytes)
            .map(Self)
            .map_err(|_| HashError::Length { len: bytes.len() })
    }
}

impl FromStr for Hash256 {
    type Err = HashError;

    /// Reads 64 hex digits; a leading `0x` is allowed.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let digits = text.strip_prefix("0x").unwrap_or(text);
        let bytes = hex::decode(digits).map_err(|_| HashError::NotHex {
            text: text.to_owned(),
        })?;
        Self::from_slice(&bytes)
    }
}

impl fmt::Display for Hash256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex::encode(self.0))
    }
}

impl Serialize for Hash256 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl fmt::Display for HashError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotHex { text } => write!(f, "{text:?} is not a hex hash"),
            Self::Length { len } => write!(f, "a hash has 32 bytes, not {len}"),
        }
    }
}

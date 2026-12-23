use candid::Principal;
use minicbor::{Decode, Encode};

use super::cbor;

/// The subaccount ICRC-1 uses when none is given.
pub const DEFAULT_SUBACCOUNT: [u8; 32] = [0; 32];

/// An ICRC-1 account, normalized: the subaccount is always present, and a missing one is
/// stored as 32 zero bytes, which ICRC-1 treats as the same account. So two values that
/// name the same account are always equal, as map keys too.
///
/// The derived order (owner, then subaccount) is the byte order of `keys::AccountKey`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode)]
pub struct Account {
    #[cbor(n(0), with = "cbor::principal")]
    pub owner: Principal,
    #[cbor(n(1), with = "cbor::subaccount")]
    pub subaccount: [u8; 32],
}

/// Why wire account data is not a valid account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountError {
    /// A subaccount must have exactly 32 bytes.
    InvalidSubaccount { len: usize },
}

impl Account {
    /// The account of `owner` with an optional subaccount (none means the default one).
    pub fn new(owner: Principal, subaccount: Option<[u8; 32]>) -> Self {
        Self {
            owner,
            subaccount: subaccount.unwrap_or(DEFAULT_SUBACCOUNT),
        }
    }

    /// The account of `owner` with a subaccount given as wire bytes, which must be 32 long.
    pub fn from_wire(owner: Principal, subaccount: Option<&[u8]>) -> Result<Self, AccountError> {
        let subaccount = match subaccount {
            None => DEFAULT_SUBACCOUNT,
            Some(bytes) => <[u8; 32]>::try_from(bytes)
                .map_err(|_| AccountError::InvalidSubaccount { len: bytes.len() })?,
        };
        Ok(Self { owner, subaccount })
    }

    /// The subaccount as the wire shows it: `None` for the default subaccount.
    pub fn wire_subaccount(&self) -> Option<[u8; 32]> {
        (self.subaccount != DEFAULT_SUBACCOUNT).then_some(self.subaccount)
    }
}

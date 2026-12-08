use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};

use crate::types::cbor;

/// Error text from a ledger or a reject, at most 256 bytes. Longer text is cut at a character
/// boundary when the value is made, so stored records and events stay small whatever a
/// ledger answers.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ErrorText(String);

impl ErrorText {
    pub const MAX_BYTES: usize = 256;

    pub fn new(text: &str) -> Self {
        let end = (0..=text.len().min(Self::MAX_BYTES))
            .rev()
            .find(|end| text.is_char_boundary(*end))
            .unwrap_or(0);
        Self(text.get(..end).unwrap_or_default().to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<C> Encode<C> for ErrorText {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        _: &mut C,
    ) -> Result<(), encode::Error<W::Error>> {
        e.str(&self.0)?;
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for ErrorText {
    fn decode(d: &mut Decoder<'b>, _: &mut C) -> Result<Self, decode::Error> {
        let text = d.str()?;
        if text.len() > Self::MAX_BYTES {
            return Err(decode::Error::message("error text longer than 256 bytes"));
        }
        Ok(Self(text.to_owned()))
    }
}

/// A ledger's own refusal: the union of the ICRC-1 `TransferError` and the ICRC-2
/// `TransferFromError`. Amounts the ledger reports are informational; the settlement never
/// uses them (in particular never `expected_fee`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub enum LedgerError {
    #[n(0)]
    BadFee {
        #[cbor(n(0), with = "cbor::uint128")]
        expected_fee: u128,
    },
    #[n(1)]
    BadBurn {
        #[cbor(n(0), with = "cbor::uint128")]
        min_burn_amount: u128,
    },
    #[n(2)]
    InsufficientFunds {
        #[cbor(n(0), with = "cbor::uint128")]
        balance: u128,
    },
    #[n(3)]
    InsufficientAllowance {
        #[cbor(n(0), with = "cbor::uint128")]
        allowance: u128,
    },
    #[n(4)]
    TooOld,
    #[n(5)]
    CreatedInFuture {
        #[n(0)]
        ledger_time: u64,
    },
    #[n(6)]
    Duplicate {
        #[cbor(n(0), with = "cbor::uint128")]
        duplicate_of: u128,
    },
    #[n(7)]
    TemporarilyUnavailable,
    #[n(8)]
    GenericError {
        #[cbor(n(0), with = "cbor::uint128")]
        error_code: u128,
        #[n(1)]
        message: ErrorText,
    },
}

/// One ledger call's result, as the canister classified it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub enum LedgerReply {
    /// The ledger executed this attempt.
    #[n(0)]
    Executed {
        #[cbor(n(0), with = "cbor::uint128")]
        block_index: u128,
    },
    /// The ledger answered with an error: a definite answer that this attempt did not execute.
    #[n(1)]
    Refused(#[n(0)] LedgerError),
    /// The call was rejected without reaching the ledger's logic (destination stopped, queue
    /// full, ledger trapped): this attempt did not execute.
    #[n(2)]
    Rejected {
        #[n(0)]
        message: ErrorText,
    },
    /// No definite answer: the call timed out (`SysUnknown`) or the reply did not decode.
    /// This attempt may or may not have executed.
    #[n(3)]
    Unknown {
        #[n(0)]
        message: ErrorText,
    },
}

impl LedgerReply {
    /// Short text for the record's `last_error`.
    pub fn describe(&self) -> ErrorText {
        ErrorText::new(&format!("{self:?}"))
    }
}

/// Why a transfer failed for sure (nothing executed). Variant 1 is retired and never reused.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub enum FailCause {
    /// The reply that proved it.
    #[n(0)]
    Reply(#[n(0)] LedgerReply),
    /// The ledger refused a withdrawal's fee. It is never sent again with another fee, so
    /// what lands is never less than the amount the user set. `new_fee` is the fee the DEX
    /// read back from the ledger, `None` when it could not read it.
    #[n(2)]
    FeeChanged {
        #[cbor(n(0), with = "cbor::uint128")]
        old_fee: u128,
        #[cbor(n(1), with = "cbor::opt_uint128")]
        new_fee: Option<u128>,
    },
}

/// Why a transfer was rebuilt with a new `created_at_time` and sent once more. Variant 0 is
/// retired and never reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub enum RetryReason {
    #[n(1)]
    TooOld,
    #[n(2)]
    CreatedInFuture,
}

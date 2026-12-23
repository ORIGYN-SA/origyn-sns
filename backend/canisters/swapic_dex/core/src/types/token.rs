use candid::Principal;
use minicbor::{Decode, Encode};

use super::{cbor, Account, EventId, TransferId};

/// Which ledger code a token runs, as the approval proposal states it. It decides whether a
/// transfer whose reply was lost may be sent again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub enum LedgerKind {
    /// DFINITY's ICRC or ICP ledger code: an identical retry after a lost reply is answered
    /// Duplicate if the first attempt executed, so retries are safe.
    #[n(0)]
    Dfinity,
    /// Any other ICRC-2 ledger: a retry after a lost reply could pay twice, so the transfer
    /// waits for an SNS upgrade instead.
    #[n(1)]
    Other,
}

/// Who paused or resumed one token.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
pub enum TokenPauseBy {
    #[n(0)]
    Sns,
    #[n(1)]
    Guardian,
    /// The DEX itself, because the withdrawal `transfer` of the token was refused for lack of
    /// funds.
    #[n(2)]
    Dex {
        #[n(0)]
        transfer: TransferId,
    },
}

/// An approved token. Stored as CBOR; a later layout adds fields only as `Option`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct TokenInfo {
    #[cbor(n(0), with = "cbor::principal")]
    pub ledger: Principal,
    /// At most 32 bytes (checked by the approval).
    #[n(1)]
    pub symbol: String,
    #[n(2)]
    pub decimals: u8,
    /// The ledger fee, cached. It changes only after a withdrawal is refused with BadFee and
    /// the canister reads the ledger's fee again.
    #[cbor(n(3), with = "cbor::uint128")]
    pub fee: u128,
    #[n(4)]
    pub minting_account: Option<Account>,
    #[n(5)]
    pub approved_event: EventId,
    /// Per-token pause: everything involving the token stops. `paused_by` says who paused it.
    #[n(6)]
    pub paused: bool,
    #[n(7)]
    pub ledger_kind: LedgerKind,
    /// As read at approval, for the check tool.
    #[cbor(n(8), with = "minicbor::bytes")]
    pub ledger_module_hash: Option<[u8; 32]>,
    /// As read at approval, for the check tool.
    #[cbor(n(9), with = "cbor::principals")]
    pub ledger_controllers: Vec<Principal>,
    /// Who paused the token, while it is paused; `None` while it runs.
    #[n(10)]
    pub paused_by: Option<TokenPauseBy>,
}

impl TokenInfo {
    /// This token paused by `by`, or running again when `by` is `None`.
    pub fn with_pause(self, by: Option<TokenPauseBy>) -> Self {
        Self {
            paused: by.is_some(),
            paused_by: by,
            ..self
        }
    }
}

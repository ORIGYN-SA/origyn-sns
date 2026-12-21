//! Domain types shared by every module: ids, accounts, keys and stored rows.
//!
//! Rows are plain data. The CBOR encodings derived here are the encodings of the event log
//! and of the canister's CBOR rows, so field numbers are permanent and a later version adds
//! fields only as `Option`.

mod account;
pub(crate) mod cbor;
mod config;
mod ids;
pub mod keys;
mod pool_key;
mod rows;
mod token;

pub use account::{Account, AccountError, DEFAULT_SUBACCOUNT};
pub use config::{BuildVersion, Config, FeeTier, Limits, PauseState, PauseSwitch};
pub use ids::{EventId, IdKind, PoolId, PositionId, TokenId, TransferId};
pub use pool_key::{Fee, FeeError, PoolKey, PoolKeyError, TickSpacing, TickSpacingError};
pub use rows::{IdCounters, PoolState, PositionState, TickInfo};
pub use token::{LedgerKind, TokenInfo, TokenPauseBy};

#[cfg(test)]
mod tests;

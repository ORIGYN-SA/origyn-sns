//! Swapic DEX public types: init and upgrade arguments, every endpoint's arguments and responses.
//!
//! These are wire types. Amounts are `nat` and ids are plain numbers here; the canister turns
//! them into domain types once, at the endpoint, and refuses values that do not fit.

pub mod lifecycle;
pub mod queries;
pub mod types;
pub mod updates;

pub use lifecycle::*;
pub use queries::*;
pub use types::*;
pub use updates::*;

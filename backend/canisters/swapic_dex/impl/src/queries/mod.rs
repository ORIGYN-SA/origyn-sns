//! Query endpoints: thin wrappers over `views`, and over `flows` for the quotes.

mod candid;
mod get_balances;
mod get_config;
mod get_event_bytes;
mod get_events;
mod get_pool;
mod get_pools;
mod get_position;
mod get_positions;
mod get_ticks;
mod get_tokens;
mod get_transfer;
mod get_transfers;
mod http_request;
mod icrc10_supported_standards;
mod quote;
mod quote_many;

pub use get_balances::*;
pub use get_config::*;
pub use get_event_bytes::*;
pub use get_events::*;
pub use get_pool::*;
pub use get_pools::*;
pub use get_position::*;
pub use get_positions::*;
pub use get_ticks::*;
pub use get_tokens::*;
pub use get_transfer::*;
pub use get_transfers::*;
pub use icrc10_supported_standards::*;
pub use quote::*;
pub use quote_many::*;

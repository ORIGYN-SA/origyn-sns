//! Query methods: one module per method with its `Args` and `Response`.
//!
//! Lists are paged by key range: `start_after` is the last key of the previous page, and a
//! missing `limit` means 100. A limit above `max_page_size` is cut to it.

pub mod debug_state_dump;
pub mod get_balances;
pub mod get_config;
pub mod get_event_bytes;
pub mod get_events;
pub mod get_pool;
pub mod get_pools;
pub mod get_position;
pub mod get_positions;
pub mod get_ticks;
pub mod get_tokens;
pub mod get_transfer;
pub mod get_transfers;
pub mod icrc10_supported_standards;
pub mod quote;
pub mod quote_many;

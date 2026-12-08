//! Update methods: one module per method with its `Args` and `Response`.

pub mod add_liquidity;
pub mod collect_fees;
pub mod create_pool;
pub mod debug_replace_config_bytes;
pub mod deposit;
pub mod guardian_pause;
pub mod icrc21_canister_call_consent_message;
pub mod open_position;
pub mod remove_liquidity;
pub mod safety_actions;
pub mod settings_actions;
pub mod swap;
pub mod treasury_actions;
pub mod validate_safety_actions;
pub mod validate_settings_actions;
pub mod validate_treasury_actions;
pub mod withdraw;

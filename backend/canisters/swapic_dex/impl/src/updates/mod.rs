//! Update endpoints: thin wrappers over `custody`, `flows` and `governance`.

mod add_liquidity;
mod collect_fees;
mod create_pool;
mod deposit;
mod guardian_pause;
mod icrc21_canister_call_consent_message;
mod open_position;
mod remove_liquidity;
mod safety_actions;
mod settings_actions;
mod swap;
mod treasury_actions;
mod validate_safety_actions;
mod validate_settings_actions;
mod validate_treasury_actions;
mod withdraw;

pub use add_liquidity::*;
pub use collect_fees::*;
pub use create_pool::*;
pub use deposit::*;
pub use guardian_pause::*;
pub use icrc21_canister_call_consent_message::*;
pub use open_position::*;
pub use remove_liquidity::*;
pub use safety_actions::*;
pub use settings_actions::*;
pub use swap::*;
pub use treasury_actions::*;
pub use validate_safety_actions::*;
pub use validate_settings_actions::*;
pub use validate_treasury_actions::*;
pub use withdraw::*;

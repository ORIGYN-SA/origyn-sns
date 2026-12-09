//! Update endpoints: thin wrappers over `custody`, `flows` and `governance`.

mod deposit;
mod guardian_pause;
mod safety_actions;
mod settings_actions;
mod treasury_actions;
mod validate_safety_actions;
mod validate_settings_actions;
mod validate_treasury_actions;
mod withdraw;

pub use deposit::*;
pub use guardian_pause::*;
pub use safety_actions::*;
pub use settings_actions::*;
pub use treasury_actions::*;
pub use validate_safety_actions::*;
pub use validate_settings_actions::*;
pub use validate_treasury_actions::*;
pub use withdraw::*;

//! Update endpoints: thin wrappers over `custody`, `flows` and `governance`.

mod add_liquidity;
mod collect_fees;
mod create_pool;
mod deposit;
mod open_position;
mod remove_liquidity;
mod swap;
mod withdraw;

pub use add_liquidity::*;
pub use collect_fees::*;
pub use create_pool::*;
pub use deposit::*;
pub use open_position::*;
pub use remove_liquidity::*;
pub use swap::*;
pub use withdraw::*;

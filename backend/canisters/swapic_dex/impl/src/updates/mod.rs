//! Update endpoints: thin wrappers over `custody`, `flows` and `governance`.

mod deposit;
mod withdraw;

pub use deposit::*;
pub use withdraw::*;

//! The install and upgrade argument: `Init` for the first install, `Upgrade` for every later
//! version. The canister traps on the other one.

use candid::CandidType;
use serde::Deserialize;

pub mod init;
pub mod post_upgrade;

pub use init::InitArgs;
pub use post_upgrade::{TransferResolution, UpgradeArgs};

#[derive(CandidType, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Args {
    Init(InitArgs),
    Upgrade(UpgradeArgs),
}

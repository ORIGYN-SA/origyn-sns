use ic_cdk::update;
pub use swapic_dex_api_canister::deposit::{Args as DepositArgs, Response as DepositResponse};

use crate::custody;

/// Your wallet pays `amount` plus the ledger fee; your DEX balance gets exactly `amount`.
#[update(guard = "crate::limits::quota::<DepositArgs>")]
async fn deposit(args: DepositArgs) -> DepositResponse {
    custody::ic().deposit(args).await
}

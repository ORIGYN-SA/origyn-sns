use ic_cdk::post_upgrade;
use swapic_dex_core::store::Store;
use tracing::info;

use super::{upgrade, Args};
use crate::custody;
use crate::env::IcEnv;
use crate::state::{mutate_state, read_state};

/// `upgrade` runs first: it checks the stored layout before anything reads the config. Then
/// custody counts the open transfers again, starts the settle timer if any is open, and sends
/// the late deposits the upgrade's resolutions sent back once the upgrade has finished.
#[post_upgrade]
fn post_upgrade(args: Args) {
    let upgraded = match mutate_state(|state| upgrade(state, &IcEnv, args)) {
        Ok(upgraded) => upgraded,
        Err(error) => ic_cdk::trap(format!("upgrade refused: {error:?}")),
    };
    let test_mode = read_state(|state| state.store.config().test_mode);
    bity_ic_canister_logger::init(test_mode);
    custody::ic().restore(upgraded.refunds);
    info!("upgraded");
}

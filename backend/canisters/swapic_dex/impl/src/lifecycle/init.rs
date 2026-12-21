use ic_cdk::init;
use tracing::info;

use super::{install, Args};
use crate::env::IcEnv;
use crate::state::mutate_state;

#[init]
fn init(args: Args) {
    let test_mode = matches!(&args, Args::Init(init) if init.test_mode);
    bity_ic_canister_logger::init(test_mode);
    match mutate_state(|state| install(state, &IcEnv, args)) {
        Ok(_) => info!("installed"),
        Err(error) => ic_cdk::trap(format!("install refused: {error:?}")),
    }
}

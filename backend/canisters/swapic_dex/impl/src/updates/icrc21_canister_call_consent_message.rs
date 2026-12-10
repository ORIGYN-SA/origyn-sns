use ic_cdk::update;
pub use swapic_dex_api_canister::icrc21_canister_call_consent_message::{
    Args as ConsentMessageArgs, Response as ConsentMessageResponse,
};

use crate::consent;
use crate::env::{Env, IcEnv};
use crate::state::read_state;

/// ICRC-21: the text a wallet shows before the user signs a call to the DEX. Any caller may
/// ask, the anonymous principal included; asking changes nothing.
#[update(guard = "crate::limits::quota::<ConsentMessageArgs>")]
fn icrc21_canister_call_consent_message(args: ConsentMessageArgs) -> ConsentMessageResponse {
    let env = IcEnv;
    read_state(|state| {
        consent::consent_message(
            &state.store,
            env.caller(),
            env.canister_id(),
            env.now(),
            &args,
        )
    })
}

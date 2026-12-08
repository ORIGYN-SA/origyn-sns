use crate::env::{Env, IcEnv};
use crate::state::read_state;
use swapic_dex_core::store::Store;

/// The ic-cdk guard of every governance method: the caller must be SNS governance.
pub fn caller_is_sns_governance() -> Result<(), String> {
    read_state(|state| super::check_sns_governance(IcEnv.caller(), &state.store.config()))
}

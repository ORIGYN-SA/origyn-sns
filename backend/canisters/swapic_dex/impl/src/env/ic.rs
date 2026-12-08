use std::time::Duration;

use candid::Principal;

use super::{Env, Task};

/// The real IC.
#[derive(Clone, Copy, Debug, Default)]
pub struct IcEnv;

impl Env for IcEnv {
    fn now(&self) -> u64 {
        ic_cdk::api::time()
    }

    fn caller(&self) -> Principal {
        ic_cdk::api::msg_caller()
    }

    fn canister_id(&self) -> Principal {
        ic_cdk::api::canister_self()
    }

    fn set_certified_data(&self, data: &[u8; 32]) {
        ic_cdk::api::certified_data_set(data);
    }

    fn data_certificate(&self) -> Option<Vec<u8>> {
        ic_cdk::api::data_certificate()
    }

    fn schedule(&self, delay: Duration, task: Task) {
        ic_cdk_timers::set_timer(delay, task);
    }
}

use ic_cdk::query;
use types::{HttpRequest, HttpResponse};

use crate::http::{self, Runtime};
use crate::state::read_state;

#[query(hidden = true, guard = "crate::limits::quota::<HttpRequest>")]
fn http_request(request: HttpRequest) -> HttpResponse {
    let runtime = Runtime {
        now: ic_cdk::api::time(),
        cycles: ic_cdk::api::canister_cycle_balance(),
        stable_memory_bytes: ic_cdk::api::stable_size().saturating_mul(65_536),
        heap_memory_bytes: heap_memory_bytes(),
    };
    read_state(|state| http::respond(&request.url, state, &runtime))
}

#[cfg(target_arch = "wasm32")]
fn heap_memory_bytes() -> u64 {
    (core::arch::wasm32::memory_size(0) as u64).saturating_mul(65_536)
}

#[cfg(not(target_arch = "wasm32"))]
fn heap_memory_bytes() -> u64 {
    0
}

use ic_cdk::query;
pub use swapic_dex_api_canister::get_event_bytes::Response as GetEventBytesResponse;
use swapic_dex_api_canister::GetEventsArgs;

use crate::env::IcEnv;
use crate::state::read_state;
use crate::views;

#[query(guard = "crate::limits::quota::<GetEventsArgs>")]
fn get_event_bytes(args: GetEventsArgs) -> GetEventBytesResponse {
    read_state(|state| views::event_bytes_page(state, &IcEnv, &args))
}

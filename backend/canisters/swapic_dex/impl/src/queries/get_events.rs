use ic_cdk::query;
pub use swapic_dex_api_canister::get_events::{
    Args as GetEventsArgs, Response as GetEventsResponse,
};

use crate::state::read_state;
use crate::views;

#[query(guard = "crate::limits::quota::<GetEventsArgs>")]
fn get_events(args: GetEventsArgs) -> GetEventsResponse {
    read_state(|state| views::events_page(state, &args))
}

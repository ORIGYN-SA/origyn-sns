use ic_cdk::query;
pub use swapic_dex_api_canister::get_config::Response as GetConfigResponse;

use crate::state::read_state;
use crate::views;

#[query(guard = "crate::limits::quota::<()>")]
fn get_config() -> GetConfigResponse {
    read_state(views::config_view)
}

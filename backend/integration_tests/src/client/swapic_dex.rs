use crate::{generate_pocket_query_call, generate_pocket_update_call};

use swapic_dex_api_canister::*;

generate_pocket_update_call!(debug_replace_config_bytes);
generate_pocket_query_call!(debug_state_dump);
generate_pocket_query_call!(get_balances);
generate_pocket_query_call!(get_config);
generate_pocket_query_call!(get_event_bytes);
generate_pocket_query_call!(get_events);
generate_pocket_query_call!(get_ticks);
generate_pocket_query_call!(get_tokens);
generate_pocket_query_call!(get_transfer);
generate_pocket_query_call!(get_transfers);

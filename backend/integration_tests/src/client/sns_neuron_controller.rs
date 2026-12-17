use crate::generate_pocket_query_call;
use crate::generate_pocket_update_call;
use sns_neuron_controller_api_canister::list_neurons;
use sns_neuron_controller_api_canister::manage_nns_neuron;
use sns_neuron_controller_api_canister::manage_sns_neuron;
use sns_neuron_controller_api_canister::stake_nns_neuron;
use sns_neuron_controller_api_canister::stake_sns_neuron;

/// `http_request` is hidden from the Candid interface, so it has no module in the API crate.
pub mod http_request {
    pub type Args = types::HttpRequest;
    pub type Response = types::HttpResponse;
}

// Queries
generate_pocket_query_call!(list_neurons);
generate_pocket_query_call!(http_request);

// Updates
generate_pocket_update_call!(manage_nns_neuron);
generate_pocket_update_call!(manage_sns_neuron);
generate_pocket_update_call!(stake_nns_neuron);
generate_pocket_update_call!(stake_sns_neuron);

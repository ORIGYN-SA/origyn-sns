use crate::guards::arg_allowed;

/// Refuses a user's message whose argument is over [`crate::guards::MAX_ARG_BYTES`], unless
/// its caller is authorized, before the canister accepts it and pays for it (audit finding
/// A4). Every other message is accepted: each method makes its own checks. Calls from other
/// canisters do not come here; the methods' `small_arg` guard refuses those.
#[ic_cdk::inspect_message]
fn inspect_message() {
    if arg_allowed() {
        ic_cdk::api::accept_message();
    }
}

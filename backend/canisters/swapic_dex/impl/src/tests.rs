use std::path::Path;

use candid_parser::utils::{service_equal, CandidSource};

/// The committed `can.did` is the interface the code exports. Run `scripts/generate-did.sh
/// swapic_dex` after any change to an endpoint or a public type.
#[test]
fn the_committed_candid_file_matches_the_code() {
    let exported = super::__export_service();
    let committed = Path::new(env!("CARGO_MANIFEST_DIR")).join("../api/can.did");
    let result = service_equal(
        CandidSource::Text(&exported),
        CandidSource::File(&committed),
    );
    assert!(result.is_ok(), "can.did is out of date: {result:?}");
}

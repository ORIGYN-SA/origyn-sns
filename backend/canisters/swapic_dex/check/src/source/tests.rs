use super::*;

fn canister() -> Principal {
    Principal::from_slice(&[1, 2, 3])
}

#[test]
fn errors_name_the_canister_the_method_and_the_message() {
    let call = SourceError::Call {
        canister: canister(),
        method: "get_config".to_owned(),
        message: "refused".to_owned(),
    };
    assert_eq!(
        call.to_string(),
        format!("the call get_config to {} failed: refused", canister())
    );
    let untrusted = SourceError::Untrusted {
        answer: "the reply of get_config".to_owned(),
        reason: "bad signature".to_owned(),
    };
    assert_eq!(
        untrusted.to_string(),
        "the reply of get_config fails its check: bad signature"
    );
    let tree = SourceError::StateTree {
        canister: canister(),
        message: "absent".to_owned(),
    };
    assert_eq!(
        tree.to_string(),
        format!("the state tree read of {} failed: absent", canister())
    );
}

#[test]
fn the_root_key_says_what_certifies_the_answers() {
    assert_eq!(
        RootKey::Mainnet.to_string(),
        "certified by the IC (mainnet root key, built in)"
    );
    let fetched = RootKey::Fetched {
        url: "http://127.0.0.1:8080".to_owned(),
    };
    assert_eq!(
        fetched.to_string(),
        "certified by the root key fetched from http://127.0.0.1:8080 (a local test network, not mainnet)"
    );
    assert_eq!(
        serde_json::to_value(&fetched).unwrap(),
        serde_json::Value::String(fetched.to_string())
    );
}

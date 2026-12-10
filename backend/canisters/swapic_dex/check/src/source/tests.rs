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
    let certificate = SourceError::Certificate {
        message: "bad signature".to_owned(),
    };
    assert_eq!(
        certificate.to_string(),
        "the certificate failed: bad signature"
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

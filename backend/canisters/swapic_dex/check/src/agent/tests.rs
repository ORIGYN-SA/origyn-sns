use std::io::Write as _;
use std::net::TcpListener;

use swapic_dex_api_canister::get_tokens::GetTokensArgs;

use super::*;

fn network(url: &str, fetch_root_key: bool) -> Network {
    Network {
        url: url.to_owned(),
        fetch_root_key,
    }
}

#[test]
fn sns_w_is_the_mainnet_canister() {
    assert_eq!(SNS_W.to_text(), "qaa6y-5yaaa-aaaaa-aaafa-cai");
}

#[test]
fn mainnet_needs_no_root_key_fetch() {
    assert_eq!(network(MAINNET_URL, false).check(), Ok(()));
}

#[test]
fn a_root_key_fetch_is_refused_for_every_mainnet_host() {
    for (url, host) in [
        ("https://icp-api.io", "icp-api.io"),
        ("https://ic0.app", "ic0.app"),
        ("https://boundary.ic0.app/", "boundary.ic0.app"),
        ("https://raw.icp0.io", "raw.icp0.io"),
        ("https://ICP-API.IO", "icp-api.io"),
        ("https://icp-api.io.:443", "icp-api.io."),
    ] {
        assert_eq!(
            network(url, true).check(),
            Err(NetworkError::MainnetRootKey {
                host: host.to_owned()
            }),
            "{url}"
        );
    }
    let error = NetworkError::MainnetRootKey {
        host: "icp-api.io".to_owned(),
    };
    assert_eq!(
        error.to_string(),
        "--fetch-root-key is refused for icp-api.io: mainnet's root key is built in, and a key read from the network it checks proves nothing"
    );
}

#[test]
fn a_root_key_fetch_is_allowed_for_a_local_network() {
    for url in [
        "http://localhost:4943",
        "http://127.0.0.1:8080",
        "https://notic0.app",
        "https://icp-api.io.example.com",
    ] {
        assert_eq!(network(url, true).check(), Ok(()), "{url}");
    }
}

#[test]
fn a_url_that_does_not_parse_is_refused() {
    let Err(error) = network("not a url", false).check() else {
        panic!("a bad URL passed");
    };
    assert!(matches!(&error, NetworkError::BadUrl { url, .. } if url == "not a url"));
    assert!(error
        .to_string()
        .starts_with("\"not a url\" is not a URL: "));
}

#[test]
fn network_errors_read_plainly() {
    let error = NetworkError::Agent {
        message: "connection refused".to_owned(),
    };
    assert_eq!(
        error.to_string(),
        "cannot reach the network: connection refused"
    );
}

#[tokio::test]
async fn connecting_without_a_root_key_fetch_makes_no_call() {
    let dex = Principal::from_slice(&[0xDE, 1]);
    let source = AgentSource::connect(&network("http://127.0.0.1:9", false), dex)
        .await
        .unwrap();
    assert_eq!(source.dex(), dex);
}

#[tokio::test]
async fn connecting_refuses_a_mainnet_root_key_fetch_before_any_call() {
    let dex = Principal::from_slice(&[0xDE, 1]);
    let refused = AgentSource::connect(&network(MAINNET_URL, true), dex).await;
    assert!(matches!(refused, Err(NetworkError::MainnetRootKey { .. })));
}

/// The URL of a local port where nothing listens: every connection is refused at once.
fn closed_port() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    format!("http://{}", listener.local_addr().unwrap())
}

/// The URL of a local server that answers every connection with bytes that are not HTTP.
fn garbage_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = stream.write_all(b"not http\r\n\r\n");
        }
    });
    url
}

fn dex() -> Principal {
    Principal::from_slice(&[0xDE, 1])
}

#[tokio::test]
async fn a_refused_connection_is_an_error_at_once() {
    let refused = AgentSource::connect(&network(&closed_port(), true), dex()).await;
    let Err(NetworkError::Agent { message }) = refused else {
        panic!("connected to a closed port");
    };
    assert!(!message.is_empty());

    let source = AgentSource::connect(&network(&closed_port(), false), dex())
        .await
        .unwrap();
    let error = source.config().await.unwrap_err();
    assert!(matches!(
        &error,
        SourceError::Call { canister, method, .. } if *canister == dex() && method == "get_config"
    ));
    let error = source.canister_info(dex()).await.unwrap_err();
    assert!(matches!(error, SourceError::StateTree { canister, .. } if canister == dex()));
}

#[tokio::test]
async fn an_answer_that_never_comes_is_an_error_after_the_time_limit() {
    let limit = Duration::from_millis(300);
    let url = garbage_server();
    let refused = AgentSource::connect_with_timeout(&network(&url, true), dex(), limit).await;
    assert_eq!(
        refused.err(),
        Some(NetworkError::Agent {
            message: "no answer within 300ms".to_owned()
        })
    );

    let source = AgentSource::connect_with_timeout(&network(&url, false), dex(), limit)
        .await
        .unwrap();
    let args = GetTokensArgs {
        start_after: None,
        limit: None,
    };
    assert_eq!(
        source.tokens(args).await,
        Err(SourceError::Call {
            canister: dex(),
            method: "get_tokens".to_owned(),
            message: "no answer within 300ms".to_owned(),
        })
    );
    assert_eq!(
        source.canister_info(dex()).await,
        Err(SourceError::StateTree {
            canister: dex(),
            message: "no answer within 300ms".to_owned(),
        })
    );
}

#[tokio::test]
async fn a_certificate_that_does_not_decode_is_refused() {
    let source = AgentSource::connect(&network(&closed_port(), false), dex())
        .await
        .unwrap();
    for bytes in [&b"not cbor"[..], &[0xA0][..]] {
        assert!(matches!(
            source.certified_data(bytes),
            Err(SourceError::Certificate { .. })
        ));
    }
}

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

/// The canister and method of a failed call.
fn failed_call(error: Option<SourceError>) -> (Principal, String) {
    match error {
        Some(SourceError::Call {
            canister, method, ..
        }) => (canister, method),
        other => panic!("not a failed call: {other:?}"),
    }
}

#[tokio::test]
async fn every_read_names_its_canister_and_method_when_it_fails() {
    let source = AgentSource::connect(&network(&closed_port(), false), dex())
        .await
        .unwrap();
    let ledger = Principal::from_slice(&[0x1E, 1]);
    let ticks = GetTicksArgs {
        pool: swapic_dex_api_canister::PoolKey {
            token0: ledger,
            token1: dex(),
            fee: 3_000,
        },
        start_after: None,
        limit: None,
    };
    let balances = GetBalancesArgs {
        owner: dex(),
        start_after: None,
        limit: None,
    };
    let transfers = GetTransfersArgs {
        owner: None,
        start_after: None,
        limit: None,
    };
    let account = Account {
        owner: dex(),
        subaccount: None,
    };
    let calls = [
        (
            source.event_page(0, 10).await.err(),
            dex(),
            "get_event_bytes",
        ),
        (source.ticks(ticks).await.err(), dex(), "get_ticks"),
        (source.balances(balances).await.err(), dex(), "get_balances"),
        (source.transfer(1).await.err(), dex(), "get_transfer"),
        (
            source.transfers(transfers).await.err(),
            dex(),
            "get_transfers",
        ),
        (
            source.ledger_balance(ledger, account).await.err(),
            ledger,
            "icrc1_balance_of",
        ),
        (
            source.sns_ledgers().await.err(),
            SNS_W,
            "list_deployed_snses",
        ),
        (
            source.sns_wasm_type(Hash256([7; 32])).await.err(),
            SNS_W,
            "get_wasm",
        ),
    ];
    for (error, canister, method) in calls {
        assert_eq!(failed_call(error), (canister, method.to_owned()));
    }
}

/// SNS-W's replies with every field its interface declares.
#[derive(CandidType)]
struct FullDeployedSns {
    root_canister_id: Option<Principal>,
    governance_canister_id: Option<Principal>,
    index_canister_id: Option<Principal>,
    swap_canister_id: Option<Principal>,
    ledger_canister_id: Option<Principal>,
}

#[derive(CandidType)]
struct FullDeployedSnses {
    instances: Vec<FullDeployedSns>,
}

#[derive(CandidType)]
struct FullSnsWasm {
    wasm: Vec<u8>,
    proposal_id: Option<u64>,
    canister_type: i32,
}

#[derive(CandidType)]
struct FullGetWasmReply {
    wasm: Option<FullSnsWasm>,
}

#[test]
fn sns_w_replies_decode_and_skip_the_fields_the_tool_does_not_use() {
    let ledger = Principal::from_slice(&[0x1E, 1]);
    let sns = |ledger_canister_id| FullDeployedSns {
        root_canister_id: Some(dex()),
        governance_canister_id: Some(dex()),
        index_canister_id: None,
        swap_canister_id: None,
        ledger_canister_id,
    };
    let reply = FullDeployedSnses {
        instances: vec![sns(Some(ledger)), sns(None)],
    };
    let reply: DeployedSnses = candid::decode_one(&candid::encode_one(reply).unwrap()).unwrap();
    let ledgers: Vec<Option<Principal>> = reply
        .instances
        .into_iter()
        .map(|sns| sns.ledger_canister_id)
        .collect();
    assert_eq!(ledgers, vec![Some(ledger), None]);

    let wasm = FullSnsWasm {
        wasm: b"\0asm".to_vec(),
        proposal_id: Some(7),
        canister_type: 3,
    };
    let reply = FullGetWasmReply { wasm: Some(wasm) };
    let reply: GetWasmReply = candid::decode_one(&candid::encode_one(reply).unwrap()).unwrap();
    assert_eq!(reply.wasm.map(|wasm| wasm.canister_type), Some(3));
    let reply = FullGetWasmReply { wasm: None };
    let reply: GetWasmReply = candid::decode_one(&candid::encode_one(reply).unwrap()).unwrap();
    assert!(reply.wasm.is_none());
}

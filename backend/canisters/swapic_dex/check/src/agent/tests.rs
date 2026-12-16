use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use std::time::Instant;

use ic_agent::hash_tree::{empty, fork, label, leaf, pruned, HashTree, HashTreeNode};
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
    let network = network(MAINNET_URL, false);
    assert_eq!(network.check(), Ok(()));
    assert_eq!(network.root_key(), RootKey::Mainnet);
}

#[test]
fn a_root_key_fetch_is_refused_for_every_host_but_a_loopback_address() {
    for (url, host) in [
        ("https://icp-api.io", "icp-api.io"),
        ("http://localhost:4943", "localhost"),
        ("http://LOCALHOST:4943", "localhost"),
        ("http://localhost.:4943", "localhost."),
        ("http://foo.localhost:4943", "foo.localhost"),
        ("https://ic0.app", "ic0.app"),
        ("https://boundary.ic0.app/", "boundary.ic0.app"),
        ("https://ICP-API.IO", "icp-api.io"),
        ("https://notic0.app", "notic0.app"),
        ("http://example.com:4943", "example.com"),
        ("http://localhost.example.com", "localhost.example.com"),
        ("http://10.0.0.1:8080", "10.0.0.1"),
        ("http://128.0.0.1:8080", "128.0.0.1"),
        ("http://[::2]:8080", "[::2]"),
        ("http://[::ffff:127.0.0.1]:8080", "[::ffff:7f00:1]"),
    ] {
        assert_eq!(
            network(url, true).check(),
            Err(NetworkError::NotLocal {
                host: host.to_owned()
            }),
            "{url}"
        );
    }
    let error = NetworkError::NotLocal {
        host: "icp-api.io".to_owned(),
    };
    assert_eq!(
        error.to_string(),
        "--fetch-root-key is refused for icp-api.io: it is only for a local test network on this machine, named by a loopback address (127.0.0.0/8 or ::1, not a name such as localhost); mainnet's root key is built in, and a key read from the network it checks proves nothing"
    );
}

#[test]
fn a_root_key_fetch_is_allowed_for_a_loopback_address() {
    for url in [
        "http://127.0.0.1:8080",
        "http://0x7f.0.0.1:8080",
        "http://127.8.9.10",
        "http://[::1]:8080",
    ] {
        let network = network(url, true);
        assert_eq!(network.check(), Ok(()), "{url}");
        assert_eq!(
            network.root_key(),
            RootKey::Fetched {
                url: url.to_owned()
            }
        );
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
    assert_eq!(source.root_key(), RootKey::Mainnet);
}

#[tokio::test]
async fn connecting_refuses_a_mainnet_root_key_fetch_before_any_call() {
    let dex = Principal::from_slice(&[0xDE, 1]);
    let refused = AgentSource::connect(&network(MAINNET_URL, true), dex).await;
    assert!(matches!(refused, Err(NetworkError::NotLocal { .. })));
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
async fn a_certificate_that_does_not_decode_fails_the_check() {
    let source = AgentSource::connect(&network(&closed_port(), false), dex())
        .await
        .unwrap();
    for bytes in [&b"not cbor"[..], &[0xA0][..]] {
        let Err(SourceError::Untrusted { answer, reason }) = source.certified_data(bytes) else {
            panic!("a certificate that does not decode passed");
        };
        assert_eq!(
            answer,
            format!("the certificate of the tip hash of {}", dex())
        );
        assert!(reason.starts_with("it does not decode: "), "{reason}");
    }
}

#[tokio::test]
async fn a_certificate_that_does_not_verify_fails_the_check() {
    let source = AgentSource::connect(&network(&closed_port(), false), dex())
        .await
        .unwrap();
    let tree = label(
        "canister",
        label(dex().as_slice(), label("certified_data", leaf(vec![7; 32]))),
    );
    let certificate = Certificate {
        tree,
        signature: vec![0; 48],
        delegation: None,
    };
    let bytes = certificate_cbor(&certificate);
    let Err(SourceError::Untrusted { reason, .. }) = source.certified_data(&bytes) else {
        panic!("a certificate with a bad signature passed");
    };
    assert!(!reason.is_empty());
}

/// One request a local server received: its first line and its body.
type Request = (String, Vec<u8>);

/// The URL of a local server that records every request and answers `answer`.
fn answering_server(answer: Vec<u8>) -> (String, Arc<Mutex<Vec<Request>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&requests);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let request = read_request(&mut stream);
            seen.lock().unwrap().push(request);
            let _ = stream.write_all(&answer);
        }
    });
    (url, requests)
}

/// The URL of a local server that records every request and answers 400 Bad Request.
fn recording_server() -> (String, Arc<Mutex<Vec<Request>>>) {
    answering_server(
        b"HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_vec(),
    )
}

/// An HTTP answer 200 with `body`; without `content-length` when `sized` is false, so the
/// body runs until the connection closes.
fn ok_answer(body: &[u8], sized: bool) -> Vec<u8> {
    let length = if sized {
        format!("content-length: {}\r\n", body.len())
    } else {
        String::new()
    };
    let mut answer = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/cbor\r\n{length}connection: close\r\n\r\n"
    )
    .into_bytes();
    answer.extend_from_slice(body);
    answer
}

#[tokio::test]
async fn a_reply_past_the_size_cap_is_refused_before_it_is_read_whole() {
    let body = vec![0xA0; MAX_REPLY_BYTES + 1];
    for sized in [true, false] {
        let (url, _) = answering_server(ok_answer(&body, sized));
        let source = AgentSource::connect_with_timeout(
            &network(&url, false),
            dex(),
            Duration::from_secs(20),
        )
        .await
        .unwrap();
        assert_eq!(
            source.config().await,
            Err(SourceError::Call {
                canister: dex(),
                method: "get_config".to_owned(),
                message: AgentError::ResponseSizeExceededLimit().to_string(),
            }),
            "sized {sized}"
        );
    }
    // The cap is above the IC's largest reply, a 3 MiB query, and its envelope.
    assert_eq!(MAX_REPLY_BYTES, 4 * 1024 * 1024);
}

#[tokio::test]
async fn a_reply_that_is_not_cbor_fails_the_check() {
    let (url, _) = answering_server(ok_answer(b"not cbor", true));
    let source =
        AgentSource::connect_with_timeout(&network(&url, false), dex(), Duration::from_secs(10))
            .await
            .unwrap();
    let Err(SourceError::Untrusted { answer, reason }) = source.config().await else {
        panic!("a reply that is not CBOR did not fail the check");
    };
    assert_eq!(answer, format!("the reply of get_config from {}", dex()));
    assert!(reason.starts_with("Invalid CBOR data"), "{reason}");
}

#[test]
fn a_certified_reply_that_does_not_decode_fails_the_check() {
    let ledger = Principal::from_slice(&[0x1E, 1]);
    let reply = candid::encode_one("not a nat").unwrap();
    let Err(SourceError::Untrusted { answer, reason }) =
        certified_reply::<Nat>(ledger, "icrc1_balance_of", &reply)
    else {
        panic!("a reply that does not decode passed");
    };
    assert_eq!(
        answer,
        format!("the reply of icrc1_balance_of from {ledger}")
    );
    assert!(reason.starts_with("it does not decode: "), "{reason}");
    let reply = candid::encode_one(Nat::from(7_u8)).unwrap();
    assert_eq!(
        certified_reply::<Nat>(ledger, "icrc1_balance_of", &reply),
        Ok(Nat::from(7_u8))
    );
}

fn find(bytes: &[u8], needle: &[u8]) -> Option<usize> {
    bytes
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Reads one HTTP request: the head, then as many body bytes as it says.
fn read_request(stream: &mut TcpStream) -> Request {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut bytes = Vec::new();
    let mut buffer = [0; 4096];
    while let Ok(read) = stream.read(&mut buffer) {
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..read]);
        let Some(end) = find(&bytes, b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&bytes[..end]).to_string();
        let length = head
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())?
            })
            .unwrap_or(0);
        if bytes.len() >= end + 4 + length {
            let line = head.lines().next().unwrap_or_default().to_owned();
            return (line, bytes[end + 4..end + 4 + length].to_vec());
        }
    }
    (String::new(), bytes)
}

#[tokio::test]
async fn money_reads_are_update_calls_and_one_state_tree_read_asks_both_paths() {
    let (url, requests) = recording_server();
    let source =
        AgentSource::connect_with_timeout(&network(&url, false), dex(), Duration::from_secs(10))
            .await
            .unwrap();
    let ledger = Principal::from_slice(&[0x1E, 1]);
    let account = Account {
        owner: dex(),
        subaccount: None,
    };
    assert!(source.ledger_balance(ledger, account).await.is_err());
    assert!(source.deployed_snses().await.is_err());
    assert!(source.upgrade_steps(dex(), None, 200).await.is_err());
    assert!(source.config().await.is_err());
    assert!(matches!(
        source.canister_info(ledger).await,
        Err(SourceError::StateTree { .. })
    ));
    let requests = requests.lock().unwrap().clone();
    let lines: Vec<&str> = requests.iter().map(|(line, _)| line.as_str()).collect();
    // The ledger balance and both SNS-W reads go to the call endpoint: update calls.
    assert_eq!(
        lines[..3],
        [
            format!("POST /api/v3/canister/{ledger}/call HTTP/1.1"),
            format!("POST /api/v3/canister/{SNS_W}/call HTTP/1.1"),
            format!("POST /api/v3/canister/{SNS_W}/call HTTP/1.1"),
        ]
    );
    assert!(find(&requests[0].1, b"icrc1_balance_of").is_some());
    assert!(find(&requests[1].1, b"list_deployed_snses").is_some());
    assert!(find(&requests[2].1, b"list_upgrade_steps").is_some());
    // The live comparison stays on queries.
    assert_eq!(
        lines[3],
        format!("POST /api/v2/canister/{}/query HTTP/1.1", dex())
    );
    // One state tree read asks for the module hash and the controllers together.
    let reads: Vec<&Request> = requests
        .iter()
        .filter(|(line, _)| *line == format!("POST /api/v2/canister/{ledger}/read_state HTTP/1.1"))
        .collect();
    assert_eq!(reads.len(), 1);
    assert!(find(&reads[0].1, b"module_hash").is_some());
    assert!(find(&reads[0].1, b"controllers").is_some());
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
    let pool = ticks.pool;
    let positions = GetPositionsArgs {
        owner: account.clone(),
        start_after: None,
        limit: None,
    };
    let calls = [
        (
            source.event_page(0, 10).await.err(),
            dex(),
            "get_event_bytes",
        ),
        (source.ticks(ticks).await.err(), dex(), "get_ticks"),
        (source.pool(pool).await.err(), dex(), "get_pool"),
        (
            source.pools(GetPoolsArgs::default()).await.err(),
            dex(),
            "get_pools",
        ),
        (source.position(1).await.err(), dex(), "get_position"),
        (
            source.positions(positions).await.err(),
            dex(),
            "get_positions",
        ),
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
            source.deployed_snses().await.err(),
            SNS_W,
            "list_deployed_snses",
        ),
        (
            source.upgrade_steps(dex(), None, 200).await.err(),
            SNS_W,
            "list_upgrade_steps",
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
struct PrettySnsVersion {
    archive_wasm_hash: String,
    root_wasm_hash: String,
    swap_wasm_hash: String,
    ledger_wasm_hash: String,
    governance_wasm_hash: String,
    index_wasm_hash: String,
}

#[derive(CandidType)]
struct FullUpgradeStep {
    pretty_version: Option<PrettySnsVersion>,
    version: Option<SnsVersion>,
}

#[derive(CandidType)]
struct FullUpgradeSteps {
    steps: Vec<FullUpgradeStep>,
}

fn sns_version(byte: u8) -> SnsVersion {
    SnsVersion {
        root_wasm_hash: vec![byte; 32],
        governance_wasm_hash: vec![byte; 32],
        ledger_wasm_hash: vec![byte; 32],
        swap_wasm_hash: vec![byte; 32],
        archive_wasm_hash: vec![byte; 32],
        index_wasm_hash: vec![byte; 32],
    }
}

#[test]
fn sns_w_replies_decode_and_skip_the_fields_the_tool_does_not_use() {
    let ledger = Principal::from_slice(&[0x1E, 1]);
    let governance = Principal::from_slice(&[0x60, 1]);
    let sns = |ledger_canister_id| FullDeployedSns {
        root_canister_id: Some(dex()),
        governance_canister_id: Some(governance),
        index_canister_id: None,
        swap_canister_id: None,
        ledger_canister_id,
    };
    let reply = FullDeployedSnses {
        instances: vec![sns(Some(ledger)), sns(None)],
    };
    let reply: DeployedSnses = decode_reply(&candid::encode_one(reply).unwrap()).unwrap();
    let snses: Vec<(Option<Principal>, Option<Principal>)> = reply
        .instances
        .into_iter()
        .map(|sns| (sns.governance_canister_id, sns.ledger_canister_id))
        .collect();
    assert_eq!(
        snses,
        vec![(Some(governance), Some(ledger)), (Some(governance), None)]
    );

    let pretty = || PrettySnsVersion {
        archive_wasm_hash: "aa".to_owned(),
        root_wasm_hash: "bb".to_owned(),
        swap_wasm_hash: "cc".to_owned(),
        ledger_wasm_hash: "dd".to_owned(),
        governance_wasm_hash: "ee".to_owned(),
        index_wasm_hash: "ff".to_owned(),
    };
    let reply = FullUpgradeSteps {
        steps: vec![
            FullUpgradeStep {
                pretty_version: Some(pretty()),
                version: Some(sns_version(1)),
            },
            FullUpgradeStep {
                pretty_version: Some(pretty()),
                version: None,
            },
        ],
    };
    let reply: UpgradeSteps = decode_reply(&candid::encode_one(reply).unwrap()).unwrap();
    let versions: Vec<Option<SnsVersion>> =
        reply.steps.into_iter().map(|step| step.version).collect();
    assert_eq!(versions, vec![Some(sns_version(1)), None]);
}

/// `certificate` as CBOR, as the DEX sends it.
fn certificate_cbor(certificate: &Certificate) -> Vec<u8> {
    let mut bytes = vec![0xd9, 0xd9, 0xf7, 0xa2];
    bytes.extend(cbor_text("tree"));
    bytes.extend(cbor_node(certificate.tree.as_ref()));
    bytes.extend(cbor_text("signature"));
    bytes.extend(cbor_bytes(&certificate.signature));
    bytes
}

fn cbor_head(major: u8, len: usize) -> Vec<u8> {
    match u8::try_from(len) {
        Ok(small) if small < 24 => vec![(major << 5) | small],
        Ok(byte) => vec![(major << 5) | 24, byte],
        Err(_) => {
            let mut head = vec![(major << 5) | 25];
            head.extend(u16::try_from(len).unwrap().to_be_bytes());
            head
        }
    }
}

fn cbor_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut out = cbor_head(2, bytes.len());
    out.extend_from_slice(bytes);
    out
}

fn cbor_text(text: &str) -> Vec<u8> {
    let mut out = cbor_head(3, text.len());
    out.extend_from_slice(text.as_bytes());
    out
}

/// A hash tree node in the IC's CBOR form: `[tag, ...]`.
fn cbor_node(node: &HashTreeNode<Vec<u8>>) -> Vec<u8> {
    match node {
        HashTreeNode::Empty() => vec![0x81, 0x00],
        HashTreeNode::Fork(children) => {
            let mut out = vec![0x83, 0x01];
            out.extend(cbor_node(&children.0));
            out.extend(cbor_node(&children.1));
            out
        }
        HashTreeNode::Labeled(label, child) => {
            let mut out = vec![0x83, 0x02];
            out.extend(cbor_bytes(label.as_bytes()));
            out.extend(cbor_node(child));
            out
        }
        HashTreeNode::Leaf(data) => {
            let mut out = vec![0x82, 0x03];
            out.extend(cbor_bytes(data));
            out
        }
        HashTreeNode::Pruned(digest) => {
            let mut out = vec![0x82, 0x04];
            out.extend(cbor_bytes(digest));
            out
        }
    }
}

#[test]
fn every_answer_that_does_not_verify_fails_the_check_and_only_those() {
    let path = vec![Label::from("canister")];
    let untrusted = [
        AgentError::CertificateVerificationFailed(),
        AgentError::QuerySignatureVerificationFailed,
        AgentError::CertificateNotAuthorized(),
        AgentError::CertificateHasTooManyDelegations,
        AgentError::MissingSignature,
        AgentError::MalformedSignature,
        AgentError::MalformedPublicKey,
        AgentError::TooManySignatures { had: 3, needed: 1 },
        AgentError::DerKeyLengthMismatch {
            expected: 133,
            actual: 3,
        },
        AgentError::DerPrefixMismatch {
            expected: vec![1],
            actual: vec![2],
        },
        AgentError::LookupPathUnknown(path.clone()),
        AgentError::LookupPathError(path.clone()),
    ];
    for error in untrusted {
        assert_eq!(untrusted_reason(&error), Some(error.to_string()));
    }
    // A certificate or reply that does not decode, a path an honest certificate holds that
    // it proves absent, a request status that is no status, and a time that does not read.
    for error in [
        AgentError::InvalidCborData(serde::de::Error::custom("not cbor")),
        AgentError::LookupPathAbsent(path.clone()),
        AgentError::InvalidRequestStatus(path, "lost".to_owned()),
        AgentError::Leb128ReadError(std::io::Error::other("cut short").into()),
    ] {
        assert_eq!(untrusted_reason(&error), Some(error.to_string()), "{error}");
    }
    assert_eq!(
        untrusted_reason(&AgentError::CertificateOutdated(Duration::from_secs(300))),
        Some("its certificate is more than 300s old: check this computer's clock".to_owned())
    );
    for error in [
        AgentError::TimeoutWaitingForResponse(),
        AgentError::InvalidReplicaUrl("x".to_owned()),
        AgentError::ResponseSizeExceededLimit(),
    ] {
        assert_eq!(untrusted_reason(&error), None, "{error}");
    }

    let failed = |message: String| SourceError::Call {
        canister: dex(),
        method: "get_config".to_owned(),
        message,
    };
    assert_eq!(
        read_error(
            AgentError::CertificateVerificationFailed(),
            || "the reply".to_owned(),
            failed
        ),
        SourceError::Untrusted {
            answer: "the reply".to_owned(),
            reason: AgentError::CertificateVerificationFailed().to_string(),
        }
    );
    assert_eq!(
        read_error(
            AgentError::TimeoutWaitingForResponse(),
            || "the reply".to_owned(),
            failed
        ),
        failed(AgentError::TimeoutWaitingForResponse().to_string())
    );
}

/// The state tree's CBOR of a list of controllers.
fn controllers_cbor(controllers: &[Principal]) -> Vec<u8> {
    let mut bytes = vec![0xd9, 0xd9, 0xf7];
    bytes.extend(cbor_head(4, controllers.len()));
    for controller in controllers {
        bytes.extend(cbor_bytes(controller.as_slice()));
    }
    bytes
}

fn certificate(tree: HashTree<Vec<u8>>) -> Certificate {
    Certificate {
        tree,
        signature: Vec::new(),
        delegation: None,
    }
}

/// A state tree that holds `fields` of `dex()`.
fn canister_tree(fields: Vec<(&str, Vec<u8>)>) -> Certificate {
    let mut fields = fields.into_iter().rev();
    let (name, value) = fields.next().unwrap();
    let mut node: HashTree<Vec<u8>> = label(name, leaf(value));
    for (name, value) in fields {
        node = fork(label(name, leaf(value)), node);
    }
    certificate(label("canister", label(dex().as_slice(), node)))
}

#[test]
fn one_certificate_gives_the_module_hash_and_the_controllers() {
    let controllers = vec![Principal::from_slice(&[0xC0, 1]), dex()];
    let tree = canister_tree(vec![
        ("controllers", controllers_cbor(&controllers)),
        ("module_hash", vec![9; 32]),
    ]);
    assert_eq!(
        canister_info_from(&tree, dex()),
        Ok(Some(CanisterInfo {
            module_hash: Some(Hash256([9; 32])),
            controllers: controllers.clone(),
        }))
    );

    // No code: the module hash is absent, the controllers are there.
    let tree = canister_tree(vec![("controllers", controllers_cbor(&controllers))]);
    assert_eq!(
        canister_info_from(&tree, dex()),
        Ok(Some(CanisterInfo {
            module_hash: None,
            controllers,
        }))
    );

    // No controllers at all is a list too.
    let tree = canister_tree(vec![("controllers", controllers_cbor(&[]))]);
    assert_eq!(
        canister_info_from(&tree, dex()),
        Ok(Some(CanisterInfo {
            module_hash: None,
            controllers: Vec::new(),
        }))
    );
}

#[test]
fn a_canister_the_state_tree_does_not_hold_does_not_exist() {
    let other = Principal::from_slice(&[0xDE, 2]);
    let tree = certificate(label(
        "canister",
        label(
            other.as_slice(),
            label("controllers", leaf(controllers_cbor(&[]))),
        ),
    ));
    assert_eq!(canister_info_from(&tree, dex()), Ok(None));
    let tree = certificate(label("time", leaf(vec![1])));
    assert_eq!(canister_info_from(&tree, dex()), Ok(None));
}

#[test]
fn a_certificate_that_does_not_answer_the_paths_fails_the_check() {
    let untrusted = |reason: &str| {
        Err(SourceError::Untrusted {
            answer: format!("the state tree read of {}", dex()),
            reason: reason.to_owned(),
        })
    };
    let pruned_tree = certificate(label("canister", pruned([0; 32])));
    assert_eq!(
        canister_info_from(&pruned_tree, dex()),
        untrusted(&format!(
            "the certificate does not answer canister/{}/controllers",
            dex()
        ))
    );
    let tree = certificate(label(
        "canister",
        label(
            dex().as_slice(),
            fork(
                label("controllers", leaf(controllers_cbor(&[]))),
                pruned([0; 32]),
            ),
        ),
    ));
    assert_eq!(
        canister_info_from(&tree, dex()),
        untrusted(&format!(
            "the certificate does not answer canister/{}/module_hash",
            dex()
        ))
    );
    let tree = canister_tree(vec![
        ("controllers", controllers_cbor(&[])),
        ("module_hash", vec![9; 31]),
    ]);
    assert_eq!(
        canister_info_from(&tree, dex()),
        untrusted("the module hash: a hash has 32 bytes, not 31")
    );
    for (bytes, start) in [
        (
            vec![0xd9, 0xd9, 0xf7, 0x43, 1, 2, 3],
            "the controllers are not a list: ",
        ),
        (vec![0x81, 0x18, 0x2a], "a controller is not bytes: "),
        (
            vec![0x81, 0x58, 0x1e].into_iter().chain([1; 30]).collect(),
            "a controller is not a principal: ",
        ),
        (vec![0x9f], "the controllers do not decode: "),
    ] {
        let tree = canister_tree(vec![("controllers", bytes)]);
        let Err(SourceError::Untrusted { reason, .. }) = canister_info_from(&tree, dex()) else {
            panic!("bad controllers passed");
        };
        assert!(reason.starts_with(start), "{reason}");
    }
}

/// `hex` as bytes.
fn unhex(hex: &str) -> Vec<u8> {
    hex::decode(hex).unwrap()
}

/// A `nat 5` reply of icrc1_balance_of followed by a `vec null` of `length` (LEB128 hex).
fn balance_reply(length: &str) -> Vec<u8> {
    unhex(&format!("4449444c016d7f027d0005{length}"))
}

/// An empty get_event_bytes reply with no certificate, followed by a `vec null` of `length`
/// (LEB128 hex).
fn event_page_reply(length: &str) -> Vec<u8> {
    unhex(&format!(
        "4449444c056c0597928bda0101e2e8ada0087881d586b70a7886dda8bf0a03f2c0ecc90b026e026d7b6d026d7f020004000000000000000000000000000000000000200000000000000000000000000000000000000000000000000000000000000000{length}"
    ))
}

#[test]
fn fix_reply_decoding_has_a_quota() {
    // The quotas: skipping is bounded by the reply cap, decoding by 64 times that.
    let config = reply_decoder();
    assert_eq!(config.skipping_quota, Some(MAX_REPLY_BYTES));
    assert_eq!(config.decoding_quota, Some(MAX_REPLY_BYTES * 64));

    let ledger = Principal::from_slice(&[0x1E, 1]);
    let two_to_the_62 = "808080808080808040";
    // 20 bytes that name 2^62 trailing elements: a certified reply fails its check at once.
    let reply = balance_reply(two_to_the_62);
    assert_eq!(reply.len(), 20);
    let started = Instant::now();
    let Err(SourceError::Untrusted { reason, .. }) =
        certified_reply::<Nat>(ledger, "icrc1_balance_of", &reply)
    else {
        panic!("a reply past the quota passed");
    };
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(reason.starts_with("it does not decode: "), "{reason}");
    // The same for the 108 bytes of an event page.
    let reply = event_page_reply(two_to_the_62);
    assert_eq!(reply.len(), 108);
    let started = Instant::now();
    assert!(decode_reply::<GetEventBytesResult>(&reply).is_err());
    assert!(started.elapsed() < Duration::from_secs(1));

    // 2^20 trailing elements cost 4 units each and 3 more, past the skipping quota.
    let two_to_the_20 = "808040";
    const { assert!(4 * (1 << 20) + 3 > MAX_REPLY_BYTES) };
    assert_eq!(balance_reply(two_to_the_20).len(), 14);
    assert!(decode_reply::<Nat>(&balance_reply(two_to_the_20)).is_err());
    assert_eq!(event_page_reply(two_to_the_20).len(), 102);
    assert!(decode_reply::<GetEventBytesResult>(&event_page_reply(two_to_the_20)).is_err());
    // 2^16 still decodes, inside both quotas.
    let two_to_the_16 = "808004";
    assert_eq!(
        decode_reply::<Nat>(&balance_reply(two_to_the_16)).unwrap(),
        Nat::from(5_u8)
    );
    let page = decode_reply::<GetEventBytesResult>(&event_page_reply(two_to_the_16)).unwrap();
    assert_eq!((page.blocks.len(), page.certificate), (0, None));
}

/// `certificate` as CBOR with a delegation from `subnet_id` that holds `inner`.
fn delegated_certificate_cbor(
    certificate: &Certificate,
    subnet_id: &[u8],
    inner: &[u8],
) -> Vec<u8> {
    let mut bytes = certificate_cbor(certificate);
    bytes[3] = 0xa3;
    bytes.extend(cbor_text("delegation"));
    bytes.push(0xa2);
    bytes.extend(cbor_text("subnet_id"));
    bytes.extend(cbor_bytes(subnet_id));
    bytes.extend(cbor_text("certificate"));
    bytes.extend(cbor_bytes(inner));
    bytes
}

/// A map of the self-describing tag with `fields`, each a text key and a CBOR value.
fn certificate_map(fields: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut bytes = vec![0xd9, 0xd9, 0xf7];
    bytes.extend(cbor_head(5, fields.len()));
    for (key, value) in fields {
        bytes.extend(cbor_text(key));
        bytes.extend_from_slice(value);
    }
    bytes
}

/// The reason `decode_certificate` gives for `bytes`.
fn refusal(bytes: &[u8]) -> String {
    match decode_certificate(bytes) {
        Err(reason) => reason,
        Ok(certificate) => panic!("{certificate:?} decoded"),
    }
}

#[test]
fn a_certificate_decodes_every_node_and_its_delegation() {
    let tree = fork(
        fork(label("time", leaf(vec![0x96, 0x01])), empty()),
        label("canister", pruned([7; 32])),
    );
    let certificate = Certificate {
        tree,
        signature: vec![1, 2, 3],
        delegation: None,
    };
    let bytes = certificate_cbor(&certificate);
    assert_eq!(decode_certificate(&bytes), Ok(certificate.clone()));
    assert_eq!(certificate_time(&certificate), Ok(CertTime(150)));
    // Without the self-describing tag too.
    assert_eq!(decode_certificate(&bytes[3..]), Ok(certificate.clone()));

    let bytes = delegated_certificate_cbor(&certificate, &[9; 29], &[0xA0]);
    let delegated = decode_certificate(&bytes).unwrap();
    assert_eq!(
        (delegated.tree, delegated.signature),
        (certificate.tree, certificate.signature)
    );
    let delegation = delegated.delegation.unwrap();
    assert_eq!(
        (delegation.subnet_id, delegation.certificate),
        (vec![9; 29], vec![0xA0])
    );
}

#[test]
fn a_certificate_of_another_shape_does_not_decode() {
    let tree = cbor_node(leaf(vec![1]).as_ref());
    let signature = cbor_bytes(&[1]);
    let cases: Vec<(Vec<u8>, &str)> = vec![
        (vec![0x80], "it is not a map"),
        (
            certificate_map(&[("tree", tree.clone())]),
            "it has no signature",
        ),
        (
            certificate_map(&[("signature", signature.clone())]),
            "it has no tree",
        ),
        (
            certificate_map(&[("tree", tree.clone()), ("tree", tree.clone())]),
            "it has a field twice or a field it does not know",
        ),
        (
            certificate_map(&[("tree", tree.clone()), ("time", signature.clone())]),
            "it has a field twice or a field it does not know",
        ),
        (
            certificate_map(&[("tree", tree.clone()), ("signature", cbor_text("x"))]),
            "its signature is not bytes",
        ),
        (
            certificate_map(&[("tree", vec![0x01]), ("signature", signature.clone())]),
            "a node of its tree is not an array",
        ),
        (
            certificate_map(&[("tree", vec![0x81, 0x05]), ("signature", signature.clone())]),
            "a node of its tree is none of the five kinds",
        ),
        (
            certificate_map(&[
                ("tree", vec![0x82, 0x03, 0x01]),
                ("signature", signature.clone()),
            ]),
            "a node of its tree is none of the five kinds",
        ),
        (
            certificate_map(&[
                ("tree", vec![0x82, 0x00, 0x00]),
                ("signature", signature.clone()),
            ]),
            "a node of its tree is none of the five kinds",
        ),
        (
            certificate_map(&[
                ("tree", vec![0x81, 0x18, 0xFF]),
                ("signature", signature.clone()),
            ]),
            "a node of its tree is none of the five kinds",
        ),
        (
            certificate_map(&[
                ("tree", [vec![0x82, 0x04], cbor_bytes(&[0; 31])].concat()),
                ("signature", signature.clone()),
            ]),
            "a pruned node of its tree is not 32 bytes",
        ),
        (
            certificate_map(&[
                ("tree", vec![0x84, 0x01, 0x81, 0x00, 0x81, 0x00, 0x00]),
                ("signature", signature.clone()),
            ]),
            "a node of its tree has more items than its kind",
        ),
    ];
    for (bytes, reason) in cases {
        assert_eq!(refusal(&bytes), format!("it does not decode: {reason}"));
    }
    let delegation = certificate_map(&[
        ("tree", tree),
        ("signature", signature),
        ("delegation", cbor_text("x")),
    ]);
    assert!(
        refusal(&delegation).starts_with("it does not decode: its delegation: "),
        "{}",
        refusal(&delegation)
    );
    // Bytes after the certificate.
    let mut trailing = certificate_cbor(&certificate(leaf(vec![1])));
    trailing.extend([0x00, 0x00]);
    assert_eq!(
        refusal(&trailing),
        "it does not decode: 2 bytes follow the certificate"
    );
}

#[test]
fn fix_certificate_that_sizes_or_nests_without_bound_fails_the_check() {
    // A map header that states 2^64 - 1 or 2^44 entries in 9 bytes, 100,000 nested arrays
    // or tags: each ends with an error, at once, before anything verifies the certificate.
    let mut nested_arrays = vec![0x81_u8; 100_000];
    nested_arrays.push(0x00);
    let nested_tags = vec![0xc0_u8; 100_000];
    let cases: [&[u8]; 4] = [
        &[0xbb, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
        &[0xbb, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00],
        &nested_arrays,
        &nested_tags,
    ];
    for bytes in cases {
        let started = Instant::now();
        let reason = refusal(bytes);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(reason.starts_with("it does not decode: "), "{reason}");
    }
    // An honest tree well inside the depth decodes; one past it does not.
    let deep = |depth: usize| {
        let mut tree = leaf(vec![1]);
        for _ in 0..depth {
            tree = label("a", tree);
        }
        certificate_cbor(&certificate(tree))
    };
    assert!(decode_certificate(&deep(100)).is_ok());
    assert!(refusal(&deep(MAX_CERTIFICATE_DEPTH)).starts_with("it does not decode: "));
    // A certificate past 1 MiB is refused before it is decoded.
    let large = vec![0; MAX_CERTIFICATE_BYTES + 1];
    assert_eq!(
        refusal(&large),
        format!(
            "it has {} bytes, more than 1048576",
            MAX_CERTIFICATE_BYTES + 1
        )
    );
    assert_eq!(MAX_CERTIFICATE_BYTES, 1024 * 1024);
}

#[tokio::test]
async fn an_unbounded_certificate_fails_the_check_of_the_tip() {
    let source = AgentSource::connect(&network(&closed_port(), false), dex())
        .await
        .unwrap();
    let Err(SourceError::Untrusted { answer, reason }) =
        source.certified_data(&[0xbb, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff])
    else {
        panic!("an unbounded certificate passed");
    };
    assert_eq!(
        answer,
        format!("the certificate of the tip hash of {}", dex())
    );
    assert!(reason.starts_with("it does not decode: "), "{reason}");
}

#[test]
fn the_time_of_a_certificate_is_its_leb128_leaf() {
    let time = |bytes: Vec<u8>| certificate_time(&certificate(label("time", leaf(bytes))));
    assert_eq!(time(vec![0x00]), Ok(CertTime(0)));
    assert_eq!(time(vec![0xE5, 0x8E, 0x26]), Ok(CertTime(624_485)));
    let max = vec![0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x01];
    assert_eq!(time(max), Ok(CertTime(u64::MAX)));
    let not_a_time = Err("its time is not a number of nanoseconds".to_owned());
    for bytes in [
        // Nothing, a number cut short, bytes after the number.
        Vec::new(),
        vec![0x80],
        vec![0x01, 0x00],
        // Past 64 bits: in the tenth byte, and in an eleventh.
        vec![0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x02],
        vec![
            0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x01,
        ],
    ] {
        assert_eq!(time(bytes.clone()), not_a_time, "{bytes:?}");
    }
    assert_eq!(
        certificate_time(&certificate(label("other", leaf(vec![1])))),
        Err("it holds no time".to_owned())
    );
}

#[test]
fn review_the_certificate_a_delegation_holds_is_decoded_within_bounds_too() {
    // The DEX's certificate is well formed, but the certificate its delegation holds nests
    // past the depth, states a map of 2^64 - 1 entries in 9 bytes, or has bytes after it:
    // refused before ic-agent decodes it.
    let certificate = certificate(label("time", leaf(vec![1])));
    let mut deep = vec![0x81_u8; 1_000];
    deep.push(0x00);
    let cases: [&[u8]; 3] = [
        &deep,
        &[0xbb, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
        &[0xa0, 0x00],
    ];
    for inner in cases {
        let started = Instant::now();
        let reason = refusal(&delegated_certificate_cbor(&certificate, &[9; 29], inner));
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(
            reason.starts_with("it does not decode: its delegation's certificate: "),
            "{reason}"
        );
    }
    // A certificate within the bounds in the delegation decodes.
    let inner = certificate_cbor(&certificate);
    let delegated = decode_certificate(&delegated_certificate_cbor(&certificate, &[9; 29], &inner));
    assert_eq!(delegated.unwrap().delegation.unwrap().certificate, inner);
}

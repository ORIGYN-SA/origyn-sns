//! `AgentSource`: the `Source` of a real network, read with ic-agent.
//!
//! Every answer is checked by ic-agent: query replies carry node signatures, and update
//! replies, state tree reads and the DEX's certificate carry the IC's signature, checked
//! against the root key (mainnet's, built in, unless `--fetch-root-key` asks a local network
//! for its own). An answer that fails those checks fails the check; a call that gets no
//! answer is a read error.
//!
//! With `--fetch-root-key` the tool talks only to a loopback address, and with no proxy:
//! ic-agent's own HTTP client would send every request through `HTTP_PROXY`, `HTTPS_PROXY`
//! or `ALL_PROXY` when one is set, and a proxy that answers the root key request answers
//! every check.

use std::fmt;
use std::future::Future;
use std::net::IpAddr;
use std::time::Duration;

use candid::utils::ArgumentEncoder;
use candid::{CandidType, DecoderConfig, Nat, Principal};
use ciborium::Value;
use ic_agent::agent_error::AgentError;
use ic_agent::export::reqwest::{self, Url};
use ic_agent::hash_tree::{self, HashTree, Label, LookupResult};
use ic_agent::{Agent, Certificate};
use ic_cbor::CborValue;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use swapic_dex_api_canister::get_balances::{BalanceView, GetBalancesArgs};
use swapic_dex_api_canister::get_pools::GetPoolsArgs;
use swapic_dex_api_canister::get_positions::GetPositionsArgs;
use swapic_dex_api_canister::get_ticks::GetTicksArgs;
use swapic_dex_api_canister::get_tokens::GetTokensArgs;
use swapic_dex_api_canister::get_transfers::GetTransfersArgs;
use swapic_dex_api_canister::{
    Account, ConfigView, GetEventBytesResult, GetEventsArgs, PoolKey, PoolView, PositionView,
    TickView, TokenView, TransferView,
};

use crate::hash::Hash256;
use crate::source::{
    CanisterInfo, CertTime, Certified, DeployedSns, RootKey, SnsVersion, Source, SourceError,
};

#[cfg(test)]
mod tests;

/// The IC's API on mainnet.
pub const MAINNET_URL: &str = "https://icp-api.io";

/// How long the tool waits for one answer. ic-agent 0.40 asks again without end when an
/// answer is not HTTP or a connection breaks after it opened; the limit turns that into an
/// error.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(60);

/// The largest reply body the tool reads: 4 MiB. The IC caps a reply at 2 MiB for an update
/// call and 3 MiB for a query; the envelope, the signatures and the certificate around it add
/// a few KiB. A body past 4 MiB is not from the IC, and the cap stops one that would fill
/// memory.
pub const MAX_REPLY_BYTES: usize = 4 * 1024 * 1024;

/// SNS-W, the NNS canister that deploys SNSes and keeps their blessed wasms:
/// `qaa6y-5yaaa-aaaaa-aaafa-cai`.
pub const SNS_W: Principal = Principal::from_slice(&[0, 0, 0, 0, 0, 0, 0, 10, 1, 1]);

/// How long the tool waits before it asks again a read that a node answered from behind:
/// about two rounds of a subnet.
pub const PAUSE: Duration = Duration::from_secs(1);

/// The largest certificate the tool decodes: 1 MiB. A real one is a few KiB: its tree holds
/// the paths asked for and pruned hashes, and its delegation one subnet's key.
pub const MAX_CERTIFICATE_BYTES: usize = 1024 * 1024;

/// The deepest nesting of arrays, maps and tags the tool decodes in a certificate: the limit
/// ic-agent's own decoder sets for the certificates it reads itself. A real certificate's
/// tree is a few dozen levels deep.
pub const MAX_CERTIFICATE_DEPTH: usize = 128;

/// The self-describing CBOR tag the IC puts before a certificate.
const SELF_DESCRIBED: u64 = 55_799;

/// How a reply is decoded. Without a quota, candid skips a trailing `vec null` one element
/// at a time, so a reply of 20 bytes can name 2^62 elements and keep the tool busy after
/// `within` has returned: neither `CALL_TIMEOUT` nor `MAX_REPLY_BYTES` bounds that work.
/// Every honest reply of at most `MAX_REPLY_BYTES` decodes well inside these quotas.
fn reply_decoder() -> DecoderConfig {
    let mut config = DecoderConfig::new();
    config
        .set_skipping_quota(MAX_REPLY_BYTES)
        .set_decoding_quota(MAX_REPLY_BYTES.saturating_mul(64))
        .set_full_error_message(false);
    config
}

/// `reply` as `R`, within the quotas of `reply_decoder`.
fn decode_reply<R: CandidType + DeserializeOwned>(reply: &[u8]) -> Result<R, candid::Error> {
    candid::decode_one_with_config(reply, &reply_decoder())
}

/// A certificate the DEX sent, and the certificate its delegation holds, decoded before
/// anything verifies them, so within bounds: at most `MAX_CERTIFICATE_BYTES` and
/// `MAX_CERTIFICATE_DEPTH` levels, and no allocation sized from a length a header states
/// (ciborium reads a stated length piece by piece, so a header that states more than the
/// bytes hold ends at their end). ic-agent then decodes the delegation's certificate again,
/// and the canister ranges it reads in its tree, with serde_cbor; it decodes the certificates
/// of state tree reads and update calls only that way, within serde_cbor's limit of 128
/// levels, from a reply of at most `MAX_REPLY_BYTES`.
fn decode_certificate(bytes: &[u8]) -> Result<Certificate, String> {
    if bytes.len() > MAX_CERTIFICATE_BYTES {
        return Err(format!(
            "it has {} bytes, more than {MAX_CERTIFICATE_BYTES}",
            bytes.len()
        ));
    }
    let value = bounded_cbor(bytes).map_err(|error| format!("it does not decode: {error}"))?;
    certificate_from(value).map_err(|error| format!("it does not decode: {error}"))
}

/// `bytes` as one CBOR value of at most `MAX_CERTIFICATE_DEPTH` levels, with nothing after
/// it.
fn bounded_cbor(bytes: &[u8]) -> Result<Value, String> {
    let mut rest = bytes;
    let value: Value =
        ciborium::de::from_reader_with_recursion_limit(&mut rest, MAX_CERTIFICATE_DEPTH)
            .map_err(|error| error.to_string())?;
    if !rest.is_empty() {
        return Err(format!("{} bytes follow the certificate", rest.len()));
    }
    Ok(value)
}

/// The certificate a CBOR value holds: a map of its tree, its signature and, for a subnet
/// other than the root's, its delegation, behind the self-describing tag.
fn certificate_from(value: Value) -> Result<Certificate, String> {
    let value = match value {
        Value::Tag(SELF_DESCRIBED, inner) => *inner,
        value => value,
    };
    let Value::Map(fields) = value else {
        return Err("it is not a map".to_owned());
    };
    let (mut tree, mut signature, mut delegation) = (None, None, None);
    for (key, value) in fields {
        match key.as_text() {
            Some("tree") if tree.is_none() => tree = Some(tree_from(value)?),
            Some("signature") if signature.is_none() => {
                let bytes = value
                    .into_bytes()
                    .map_err(|_| "its signature is not bytes".to_owned())?;
                signature = Some(bytes);
            }
            Some("delegation") if delegation.is_none() => delegation = Some(value),
            _ => return Err("it has a field twice or a field it does not know".to_owned()),
        }
    }
    let delegation = match delegation {
        None => None,
        Some(value) => Some(
            value
                .deserialized()
                .map_err(|error| format!("its delegation: {error}"))?,
        ),
    };
    let certificate = Certificate {
        tree: tree.ok_or_else(|| "it has no tree".to_owned())?,
        signature: signature.ok_or_else(|| "it has no signature".to_owned())?,
        delegation,
    };
    if let Some(delegation) = &certificate.delegation {
        bounded_cbor(&delegation.certificate)
            .map_err(|error| format!("its delegation's certificate: {error}"))?;
    }
    Ok(certificate)
}

/// A hash tree node in the IC's CBOR form: `[0]`, `[1, left, right]`, `[2, label, tree]`,
/// `[3, leaf]` or `[4, hash]`. The nesting is bounded by the decode already.
fn tree_from(value: Value) -> Result<HashTree<Vec<u8>>, String> {
    let Value::Array(items) = value else {
        return Err("a node of its tree is not an array".to_owned());
    };
    let mut items = items.into_iter();
    let kind = items
        .next()
        .and_then(|kind| kind.as_integer())
        .and_then(|kind| u8::try_from(kind).ok());
    let node = match (kind, items.next(), items.next()) {
        (Some(0), None, None) => hash_tree::empty(),
        (Some(1), Some(left), Some(right)) => hash_tree::fork(tree_from(left)?, tree_from(right)?),
        (Some(2), Some(Value::Bytes(name)), Some(child)) => {
            hash_tree::label(name, tree_from(child)?)
        }
        (Some(3), Some(Value::Bytes(data)), None) => hash_tree::leaf(data),
        (Some(4), Some(Value::Bytes(digest)), None) => hash_tree::pruned(
            <[u8; 32]>::try_from(digest)
                .map_err(|_| "a pruned node of its tree is not 32 bytes".to_owned())?,
        ),
        _ => return Err("a node of its tree is none of the five kinds".to_owned()),
    };
    if items.next().is_some() {
        return Err("a node of its tree has more items than its kind".to_owned());
    }
    Ok(node)
}

/// The time a certificate states at its `time` path: nanoseconds, as unsigned LEB128.
fn certificate_time(certificate: &Certificate) -> Result<CertTime, String> {
    match certificate.tree.lookup_path([b"time".as_slice()]) {
        LookupResult::Found(bytes) => leb128(bytes)
            .map(CertTime)
            .ok_or_else(|| "its time is not a number of nanoseconds".to_owned()),
        _ => Err("it holds no time".to_owned()),
    }
}

/// The unsigned LEB128 number that fills `bytes` exactly, if it fits 64 bits.
fn leb128(bytes: &[u8]) -> Option<u64> {
    let mut value: u64 = 0;
    for (index, byte) in bytes.iter().enumerate() {
        let shift = u32::try_from(index).ok()?.checked_mul(7)?;
        let part = u64::from(byte & 0x7f);
        let shifted = part.checked_shl(shift)?;
        if shifted.checked_shr(shift)? != part {
            return None;
        }
        value |= shifted;
        if byte & 0x80 == 0 {
            return (index.checked_add(1)? == bytes.len()).then_some(value);
        }
    }
    None
}

/// Where the tool reads from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Network {
    pub url: String,
    /// Asks the network for its root key: for a local test network only.
    pub fetch_root_key: bool,
}

/// Why the tool cannot read from a network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetworkError {
    BadUrl {
        url: String,
        message: String,
    },
    /// `--fetch-root-key` for a host that is not a loopback address: a root key read from the
    /// network it is meant to check would let a fake network pass every check.
    NotLocal {
        host: String,
    },
    Agent {
        message: String,
    },
}

impl Network {
    /// Refuses a URL that does not parse, and a root key fetch from any host but a loopback
    /// address written as one: `127.0.0.0/8` or `::1`. A name such as `localhost` is refused:
    /// what it resolves to is up to the resolver and the hosts file.
    pub fn check(&self) -> Result<(), NetworkError> {
        let url = Url::parse(&self.url).map_err(|error| NetworkError::BadUrl {
            url: self.url.clone(),
            message: error.to_string(),
        })?;
        if self.fetch_root_key && !is_loopback(&url) {
            return Err(NetworkError::NotLocal {
                host: url.host_str().unwrap_or_default().to_owned(),
            });
        }
        Ok(())
    }

    /// The root key that checks this network's certificates.
    pub fn root_key(&self) -> RootKey {
        if self.fetch_root_key {
            RootKey::Fetched {
                url: self.url.clone(),
            }
        } else {
            RootKey::Mainnet
        }
    }
}

/// Whether the host of `url` is a loopback IP address. The URL parser has already written
/// an IP address in its plain form; an IPv6 host keeps its brackets. A name is never one.
fn is_loopback(url: &Url) -> bool {
    url.host_str().is_some_and(|host| {
        host.trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
    })
}

impl fmt::Display for NetworkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadUrl { url, message } => write!(f, "{url:?} is not a URL: {message}"),
            Self::NotLocal { host } => write!(
                f,
                "--fetch-root-key is refused for {host}: it is only for a local test network on this machine, named by a loopback address (127.0.0.0/8 or ::1, not a name such as localhost); mainnet's root key is built in, and a key read from the network it checks proves nothing"
            ),
            Self::Agent { message } => write!(f, "cannot reach the network: {message}"),
        }
    }
}

/// `future`'s output, or why there is none within `timeout`.
async fn within<T>(timeout: Duration, future: impl Future<Output = T>) -> Result<T, String> {
    tokio::time::timeout(timeout, future)
        .await
        .map_err(|_| format!("no answer within {timeout:?}"))
}

/// Why an answer is not to be trusted, when ic-agent refused it because its certificate or
/// signature does not verify, it does not decode, or its certificate does not answer what
/// was asked or holds a value that does not read. `None` for every other error: those are
/// failed reads.
///
/// A path the certificate proves absent is one of those: ic-agent looks up only paths an
/// honest certificate holds, such as the time, the request status and the subnet's key. The
/// state tree read of a canister looks up its own paths, so a canister that does not exist
/// is a result there, not an error.
fn untrusted_reason(error: &AgentError) -> Option<String> {
    match error {
        AgentError::CertificateOutdated(age) => Some(format!(
            "its certificate is more than {age:?} old: check this computer's clock"
        )),
        AgentError::CertificateVerificationFailed()
        | AgentError::QuerySignatureVerificationFailed
        | AgentError::CertificateNotAuthorized()
        | AgentError::CertificateHasTooManyDelegations
        | AgentError::MissingSignature
        | AgentError::MalformedSignature
        | AgentError::MalformedPublicKey
        | AgentError::TooManySignatures { .. }
        | AgentError::DerKeyLengthMismatch { .. }
        | AgentError::DerPrefixMismatch { .. }
        | AgentError::InvalidCborData(_)
        | AgentError::LookupPathAbsent(_)
        | AgentError::LookupPathUnknown(_)
        | AgentError::LookupPathError(_)
        | AgentError::InvalidRequestStatus(..)
        | AgentError::Leb128ReadError(_) => Some(error.to_string()),
        _ => None,
    }
}

/// `error` as a `SourceError`: `Untrusted` for an answer that does not verify, `failed`
/// otherwise.
fn read_error(
    error: AgentError,
    answer: impl FnOnce() -> String,
    failed: impl FnOnce(String) -> SourceError,
) -> SourceError {
    match untrusted_reason(&error) {
        Some(reason) => SourceError::Untrusted {
            answer: answer(),
            reason,
        },
        None => failed(error.to_string()),
    }
}

/// The state tree path of `canister`'s field `name`.
fn canister_path(canister: Principal, name: &str) -> [Vec<u8>; 3] {
    [
        b"canister".to_vec(),
        canister.as_slice().to_vec(),
        name.as_bytes().to_vec(),
    ]
}

/// The module hash and the controllers of `canister` in `certificate`, which must hold
/// both paths: `None` when the state tree proves the canister does not exist.
fn canister_info_from(
    certificate: &Certificate,
    canister: Principal,
) -> Result<Option<CanisterInfo>, SourceError> {
    let untrusted = |reason: String| SourceError::Untrusted {
        answer: format!("the state tree read of {canister}"),
        reason,
    };
    let not_covered = |name: &str| {
        untrusted(format!(
            "the certificate does not answer canister/{canister}/{name}"
        ))
    };
    let controllers = match certificate
        .tree
        .lookup_path(canister_path(canister, "controllers"))
    {
        LookupResult::Found(bytes) => decode_controllers(bytes).map_err(untrusted)?,
        // Every canister has its controllers in the state tree, even an empty list.
        LookupResult::Absent => return Ok(None),
        LookupResult::Unknown | LookupResult::Error => return Err(not_covered("controllers")),
    };
    let module_hash = match certificate
        .tree
        .lookup_path(canister_path(canister, "module_hash"))
    {
        LookupResult::Found(bytes) => Some(
            Hash256::from_slice(bytes)
                .map_err(|error| untrusted(format!("the module hash: {error}")))?,
        ),
        // A canister without code has no module hash in the state tree.
        LookupResult::Absent => None,
        LookupResult::Unknown | LookupResult::Error => return Err(not_covered("module_hash")),
    };
    Ok(Some(CanisterInfo {
        module_hash,
        controllers,
    }))
}

/// The controllers as the state tree holds them: a CBOR list of principals' bytes, after
/// the self-describing tag.
fn decode_controllers(bytes: &[u8]) -> Result<Vec<Principal>, String> {
    match ic_cbor::parse_cbor(bytes) {
        Ok(CborValue::Array(items)) => items
            .into_iter()
            .map(|item| match item {
                CborValue::ByteString(bytes) => Principal::try_from_slice(&bytes)
                    .map_err(|error| format!("a controller is not a principal: {error}")),
                other => Err(format!("a controller is not bytes: {other}")),
            })
            .collect(),
        Ok(other) => Err(format!("the controllers are not a list: {other}")),
        Err(error) => Err(format!("the controllers do not decode: {error}")),
    }
}

/// Reads one DEX on one network.
pub struct AgentSource {
    agent: Agent,
    dex: Principal,
    root_key: RootKey,
    /// The longest wait for one answer.
    timeout: Duration,
}

impl AgentSource {
    pub async fn connect(network: &Network, dex: Principal) -> Result<Self, NetworkError> {
        Self::connect_with_timeout(network, dex, CALL_TIMEOUT).await
    }

    /// `connect`, waiting at most `timeout` for each answer.
    pub async fn connect_with_timeout(
        network: &Network,
        dex: Principal,
        timeout: Duration,
    ) -> Result<Self, NetworkError> {
        network.check()?;
        let agent_error = |message: String| NetworkError::Agent { message };
        let mut builder = Agent::builder()
            .with_url(network.url.as_str())
            .with_max_response_body_size(MAX_REPLY_BYTES);
        if network.fetch_root_key {
            builder = builder.with_http_client(local_client().map_err(agent_error)?);
        }
        let agent = builder
            .build()
            .map_err(|error| agent_error(error.to_string()))?;
        if network.fetch_root_key {
            within(timeout, agent.fetch_root_key())
                .await
                .map_err(agent_error)?
                .map_err(|error| agent_error(error.to_string()))?;
        }
        Ok(Self {
            agent,
            dex,
            root_key: network.root_key(),
            timeout,
        })
    }

    /// A query: one node answers, and signs its answer.
    async fn query<A: ArgumentEncoder, R: CandidType + DeserializeOwned>(
        &self,
        canister: Principal,
        method: &str,
        args: A,
    ) -> Result<R, SourceError> {
        let call_error = |message: String| SourceError::Call {
            canister,
            method: method.to_owned(),
            message,
        };
        let args = candid::encode_args(args).map_err(|error| call_error(error.to_string()))?;
        let call = self.agent.query(&canister, method).with_arg(args).call();
        let reply = within(self.timeout, call)
            .await
            .map_err(call_error)?
            .map_err(|error| {
                read_error(
                    error,
                    || format!("the reply of {method} from {canister}"),
                    call_error,
                )
            })?;
        decode_reply(&reply).map_err(|error| call_error(error.to_string()))
    }

    /// An update call: the subnet runs it and certifies the reply, at the time of the
    /// certificate.
    async fn update<A: ArgumentEncoder, R: CandidType + DeserializeOwned>(
        &self,
        canister: Principal,
        method: &str,
        args: A,
    ) -> Result<Certified<R>, SourceError> {
        let call_error = |message: String| SourceError::Call {
            canister,
            method: method.to_owned(),
            message,
        };
        let args = candid::encode_args(args).map_err(|error| call_error(error.to_string()))?;
        let call = self
            .agent
            .update(&canister, method)
            .with_arg(args)
            .call()
            .and_wait();
        let (reply, certificate) = within(self.timeout, call)
            .await
            .map_err(call_error)?
            .map_err(|error| {
                read_error(
                    error,
                    || format!("the reply of {method} from {canister}"),
                    call_error,
                )
            })?;
        let value = certified_reply(canister, method, &reply)?;
        let time = certificate_time(&certificate).map_err(|reason| SourceError::Untrusted {
            answer: format!("the reply of {method} from {canister}"),
            reason,
        })?;
        Ok(Certified { value, time })
    }
}

/// The HTTP client of a local test network: ic-agent's own, without proxies. Each request
/// goes straight to the loopback address of the URL, whatever `HTTP_PROXY`, `HTTPS_PROXY`,
/// `ALL_PROXY` or the system's proxy settings say.
fn local_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .use_rustls_tls()
        .no_proxy()
        .build()
        .map_err(|error| error.to_string())
}

/// An update call's reply as `R`. The subnet certified the reply, so one that does not
/// decode fails the check: the canister itself answered something no honest one does.
fn certified_reply<R: CandidType + DeserializeOwned>(
    canister: Principal,
    method: &str,
    reply: &[u8],
) -> Result<R, SourceError> {
    decode_reply(reply).map_err(|error| SourceError::Untrusted {
        answer: format!("the reply of {method} from {canister}"),
        reason: format!("it does not decode: {error}"),
    })
}

/// SNS-W's `list_deployed_snses` argument: an empty record.
#[derive(CandidType)]
struct ListDeployedSnses {}

#[derive(CandidType, Deserialize)]
struct DeployedSnses {
    instances: Vec<WireDeployedSns>,
}

/// The parts of a deployed SNS the tool needs; the other canisters are skipped.
#[derive(CandidType, Deserialize)]
struct WireDeployedSns {
    governance_canister_id: Option<Principal>,
    ledger_canister_id: Option<Principal>,
}

/// SNS-W's `list_upgrade_steps` argument.
#[derive(CandidType)]
struct ListUpgradeSteps {
    limit: u32,
    starting_at: Option<SnsVersion>,
    sns_governance_canister_id: Option<Principal>,
}

#[derive(CandidType, Deserialize)]
struct UpgradeSteps {
    steps: Vec<UpgradeStep>,
}

/// One step of the path; its `pretty_version` repeats the hashes as text and is skipped.
#[derive(CandidType, Deserialize)]
struct UpgradeStep {
    version: Option<SnsVersion>,
}

impl Source for AgentSource {
    fn dex(&self) -> Principal {
        self.dex
    }

    fn root_key(&self) -> RootKey {
        self.root_key.clone()
    }

    async fn event_page(
        &self,
        start: u64,
        length: u32,
    ) -> Result<GetEventBytesResult, SourceError> {
        let args = GetEventsArgs { start, length };
        self.query(self.dex, "get_event_bytes", (args,)).await
    }

    fn certified_data(&self, certificate: &[u8]) -> Result<Certified<Vec<u8>>, SourceError> {
        let untrusted = |reason: String| SourceError::Untrusted {
            answer: format!("the certificate of the tip hash of {}", self.dex),
            reason,
        };
        let certificate = decode_certificate(certificate).map_err(untrusted)?;
        self.agent.verify(&certificate, self.dex).map_err(|error| {
            untrusted(untrusted_reason(&error).unwrap_or_else(|| error.to_string()))
        })?;
        let time = certificate_time(&certificate).map_err(untrusted)?;
        let path = [
            b"canister".as_slice(),
            self.dex.as_slice(),
            b"certified_data",
        ];
        match certificate.tree.lookup_path(path) {
            LookupResult::Found(data) => Ok(Certified {
                value: data.to_vec(),
                time,
            }),
            _ => Err(untrusted(format!(
                "it holds no certified data of {}",
                self.dex
            ))),
        }
    }

    async fn config(&self) -> Result<ConfigView, SourceError> {
        self.query(self.dex, "get_config", ()).await
    }

    async fn tokens(&self, args: GetTokensArgs) -> Result<Vec<TokenView>, SourceError> {
        self.query(self.dex, "get_tokens", (args,)).await
    }

    async fn ticks(&self, args: GetTicksArgs) -> Result<Vec<TickView>, SourceError> {
        self.query(self.dex, "get_ticks", (args,)).await
    }

    async fn pool(&self, key: PoolKey) -> Result<Option<PoolView>, SourceError> {
        self.query(self.dex, "get_pool", (key,)).await
    }

    async fn pools(&self, args: GetPoolsArgs) -> Result<Vec<PoolView>, SourceError> {
        self.query(self.dex, "get_pools", (args,)).await
    }

    async fn position(&self, id: u64) -> Result<Option<PositionView>, SourceError> {
        self.query(self.dex, "get_position", (id,)).await
    }

    async fn positions(&self, args: GetPositionsArgs) -> Result<Vec<PositionView>, SourceError> {
        self.query(self.dex, "get_positions", (args,)).await
    }

    async fn balances(&self, args: GetBalancesArgs) -> Result<Vec<BalanceView>, SourceError> {
        self.query(self.dex, "get_balances", (args,)).await
    }

    async fn transfer(&self, id: u64) -> Result<Option<TransferView>, SourceError> {
        self.query(self.dex, "get_transfer", (id,)).await
    }

    async fn transfers(&self, args: GetTransfersArgs) -> Result<Vec<TransferView>, SourceError> {
        self.query(self.dex, "get_transfers", (args,)).await
    }

    async fn ledger_balance(
        &self,
        ledger: Principal,
        account: Account,
    ) -> Result<Certified<Nat>, SourceError> {
        self.update(ledger, "icrc1_balance_of", (account,)).await
    }

    async fn canister_info(
        &self,
        canister: Principal,
    ) -> Result<Certified<Option<CanisterInfo>>, SourceError> {
        let tree_error = |message: String| SourceError::StateTree { canister, message };
        let paths = ["module_hash", "controllers"]
            .map(|name| canister_path(canister, name).map(Label::from).to_vec())
            .to_vec();
        let read = self.agent.read_state_raw(paths, canister);
        let certificate = within(self.timeout, read)
            .await
            .map_err(tree_error)?
            .map_err(|error| {
                read_error(
                    error,
                    || format!("the state tree read of {canister}"),
                    tree_error,
                )
            })?;
        let time = certificate_time(&certificate).map_err(|reason| SourceError::Untrusted {
            answer: format!("the state tree read of {canister}"),
            reason,
        })?;
        Ok(Certified {
            value: canister_info_from(&certificate, canister)?,
            time,
        })
    }

    async fn pause(&self) {
        tokio::time::sleep(PAUSE).await;
    }

    async fn deployed_snses(&self) -> Result<Vec<DeployedSns>, SourceError> {
        let reply: DeployedSnses = self
            .update(SNS_W, "list_deployed_snses", (ListDeployedSnses {},))
            .await?
            .value;
        Ok(reply
            .instances
            .into_iter()
            .map(|sns| DeployedSns {
                governance: sns.governance_canister_id,
                ledger: sns.ledger_canister_id,
            })
            .collect())
    }

    async fn upgrade_steps(
        &self,
        governance: Principal,
        starting_at: Option<SnsVersion>,
        limit: u32,
    ) -> Result<Vec<SnsVersion>, SourceError> {
        let args = ListUpgradeSteps {
            limit,
            starting_at,
            sns_governance_canister_id: Some(governance),
        };
        let reply: UpgradeSteps = self
            .update(SNS_W, "list_upgrade_steps", (args,))
            .await?
            .value;
        Ok(reply
            .steps
            .into_iter()
            .filter_map(|step| step.version)
            .collect())
    }
}

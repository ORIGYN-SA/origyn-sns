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
use candid::{CandidType, Nat, Principal};
use ic_agent::agent_error::AgentError;
use ic_agent::export::reqwest::{self, Url};
use ic_agent::hash_tree::{Label, LookupResult};
use ic_agent::{Agent, Certificate};
use ic_cbor::{CborValue, CertificateToCbor};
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
use crate::source::{CanisterInfo, DeployedSns, RootKey, SnsVersion, Source, SourceError};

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
        candid::decode_one(&reply).map_err(|error| call_error(error.to_string()))
    }

    /// An update call: the subnet runs it and certifies the reply.
    async fn update<A: ArgumentEncoder, R: CandidType + DeserializeOwned>(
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
        let call = self
            .agent
            .update(&canister, method)
            .with_arg(args)
            .call_and_wait();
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
        certified_reply(canister, method, &reply)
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
    candid::decode_one(reply).map_err(|error| SourceError::Untrusted {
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

    fn certified_data(&self, certificate: &[u8]) -> Result<Vec<u8>, SourceError> {
        let untrusted = |reason: String| SourceError::Untrusted {
            answer: format!("the certificate of the tip hash of {}", self.dex),
            reason,
        };
        let certificate = Certificate::from_cbor(certificate)
            .map_err(|error| untrusted(format!("it does not decode: {error}")))?;
        self.agent.verify(&certificate, self.dex).map_err(|error| {
            untrusted(untrusted_reason(&error).unwrap_or_else(|| error.to_string()))
        })?;
        let path = [
            b"canister".as_slice(),
            self.dex.as_slice(),
            b"certified_data",
        ];
        match certificate.tree.lookup_path(path) {
            LookupResult::Found(data) => Ok(data.to_vec()),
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
    ) -> Result<Nat, SourceError> {
        self.update(ledger, "icrc1_balance_of", (account,)).await
    }

    async fn canister_info(
        &self,
        canister: Principal,
    ) -> Result<Option<CanisterInfo>, SourceError> {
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
        canister_info_from(&certificate, canister)
    }

    async fn deployed_snses(&self) -> Result<Vec<DeployedSns>, SourceError> {
        let reply: DeployedSnses = self
            .update(SNS_W, "list_deployed_snses", (ListDeployedSnses {},))
            .await?;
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
        let reply: UpgradeSteps = self.update(SNS_W, "list_upgrade_steps", (args,)).await?;
        Ok(reply
            .steps
            .into_iter()
            .filter_map(|step| step.version)
            .collect())
    }
}

//! `AgentSource`: the `Source` of a real network, read with ic-agent.
//!
//! Every answer is checked by ic-agent: query replies carry node signatures, and state tree
//! reads and the DEX's certificate carry the IC's signature, checked against the root key
//! (mainnet's, built in, unless `--fetch-root-key` asks a local network for its own).

use std::fmt;
use std::future::Future;
use std::time::Duration;

use candid::utils::ArgumentEncoder;
use candid::{CandidType, Nat, Principal};
use ic_agent::agent_error::AgentError;
use ic_agent::export::reqwest::Url;
use ic_agent::hash_tree::LookupResult;
use ic_agent::{Agent, Certificate};
use ic_cbor::CertificateToCbor;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use swapic_dex_api_canister::get_balances::{BalanceView, GetBalancesArgs};
use swapic_dex_api_canister::get_ticks::GetTicksArgs;
use swapic_dex_api_canister::get_tokens::GetTokensArgs;
use swapic_dex_api_canister::get_transfers::GetTransfersArgs;
use swapic_dex_api_canister::{
    Account, ConfigView, GetEventBytesResult, GetEventsArgs, TickView, TokenView, TransferView,
};

use crate::hash::Hash256;
use crate::source::{CanisterInfo, Source, SourceError};

#[cfg(test)]
mod tests;

/// The IC's API on mainnet.
pub const MAINNET_URL: &str = "https://icp-api.io";

/// The domains of mainnet's API: the tool never fetches a root key from them.
const MAINNET_DOMAINS: [&str; 3] = ["icp-api.io", "ic0.app", "icp0.io"];

/// How long the tool waits for one answer. ic-agent 0.40 asks again without end when an
/// answer is not HTTP or a connection breaks after it opened; the limit turns that into an
/// error.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(60);

/// SNS-W, the NNS canister that deploys SNSes and keeps their blessed wasms:
/// `qaa6y-5yaaa-aaaaa-aaafa-cai`.
pub const SNS_W: Principal = Principal::from_slice(&[0, 0, 0, 0, 0, 0, 0, 10, 1, 1]);

/// Where the tool reads from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Network {
    pub url: String,
    /// Asks the network for its root key: for a local or test network only.
    pub fetch_root_key: bool,
}

/// Why the tool cannot read from a network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetworkError {
    BadUrl {
        url: String,
        message: String,
    },
    /// `--fetch-root-key` for a mainnet URL: a root key read from the network it is meant
    /// to check would let a fake network pass every check.
    MainnetRootKey {
        host: String,
    },
    Agent {
        message: String,
    },
}

impl Network {
    /// Refuses a URL that does not parse, and a root key fetch from mainnet.
    pub fn check(&self) -> Result<(), NetworkError> {
        let url = Url::parse(&self.url).map_err(|error| NetworkError::BadUrl {
            url: self.url.clone(),
            message: error.to_string(),
        })?;
        let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
        if self.fetch_root_key && is_mainnet(&host) {
            return Err(NetworkError::MainnetRootKey { host });
        }
        Ok(())
    }
}

fn is_mainnet(host: &str) -> bool {
    let host = host.trim_end_matches('.');
    MAINNET_DOMAINS
        .iter()
        .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")))
}

impl fmt::Display for NetworkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadUrl { url, message } => write!(f, "{url:?} is not a URL: {message}"),
            Self::MainnetRootKey { host } => write!(
                f,
                "--fetch-root-key is refused for {host}: mainnet's root key is built in, and a key read from the network it checks proves nothing"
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

/// Reads one DEX on one network.
pub struct AgentSource {
    agent: Agent,
    dex: Principal,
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
        let agent = Agent::builder()
            .with_url(network.url.as_str())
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
            timeout,
        })
    }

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
            .map_err(|error| call_error(error.to_string()))?;
        candid::decode_one(&reply).map_err(|error| call_error(error.to_string()))
    }
}

/// SNS-W's `list_deployed_snses` argument: an empty record.
#[derive(CandidType)]
struct ListDeployedSnses {}

#[derive(CandidType, Deserialize)]
struct DeployedSnses {
    instances: Vec<DeployedSns>,
}

#[derive(CandidType, Deserialize)]
struct DeployedSns {
    ledger_canister_id: Option<Principal>,
}

#[derive(CandidType)]
struct GetWasm {
    hash: Vec<u8>,
}

#[derive(CandidType, Deserialize)]
struct GetWasmReply {
    wasm: Option<SnsWasm>,
}

/// The part of a blessed wasm the tool needs: its canister type. The wasm itself is skipped.
#[derive(CandidType, Deserialize)]
struct SnsWasm {
    canister_type: i32,
}

impl Source for AgentSource {
    fn dex(&self) -> Principal {
        self.dex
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
        let failed = |message: String| SourceError::Certificate { message };
        let certificate =
            Certificate::from_cbor(certificate).map_err(|error| failed(error.to_string()))?;
        self.agent
            .verify(&certificate, self.dex)
            .map_err(|error| failed(error.to_string()))?;
        let path = [
            b"canister".as_slice(),
            self.dex.as_slice(),
            b"certified_data",
        ];
        match certificate.tree.lookup_path(path) {
            LookupResult::Found(data) => Ok(data.to_vec()),
            _ => Err(failed(format!(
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
        self.query(ledger, "icrc1_balance_of", (account,)).await
    }

    async fn canister_info(&self, canister: Principal) -> Result<CanisterInfo, SourceError> {
        let tree_error = |message: String| SourceError::StateTree { canister, message };
        let read = self.agent.read_state_canister_module_hash(canister);
        let module_hash = match within(self.timeout, read).await.map_err(tree_error)? {
            Ok(bytes) => {
                Some(Hash256::from_slice(&bytes).map_err(|error| tree_error(error.to_string()))?)
            }
            // A canister without code has no module hash in the state tree.
            Err(AgentError::LookupPathAbsent(_)) => None,
            Err(error) => return Err(tree_error(error.to_string())),
        };
        let read = self.agent.read_state_canister_controllers(canister);
        let controllers = within(self.timeout, read)
            .await
            .map_err(tree_error)?
            .map_err(|error| tree_error(error.to_string()))?;
        Ok(CanisterInfo {
            module_hash,
            controllers,
        })
    }

    async fn sns_ledgers(&self) -> Result<Vec<Principal>, SourceError> {
        let reply: DeployedSnses = self
            .query(SNS_W, "list_deployed_snses", (ListDeployedSnses {},))
            .await?;
        Ok(reply
            .instances
            .into_iter()
            .filter_map(|sns| sns.ledger_canister_id)
            .collect())
    }

    async fn sns_wasm_type(&self, hash: Hash256) -> Result<Option<i32>, SourceError> {
        let args = GetWasm {
            hash: hash.0.to_vec(),
        };
        let reply: GetWasmReply = self.query(SNS_W, "get_wasm", (args,)).await?;
        Ok(reply.wasm.map(|wasm| wasm.canister_type))
    }
}

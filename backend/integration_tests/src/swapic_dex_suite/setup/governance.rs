//! The SNS side of the DEX's governance: the three generic functions registered by proposal,
//! proposals that run the settings, safety and treasury actions, the same methods called
//! directly by anyone, and test ledgers made to answer what a test needs at approval.

use std::any::Any;
use std::time::Duration;

use candid::{decode_one, encode_one, CandidType, Nat, Principal};
use icrc_ledger_types::icrc1::account::Account;
use pocket_ic::common::rest::RawMessageId;
use pocket_ic::RejectResponse;
use serde::de::DeserializeOwned;
use sns_governance_canister::types::manage_neuron_response;
use sns_governance_canister::types::{
    ExecuteGenericNervousSystemFunction, ManageNeuronResponse, ProposalData, ProposalId, Topic,
};
use swapic_dex_api_canister::get_tokens::GetTokensArgs;
use swapic_dex_api_canister::{
    FeeTier, GuardianError, LedgerKind, PauseState, PauseTarget, SafetyAction, SettingsAction,
    TokenView, TreasuryAction,
};

use crate::client::pocket::execute_query;
use crate::swapic_dex_suite::setup::fake_ledger::{self, FakeLedger};
use crate::swapic_dex_suite::setup::{executed, DexEnv};
use crate::utils::T;

/// The ids of the DEX's three generic functions. SNS keeps ids below 1000 for its own.
pub const SETTINGS: u64 = 1_000;
pub const SAFETY: u64 = 1_001;
pub const TREASURY: u64 = 1_002;

/// Each group: its id, name, executor, validator and topic.
const FUNCTIONS: [(u64, &str, &str, &str, Topic); 3] = [
    (
        SETTINGS,
        "Swapic DEX settings",
        "settings_actions",
        "validate_settings_actions",
        Topic::ApplicationBusinessLogic,
    ),
    (
        SAFETY,
        "Swapic DEX safety",
        "safety_actions",
        "validate_safety_actions",
        Topic::ApplicationBusinessLogic,
    ),
    (
        TREASURY,
        "Swapic DEX treasury",
        "treasury_actions",
        "validate_treasury_actions",
        Topic::TreasuryAssetManagement,
    ),
];

/// Rounds of one tick and one second that a proposal call gets to finish.
const CALL_ROUNDS: u32 = 600;

// The repo's SNS governance types predate the `topic` of a generic function, and SNS refuses a
// function without one, so a new function goes out in these types. Candid lets SNS read a
// record or variant with fewer optional fields and fewer cases as its own types.

#[derive(CandidType)]
struct GenericFunction {
    target_canister_id: Option<Principal>,
    target_method_name: Option<String>,
    validator_canister_id: Option<Principal>,
    validator_method_name: Option<String>,
    topic: Option<Topic>,
}

#[derive(CandidType)]
enum FunctionType {
    GenericNervousSystemFunction(GenericFunction),
}

#[derive(CandidType)]
struct NervousSystemFunction {
    id: u64,
    name: String,
    description: Option<String>,
    function_type: Option<FunctionType>,
}

/// The two proposal actions the tests make.
#[derive(CandidType)]
enum DexAction {
    AddGenericNervousSystemFunction(NervousSystemFunction),
    ExecuteGenericNervousSystemFunction(ExecuteGenericNervousSystemFunction),
}

#[derive(CandidType)]
struct Proposal {
    title: String,
    summary: String,
    url: String,
    action: Option<DexAction>,
}

#[derive(CandidType)]
enum Command {
    MakeProposal(Proposal),
}

#[derive(CandidType)]
struct ManageNeuron {
    subaccount: Vec<u8>,
    command: Option<Command>,
}

/// Why SNS governance refused to create a proposal, as its error message.
pub type Refused = String;

/// A fake ledger to approve: its symbol, decimals and fee.
pub struct FakeSpec<'a> {
    pub symbol: &'a str,
    pub decimals: u8,
    pub fee: u128,
}

impl DexEnv {
    /// Registers the three generic functions, each by its own proposal.
    pub fn register_functions(&self) {
        for (id, name, target, validator, topic) in FUNCTIONS {
            let function = NervousSystemFunction {
                id,
                name: name.to_string(),
                description: None,
                function_type: Some(FunctionType::GenericNervousSystemFunction(
                    GenericFunction {
                        target_canister_id: Some(self.dex),
                        target_method_name: Some(target.to_string()),
                        validator_canister_id: Some(self.dex),
                        validator_method_name: Some(validator.to_string()),
                        topic: Some(topic),
                    },
                )),
            };
            let proposal = self
                .make_proposal(name, DexAction::AddGenericNervousSystemFunction(function))
                .unwrap_or_else(|refused| panic!("{name} was refused: {refused}"));
            assert!(executed(&proposal), "{name} failed: {proposal:?}");
        }
    }

    pub fn propose_settings(&self, actions: Vec<SettingsAction>) -> Result<ProposalData, Refused> {
        self.propose_actions(SETTINGS, &actions)
    }

    pub fn propose_safety(&self, actions: Vec<SafetyAction>) -> Result<ProposalData, Refused> {
        self.propose_actions(SAFETY, &actions)
    }

    pub fn propose_treasury(&self, actions: Vec<TreasuryAction>) -> Result<ProposalData, Refused> {
        self.propose_actions(TREASURY, &actions)
    }

    /// Submits `actions` to the generic function `function_id`. `Err` when the validator refused
    /// them, so no proposal was made; else the proposal once executed or failed.
    pub fn propose_actions<A: CandidType + 'static>(
        &self,
        function_id: u64,
        actions: &[A],
    ) -> Result<ProposalData, Refused> {
        self.make_proposal("Swapic DEX actions", self.execute(function_id, actions))
    }

    /// Submits `payload`, raw candid bytes, to the generic function `function_id`. `Err` when
    /// the validator refused it, so no proposal was made; else the proposal once executed or
    /// failed.
    pub fn propose_payload(
        &self,
        function_id: u64,
        payload: Vec<u8>,
    ) -> Result<ProposalData, Refused> {
        let action =
            DexAction::ExecuteGenericNervousSystemFunction(ExecuteGenericNervousSystemFunction {
                function_id,
                payload,
            });
        self.make_proposal("Swapic DEX actions", action)
    }

    /// Submits `actions` to `function_id` with the first neuron's vote only, in an SNS with
    /// other neurons, so the proposal stays open until `pass`. `Err` when the validator refused
    /// them, so no proposal was made.
    pub fn open_actions<A: CandidType + 'static>(
        &self,
        function_id: u64,
        actions: &[A],
    ) -> Result<ProposalId, Refused> {
        assert!(
            !self.voters.is_empty(),
            "alone, the first neuron adopts at once"
        );
        let id = made(self.submit("Swapic DEX actions", self.execute(function_id, actions)))?;
        let open = self.proposal(id);
        assert_eq!(open.decided_timestamp_seconds, 0, "{open:?}");
        Ok(id)
    }

    /// The other neurons vote yes on the open proposal `id`, which passes; then waits until SNS
    /// governance has executed it or failed it.
    pub fn pass(&self, id: ProposalId) -> ProposalData {
        self.vote_yes(id);
        self.wait_for_outcome(id)
    }

    /// Submits `actions` to `function_id` without running any round: the call to SNS
    /// governance that makes the proposal (and runs the validator) is left waiting.
    pub fn submit_actions<A: CandidType + 'static>(
        &self,
        function_id: u64,
        actions: &[A],
    ) -> RawMessageId {
        let request = self.request("Swapic DEX actions", self.execute(function_id, actions));
        self.pic
            .borrow()
            .submit_call(
                self.sns.governance_id,
                self.neuron_owner,
                "manage_neuron",
                encode_one(request).unwrap(),
            )
            .expect("SNS governance did not take the call")
    }

    /// Runs rounds of one tick and one second until the submitted proposal call has finished,
    /// then waits for the proposal it made.
    pub fn await_actions(&self, call: RawMessageId) -> Result<ProposalData, Refused> {
        for _ in 0..CALL_ROUNDS {
            let status = self.pic.borrow().ingress_status(call.clone());
            if let Some(reply) = status {
                let reply = reply.expect("SNS governance rejected the call");
                return self.proposal_made(decode_one(&reply).unwrap());
            }
            let pic = self.pic.borrow();
            pic.advance_time(Duration::from_secs(1));
            pic.tick();
        }
        panic!("the proposal call did not finish in {CALL_ROUNDS} rounds");
    }

    fn request(&self, title: &str, action: DexAction) -> ManageNeuron {
        ManageNeuron {
            subaccount: self.neuron.id.clone(),
            command: Some(Command::MakeProposal(Proposal {
                title: title.to_string(),
                summary: title.to_string(),
                url: "https://example.com".to_string(),
                action: Some(action),
            })),
        }
    }

    fn make_proposal(&self, title: &str, action: DexAction) -> Result<ProposalData, Refused> {
        self.proposal_made(self.submit(title, action))
    }

    /// Makes the proposal from the first neuron and returns SNS governance's answer.
    fn submit(&self, title: &str, action: DexAction) -> ManageNeuronResponse {
        let reply = self.pic.borrow().update_call(
            self.sns.governance_id,
            self.neuron_owner,
            "manage_neuron",
            encode_one(self.request(title, action)).unwrap(),
        );
        decode_one(&reply.expect("SNS governance rejected the call")).unwrap()
    }

    /// Has the other neurons vote yes on the proposal made, and waits for its outcome.
    fn proposal_made(&self, response: ManageNeuronResponse) -> Result<ProposalData, Refused> {
        let id = made(response)?;
        self.vote_yes(id);
        Ok(self.wait_for_outcome(id))
    }

    /// Calls a validator or executor of the DEX as `sender`, outside any proposal.
    pub fn call_governance<A: CandidType + 'static, R: CandidType + DeserializeOwned>(
        &self,
        sender: Principal,
        method: &str,
        actions: &[A],
    ) -> Result<R, RejectResponse> {
        let payload = self.payload(actions);
        let reply = self
            .pic
            .borrow()
            .update_call(self.dex, sender, method, payload)?;
        Ok(decode_one(&reply).unwrap())
    }

    fn execute<A: CandidType + 'static>(&self, function_id: u64, actions: &[A]) -> DexAction {
        DexAction::ExecuteGenericNervousSystemFunction(ExecuteGenericNervousSystemFunction {
            function_id,
            payload: self.payload(actions),
        })
    }

    /// `actions` in candid, as a proposal's payload. In each ApproveToken, the markers
    /// `LIVE_MODULE_HASH` and `live_controllers()` become the ledger's own module hash and
    /// controllers as PocketIC reports them now, as a proposer copies them from the ledger
    /// before proposing.
    fn payload<A: CandidType + 'static>(&self, actions: &[A]) -> Vec<u8> {
        let settings: Option<Vec<SettingsAction>> = actions
            .iter()
            .map(|action| {
                (action as &dyn Any)
                    .downcast_ref::<SettingsAction>()
                    .map(|action| self.pinned(action))
            })
            .collect();
        match settings {
            Some(settings) => encode_one(settings).unwrap(),
            None => encode_one(actions).unwrap(),
        }
    }

    /// `action` with the markers of an ApproveToken replaced by the ledger's own pins, when the
    /// ledger exists and, for the module hash, has a controller to ask for it. Every other pin
    /// stays as given, an empty list of controllers too.
    fn pinned(&self, action: &SettingsAction) -> SettingsAction {
        let mut action = action.clone();
        if let SettingsAction::ApproveToken {
            ledger,
            ledger_module_hash,
            ledger_controllers,
            ..
        } = &mut action
        {
            let pic = self.pic.borrow();
            if pic.canister_exists(*ledger) {
                let controllers = pic.get_controllers(*ledger);
                if ledger_module_hash.as_slice() == LIVE_MODULE_HASH {
                    *ledger_module_hash = controllers
                        .first()
                        .and_then(|controller| pic.canister_status(*ledger, Some(*controller)).ok())
                        .and_then(|status| status.module_hash)
                        .unwrap_or_default();
                }
                if *ledger_controllers == live_controllers() {
                    *ledger_controllers = controllers;
                }
            }
        }
        action
    }

    pub fn guardian_pause(
        &self,
        sender: Principal,
        targets: Vec<PauseTarget>,
    ) -> Result<PauseState, GuardianError> {
        let reply = self
            .pic
            .borrow()
            .update_call(
                self.dex,
                sender,
                "guardian_pause",
                encode_one(targets).unwrap(),
            )
            .expect("guardian_pause rejected the call");
        decode_one(&reply).unwrap()
    }

    /// The DEX's view of every approved token.
    pub fn tokens(&self) -> Vec<TokenView> {
        execute_query(
            &self.pic.borrow(),
            Principal::anonymous(),
            self.dex,
            "get_tokens",
            &GetTokensArgs::default(),
        )
    }

    /// Installs a fake ledger answering `spec` at approval, its minting account owned by
    /// `minter`.
    pub fn install_fake(&self, minter: Principal, spec: &FakeSpec) -> FakeLedger {
        let pic = self.pic.borrow();
        let subnet = pic.topology().get_app_subnets()[0];
        let id = pic.create_canister_on_subnet(Some(minter), None, subnet);
        pic.add_cycles(id, 100 * T);
        let init = fake_ledger::InitArgs {
            minting_account: Account {
                owner: minter,
                subaccount: None,
            },
            fee: Nat::from(spec.fee),
            symbol: spec.symbol.to_string(),
            decimals: spec.decimals,
        };
        pic.install_canister(
            id,
            fake_ledger::wasm(),
            encode_one(init).unwrap(),
            Some(minter),
        );
        FakeLedger {
            pic: self.pic.clone(),
            id,
        }
    }
}

/// The validator passed the proposal and SNS governance executed it.
#[track_caller]
pub fn assert_executed(proposal: &Result<ProposalData, Refused>) {
    match proposal {
        Ok(proposal) => assert!(
            executed(proposal),
            "the proposal failed: {}",
            failure(proposal)
        ),
        Err(refused) => panic!("the validator refused the proposal: {refused}"),
    }
}

/// The validator refused the proposal, with `text` in the reason, so no proposal was made.
#[track_caller]
pub fn assert_refused(proposal: &Result<ProposalData, Refused>, text: &str) {
    match proposal {
        Err(refused) => assert!(refused.contains(text), "{refused}"),
        Ok(proposal) => panic!("the proposal was made: {proposal:?}"),
    }
}

/// The validator passed the proposal and its execution failed, with `text` in the reason.
#[track_caller]
pub fn assert_failed(proposal: &Result<ProposalData, Refused>, text: &str) {
    let proposal = proposal
        .as_ref()
        .unwrap_or_else(|refused| panic!("the validator refused the proposal: {refused}"));
    assert!(!executed(proposal), "the proposal was executed");
    let reason = failure(proposal);
    assert!(reason.contains(text), "{reason}");
}

pub fn add_fee_tier(fee: u32, tick_spacing: i32) -> SettingsAction {
    SettingsAction::AddFeeTier(FeeTier { fee, tick_spacing })
}

/// SetPaused with every switch set to `paused`.
pub fn set_switches(paused: bool) -> SafetyAction {
    SafetyAction::SetPaused {
        swaps: Some(paused),
        add_liquidity: Some(paused),
        remove_liquidity: Some(paused),
        deposits: Some(paused),
        withdrawals: Some(paused),
    }
}

pub fn set_token_paused(ledger: Principal, paused: bool) -> SafetyAction {
    SafetyAction::SetTokenPaused { ledger, paused }
}

/// The module hash `approve_token` pins: a marker, not a hash (a hash has 32 bytes). The
/// helpers that propose or call pin the ledger's own module hash in its place.
pub const LIVE_MODULE_HASH: &[u8] = b"live module hash";

/// The controllers `approve_token` pins: a marker the helpers that propose or call replace
/// with the ledger's own controllers. Any other list is pinned as given, the empty one too,
/// which pins a ledger with no controllers.
pub fn live_controllers() -> Vec<Principal> {
    vec![Principal::from_slice(b"live controllers")]
}

/// The ApproveToken action stating `symbol`, `decimals` and `fee` for `ledger`. It pins the
/// markers `LIVE_MODULE_HASH` and `live_controllers()`: the helpers that propose or call pin
/// the ledger's own module hash and controllers in their place.
pub fn approve_token(
    ledger: Principal,
    symbol: &str,
    decimals: u8,
    fee: u128,
    kind: LedgerKind,
) -> SettingsAction {
    SettingsAction::ApproveToken {
        ledger,
        symbol: symbol.to_string(),
        decimals,
        fee: Nat::from(fee),
        ledger_kind: kind,
        ledger_module_hash: LIVE_MODULE_HASH.to_vec(),
        ledger_controllers: live_controllers(),
    }
}

/// The id of the proposal SNS governance made, or why it refused to make one.
fn made(response: ManageNeuronResponse) -> Result<ProposalId, Refused> {
    match response.command {
        Some(manage_neuron_response::Command::MakeProposal(made)) => {
            Ok(made.proposal_id.expect("a new proposal has an id"))
        }
        Some(manage_neuron_response::Command::Error(error)) => Err(error.error_message),
        other => panic!("unexpected answer to a proposal: {other:?}"),
    }
}

/// The reason SNS governance gives for a failed proposal.
pub fn failure(proposal: &ProposalData) -> String {
    proposal
        .failure_reason
        .as_ref()
        .map(|error| error.error_message.clone())
        .unwrap_or_default()
}

/// The text the validator returned for a proposal, as voters read it.
pub fn voter_text(proposal: &ProposalData) -> String {
    proposal.payload_text_rendering.clone().unwrap_or_default()
}

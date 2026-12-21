//! The ORIGYN SNS and an empty DEX canister it controls, the way mainnet starts: a developer
//! creates the canister with SNS root as a second controller, a RegisterDappCanisters proposal
//! leaves root as the only controller, and an UpgradeSnsControlledCanister proposal in mode
//! `install` puts the code in.

pub mod check_tool;
pub mod custody;
pub mod fake_ledger;
pub mod gate;
pub mod governance;
pub mod ledgers;
pub mod safety;
pub mod trading;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use bity_ic_types::BuildVersion;
use candid::{encode_one, Principal};
use ic_management_canister_types::{
    CanisterInstallMode, CanisterSettings, CanisterStatusType, InstallCodeArgs,
};
use pocket_ic::common::rest::RawEffectivePrincipal;
use pocket_ic::{PocketIc, RejectResponse};
use sha2::{Digest, Sha256};
use sns_governance_canister::types::get_proposal_response;
use sns_governance_canister::types::manage_neuron::{Command, RegisterVote};
use sns_governance_canister::types::manage_neuron_response;
use sns_governance_canister::types::proposal::Action;
use sns_governance_canister::types::{
    GetProposal, ManageNeuron, NeuronId, Proposal, ProposalData, ProposalId, RegisterDappCanisters,
    UpgradeSnsControlledCanister,
};
use swapic_dex_api_canister::{
    Args, ConfigView, FeeTier, GetEventBytesResult, GetEventsArgs, GetEventsResult, InitArgs,
    TransferResolution, UpgradeArgs,
};

use crate::client::{sns_governance, swapic_dex};
use crate::sns_test_env::sns_test_env::{SnsProject, SnsTestEnv};
use crate::sns_test_env::utils::{generate_neuron_data, neuron_id_from_number};
use crate::swapic_dex_suite::invariants;
use crate::test_env::test_env_builder::{SnsConfig, TestEnvBuilder};
use crate::utils::{random_principal, T};
use crate::wasms::SWAPIC_DEX;

/// `install_code` modes as SNS governance numbers them.
const MODE_INSTALL: i32 = 1;
const MODE_UPGRADE: i32 = 3;

/// Rounds of one tick and one second that a proposal gets to be executed or to fail.
const PROPOSAL_ROUNDS: u32 = 600;

/// Rounds root gets to finish a code change after the proposal is executed. It needs two: one
/// to stop the DEX, one to install the code and start the DEX again.
const ROOT_ROUNDS: u32 = 20;

/// A yes vote, as SNS governance numbers votes.
const VOTE_YES: i32 = 1;

pub struct DexEnv {
    pub pic: Rc<RefCell<PocketIc>>,
    pub sns: SnsTestEnv,
    pub dex: Principal,
    /// Created the DEX canister and controlled it, with root, until the SNS took it.
    pub developer: Principal,
    /// Owns every neuron. The first one makes the proposals; alone, it holds all the voting
    /// power and its proposals pass at once.
    pub neuron_owner: Principal,
    pub neuron: NeuronId,
    /// The other neurons, each with the first one's voting power, so a proposal stays open
    /// until they vote. `propose` has them vote yes. Empty unless a test asks for them.
    pub voters: Vec<NeuronId>,
    /// Ledgers the solvency check skips: their ledger lied, and the test checks their numbers
    /// itself.
    pub unchecked: RefCell<Vec<Principal>>,
}

/// Runs `test` on a DEX the SNS controls but has not installed yet, then the checks every
/// test ends with. The test must leave the DEX installed.
pub fn with_registered_dex(test: impl FnOnce(&DexEnv)) {
    let env = DexEnv::registered();
    test(&env);
    invariants::check(&env);
}

/// Runs `test` on a DEX the SNS installed with `init_args`, then the checks every test ends
/// with.
pub fn with_installed_dex(test: impl FnOnce(&DexEnv)) {
    let env = DexEnv::registered();
    env.install(init_args(&env));
    test(&env);
    invariants::check(&env);
}

/// `with_installed_dex` under an SNS with two neurons of equal voting power: a proposal stays
/// open, for a vote that takes time, until the second neuron votes.
pub fn with_installed_dex_and_two_neurons(test: impl FnOnce(&DexEnv)) {
    let env = DexEnv::registered_with_neurons(2);
    env.install(init_args(&env));
    test(&env);
    invariants::check(&env);
}

/// The install argument of the tests: ORIGYN's governance canister (the test SNS has the
/// mainnet ids), so `test_mode` stays off as on mainnet; three guardians; every fee tier
/// mainnet starts with.
pub fn init_args(env: &DexEnv) -> InitArgs {
    InitArgs {
        test_mode: false,
        version: BuildVersion::new(0, 1, 0),
        commit_hash: "install".to_string(),
        sns_governance: env.sns.governance_id,
        guardians: (1..=3).map(guardian).collect(),
        fee_tiers: [(100, 1), (500, 10), (3_000, 60), (10_000, 200)]
            .into_iter()
            .map(|(fee, tick_spacing)| FeeTier { fee, tick_spacing })
            .collect(),
        limits: None,
    }
}

/// The upgrade argument of the tests.
pub fn upgrade_args(version: BuildVersion) -> Args {
    let commit_hash = format!("upgrade to {version}");
    Args::Upgrade(UpgradeArgs {
        version,
        commit_hash,
        resolve_transfers: None,
    })
}

/// The upgrade argument of the tests that also resolves Stuck transfers.
pub fn resolving_args(resolutions: Vec<TransferResolution>) -> Args {
    Args::Upgrade(UpgradeArgs {
        version: BuildVersion::new(0, 2, 0),
        commit_hash: "resolve stuck transfers".to_string(),
        resolve_transfers: Some(resolutions),
    })
}

/// Guardian key number `n`.
pub fn guardian(n: u8) -> Principal {
    Principal::from_slice(&[0x47, n])
}

/// The module hash of the DEX wasm the tests install.
pub fn wasm_hash() -> Vec<u8> {
    Sha256::digest(SWAPIC_DEX.as_slice()).to_vec()
}

/// Whether SNS governance executed the proposal (true) or failed it (false). For a code
/// proposal this says nothing about the code: see `DexEnv::await_root`.
pub fn executed(proposal: &ProposalData) -> bool {
    proposal.executed_timestamp_seconds > 0
}

impl DexEnv {
    /// The ORIGYN SNS with one neuron, and the DEX canister created empty and registered with
    /// the SNS: root is its only controller.
    pub fn registered() -> Self {
        Self::registered_with_neurons(1)
    }

    /// `registered` with `count` neurons of equal voting power, all of one owner.
    pub fn registered_with_neurons(count: usize) -> Self {
        let neuron_owner = random_principal();
        let (neurons, _) = generate_neuron_data(0, count, 1, &vec![neuron_owner]);
        let mut test_env = TestEnvBuilder::new()
            .add_sns(SnsConfig::new(SnsProject::Ogy).with_neurons(neurons))
            .build();
        let sns = test_env.remove_sns(SnsProject::Ogy).test_env;
        let developer = random_principal();
        let dex = {
            let pic = test_env.pic.borrow();
            let subnet = pic.topology().get_app_subnets()[0];
            let settings = CanisterSettings {
                controllers: Some(vec![developer, sns.root_id]),
                ..Default::default()
            };
            let dex = pic.create_canister_on_subnet(Some(developer), Some(settings), subnet);
            pic.add_cycles(dex, 100 * T);
            dex
        };
        let env = Self {
            pic: test_env.pic.clone(),
            sns,
            dex,
            developer,
            neuron_owner,
            neuron: neuron_id_from_number(0),
            voters: (1..count).map(neuron_id_from_number).collect(),
            unchecked: RefCell::new(Vec::new()),
        };
        let registration = env.propose(
            "Register Swapic DEX",
            Action::RegisterDappCanisters(RegisterDappCanisters {
                canister_ids: vec![dex],
            }),
        );
        assert!(
            executed(&registration),
            "registration failed: {registration:?}"
        );
        assert_eq!(env.controllers(), vec![env.sns.root_id]);
        env
    }

    /// Installs the DEX by proposal with `args` and checks that the code is in.
    pub fn install(&self, args: InitArgs) {
        self.propose_install(args);
        assert_eq!(self.module_hash(), Some(wasm_hash()), "the install failed");
    }

    /// Submits an UpgradeSnsControlledCanister proposal in mode `install` with `Init(args)` and
    /// lets root carry it out.
    pub fn propose_install(&self, args: InitArgs) -> ProposalData {
        self.propose_code(MODE_INSTALL, &Args::Init(args))
    }

    /// Submits an UpgradeSnsControlledCanister proposal in mode `upgrade` with `args` and lets
    /// root carry it out.
    pub fn propose_upgrade(&self, args: &Args) -> ProposalData {
        self.propose_code(MODE_UPGRADE, args)
    }

    /// Submits an UpgradeSnsControlledCanister proposal in mode `upgrade` with `args` and
    /// returns as soon as SNS governance has executed it, while root may still be stopping the
    /// DEX. `await_root` lets root finish.
    pub fn propose_upgrade_and_return(&self, args: &Args) -> ProposalData {
        self.code_proposal(MODE_UPGRADE, args)
    }

    fn propose_code(&self, mode: i32, args: &Args) -> ProposalData {
        let proposal = self.code_proposal(mode, args);
        self.await_root(ROOT_ROUNDS);
        proposal
    }

    fn code_proposal(&self, mode: i32, args: &Args) -> ProposalData {
        self.propose(
            "Swapic DEX code",
            Action::UpgradeSnsControlledCanister(UpgradeSnsControlledCanister {
                canister_id: Some(self.dex),
                new_canister_wasm: SWAPIC_DEX.clone(),
                canister_upgrade_arg: Some(encode_one(args).unwrap()),
                mode: Some(mode),
            }),
        )
    }

    /// SNS governance reports a code proposal executed as soon as root has taken the change.
    /// Root then stops the DEX, installs and starts it again in calls of its own, and an install
    /// that traps leaves the proposal executed all the same. So this gives root `rounds` rounds
    /// of one tick and one second, checks that the DEX runs again, and the tests judge a code
    /// proposal by the canister, never by the proposal's status.
    pub fn await_root(&self, rounds: u32) {
        {
            let pic = self.pic.borrow();
            for _ in 0..rounds {
                pic.advance_time(Duration::from_secs(1));
                pic.tick();
            }
        }
        assert_eq!(self.status(), CanisterStatusType::Running);
    }

    /// Submits `action` from the first neuron, has the other neurons vote yes, and waits until
    /// SNS governance has executed it or failed it.
    pub fn propose(&self, title: &str, action: Action) -> ProposalData {
        let response = sns_governance::manage_neuron(
            &self.pic.borrow(),
            self.neuron_owner,
            self.sns.governance_id,
            &ManageNeuron {
                subaccount: self.neuron.id.clone(),
                command: Some(Command::MakeProposal(Proposal {
                    title: title.to_string(),
                    summary: title.to_string(),
                    url: "https://example.com".to_string(),
                    action: Some(action),
                })),
            },
        );
        let id = match response.command {
            Some(manage_neuron_response::Command::MakeProposal(made)) => {
                made.proposal_id.expect("a new proposal has an id")
            }
            other => panic!("the proposal was refused: {other:?}"),
        };
        self.vote_yes(id);
        self.wait_for_outcome(id)
    }

    /// The other neurons vote yes on proposal `id`.
    pub fn vote_yes(&self, id: ProposalId) {
        for voter in &self.voters {
            let response = sns_governance::manage_neuron(
                &self.pic.borrow(),
                self.neuron_owner,
                self.sns.governance_id,
                &ManageNeuron {
                    subaccount: voter.id.clone(),
                    command: Some(Command::RegisterVote(RegisterVote {
                        proposal: Some(id),
                        vote: VOTE_YES,
                    })),
                },
            );
            assert!(
                matches!(
                    response.command,
                    Some(manage_neuron_response::Command::RegisterVote(_))
                ),
                "the vote was refused: {response:?}"
            );
        }
    }

    fn wait_for_outcome(&self, id: ProposalId) -> ProposalData {
        for _ in 0..PROPOSAL_ROUNDS {
            let proposal = self.proposal(id);
            if proposal.executed_timestamp_seconds > 0 || proposal.failed_timestamp_seconds > 0 {
                return proposal;
            }
            let pic = self.pic.borrow();
            pic.advance_time(Duration::from_secs(1));
            pic.tick();
        }
        panic!("proposal {id:?} was neither executed nor failed");
    }

    fn proposal(&self, id: ProposalId) -> ProposalData {
        let response = sns_governance::get_proposal(
            &self.pic.borrow(),
            self.neuron_owner,
            self.sns.governance_id,
            &GetProposal {
                proposal_id: Some(id),
            },
        );
        match response.result {
            Some(get_proposal_response::Result::Proposal(proposal)) => proposal,
            Some(get_proposal_response::Result::Error(error)) => panic!("{error:?}"),
            None => panic!("get_proposal returned nothing"),
        }
    }

    pub fn status(&self) -> CanisterStatusType {
        self.pic
            .borrow()
            .canister_status(self.dex, Some(self.sns.root_id))
            .unwrap()
            .status
    }

    /// The hash of the code the DEX runs, `None` while it is empty.
    pub fn module_hash(&self) -> Option<Vec<u8>> {
        self.pic
            .borrow()
            .canister_status(self.dex, Some(self.sns.root_id))
            .unwrap()
            .module_hash
    }

    pub fn controllers(&self) -> Vec<Principal> {
        self.pic.borrow().get_controllers(self.dex)
    }

    /// Calls the management canister's `install_code` on the DEX as `sender`.
    pub fn install_code_as(
        &self,
        sender: Principal,
        mode: CanisterInstallMode,
        args: &Args,
    ) -> Result<(), RejectResponse> {
        let request = InstallCodeArgs {
            mode,
            canister_id: self.dex,
            wasm_module: SWAPIC_DEX.clone(),
            arg: encode_one(args).unwrap(),
            sender_canister_version: None,
        };
        self.pic
            .borrow()
            .update_call_with_effective_principal(
                Principal::management_canister(),
                RawEffectivePrincipal::CanisterId(self.dex.as_slice().to_vec()),
                sender,
                "install_code",
                encode_one(request).unwrap(),
            )
            .map(|_| ())
    }

    pub fn config(&self) -> ConfigView {
        swapic_dex::get_config(&self.pic.borrow(), random_principal(), self.dex, &())
    }

    pub fn events(&self, start: u64, length: u32) -> GetEventsResult {
        swapic_dex::get_events(
            &self.pic.borrow(),
            random_principal(),
            self.dex,
            &GetEventsArgs { start, length },
        )
    }

    pub fn event_bytes(&self, start: u64, length: u32) -> GetEventBytesResult {
        swapic_dex::get_event_bytes(
            &self.pic.borrow(),
            random_principal(),
            self.dex,
            &GetEventsArgs { start, length },
        )
    }

    /// The caller the test hooks of the inttest build take: SNS governance, as the installed
    /// config names it. The events they commit name it as the caller.
    pub fn debug_caller(&self) -> Principal {
        self.sns.governance_id
    }

    /// The `debug_state_dump` query: the whole state as `swapic_dex_core::store::Snapshot`.
    pub fn state_dump(&self) -> Vec<u8> {
        swapic_dex::debug_state_dump(&self.pic.borrow(), self.debug_caller(), self.dex, &())
    }

    /// The `debug_replace_config_bytes` update: stores `bytes` as the config's bytes and
    /// returns the old ones. It runs while the stored config does not decode, so it takes no
    /// SNS governance check: only a controller of the DEX, here SNS root, may call it.
    pub fn replace_config_bytes(&self, bytes: Vec<u8>) -> Vec<u8> {
        swapic_dex::debug_replace_config_bytes(
            &self.pic.borrow(),
            self.sns.root_id,
            self.dex,
            &bytes,
        )
    }
}

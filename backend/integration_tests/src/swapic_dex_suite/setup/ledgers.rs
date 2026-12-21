//! The ledgers of the custody tests, on the DEX's subnet: the real ICRC ledger, the real ICP
//! ledger with ICRC-2 turned on, and the fake ledger. One minter owns the minting account of
//! each, so a transfer from it mints.

use candid::{encode_one, CandidType, Nat, Principal};
use ic_ledger_types::{AccountIdentifier, Tokens, DEFAULT_SUBACCOUNT};
use icrc_ledger_canister::init::{ArchiveOptions, InitArgs, LedgerArgument};
use icrc_ledger_types::icrc1::account::Account;
use pocket_ic::PocketIc;

use crate::swapic_dex_suite::setup::fake_ledger;
use crate::utils::T;
use crate::wasms::IC_ICRC2_LEDGER;

/// The ICP ledger's wasm, the one NNS runs.
const ICP_LEDGER_WASM: &str = "wasms/ledger_canister.wasm";

/// Which code a test ledger runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LedgerCode {
    Icrc,
    Icp,
    Fake,
}

fn create(pic: &PocketIc, controller: Principal) -> Principal {
    let subnet = pic.topology().get_app_subnets()[0];
    let id = pic.create_canister_on_subnet(Some(controller), None, subnet);
    pic.add_cycles(id, 100 * T);
    id
}

/// Installs a ledger running `code` with `fee` and returns its id.
pub fn install(pic: &PocketIc, code: LedgerCode, minter: Principal, fee: u128) -> Principal {
    let id = create(pic, minter);
    let minting_account = Account {
        owner: minter,
        subaccount: None,
    };
    let (wasm, arg) = match code {
        LedgerCode::Icrc => (IC_ICRC2_LEDGER.clone(), icrc_init(minting_account, fee)),
        LedgerCode::Icp => (icp_wasm(), icp_init(minting_account, fee, true)),
        LedgerCode::Fake => (
            fake_ledger::wasm(),
            encode_one(fake_ledger::InitArgs {
                minting_account,
                fee: Nat::from(fee),
                symbol: "FAKE".to_string(),
                decimals: 8,
            })
            .unwrap(),
        ),
    };
    pic.install_canister(id, wasm, arg, Some(minter));
    id
}

fn icrc_init(minting_account: Account, fee: u128) -> Vec<u8> {
    encode_one(LedgerArgument::Init(InitArgs {
        token_symbol: "ICRC".to_string(),
        token_name: "ICRC".to_string(),
        minting_account,
        transfer_fee: Nat::from(fee),
        metadata: vec![],
        initial_balances: vec![],
        archive_options: ArchiveOptions {
            trigger_threshold: 2_000,
            num_blocks_to_archive: 1_000,
            controller_id: minting_account.owner,
        },
        fee_collector_account: None,
    }))
    .unwrap()
}

fn icp_wasm() -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(ICP_LEDGER_WASM);
    std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

#[derive(CandidType)]
struct FeatureFlags {
    icrc2: bool,
}

/// The ICP ledger's init argument; the fields left out are optional.
#[derive(CandidType)]
struct IcpInitArgs {
    minting_account: String,
    icrc1_minting_account: Option<Account>,
    initial_values: Vec<(String, Tokens)>,
    send_whitelist: Vec<Principal>,
    transfer_fee: Option<Tokens>,
    token_symbol: Option<String>,
    token_name: Option<String>,
    feature_flags: Option<FeatureFlags>,
}

#[derive(CandidType)]
enum IcpLedgerArgument {
    Init(IcpInitArgs),
}

/// Installs the real ICP ledger with ICRC-2 turned off, and returns its id.
pub fn install_icp_without_icrc2(pic: &PocketIc, minter: Principal, fee: u128) -> Principal {
    let id = create(pic, minter);
    let minting_account = Account {
        owner: minter,
        subaccount: None,
    };
    pic.install_canister(
        id,
        icp_wasm(),
        icp_init(minting_account, fee, false),
        Some(minter),
    );
    id
}

fn icp_init(minting_account: Account, fee: u128, icrc2: bool) -> Vec<u8> {
    let fee = u64::try_from(fee).expect("an ICP fee fits 64 bits");
    encode_one(IcpLedgerArgument::Init(IcpInitArgs {
        minting_account: AccountIdentifier::new(&minting_account.owner, &DEFAULT_SUBACCOUNT)
            .to_hex(),
        icrc1_minting_account: Some(minting_account),
        initial_values: vec![],
        send_whitelist: vec![],
        transfer_fee: Some(Tokens::from_e8s(fee)),
        token_symbol: Some("ICP".to_string()),
        token_name: Some("Internet Computer".to_string()),
        feature_flags: Some(FeatureFlags { icrc2 }),
    }))
    .unwrap()
}

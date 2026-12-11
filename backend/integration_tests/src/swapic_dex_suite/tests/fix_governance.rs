//! The governance fixes of the fix round, through real proposals under the SNS.

use candid::{encode_one, Nat, Principal};
use icrc_ledger_types::icrc1::account::Account;
use swapic_dex_api_canister::{LedgerKind, SettingsAction};

use crate::swapic_dex_suite::setup::check_tool::with_custom_section;
use crate::swapic_dex_suite::setup::fake_ledger::{self, FakeLedger};
use crate::swapic_dex_suite::setup::governance::{
    assert_executed, assert_failed, assert_refused, voter_text, FakeSpec, SETTINGS,
};
use crate::swapic_dex_suite::setup::{with_installed_dex_and_two_neurons, DexEnv};
use crate::utils::random_principal;

const TOKEN: FakeSpec = FakeSpec {
    symbol: "ckPIN",
    decimals: 6,
    fee: 7,
};

/// An approval of `ledger` as `TOKEN` that pins `module_hash` and `controllers`.
fn pinned(ledger: Principal, module_hash: &[u8], controllers: &[Principal]) -> SettingsAction {
    SettingsAction::ApproveToken {
        ledger,
        symbol: TOKEN.symbol.to_string(),
        decimals: TOKEN.decimals,
        fee: Nat::from(TOKEN.fee),
        ledger_kind: LedgerKind::Other,
        ledger_module_hash: module_hash.to_vec(),
        ledger_controllers: controllers.to_vec(),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Principals in brackets, as the voter texts list them.
fn listed(principals: &[Principal]) -> String {
    let texts: Vec<String> = principals.iter().map(Principal::to_text).collect();
    format!("[{}]", texts.join(", "))
}

/// The module hash the management canister reports for `fake`, asked by its controller.
fn code(env: &DexEnv, fake: &FakeLedger, controller: Principal) -> Vec<u8> {
    let status = env.pic.borrow().canister_status(fake.id, Some(controller));
    status.unwrap().module_hash.unwrap()
}

/// An approval pins the code and the controllers voters reviewed. The validator refuses a
/// ledger with others, and a proposal whose ledger changed its code or its controllers during
/// the vote fails when it executes: nothing is approved.
#[test]
fn fix_approve_token_refuses_changed_ledger_code_or_controllers() {
    with_installed_dex_and_two_neurons(|env| {
        env.register_functions();
        let minter = random_principal();
        let fake = env.install_fake(minter, &TOKEN);
        let reviewed = code(env, &fake, minter);
        let other = random_principal();

        assert_refused(
            &env.propose_settings(vec![pinned(fake.id, &[0; 32], &[minter])]),
            &format!(
                "action 1 of 1 (ApproveToken): the ledger's module hash is {}, not {}",
                hex(&reviewed),
                "00".repeat(32)
            ),
        );
        assert_refused(
            &env.propose_settings(vec![pinned(fake.id, &reviewed, &[other])]),
            &format!(
                "action 1 of 1 (ApproveToken): the ledger's controllers are [{minter}], not \
                 [{other}]"
            ),
        );

        // The same code under another module hash, installed during the vote.
        let open = env
            .open_actions(SETTINGS, &[pinned(fake.id, &reviewed, &[minter])])
            .unwrap();
        let init = fake_ledger::InitArgs {
            minting_account: Account {
                owner: minter,
                subaccount: None,
            },
            fee: Nat::from(TOKEN.fee),
            symbol: TOKEN.symbol.to_string(),
            decimals: TOKEN.decimals,
        };
        env.pic
            .borrow()
            .reinstall_canister(
                fake.id,
                with_custom_section(fake_ledger::wasm(), "fix-governance"),
                encode_one(init).unwrap(),
                Some(minter),
            )
            .unwrap();
        let installed = code(env, &fake, minter);
        assert_ne!(installed, reviewed);
        assert_failed(
            &Ok(env.pass(open)),
            &format!(
                "action 1 of 1 (ApproveToken): the ledger's module hash is {}, not {}",
                hex(&installed),
                hex(&reviewed)
            ),
        );

        // A controller added during the vote.
        let open = env
            .open_actions(SETTINGS, &[pinned(fake.id, &installed, &[minter])])
            .unwrap();
        env.pic
            .borrow()
            .set_controllers(fake.id, Some(minter), vec![minter, other])
            .unwrap();
        let controllers = env.pic.borrow().get_controllers(fake.id);
        assert_failed(
            &Ok(env.pass(open)),
            &format!(
                "action 1 of 1 (ApproveToken): the ledger's controllers are {}, not [{minter}]",
                listed(&controllers)
            ),
        );
        assert!(env.tokens().is_empty());

        // Pins that match, the controllers in any order: the ledger is approved, and voters
        // read that the proposal pins its code and its controllers.
        let reversed: Vec<Principal> = controllers.iter().rev().copied().collect();
        let proposal = env.propose_settings(vec![pinned(fake.id, &installed, &reversed)]);
        assert_executed(&proposal);
        let text = voter_text(&proposal.unwrap());
        for part in [
            format!("Ledger controllers: {}.", listed(&controllers)),
            format!("Module hash: {}.", hex(&installed)),
            "The proposal pins these controllers and this module hash: if the ledger has \
             others when the proposal executes, the approval fails."
                .to_string(),
        ] {
            assert!(text.contains(&part), "{part} is not in {text}");
        }
        let [token] = env.tokens().try_into().unwrap();
        assert_eq!(
            (token.ledger_module_hash, token.ledger_controllers),
            (Some(installed), controllers)
        );
    });
}

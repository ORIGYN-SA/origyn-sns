//! The governance fixes of the fix round, through real proposals under the SNS.

use candid::{decode_one, encode_one, Nat, Principal};
use icrc_ledger_types::icrc1::account::Account;
use icrc_ledger_types::icrc1::transfer::TransferArg;
use icrc_ledger_types::icrc2::transfer_from::{TransferFromArgs, TransferFromError};
use swapic_dex_api_canister::{LedgerKind, SettingsAction};

use crate::client::icrc1_icrc2_token::icrc1_transfer;
use crate::swapic_dex_suite::setup::check_tool::with_custom_section;
use crate::swapic_dex_suite::setup::fake_ledger::{self, FakeLedger};
use crate::swapic_dex_suite::setup::governance::{
    approve_token, assert_executed, assert_failed, voter_text, FakeSpec, SETTINGS,
};
use crate::swapic_dex_suite::setup::ledgers::{self, LedgerCode};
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

/// An approval pins the code and the controllers voters reviewed. The executor fails a
/// proposal whose ledger has others, whether it had them before the vote or changed its code
/// or its controllers during the vote: nothing is approved. The validator reads no ledger.
#[test]
fn fix_approve_token_refuses_changed_ledger_code_or_controllers() {
    with_installed_dex_and_two_neurons(|env| {
        env.register_functions();
        let minter = random_principal();
        let fake = env.install_fake(minter, &TOKEN);
        let reviewed = code(env, &fake, minter);
        let other = random_principal();

        assert_failed(
            &env.propose_settings(vec![pinned(fake.id, &[0; 32], &[minter])]),
            &format!(
                "action 1 of 1 (ApproveToken): the ledger's module hash is {}, not {}",
                hex(&reviewed),
                "00".repeat(32)
            ),
        );
        assert_failed(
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
        // read that the proposal pins its code and its controllers, as the proposal states
        // them: the validator reads no ledger.
        let reversed: Vec<Principal> = controllers.iter().rev().copied().collect();
        let proposal = env.propose_settings(vec![pinned(fake.id, &installed, &reversed)]);
        assert_executed(&proposal);
        let text = voter_text(&proposal.unwrap());
        for part in [
            format!("Ledger controllers: {}.", listed(&reversed)),
            format!("Module hash: {}.", hex(&installed)),
            "The DEX reads the ledger only when the proposal executes, and the approval fails \
             unless the ledger then answers this symbol, these decimals and this fee, lists \
             ICRC-1 and ICRC-2, and has exactly these controllers and this module hash"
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

/// An empty list of controllers is a real pin: it approves a ledger with no controllers. The
/// DEX reads such a ledger's module hash all the same, so the module hash stays pinned: a
/// wrong one fails the proposal, and the token keeps the right one.
#[test]
fn a_ledger_with_no_controllers_is_approved_with_an_empty_pin_and_its_module_hash() {
    with_installed_dex_and_two_neurons(|env| {
        env.register_functions();
        let minter = random_principal();
        let fake = env.install_fake(minter, &TOKEN);
        let reviewed = code(env, &fake, minter);
        env.pic
            .borrow()
            .set_controllers(fake.id, Some(minter), Vec::new())
            .unwrap();
        assert!(env.pic.borrow().get_controllers(fake.id).is_empty());

        assert_failed(
            &env.propose_settings(vec![pinned(fake.id, &[0; 32], &[])]),
            &format!(
                "action 1 of 1 (ApproveToken): the ledger's module hash is {}, not {}",
                hex(&reviewed),
                "00".repeat(32)
            ),
        );
        let proposal = env.propose_settings(vec![pinned(fake.id, &reviewed, &[])]);
        assert_executed(&proposal);
        let text = voter_text(&proposal.unwrap());
        for part in [
            "Ledger controllers: [].".to_string(),
            format!("Module hash: {}.", hex(&reviewed)),
        ] {
            assert!(text.contains(&part), "{part} is not in {text}");
        }
        let [token] = env.tokens().try_into().unwrap();
        assert_eq!(
            (token.ledger_module_hash, token.ledger_controllers),
            (Some(reviewed), Vec::new())
        );
    });
}

/// An empty list of controllers pins a ledger with none, so the executor fails the proposal for
/// a ledger that has controllers.
#[test]
fn an_empty_controller_pin_refuses_a_ledger_that_has_controllers() {
    with_installed_dex_and_two_neurons(|env| {
        env.register_functions();
        let minter = random_principal();
        let fake = env.install_fake(minter, &TOKEN);
        let reviewed = code(env, &fake, minter);

        assert_failed(
            &env.propose_settings(vec![pinned(fake.id, &reviewed, &[])]),
            &format!(
                "action 1 of 1 (ApproveToken): the ledger's controllers are [{minter}], not []"
            ),
        );
        assert!(env.tokens().is_empty());
    });
}

/// CR12 on DFINITY's ledger with a fee of 0: once anyone sends the DEX's probe account one
/// unit, the old ICRC-2 check, 0 tokens from that account, traps, which blocked the approval
/// of every zero-fee token. The check asks 1 token now, which the ledger refuses for want of
/// an allowance before it reads a balance, and the approval passes.
#[test]
fn fix_zero_fee_token_approval_cannot_be_blocked_on_a_dfinity_ledger() {
    with_installed_dex_and_two_neurons(|env| {
        env.register_functions();
        let minter = random_principal();
        let ledger = ledgers::install(&env.pic.borrow(), LedgerCode::Icrc, minter, 0);
        let probe = Account {
            owner: env.dex,
            subaccount: Some([0xFF; 32]),
        };
        let unit = TransferArg {
            from_subaccount: None,
            to: probe,
            fee: None,
            created_at_time: None,
            memo: None,
            amount: Nat::from(1u8),
        };
        let sent = icrc1_transfer(&env.pic.borrow(), minter, ledger, &unit);
        assert!(matches!(
            sent,
            crate::client::icrc1_icrc2_token::icrc1_transfer::Response::Ok(_)
        ));
        let check = |amount: u8| {
            let arg = TransferFromArgs {
                spender_subaccount: None,
                from: probe,
                to: Account {
                    owner: env.dex,
                    subaccount: None,
                },
                amount: Nat::from(amount),
                fee: None,
                memo: None,
                created_at_time: None,
            };
            let reply = env.pic.borrow().update_call(
                ledger,
                env.dex,
                "icrc2_transfer_from",
                encode_one(arg).unwrap(),
            );
            reply.map(|bytes| decode_one::<Result<Nat, TransferFromError>>(&bytes).unwrap())
        };
        let old = check(0);
        assert!(
            old.is_err(),
            "the check of 0 tokens no longer traps: {old:?}"
        );
        assert_eq!(
            check(1),
            Ok(Err(TransferFromError::InsufficientAllowance {
                allowance: Nat::from(0u8)
            }))
        );

        let approval = approve_token(ledger, "ICRC", 8, 0, LedgerKind::Dfinity);
        assert_executed(&env.propose_settings(vec![approval]));
        let [token] = env.tokens().try_into().unwrap();
        assert_eq!((token.ledger, token.fee), (ledger, Nat::from(0u8)));
    });
}

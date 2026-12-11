//! The settlement of failed swaps, against the real GLDT ledger and ORIGYN NFT canister: a
//! forward swap gets its NFT back, a reverse swap its GLDT, once, by the hourly job or by
//! `recover_stuck_swap`, and an SNS resolution settles what the canister cannot decide alone.

use crate::client::gldt_swap::{
    bridge_sns_action, get_available_nfts, get_bridge_status, recover_stuck_swap,
    swap_nft_for_tokens, swap_tokens_for_nft,
};
use crate::client::icrc1::client::{balance_of, transfer};
use crate::client::icrc1::icrc1_total_supply;
use crate::client::icrc1_icrc2_token::icrc2_approve;
use crate::gldt_swap_suite::bridge::setup::{bridge_upgrade, install_evm_rpc, upgrade_gldt_swap};
use crate::gldt_swap_suite::setup::setup_one_canister::{TestEnv, TestEnvBuilder};
use crate::origyn_nft_test_env::origyn_nft_test_env::OrigynNftTestEnv;
use crate::utils::{random_principal, tick_n_blocks};
use candid::{CandidType, Nat, Principal};
use gldt_swap_api_canister::recover_stuck_swap::RecoverSwapError;
use gldt_swap_api_canister::swap_nft_for_tokens::SwapNftForTokensErrors;
use gldt_swap_common::bridge::{BridgeSnsAction, Severity};
use gldt_swap_common::general_error::GeneralError;
use gldt_swap_common::nft::Nft;
use gldt_swap_common::swap::{ResolveSwap, SwapInfo, SwapStatus, SwapType};
use gldt_swap_common::swap_canister_config::GeneralFractionalizationConfig;
use icrc_ledger_types::icrc::generic_value::ICRC3Value;
use icrc_ledger_types::icrc1::account::Account;
use pocket_ic::PocketIc;
use std::collections::HashSet;
use std::time::Duration;

/// The value of one NFT in the default setup, in GLDT e8s.
const NFT_VALUE_E8S: u64 = 100_000_000_000_000;
/// The settlement job's interval.
const HOUR: Duration = Duration::from_secs(3_600);

/// The integration build's `LedgerCall`, the argument of `_bridge_lose_next_ledger_reply`.
#[derive(CandidType, Clone, Copy, Debug)]
enum LedgerCall {
    Mint,
    Burn,
}

/// gldt_swap's next mint or burn runs on the ledger, and gldt_swap drops its answer.
fn lose_next_reply(pic: &PocketIc, controller: Principal, gldt_swap: Principal, call: LedgerCall) {
    pic.update_call(
        gldt_swap,
        controller,
        "_bridge_lose_next_ledger_reply",
        candid::encode_one(call).unwrap(),
    )
    .expect("_bridge_lose_next_ledger_reply");
}

fn lose_next_mint_reply(pic: &PocketIc, controller: Principal, gldt_swap: Principal) {
    lose_next_reply(pic, controller, gldt_swap, LedgerCall::Mint);
}

/// The GLDT ledger's transfer fee in the default setup.
const LEDGER_FEE_E8S: u64 = 10_000_000;
/// The swap fee of a reverse swap in the default setup.
const SWAP_FEE_E8S: u64 = 100_000_000;

/// A new NFT of `owner`'s, approved for gldt_swap.
fn new_nft(
    pic: &PocketIc,
    nfts: &mut OrigynNftTestEnv,
    gldt_swap: Principal,
    owner: Principal,
    name: &str,
) -> Nft {
    let id = nfts.mint_nft(
        owner,
        vec![("name".to_string(), ICRC3Value::Text(name.to_string()))],
    );
    tick_n_blocks(pic, 5);
    nfts.approve(owner, id.clone(), gldt_swap);
    tick_n_blocks(pic, 5);
    Nft {
        id,
        canister_id: nfts.collection_canister_id,
    }
}

fn insert_failed_swap(
    pic: &PocketIc,
    controller: Principal,
    gldt_swap: Principal,
    swap: &SwapInfo,
) {
    pic.update_call(
        gldt_swap,
        controller,
        "_insert_failed_swap",
        candid::encode_one(swap).unwrap(),
    )
    .expect("_insert_failed_swap");
}

fn failed_swap(
    index: u64,
    swap_type: SwapType,
    status: SwapStatus,
    user: Principal,
    nft: &Nft,
    ledger: Principal,
) -> SwapInfo {
    SwapInfo {
        index: Nat::from(index),
        status,
        created_at: 0,
        swap_type,
        user_account: user.into(),
        nft: nft.clone(),
        tokens_amount: GeneralFractionalizationConfig {
            division: NFT_VALUE_E8S,
            swap_fee: Nat::from(100_000_000u64),
            ledger_id: ledger,
        },
    }
}

/// `owner` swaps a new NFT for GLDT and burns that GLDT: gldt_swap holds the NFT with no GLDT
/// out for it, the state a forward swap whose mint failed, or a reverse swap whose NFT was not
/// sent, leaves.
fn nft_held_with_no_gldt_out(
    pic: &PocketIc,
    nfts: &mut OrigynNftTestEnv,
    ledger: Principal,
    gldt_swap: Principal,
    owner: Principal,
    name: &str,
) -> Nft {
    let id = nfts.mint_nft(
        owner,
        vec![("name".to_string(), ICRC3Value::Text(name.to_string()))],
    );
    tick_n_blocks(pic, 5);
    nfts.approve(owner, id.clone(), gldt_swap);
    tick_n_blocks(pic, 5);
    let nft = Nft {
        id,
        canister_id: nfts.collection_canister_id,
    };
    swap_nft_for_tokens(pic, owner, gldt_swap, &HashSet::from([nft.clone()])).expect("swap");
    tick_n_blocks(pic, 20);
    let value = balance_of(pic, ledger, owner);
    assert_eq!(value, Nat::from(NFT_VALUE_E8S));
    transfer(pic, owner, ledger, None, gldt_swap, value).expect("burn");
    tick_n_blocks(pic, 10);
    assert_eq!(balance_of(pic, ledger, owner), Nat::from(0u8));
    nft
}

fn owner_of(nfts: &mut OrigynNftTestEnv, nft: &Nft) -> Option<Account> {
    nfts.owner_of(&nft.id).into_iter().next().flatten()
}

fn offered(pic: &PocketIc, caller: Principal, gldt_swap: Principal, nft: &Nft) -> bool {
    get_available_nfts(pic, caller, gldt_swap, &None)
        .expect("available NFTs")
        .get(&nft.canister_id)
        .is_some_and(|ids| ids.contains(&nft.id))
}

/// A reverse swap burned its user's GLDT and did not send the NFT. Its user gets the GLDT back,
/// once, though the ledger's first answer is lost; nobody else may ask for it.
#[test]
fn a_stuck_reverse_swap_is_refunded_once() {
    let controller = random_principal();
    let env = TestEnvBuilder::new().with_controller(controller).build();
    let TestEnv {
        ref pic,
        mut origyn_nft_test_env,
        gldt_ledger_canister_id: ledger,
        gldt_swap_canister_id: gldt_swap,
        owner_1,
        owner_2,
        ..
    } = env;
    let pic = &pic.borrow();
    tick_n_blocks(pic, 10);

    let nft = nft_held_with_no_gldt_out(
        pic,
        &mut origyn_nft_test_env,
        ledger,
        gldt_swap,
        owner_1,
        "refund",
    );
    let supply = icrc1_total_supply(pic, Principal::anonymous(), ledger, &());
    insert_failed_swap(
        pic,
        controller,
        gldt_swap,
        &failed_swap(
            1_000,
            SwapType::Reverse,
            SwapStatus::Burned,
            owner_1,
            &nft,
            ledger,
        ),
    );
    assert!(!offered(pic, owner_2, gldt_swap, &nft), "reserved");

    // only the swap's user, or an authorized principal
    assert_eq!(
        recover_stuck_swap(pic, owner_2, gldt_swap, &Nat::from(1_000u64)),
        Err(RecoverSwapError::NotAllowed)
    );
    assert_eq!(
        recover_stuck_swap(pic, owner_1, gldt_swap, &Nat::from(9_999u64)),
        Err(RecoverSwapError::NoSwapExists)
    );

    // the refund is minted but its answer is lost
    lose_next_mint_reply(pic, controller, gldt_swap);
    let first = recover_stuck_swap(pic, owner_1, gldt_swap, &Nat::from(1_000u64));
    assert!(
        matches!(first, Err(RecoverSwapError::AttemptFailed(_))),
        "{first:?}"
    );
    assert_eq!(balance_of(pic, ledger, owner_1), Nat::from(NFT_VALUE_E8S));
    assert!(matches!(
        recover_stuck_swap(pic, owner_1, gldt_swap, &Nat::from(1_000u64)),
        Err(RecoverSwapError::TryAgainLater(_))
    ));

    // the retry sends the same memo and timestamp: the ledger answers Duplicate
    pic.advance_time(Duration::from_secs(10 * 60));
    tick_n_blocks(pic, 2);
    let swap = recover_stuck_swap(pic, owner_1, gldt_swap, &Nat::from(1_000u64)).expect("refund");
    assert_eq!(swap.status, SwapStatus::Reimbursed);
    assert_eq!(balance_of(pic, ledger, owner_1), Nat::from(NFT_VALUE_E8S));
    assert_eq!(
        icrc1_total_supply(pic, Principal::anonymous(), ledger, &()),
        supply + Nat::from(NFT_VALUE_E8S)
    );

    // settled: the NFT backs the refunded GLDT again and is on offer
    assert_eq!(
        owner_of(&mut origyn_nft_test_env, &nft),
        Some(Account::from(gldt_swap))
    );
    assert!(offered(pic, owner_2, gldt_swap, &nft));
    assert_eq!(
        recover_stuck_swap(pic, owner_1, gldt_swap, &Nat::from(1_000u64)),
        Err(RecoverSwapError::SwapIsNotStuck)
    );
}

/// A forward swap's mint ran on the ledger and gldt_swap lost the answer. The swap ends
/// holding the NFT, and the settlement sends the same mint again: the ledger answers
/// `Duplicate`, and the user gets the GLDT once (audit finding A2).
#[test]
fn a_forward_swaps_mint_whose_answer_was_lost_completes_with_one_mint() {
    let controller = random_principal();
    let env = TestEnvBuilder::new().with_controller(controller).build();
    let TestEnv {
        ref pic,
        mut origyn_nft_test_env,
        gldt_ledger_canister_id: ledger,
        gldt_swap_canister_id: gldt_swap,
        owner_1,
        owner_2,
        ..
    } = env;
    let pic = &pic.borrow();
    tick_n_blocks(pic, 10);

    let nft = new_nft(
        pic,
        &mut origyn_nft_test_env,
        gldt_swap,
        owner_1,
        "lost mint",
    );
    let supply = icrc1_total_supply(pic, Principal::anonymous(), ledger, &());
    lose_next_reply(pic, controller, gldt_swap, LedgerCall::Mint);
    let ids =
        swap_nft_for_tokens(pic, owner_1, gldt_swap, &HashSet::from([nft.clone()])).expect("swap");
    tick_n_blocks(pic, 20);
    let index = ids[0].clone();

    // the mint ran, the swap does not know it: it holds the NFT, which no other swap may take
    assert_eq!(balance_of(pic, ledger, owner_1), Nat::from(NFT_VALUE_E8S));
    assert_eq!(
        owner_of(&mut origyn_nft_test_env, &nft),
        Some(Account::from(gldt_swap))
    );
    assert!(!offered(pic, owner_2, gldt_swap, &nft), "reserved");

    let swap = recover_stuck_swap(pic, owner_1, gldt_swap, &index).expect("settled");
    assert_eq!(swap.status, SwapStatus::Complete);
    assert_eq!(balance_of(pic, ledger, owner_1), Nat::from(NFT_VALUE_E8S));
    assert_eq!(
        icrc1_total_supply(pic, Principal::anonymous(), ledger, &()),
        supply + Nat::from(NFT_VALUE_E8S)
    );
    // the NFT backs the GLDT minted for it
    assert!(offered(pic, owner_2, gldt_swap, &nft));
    assert_eq!(
        recover_stuck_swap(pic, owner_1, gldt_swap, &index),
        Err(RecoverSwapError::NoSwapExists),
        "a complete swap leaves the failed swaps"
    );
}

/// A reverse swap's burn ran on the ledger and gldt_swap lost the answer, so it sent no NFT.
/// The settlement sends the same burn again: the ledger answers `Duplicate`, and the GLDT is
/// refunded once; the swap fee is kept (audit finding A2).
#[test]
fn a_reverse_swaps_burn_whose_answer_was_lost_is_refunded_once() {
    let controller = random_principal();
    let env = TestEnvBuilder::new().with_controller(controller).build();
    let TestEnv {
        ref pic,
        mut origyn_nft_test_env,
        gldt_ledger_canister_id: ledger,
        gldt_swap_canister_id: gldt_swap,
        owner_1,
        owner_2,
        ..
    } = env;
    let pic = &pic.borrow();
    tick_n_blocks(pic, 10);

    // owner_1 swaps two NFTs for GLDT, enough to buy one back with the fees
    let nft = new_nft(
        pic,
        &mut origyn_nft_test_env,
        gldt_swap,
        owner_1,
        "bought back",
    );
    let other = new_nft(pic, &mut origyn_nft_test_env, gldt_swap, owner_1, "other");
    let ids = swap_nft_for_tokens(
        pic,
        owner_1,
        gldt_swap,
        &HashSet::from([nft.clone(), other]),
    )
    .expect("forward swap");
    tick_n_blocks(pic, 20);
    let index = ids.iter().max().unwrap().clone() + 1u8;
    icrc2_approve(
        pic,
        owner_1,
        ledger,
        &icrc2_approve::Args {
            from_subaccount: None,
            spender: Account::from(gldt_swap),
            amount: Nat::from(NFT_VALUE_E8S + SWAP_FEE_E8S + LEDGER_FEE_E8S),
            expected_allowance: None,
            expires_at: None,
            fee: None,
            memo: None,
            created_at_time: None,
        },
    );
    let before = balance_of(pic, ledger, owner_1);

    lose_next_reply(pic, controller, gldt_swap, LedgerCall::Burn);
    let result = swap_tokens_for_nft(pic, owner_1, gldt_swap, &HashSet::from([nft.clone()]));
    assert!(result.is_err(), "{result:?}");
    tick_n_blocks(pic, 10);

    // the fee and the burn ran; the NFT was not sent, and no other swap may take it
    assert_eq!(
        balance_of(pic, ledger, owner_1),
        before.clone() - Nat::from(NFT_VALUE_E8S + SWAP_FEE_E8S + LEDGER_FEE_E8S)
    );
    assert_eq!(
        owner_of(&mut origyn_nft_test_env, &nft),
        Some(Account::from(gldt_swap))
    );
    assert!(!offered(pic, owner_2, gldt_swap, &nft), "reserved");

    let swap = recover_stuck_swap(pic, owner_1, gldt_swap, &index).expect("settled");
    assert_eq!(swap.swap_type, SwapType::Reverse);
    assert_eq!(swap.status, SwapStatus::Reimbursed);
    assert_eq!(
        balance_of(pic, ledger, owner_1),
        before - Nat::from(SWAP_FEE_E8S + LEDGER_FEE_E8S)
    );
    assert_eq!(
        owner_of(&mut origyn_nft_test_env, &nft),
        Some(Account::from(gldt_swap))
    );
    assert!(offered(pic, owner_2, gldt_swap, &nft));
    assert_eq!(
        recover_stuck_swap(pic, owner_1, gldt_swap, &index),
        Err(RecoverSwapError::SwapIsNotStuck)
    );
}

/// A forward swap took the NFT in and issued no GLDT. The hourly job gives the NFT back
/// without anyone asking.
#[test]
fn the_hourly_job_gives_a_stuck_forward_swaps_nft_back() {
    let controller = random_principal();
    let env = TestEnvBuilder::new().with_controller(controller).build();
    let TestEnv {
        ref pic,
        mut origyn_nft_test_env,
        gldt_ledger_canister_id: ledger,
        gldt_swap_canister_id: gldt_swap,
        owner_1,
        ..
    } = env;
    let pic = &pic.borrow();
    tick_n_blocks(pic, 10);

    let nft = nft_held_with_no_gldt_out(
        pic,
        &mut origyn_nft_test_env,
        ledger,
        gldt_swap,
        owner_1,
        "return",
    );
    insert_failed_swap(
        pic,
        controller,
        gldt_swap,
        &failed_swap(
            1_000,
            SwapType::Forward,
            SwapStatus::MintFailed("ledger stopped".to_string()),
            owner_1,
            &nft,
            ledger,
        ),
    );

    pic.advance_time(HOUR);
    tick_n_blocks(pic, 30);

    assert_eq!(
        owner_of(&mut origyn_nft_test_env, &nft),
        Some(Account::from(owner_1))
    );
    assert_eq!(
        recover_stuck_swap(pic, owner_1, gldt_swap, &Nat::from(1_000u64)),
        Err(RecoverSwapError::SwapIsNotStuck)
    );
    // settled with no alert: nobody has to act
    let status = get_bridge_status(pic, controller, gldt_swap, &());
    assert_eq!(status.settlement.unsettled, 0);
    assert!(
        status
            .alerts
            .iter()
            .all(|a| !a.message.contains("swap 1_000")),
        "{:?}",
        status.alerts
    );
}

/// An NFT a failed swap reserves can't start another swap: here the NFT went back to its user
/// but the swap was not marked settled. Once the settlement sees the user holds it, the user
/// can swap it again.
#[test]
fn a_reserved_nft_waits_for_its_settlement_before_another_swap() {
    let controller = random_principal();
    let env = TestEnvBuilder::new().with_controller(controller).build();
    let TestEnv {
        ref pic,
        mut origyn_nft_test_env,
        gldt_ledger_canister_id: ledger,
        gldt_swap_canister_id: gldt_swap,
        owner_1,
        ..
    } = env;
    let pic = &pic.borrow();
    tick_n_blocks(pic, 10);

    let id = origyn_nft_test_env.mint_nft(
        owner_1,
        vec![("name".to_string(), ICRC3Value::Text("again".to_string()))],
    );
    tick_n_blocks(pic, 5);
    origyn_nft_test_env.approve(owner_1, id.clone(), gldt_swap);
    tick_n_blocks(pic, 5);
    let nft = Nft {
        id,
        canister_id: origyn_nft_test_env.collection_canister_id,
    };
    insert_failed_swap(
        pic,
        controller,
        gldt_swap,
        &failed_swap(
            1_000,
            SwapType::Forward,
            SwapStatus::MintFailed("ledger stopped".to_string()),
            owner_1,
            &nft,
            ledger,
        ),
    );

    let refused = swap_nft_for_tokens(pic, owner_1, gldt_swap, &HashSet::from([nft.clone()]));
    assert!(
        matches!(
            &refused,
            Err(SwapNftForTokensErrors::GeneralError(GeneralError::AlreadyProcessing(msg)))
                if msg.contains("held for another swap")
        ),
        "{refused:?}"
    );

    let swap = recover_stuck_swap(pic, owner_1, gldt_swap, &Nat::from(1_000u64)).expect("settled");
    assert_eq!(swap.status, SwapStatus::Reimbursed);

    swap_nft_for_tokens(pic, owner_1, gldt_swap, &HashSet::from([nft])).expect("swap");
    tick_n_blocks(pic, 20);
    assert_eq!(balance_of(pic, ledger, owner_1), Nat::from(NFT_VALUE_E8S));
}

/// A forward swap whose mint outcome a trap hid waits for a person: one critical alert, no
/// transfer. An SNS resolution records that no GLDT was minted, and the job gives the NFT back.
#[test]
fn an_sns_resolution_settles_what_the_canister_cannot_decide() {
    let controller = random_principal();
    let env = TestEnvBuilder::new().with_controller(controller).build();
    let TestEnv {
        ref pic,
        mut origyn_nft_test_env,
        gldt_ledger_canister_id: ledger,
        gldt_swap_canister_id: gldt_swap,
        owner_1,
        ..
    } = env;
    let pic = &pic.borrow();
    tick_n_blocks(pic, 10);
    let sns_governance = random_principal();
    install_evm_rpc(pic, controller);
    upgrade_gldt_swap(
        pic,
        controller,
        gldt_swap,
        Some(bridge_upgrade(sns_governance)),
        None,
    )
    .expect("upgrade with the bridge config");

    let nft = nft_held_with_no_gldt_out(
        pic,
        &mut origyn_nft_test_env,
        ledger,
        gldt_swap,
        owner_1,
        "resolve",
    );
    insert_failed_swap(
        pic,
        controller,
        gldt_swap,
        &failed_swap(
            1_000,
            SwapType::Forward,
            SwapStatus::NftTransferredFrom,
            owner_1,
            &nft,
            ledger,
        ),
    );

    let critical = |pic: &PocketIc| {
        get_bridge_status(pic, controller, gldt_swap, &())
            .alerts
            .iter()
            .filter(|a| a.severity == Severity::Critical && a.message.contains("swap 1_000"))
            .count()
    };
    for _ in 0..2 {
        pic.advance_time(HOUR);
        tick_n_blocks(pic, 30);
    }
    assert_eq!(critical(pic), 1, "raised once");
    // and listed, with what to look for, while it waits
    let waiting = get_bridge_status(pic, controller, gldt_swap, &())
        .settlement
        .waiting_for_sns;
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].index, Nat::from(1_000u64));
    assert!(
        waiting[0].reason.contains("Look in ledger"),
        "{}",
        waiting[0].reason
    );
    assert!(matches!(
        recover_stuck_swap(pic, owner_1, gldt_swap, &Nat::from(1_000u64)),
        Err(RecoverSwapError::NeedsManualCheck(_))
    ));
    assert_eq!(
        owner_of(&mut origyn_nft_test_env, &nft),
        Some(Account::from(gldt_swap))
    );

    let resolution = BridgeSnsAction::ResolveSwaps(vec![ResolveSwap {
        index: Nat::from(1_000u64),
        status: SwapStatus::NftTransferredFrom,
        to: SwapStatus::MintFailed("checked: no mint to the user in the ledger".to_string()),
    }]);
    // only SNS governance
    assert!(bridge_sns_action(pic, owner_1, gldt_swap, &resolution).is_err());
    bridge_sns_action(pic, sns_governance, gldt_swap, &resolution).expect("resolved");
    // the same proposal again finds the swap moved on
    assert!(bridge_sns_action(pic, sns_governance, gldt_swap, &resolution).is_err());

    pic.advance_time(HOUR);
    tick_n_blocks(pic, 30);
    assert_eq!(
        owner_of(&mut origyn_nft_test_env, &nft),
        Some(Account::from(owner_1))
    );
    let status = get_bridge_status(pic, controller, gldt_swap, &());
    assert!(status.settlement.waiting_for_sns.is_empty());
    assert_eq!(status.settlement.unsettled, 0);
}

/// GLDT sent to gldt_swap's minting account is burned with no NFT moving: a shortfall of an
/// NFT's value the balancer never mints. It raises one critical alert, keeps the shortfall as
/// the known gap, and goes on minting the fee dust past it.
#[test]
fn the_balancer_keeps_a_jump_as_a_known_gap_and_refills_dust_past_it() {
    let controller = random_principal();
    let env = TestEnvBuilder::new().with_controller(controller).build();
    let TestEnv {
        ref pic,
        mut origyn_nft_test_env,
        gldt_ledger_canister_id: ledger,
        gldt_swap_canister_id: gldt_swap,
        owner_1,
        ..
    } = env;
    let pic = &pic.borrow();
    tick_n_blocks(pic, 10);

    // owner_1 holds the GLDT of one NFT
    let id = origyn_nft_test_env.mint_nft(
        owner_1,
        vec![("name".to_string(), ICRC3Value::Text("gap".to_string()))],
    );
    tick_n_blocks(pic, 5);
    origyn_nft_test_env.approve(owner_1, id.clone(), gldt_swap);
    tick_n_blocks(pic, 5);
    let nft = Nft {
        id,
        canister_id: origyn_nft_test_env.collection_canister_id,
    };
    swap_nft_for_tokens(pic, owner_1, gldt_swap, &HashSet::from([nft])).expect("swap");
    tick_n_blocks(pic, 20);

    let balancer_run = |pic: &PocketIc| {
        pic.advance_time(Duration::from_millis(
            gldt_swap_common::swap::MANAGE_GLDT_SUPPLY_INTERVAL,
        ));
        tick_n_blocks(pic, 30);
    };
    let gap_alerts = |pic: &PocketIc| {
        get_bridge_status(pic, controller, gldt_swap, &())
            .alerts
            .iter()
            .filter(|a| a.severity == Severity::Critical && a.message.contains("known gap"))
            .count()
    };
    balancer_run(pic);
    let supply = icrc1_total_supply(pic, Principal::anonymous(), ledger, &());

    // the value of the smallest NFT the default configs value, burned at once
    let ceiling = Nat::from(10_000_000_000u64);
    transfer(pic, owner_1, ledger, None, gldt_swap, ceiling.clone()).expect("burn");
    tick_n_blocks(pic, 10);
    balancer_run(pic);
    assert_eq!(gap_alerts(pic), 1);
    assert_eq!(
        icrc1_total_supply(pic, Principal::anonymous(), ledger, &()),
        supply.clone() - ceiling.clone(),
        "the jump is not minted"
    );
    let gaps = get_bridge_status(pic, controller, gldt_swap, &())
        .settlement
        .supply_gaps;
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0].gap, ceiling);

    // the next run raises nothing new; fee dust past the gap is minted again
    let dust = Nat::from(10_000_000u64);
    transfer(pic, owner_1, ledger, None, gldt_swap, dust.clone()).expect("burn dust");
    tick_n_blocks(pic, 10);
    balancer_run(pic);
    assert_eq!(gap_alerts(pic), 1, "no new alert");
    assert_eq!(
        icrc1_total_supply(pic, Principal::anonymous(), ledger, &()),
        supply - ceiling,
        "the dust was minted back, the gap was not"
    );
}

//! The upgrade from 2.1.2, the release on mainnet before the stuck swap settlement, with the
//! real 2.1.2 wasm: 2.1.2's state decodes, a reverse swap 2.1.2 left stuck waits for a person
//! with one critical alert, and a failed swap like mainnet's own is left alone.

use crate::client::gldt_swap::{
    bridge_sns_action, get_active_swaps_by_user, get_available_nfts, get_bridge_status,
    get_failed_swaps_by_user, recover_stuck_swap, swap_nft_for_tokens, swap_tokens_for_nft,
};
use crate::client::icrc1::client::balance_of;
use crate::client::icrc1_icrc2_token::icrc2_approve;
use crate::gldt_swap_suite::bridge::setup::{
    bridge_upgrade, install_evm_rpc, upgrade_gldt_swap_stopped,
};
use crate::gldt_swap_suite::setup::setup_one_canister::{TestEnv, TestEnvBuilder};
use crate::utils::{random_principal, tick_n_blocks};
use crate::wasms::{GLDT_SWAP, GLDT_SWAP_2_1_2};
use candid::{Nat, Principal};
use gldt_swap_api_canister::recover_stuck_swap::RecoverSwapError;
use gldt_swap_common::bridge::{BridgeSnsAction, Severity};
use gldt_swap_common::nft::Nft;
use gldt_swap_common::swap::{ResolveSwap, SwapIndex, SwapStatus};
use icrc_ledger_types::icrc::generic_value::ICRC3Value;
use icrc_ledger_types::icrc1::account::Account;
use pocket_ic::PocketIc;
use std::collections::HashSet;
use std::time::Duration;

/// The value of one NFT in the default setup, in GLDT e8s.
const NFT_VALUE_E8S: u64 = 100_000_000_000_000;
/// The swap fee of the default setup, in GLDT e8s.
const SWAP_FEE_E8S: u64 = 100_000_000;
/// The GLDT ledger's fee, in e8s.
const LEDGER_FEE_E8S: u64 = 10_000_000;
/// The settlement job's interval.
const HOUR: Duration = Duration::from_secs(3_600);

fn critical_alerts(pic: &PocketIc, caller: Principal, gldt_swap: Principal) -> Vec<String> {
    get_bridge_status(pic, caller, gldt_swap, &())
        .alerts
        .into_iter()
        .filter(|a| a.severity == Severity::Critical)
        .map(|a| a.message)
        .collect()
}

/// The panics gldt_swap logged, such as an allocator check failing on a corrupt heap.
fn panics_logged(pic: &PocketIc, controller: Principal, gldt_swap: Principal) -> Vec<String> {
    pic.fetch_canister_logs(gldt_swap, controller)
        .expect("canister logs")
        .into_iter()
        .map(|record| String::from_utf8_lossy(&record.content).into_owned())
        .filter(|line| line.contains("Panicked at"))
        .collect()
}

fn offered(pic: &PocketIc, caller: Principal, gldt_swap: Principal, nft: &Nft) -> bool {
    get_available_nfts(pic, caller, gldt_swap, &None)
        .expect("available NFTs")
        .get(&nft.canister_id)
        .is_some_and(|ids| ids.contains(&nft.id))
}

/// 2.1.2 took a reverse swap's fee, failed its burn and failed the swap as `Burned`, which did
/// not mean burned. After the upgrade it is `Init` and waits for an SNS resolution: the job,
/// the user and a second upgrade leave it alone, its NFT is not offered, and one critical
/// alert names it. A reverse swap 2.1.2 failed before taking anything, as mainnet's are,
/// reserves nothing and needs no one. Every upgrade stops gldt_swap first, as an SNS upgrade
/// does, and gldt_swap logs no panic.
#[test]
fn a_reverse_swap_2_1_2_left_stuck_waits_for_a_person_after_the_upgrade() {
    let controller = random_principal();
    let env = TestEnvBuilder::new()
        .with_controller(controller)
        .with_gldt_swap_wasm(GLDT_SWAP_2_1_2.clone())
        .build();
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

    // 2.1.2 with the bridge configured, as on mainnet
    let sns_governance = random_principal();
    install_evm_rpc(pic, controller);
    upgrade_gldt_swap_stopped(
        pic,
        controller,
        gldt_swap,
        GLDT_SWAP_2_1_2.clone(),
        Some(bridge_upgrade(sns_governance)),
    )
    .expect("2.1.2 with the bridge config");

    // owner_1 swaps an NFT for GLDT: gldt_swap holds it
    let id = origyn_nft_test_env.mint_nft(
        owner_1,
        vec![("name".to_string(), ICRC3Value::Text("legacy".to_string()))],
    );
    tick_n_blocks(pic, 5);
    origyn_nft_test_env.approve(owner_1, id.clone(), gldt_swap);
    tick_n_blocks(pic, 5);
    let nft = Nft {
        id,
        canister_id: origyn_nft_test_env.collection_canister_id,
    };
    let nfts = HashSet::from([nft.clone()]);
    swap_nft_for_tokens(pic, owner_1, gldt_swap, &nfts).expect("forward swap on 2.1.2");
    tick_n_blocks(pic, 20);
    assert_eq!(balance_of(pic, ledger, owner_1), Nat::from(NFT_VALUE_E8S));

    // With nothing approved, 2.1.2 takes no fee and fails the swap: `BurnFailed`, as mainnet's
    // 15 failed swaps are.
    assert!(swap_tokens_for_nft(pic, owner_1, gldt_swap, &nfts).is_err());
    tick_n_blocks(pic, 5);

    // With the fee alone approved, 2.1.2 takes the fee, its burn fails, and the swap stays
    // `Burned`.
    let approved = icrc2_approve(
        pic,
        owner_1,
        ledger,
        &icrc2_approve::Args {
            from_subaccount: None,
            spender: Account::from(gldt_swap),
            amount: Nat::from(SWAP_FEE_E8S + LEDGER_FEE_E8S),
            expected_allowance: None,
            expires_at: None,
            fee: None,
            memo: None,
            created_at_time: None,
        },
    );
    assert!(
        matches!(approved, icrc2_approve::Response::Ok(_)),
        "{approved:?}"
    );
    tick_n_blocks(pic, 5);
    assert!(swap_tokens_for_nft(pic, owner_1, gldt_swap, &nfts).is_err());
    tick_n_blocks(pic, 10);
    let balance = balance_of(pic, ledger, owner_1);
    // the approval's ledger fee, the swap fee and the fee transfer's ledger fee
    assert_eq!(
        balance,
        Nat::from(NFT_VALUE_E8S - SWAP_FEE_E8S - 2 * LEDGER_FEE_E8S)
    );

    // 2.1.2 could not move a `Burned` swap to `BurnFailed` and failed it as it was
    let failed = get_failed_swaps_by_user(pic, owner_1, gldt_swap, &Some(owner_1));
    assert_eq!(failed.len(), 2, "{failed:?}");
    let find = |wanted: fn(&SwapStatus) -> bool| -> SwapIndex {
        failed
            .iter()
            .find(|(_, swap)| wanted(&swap.status))
            .map(|(index, _)| index.clone())
            .expect("swap")
    };
    let failed_index = find(|status| matches!(status, SwapStatus::BurnFailed(_)));
    let stuck = find(|status| *status == SwapStatus::Burned);
    assert!(get_active_swaps_by_user(pic, owner_1, gldt_swap, &Some(owner_1)).is_empty());

    // the upgrade, as the mainnet proposal makes it
    upgrade_gldt_swap_stopped(pic, controller, gldt_swap, GLDT_SWAP.clone(), None)
        .expect("upgrade from 2.1.2");
    tick_n_blocks(pic, 10);

    let failed = get_failed_swaps_by_user(pic, owner_1, gldt_swap, &Some(owner_1));
    assert_eq!(
        failed[&stuck].status,
        SwapStatus::Init,
        "Burned goes back to Init"
    );
    assert!(matches!(
        failed[&failed_index].status,
        SwapStatus::BurnFailed(_)
    ));

    let alerts = critical_alerts(pic, controller, gldt_swap);
    assert_eq!(alerts.len(), 1, "{alerts:?}");
    assert!(
        alerts[0].contains("upgrade from 2.1.2: 1 swaps")
            && alerts[0].contains(&format!("({stuck})")),
        "{}",
        alerts[0]
    );
    let status = get_bridge_status(pic, controller, gldt_swap, &());
    let waiting = status.settlement.waiting_for_sns;
    assert_eq!(waiting.len(), 1, "only the stuck swap: {waiting:?}");
    assert_eq!(waiting[0].index, stuck);
    assert!(
        waiting[0]
            .reason
            .contains("made before the upgrade from 2.1.2"),
        "{}",
        waiting[0].reason
    );
    assert!(matches!(
        recover_stuck_swap(pic, owner_1, gldt_swap, &stuck),
        Err(RecoverSwapError::NeedsManualCheck(_))
    ));
    assert!(
        !offered(pic, owner_1, gldt_swap, &nft),
        "a stuck swap reserves its NFT"
    );

    // the job leaves it alone and raises nothing more
    for _ in 0..2 {
        pic.advance_time(HOUR);
        tick_n_blocks(pic, 30);
    }
    assert_eq!(critical_alerts(pic, controller, gldt_swap), alerts);
    assert_eq!(balance_of(pic, ledger, owner_1), balance, "no refund");
    assert_eq!(
        origyn_nft_test_env
            .owner_of(&nft.id)
            .into_iter()
            .next()
            .flatten(),
        Some(Account::from(gldt_swap))
    );

    // a second upgrade raises nothing more
    upgrade_gldt_swap_stopped(pic, controller, gldt_swap, GLDT_SWAP.clone(), None)
        .expect("upgrade again");
    tick_n_blocks(pic, 10);
    assert_eq!(critical_alerts(pic, controller, gldt_swap), alerts);

    // The ledger shows the fee and no burn: an SNS proposal closes the swap, and its NFT is
    // offered again.
    let resolution = BridgeSnsAction::ResolveSwaps(vec![ResolveSwap {
        index: stuck.clone(),
        status: SwapStatus::Init,
        to: SwapStatus::BurnFailed("checked: the fee was taken and no GLDT burned".to_string()),
    }]);
    bridge_sns_action(pic, sns_governance, gldt_swap, &resolution).expect("resolved");
    pic.advance_time(HOUR);
    tick_n_blocks(pic, 30);
    let status = get_bridge_status(pic, controller, gldt_swap, &());
    assert!(status.settlement.waiting_for_sns.is_empty());
    assert_eq!(status.settlement.unsettled, 0);
    let failed = get_failed_swaps_by_user(pic, owner_1, gldt_swap, &Some(owner_1));
    assert!(matches!(failed[&stuck].status, SwapStatus::BurnFailed(_)));
    assert!(offered(pic, owner_1, gldt_swap, &nft));
    let panics = panics_logged(pic, controller, gldt_swap);
    assert!(panics.is_empty(), "{panics:?}");
}

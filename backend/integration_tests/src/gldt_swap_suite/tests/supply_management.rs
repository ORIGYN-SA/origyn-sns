use crate::client::gldt_swap::{
    get_available_nfts, get_bridge_status, swap_nft_for_tokens, swap_tokens_for_nft,
};
use crate::client::icrc1::client::{balance_of, transfer};
use crate::client::icrc1::icrc1_total_supply;
use crate::gldt_swap_suite::bridge::setup::{
    bridge_out, bridge_upgrade, install_evm_rpc, start_chains, upgrade_gldt_swap,
};
use crate::gldt_swap_suite::setup::default_test_setup;
use crate::gldt_swap_suite::setup::setup_one_canister::{TestEnv, TestEnvBuilder};
use crate::utils::{random_principal, tick_n_blocks};
use candid::{Nat, Principal};
use gldt_swap_api_canister::swap_tokens_for_nft::SwapTokensForNftErrors;
use gldt_swap_common::bridge::EvmChain;
use gldt_swap_common::general_error::GeneralError;
use gldt_swap_common::nft::Nft;
use gldt_swap_common::swap::{SwapInfo, SwapStatus, SwapType, MANAGE_GLDT_SUPPLY_INTERVAL};
use gldt_swap_common::swap_canister_config::GeneralFractionalizationConfig;
use icrc_ledger_types::icrc::generic_value::ICRC3Value;
use std::collections::HashSet;
use std::time::Duration;

/// The value of one NFT in the default setup, in GLDT e8s.
const NFT_VALUE_E8S: u64 = 100_000_000_000_000;

#[test]
pub fn supply_manager_mints_when_burned() {
    let mut env = default_test_setup();
    let TestEnv {
        ref mut pic,
        mut origyn_nft_test_env,
        gldt_ledger_canister_id,
        gldt_swap_canister_id,
        owner_1,
        ..
    } = env;
    let pic = &pic.borrow();
    tick_n_blocks(pic, 10);

    // Initial supply
    let initial_supply =
        icrc1_total_supply(pic, Principal::anonymous(), gldt_ledger_canister_id, &());
    println!("Initial GLDT supply: {}", initial_supply);

    // Mint an NFT and approve
    let nft_1 = origyn_nft_test_env.mint_nft(
        owner_1,
        vec![(
            "name".to_string(),
            ICRC3Value::Text("supply_test".to_string()),
        )],
    );
    tick_n_blocks(pic, 5);
    origyn_nft_test_env.approve(owner_1, nft_1.clone(), gldt_swap_canister_id);
    tick_n_blocks(pic, 5);

    // Swap NFT for tokens
    let mut nfts_to_swap = HashSet::new();
    nfts_to_swap.insert(Nft {
        id: nft_1,
        canister_id: origyn_nft_test_env.collection_canister_id,
    });
    let swap_res = swap_nft_for_tokens(pic, owner_1, gldt_swap_canister_id, &nfts_to_swap);
    match &swap_res {
        Ok(ids) => println!("NFT swapped successfully, swap IDs: {:?}", ids),
        Err(e) => println!("NFT swap failed: {:?}", e),
    }
    tick_n_blocks(pic, 20);

    // Burn GLDT
    let amount_to_burn = 10_000_000u128;
    match transfer(
        &pic,
        owner_1,
        gldt_ledger_canister_id,
        None,
        gldt_swap_canister_id,
        amount_to_burn,
    ) {
        Ok(_) => println!("Burned 10_000_000 GLDT successfully"),
        Err(e) => println!("Burn failed: {:?}", e),
    }
    tick_n_blocks(pic, 10);

    // Check supply after burn
    let supply_after_burn =
        icrc1_total_supply(pic, Principal::anonymous(), gldt_ledger_canister_id, &());
    pic.advance_time(Duration::from_secs(60));
    println!("GLDT supply after burn: {}", supply_after_burn);

    // Trigger the supply manager job
    pic.advance_time(Duration::from_millis(MANAGE_GLDT_SUPPLY_INTERVAL));
    tick_n_blocks(pic, 40);
    pic.advance_time(Duration::from_millis(MANAGE_GLDT_SUPPLY_INTERVAL));
    tick_n_blocks(pic, 40);

    // Check supply after supply manager
    let final_supply =
        icrc1_total_supply(pic, Principal::anonymous(), gldt_ledger_canister_id, &());
    println!(
        "Final GLDT supply after supply manager job: {}",
        final_supply
    );

    assert!(
        final_supply == supply_after_burn + amount_to_burn,
        "GLDT supply should increase after supply manager mints more"
    );
}

/// GLDT bridged out to Ethereum or Base left the ICP ledger on purpose: the balancer refills
/// only ledger fee dust, never the bridged amount.
#[test]
pub fn balancer_does_not_remint_bridged_tokens() {
    let controller = random_principal();
    let env = TestEnvBuilder::new().with_controller(controller).build();
    let TestEnv {
        ref pic,
        mut origyn_nft_test_env,
        gldt_ledger_canister_id,
        gldt_swap_canister_id,
        owner_1,
        ..
    } = env;
    let pic = &pic.borrow();
    tick_n_blocks(pic, 10);

    // the bridge as at launch: the EVM RPC canister, an upgrade with the bridge config, and
    // both chains open
    install_evm_rpc(pic, controller);
    upgrade_gldt_swap(
        pic,
        controller,
        gldt_swap_canister_id,
        Some(bridge_upgrade(random_principal())),
        None,
    )
    .expect("upgrade with the bridge config");
    start_chains(pic, controller, gldt_swap_canister_id);

    // owner_1 swaps an NFT for GLDT, so the canister holds gold and the ledger matches it
    let nft = origyn_nft_test_env.mint_nft(
        owner_1,
        vec![(
            "name".to_string(),
            ICRC3Value::Text("bridge_supply_test".to_string()),
        )],
    );
    tick_n_blocks(pic, 5);
    origyn_nft_test_env.approve(owner_1, nft.clone(), gldt_swap_canister_id);
    tick_n_blocks(pic, 5);
    let nfts = HashSet::from([Nft {
        id: nft,
        canister_id: origyn_nft_test_env.collection_canister_id,
    }]);
    swap_nft_for_tokens(pic, owner_1, gldt_swap_canister_id, &nfts).expect("swap");
    tick_n_blocks(pic, 20);
    let supply_after_swap =
        icrc1_total_supply(pic, Principal::anonymous(), gldt_ledger_canister_id, &());

    // 1 GLDT goes out to Base, and 0.1 GLDT is burned as fees would burn it
    let bridged = 100_000_000u64;
    bridge_out(
        pic,
        gldt_ledger_canister_id,
        gldt_swap_canister_id,
        owner_1,
        EvmChain::Base,
        bridged,
    );
    transfer(
        pic,
        owner_1,
        gldt_ledger_canister_id,
        None,
        gldt_swap_canister_id,
        10_000_000u128,
    )
    .expect("burn");
    tick_n_blocks(pic, 10);
    let status = get_bridge_status(pic, controller, gldt_swap_canister_id, &());
    assert_eq!(status.bridged_out, Nat::from(bridged));
    let supply_before_balancer =
        icrc1_total_supply(pic, Principal::anonymous(), gldt_ledger_canister_id, &());
    assert!(supply_before_balancer < supply_after_swap.clone() - Nat::from(bridged));

    // two balancer runs
    for _ in 0..2 {
        pic.advance_time(Duration::from_millis(MANAGE_GLDT_SUPPLY_INTERVAL));
        tick_n_blocks(pic, 40);
    }

    // the dust (the burn and the approve fee) is back, the bridged GLDT is not
    let final_supply =
        icrc1_total_supply(pic, Principal::anonymous(), gldt_ledger_canister_id, &());
    assert_eq!(final_supply, supply_after_swap - Nat::from(bridged));
}

/// gldt_swap's integration build records `swap` in `failed_swaps`, as a swap that failed half
/// way leaves it.
fn insert_failed_swap(
    pic: &pocket_ic::PocketIc,
    controller: Principal,
    gldt_swap_canister_id: Principal,
    swap: &SwapInfo,
) {
    pic.update_call(
        gldt_swap_canister_id,
        controller,
        "_insert_failed_swap",
        candid::encode_one(swap).unwrap(),
    )
    .expect("_insert_failed_swap");
}

/// A reverse swap burned its user's GLDT and could not send the NFT, nor give the GLDT back:
/// gldt_swap holds the NFT and no GLDT is out for it. The balancer must not mint its value,
/// listings must not offer it and no other reverse swap may take it.
#[test]
pub fn a_stuck_swaps_nft_is_neither_minted_nor_offered_nor_swapped() {
    let controller = random_principal();
    let env = TestEnvBuilder::new().with_controller(controller).build();
    let TestEnv {
        ref pic,
        mut origyn_nft_test_env,
        gldt_ledger_canister_id,
        gldt_swap_canister_id,
        owner_1,
        owner_2,
        ..
    } = env;
    let pic = &pic.borrow();
    tick_n_blocks(pic, 10);

    // owner_1 swaps an NFT for GLDT and burns that GLDT: gldt_swap holds the NFT with no GLDT
    // out for it, the state such a reverse swap leaves
    let nft_id = origyn_nft_test_env.mint_nft(
        owner_1,
        vec![("name".to_string(), ICRC3Value::Text("stuck".to_string()))],
    );
    tick_n_blocks(pic, 5);
    origyn_nft_test_env.approve(owner_1, nft_id.clone(), gldt_swap_canister_id);
    tick_n_blocks(pic, 5);
    let nft = Nft {
        id: nft_id,
        canister_id: origyn_nft_test_env.collection_canister_id,
    };
    swap_nft_for_tokens(
        pic,
        owner_1,
        gldt_swap_canister_id,
        &HashSet::from([nft.clone()]),
    )
    .expect("swap");
    tick_n_blocks(pic, 20);
    let value = balance_of(pic, gldt_ledger_canister_id, owner_1);
    assert_eq!(value, Nat::from(NFT_VALUE_E8S));
    transfer(
        pic,
        owner_1,
        gldt_ledger_canister_id,
        None,
        gldt_swap_canister_id,
        value,
    )
    .expect("burn");
    tick_n_blocks(pic, 10);
    let supply = icrc1_total_supply(pic, Principal::anonymous(), gldt_ledger_canister_id, &());

    insert_failed_swap(
        pic,
        controller,
        gldt_swap_canister_id,
        &SwapInfo {
            index: Nat::from(1_000u64),
            status: SwapStatus::NftTransferFailed("NFT canister unreachable".to_string()),
            created_at: 0,
            swap_type: SwapType::Reverse,
            user_account: owner_1.into(),
            nft: nft.clone(),
            tokens_amount: GeneralFractionalizationConfig {
                division: NFT_VALUE_E8S,
                swap_fee: Nat::from(100_000_000u64),
                ledger_id: gldt_ledger_canister_id,
            },
        },
    );

    // not offered
    let available =
        get_available_nfts(pic, owner_2, gldt_swap_canister_id, &None).expect("available NFTs");
    assert!(!available
        .get(&nft.canister_id)
        .is_some_and(|ids| ids.contains(&nft.id)));

    // not taken
    let taken = swap_tokens_for_nft(
        pic,
        owner_2,
        gldt_swap_canister_id,
        &HashSet::from([nft.clone()]),
    );
    assert!(
        matches!(
            &taken,
            Err(SwapTokensForNftErrors::GeneralError(GeneralError::AlreadyProcessing(msg)))
                if msg.contains("held for another swap")
        ),
        "{taken:?}"
    );

    // the settlement job finds a refund sent before refunds had a fixed timestamp, whose
    // outcome is unknown, and raises it once for a person; it sends nothing
    pic.advance_time(Duration::from_secs(3_600));
    tick_n_blocks(pic, 30);
    let status = get_bridge_status(pic, controller, gldt_swap_canister_id, &());
    assert_eq!(
        status
            .alerts
            .iter()
            .filter(|a| a.message.contains("swap 1_000 needs a manual check"))
            .count(),
        1,
        "{:?}",
        status.alerts
    );
    assert_eq!(
        icrc1_total_supply(pic, Principal::anonymous(), gldt_ledger_canister_id, &()),
        supply
    );

    // not minted: no mint, and no alert either, since the NFT is out of the gold the balancer
    // compares (counted, it would be a shortfall the ceiling refuses with a critical alert)
    let alerts_before = status.alerts_total;
    for _ in 0..2 {
        pic.advance_time(Duration::from_millis(MANAGE_GLDT_SUPPLY_INTERVAL));
        tick_n_blocks(pic, 40);
    }
    assert_eq!(
        icrc1_total_supply(pic, Principal::anonymous(), gldt_ledger_canister_id, &()),
        supply
    );
    let status = get_bridge_status(pic, controller, gldt_swap_canister_id, &());
    assert_eq!(status.alerts_total, alerts_before, "{:?}", status.alerts);
}

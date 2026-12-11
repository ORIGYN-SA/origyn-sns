//! Calls anyone can send at no cost: they must cost gldt_swap little, hold nothing another user
//! needs, and leave no record (audit findings A4, A7 and A17).

use crate::client::gldt_swap::{
    get_active_swap_ids_by_user, get_failed_swaps_by_user, swap_nft_for_tokens,
};
use crate::client::icrc1::client::{balance_of, transfer};
use crate::client::icrc1_icrc2_token::icrc2_approve;
use crate::client::pocket::unwrap_response;
use crate::gldt_swap_suite::setup::default_test_setup;
use crate::gldt_swap_suite::setup::setup_one_canister::TestEnv;
use crate::utils::{random_principal, tick_n_blocks};
use candid::{Encode, Nat, Principal};
use gldt_swap_api_canister::swap_tokens_for_nft::{
    Response as SwapTokensForNftResponse, SwapTokensForNftErrors,
};
use gldt_swap_common::general_error::GeneralError;
use gldt_swap_common::gldt::GLDT_SWAP_FEE_ACCOUNT;
use gldt_swap_common::nft::Nft;
use icrc_ledger_types::icrc::generic_value::ICRC3Value;
use icrc_ledger_types::icrc1::account::Account;
use pocket_ic::PocketIc;
use std::collections::HashSet;

/// The value of one NFT in the default setup, in GLDT e8s.
const NFT_VALUE_E8S: u64 = 100_000_000_000_000;
/// The GLDT ledger's transfer fee in the default setup.
const LEDGER_FEE_E8S: u64 = 10_000_000;
/// The swap fee of a reverse swap in the default setup.
const SWAP_FEE_E8S: u64 = 100_000_000;

/// `swap_tokens_for_nft`'s argument for one NFT of `canister` whose id is a `nat` of `len`
/// bytes.
fn arg_with_id_of(canister: Principal, len: usize) -> Vec<u8> {
    let one = |id: u8| {
        Encode!(&HashSet::from([Nft {
            id: Nat::from(id),
            canister_id: canister,
        }]))
        .unwrap()
    };
    let (a, b) = (one(1), one(2));
    // the id's one LEB128 byte, the only byte that differs
    let at = (0..a.len()).find(|&i| a[i] != b[i]).unwrap();
    let mut id = vec![0xFF; len - 1];
    id.push(0x7F);
    [&a[..at], &id[..], &a[at + 1..]].concat()
}

/// gldt_swap sells nothing until it holds an NFT: `owner_1` swaps `count` new NFTs for GLDT,
/// the value of one NFT each, and returns them.
fn nfts_for_sale(env: &mut TestEnv, pic: &PocketIc, count: usize) -> Vec<Nft> {
    let nfts = &mut env.origyn_nft_test_env;
    let sold: Vec<Nft> = (0..count)
        .map(|i| {
            let id = nfts.mint_nft(
                env.owner_1,
                vec![(
                    "name".to_string(),
                    ICRC3Value::Text(format!("for sale {i}")),
                )],
            );
            tick_n_blocks(pic, 5);
            nfts.approve(env.owner_1, id.clone(), env.gldt_swap_canister_id);
            tick_n_blocks(pic, 5);
            Nft {
                id,
                canister_id: nfts.collection_canister_id,
            }
        })
        .collect();
    swap_nft_for_tokens(
        pic,
        env.owner_1,
        env.gldt_swap_canister_id,
        &sold.iter().cloned().collect(),
    )
    .expect("forward swap");
    tick_n_blocks(pic, 5);
    sold
}

/// `buyer` gets `gldt` e8s from `owner_1` and lets gldt_swap take `allowance` e8s.
fn fund(env: &TestEnv, pic: &PocketIc, buyer: Principal, gldt: u64, allowance: u64) {
    transfer(
        pic,
        env.owner_1,
        env.gldt_ledger_canister_id,
        None,
        buyer,
        gldt as u128,
    )
    .expect("transfer");
    let approved = icrc2_approve(
        pic,
        buyer,
        env.gldt_ledger_canister_id,
        &icrc2_approve::Args {
            from_subaccount: None,
            spender: Account {
                owner: env.gldt_swap_canister_id,
                subaccount: None,
            },
            amount: Nat::from(allowance),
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
}

fn buy(
    pic: &PocketIc,
    gldt_swap: Principal,
    buyer: Principal,
    nfts: &HashSet<Nft>,
) -> pocket_ic::common::rest::RawMessageId {
    pic.submit_call(
        gldt_swap,
        buyer,
        "swap_tokens_for_nft",
        Encode!(nfts).unwrap(),
    )
    .expect("submit swap_tokens_for_nft")
}

fn swaps_left(pic: &PocketIc, gldt_swap: Principal, user: Principal) -> usize {
    get_active_swap_ids_by_user(pic, user, gldt_swap, &Some(user)).len()
        + get_failed_swaps_by_user(pic, user, gldt_swap, &Some(user)).len()
}

fn gldt(env: &TestEnv, pic: &PocketIc, account: impl Into<Account>) -> Nat {
    balance_of(pic, env.gldt_ledger_canister_id, account.into())
}

#[test]
fn a_huge_argument_is_refused_before_it_is_read() {
    let env = default_test_setup();
    let pic = env.pic.borrow();
    tick_n_blocks(&pic, 10);
    let gldt_swap = env.gldt_swap_canister_id;
    let collection = env.origyn_nft_test_env.collection_canister_id;
    let caller = random_principal();

    // a 100 KB number took about 100B cycles to read; the methods with no argument read it too
    let huge = arg_with_id_of(collection, 100_000);
    for method in [
        "swap_tokens_for_nft",
        "swap_nft_for_tokens",
        "get_active_swaps",
        "icrc28_trusted_origins",
    ] {
        let before = pic.cycle_balance(gldt_swap);
        let result = pic.update_call(gldt_swap, caller, method, huge.clone());
        let cost = before - pic.cycle_balance(gldt_swap);
        println!("{method}: {cost} cycles, {result:?}");
        assert!(result.is_err(), "{method} accepted a 100 KB argument");
        assert!(cost < 1_000_000_000, "{method}: {cost} cycles");
    }

    // an argument under the limit is read, and the method answers
    let small = arg_with_id_of(collection, 3_000);
    assert!(small.len() < 4096);
    let reply: SwapTokensForNftResponse =
        unwrap_response(pic.update_call(gldt_swap, caller, "swap_tokens_for_nft", small));
    assert!(reply.is_err());
}

#[test]
fn made_up_nfts_block_no_buyer_and_cost_the_spammer_its_fees() {
    let mut env = default_test_setup();
    let pic_cell = env.pic.clone();
    let pic = &pic_cell.borrow();
    tick_n_blocks(pic, 10);
    let gldt_swap = env.gldt_swap_canister_id;
    // one NFT to buy, and one more for the buyer's and the spammer's GLDT
    let nft = nfts_for_sale(&mut env, pic, 2).remove(0);

    let buyer = env.owner_2;
    fund(
        &env,
        pic,
        buyer,
        NFT_VALUE_E8S + 10 * SWAP_FEE_E8S,
        NFT_VALUE_E8S + SWAP_FEE_E8S + LEDGER_FEE_E8S,
    );
    // 100 made-up NFTs used to take every NFT slot for free
    let made_up: HashSet<Nft> = (1_000..1_100u64)
        .map(|id| Nft {
            id: Nat::from(id),
            canister_id: nft.canister_id,
        })
        .collect();
    let broke = random_principal();
    let paying = random_principal();
    fund(
        &env,
        pic,
        paying,
        200 * SWAP_FEE_E8S,
        100 * SWAP_FEE_E8S + LEDGER_FEE_E8S,
    );
    let paying_before = gldt(&env, pic, paying);

    // all three in the same round
    let spam_broke = buy(pic, gldt_swap, broke, &made_up);
    let spam_paying = buy(pic, gldt_swap, paying, &made_up);
    let real = buy(pic, gldt_swap, buyer, &HashSet::from([nft.clone()]));

    let spam_broke: SwapTokensForNftResponse = unwrap_response(pic.await_call(spam_broke));
    let spam_paying: SwapTokensForNftResponse = unwrap_response(pic.await_call(spam_paying));
    let real: SwapTokensForNftResponse = unwrap_response(pic.await_call(real));
    assert!(real.is_ok(), "{real:?}");
    assert_eq!(
        env.origyn_nft_test_env
            .owner_of(&nft.id)
            .first()
            .unwrap()
            .unwrap(),
        buyer.into()
    );

    // no GLDT: stopped at the fee
    assert!(
        matches!(
            &spam_broke,
            Err(SwapTokensForNftErrors::GeneralError(GeneralError::CallError(msg)))
                if msg.starts_with("The swap fee was not taken")
        ),
        "{spam_broke:?}"
    );
    // GLDT: the fee is taken, then refunded less the two ledger fees
    assert!(
        matches!(
            &spam_paying,
            Err(SwapTokensForNftErrors::GeneralError(
                GeneralError::UserIsNotNftOwner(_)
            ))
        ),
        "{spam_paying:?}"
    );
    tick_n_blocks(pic, 5);
    assert_eq!(
        gldt(&env, pic, paying),
        paying_before - Nat::from(2 * LEDGER_FEE_E8S)
    );
    // the swap fee account keeps the buyer's fee alone
    assert_eq!(
        gldt(
            &env,
            pic,
            Account {
                owner: gldt_swap,
                subaccount: Some(GLDT_SWAP_FEE_ACCOUNT),
            }
        ),
        Nat::from(SWAP_FEE_E8S)
    );
    // neither leaves a record
    assert_eq!(swaps_left(pic, gldt_swap, broke), 0);
    assert_eq!(swaps_left(pic, gldt_swap, paying), 0);
}

#[test]
fn a_buyer_who_loses_an_nft_to_another_gets_the_fee_back() {
    let mut env = default_test_setup();
    let pic_cell = env.pic.clone();
    let pic = &pic_cell.borrow();
    tick_n_blocks(pic, 10);
    let gldt_swap = env.gldt_swap_canister_id;
    // one NFT both want, and two more for their GLDT
    let nft = nfts_for_sale(&mut env, pic, 3).remove(0);

    let alice = env.owner_2;
    let bob = random_principal();
    for buyer in [alice, bob] {
        fund(
            &env,
            pic,
            buyer,
            NFT_VALUE_E8S + 10 * SWAP_FEE_E8S,
            NFT_VALUE_E8S + SWAP_FEE_E8S + LEDGER_FEE_E8S,
        );
    }
    let before = [gldt(&env, pic, alice), gldt(&env, pic, bob)];

    let wanted = HashSet::from([nft.clone()]);
    let calls = [
        buy(pic, gldt_swap, alice, &wanted),
        buy(pic, gldt_swap, bob, &wanted),
    ];
    let replies: Vec<SwapTokensForNftResponse> = calls
        .into_iter()
        .map(|call| unwrap_response(pic.await_call(call)))
        .collect();
    tick_n_blocks(pic, 5);

    let winner = replies
        .iter()
        .position(|r| r.is_ok())
        .expect("one buyer gets it");
    let loser = 1 - winner;
    let buyers = [alice, bob];
    assert!(
        matches!(
            &replies[loser],
            Err(SwapTokensForNftErrors::GeneralError(
                GeneralError::AlreadyProcessing(_) | GeneralError::UserIsNotNftOwner(_)
            ))
        ),
        "{:?}",
        replies[loser]
    );
    assert_eq!(
        env.origyn_nft_test_env
            .owner_of(&nft.id)
            .first()
            .unwrap()
            .unwrap(),
        buyers[winner].into()
    );
    // the loser is out the two ledger fees: the fee's and its refund's
    assert_eq!(
        gldt(&env, pic, buyers[loser]),
        before[loser].clone() - Nat::from(2 * LEDGER_FEE_E8S)
    );
    assert_eq!(swaps_left(pic, gldt_swap, buyers[loser]), 0);
}

#[test]
fn an_nft_that_did_not_move_leaves_no_record() {
    let env = default_test_setup();
    let pic = env.pic.borrow();
    tick_n_blocks(&pic, 10);
    let mut nfts = env.origyn_nft_test_env;
    let id = nfts.mint_nft(
        env.owner_1,
        vec![(
            "name".to_string(),
            ICRC3Value::Text("not approved".to_string()),
        )],
    );
    tick_n_blocks(&pic, 5);
    let nft = Nft {
        id,
        canister_id: nfts.collection_canister_id,
    };

    // gldt_swap may not take it: each call used to leave a failed swap
    for _ in 0..3 {
        let reply = swap_nft_for_tokens(
            &pic,
            env.owner_1,
            env.gldt_swap_canister_id,
            &HashSet::from([nft.clone()]),
        );
        assert!(reply.is_err(), "{reply:?}");
    }
    assert_eq!(swaps_left(&pic, env.gldt_swap_canister_id, env.owner_1), 0);
    assert_eq!(
        nfts.owner_of(&nft.id).first().unwrap().unwrap(),
        env.owner_1.into()
    );
}

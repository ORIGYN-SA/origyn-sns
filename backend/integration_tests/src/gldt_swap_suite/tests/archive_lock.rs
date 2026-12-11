//! Audit finding A1: the swap log's archive job held the log's lock across each call to the
//! archive canister. On wasm32 a second lock attempt traps, so while it waited, a swap that
//! logged, the cleanup job and the log queries trapped. The setup follows Victoria's
//! reproduction (`audit_a1.rs` in MR !422), which saw the timer traps.
//!
//! The canister log keeps only its newest lines, so the test reads it after every round.

use crate::client::gldt_swap::{icrc3_get_archives, icrc3_get_blocks, swap_nft_for_tokens};
use crate::gldt_swap_suite::setup::setup_one_canister::{TestEnv, TestEnvBuilder};
use crate::utils::{random_principal, tick_n_blocks};
use candid::{Encode, Nat, Principal};
use gldt_swap_api_canister::swap_nft_for_tokens::Response as SwapNftForTokensResponse;
use gldt_swap_common::nft::Nft;
use icrc_ledger_types::icrc::generic_value::ICRC3Value;
use icrc_ledger_types::icrc3::blocks::GetBlocksRequest;
use pocket_ic::PocketIc;
use std::collections::BTreeMap;
use std::collections::HashSet;
use std::time::Duration;

/// Runs `n` rounds and keeps every line gldt_swap logged meanwhile, by index.
fn tick_logged(
    pic: &PocketIc,
    n: usize,
    gldt_swap: Principal,
    controller: Principal,
    lines: &mut BTreeMap<u64, String>,
) {
    for _ in 0..n {
        pic.tick();
        for record in pic
            .fetch_canister_logs(gldt_swap, controller)
            .expect("canister logs")
        {
            lines
                .entry(record.idx)
                .or_insert_with(|| String::from_utf8_lossy(&record.content).into_owned());
        }
    }
}

fn decode<T: candid::CandidType + for<'a> candid::Deserialize<'a>>(bytes: &[u8]) -> T {
    candid::decode_one(bytes).expect("decode the reply")
}

#[test]
fn the_archive_job_holds_no_lock_while_it_waits() {
    let controller = random_principal();
    let env: TestEnv = TestEnvBuilder::new().with_controller(controller).build();
    let mut lines = BTreeMap::new();
    let TestEnv {
        pic,
        mut origyn_nft_test_env,
        gldt_swap_canister_id: gldt_swap,
        owner_1,
        ..
    } = env;
    let pic = pic.borrow();
    tick_n_blocks(&pic, 10);
    let collection = origyn_nft_test_env.collection_canister_id;
    let mut nft = |name: String| {
        let id = origyn_nft_test_env
            .mint_nft(owner_1, vec![("name".to_string(), ICRC3Value::Text(name))]);
        origyn_nft_test_env.approve(owner_1, id.clone(), gldt_swap);
        HashSet::from([Nft {
            id,
            canister_id: collection,
        }])
    };

    // 4 swaps log 4 blocks (the collection takes 10 NFTs)
    for i in 0..4 {
        let nfts = nft(format!("logged {i}"));
        swap_nft_for_tokens(&pic, owner_1, gldt_swap, &nfts)
            .unwrap_or_else(|e| panic!("swap {i}: {e:?}"));
        tick_logged(&pic, 12, gldt_swap, controller, &mut lines);
    }

    // Across 3 hours the archive job runs with blocks to archive, the cleanup job runs, and a
    // swap is sent in the round where the timers fire: it logs while the archive call waits.
    // Half an hour later another swap logs a block for the next run, which archives it into
    // the archive canister the first run made.
    for hour in 0..3 {
        let nfts = nft(format!("during archive {hour}"));
        pic.advance_time(Duration::from_secs(60 * 60 + 1));
        let call = pic
            .submit_call(
                gldt_swap,
                owner_1,
                "swap_nft_for_tokens",
                Encode!(&nfts).unwrap(),
            )
            .expect("submit the swap");
        tick_logged(&pic, 15, gldt_swap, controller, &mut lines);
        let reply = pic
            .await_call(call)
            .unwrap_or_else(|e| panic!("the swap of hour {hour} was rejected: {e:?}"));
        let reply: SwapNftForTokensResponse = decode(&reply);
        assert!(reply.is_ok(), "the swap of hour {hour}: {reply:?}");

        pic.advance_time(Duration::from_secs(30 * 60));
        let nfts = nft(format!("half past {hour}"));
        swap_nft_for_tokens(&pic, owner_1, gldt_swap, &nfts)
            .unwrap_or_else(|e| panic!("the swap of half past {hour}: {e:?}"));
        tick_logged(&pic, 12, gldt_swap, controller, &mut lines);
    }
    // a last run archives the blocks of the last hour
    pic.advance_time(Duration::from_secs(60 * 60 + 1));
    tick_logged(&pic, 15, gldt_swap, controller, &mut lines);

    // no timer of gldt_swap trapped: the archive job, the cleanup job and the bridge jobs
    let traps: Vec<&String> = lines
        .values()
        .filter(|l| l.contains("timer failed") || l.contains("CallRejected"))
        .collect();
    assert!(traps.is_empty(), "gldt_swap timers trapped: {traps:#?}");

    // every block of the log reached one archive canister, and none is left in the log (the
    // swaps made right at the hourly cleanup log no block, audit finding A15)
    let blocks = icrc3_get_blocks(
        &pic,
        owner_1,
        gldt_swap,
        &vec![GetBlocksRequest {
            start: Nat::from(0u8),
            length: Nat::from(100u8),
        }],
    );
    assert!(
        blocks.blocks.is_empty(),
        "blocks left in the log: {blocks:?}"
    );
    let archived: u64 = blocks
        .archived_blocks
        .iter()
        .flat_map(|a| a.args.iter())
        .map(|r| u64::try_from(r.length.0.clone()).unwrap())
        .sum();
    assert!(archived >= 7, "archived {archived} blocks: {blocks:?}");
    let archives = icrc3_get_archives(&pic, owner_1, gldt_swap, &());
    assert_eq!(archives.len(), 1, "{archives:?}");

    // the archive holds each block once: two runs at a time would store a block twice, and
    // make an archive canister the log then forgets
    let stored = pic
        .query_call(
            archives[0].canister_id,
            owner_1,
            "total_transactions",
            Encode!(&()).unwrap(),
        )
        .expect("the archive's block count");
    let stored: u64 = decode(&stored);
    assert_eq!(stored, archived, "blocks the archive holds");
}

//! The daily job keeps the controller's GOLDAO neurons confirmed on Gold DAO's rewards
//! canister (Gold DAO SNS motion 428), so they keep their full share of the rewards. It
//! runs against Gold DAO's sns_rewards 1.2.0, the first version with confirmations.

use crate::client::gold_dao_rewards::get_participation_status;
use crate::client::sns_neuron_controller::http_request;
use crate::sns_test_env::sns_test_env::SnsProject;
use crate::sns_test_env::utils::{generate_5y_neuron_data, generate_neuron_data};
use crate::test_env::setup_canisters::setup_rewards::{setup_goldao_with_wasm, upgrade_goldao};
use crate::test_env::test_env_builder::{SnsConfig, TestEnvBuilder};
use crate::utils::tick_n_blocks;
use crate::wasms;
use candid::Principal;
use pocket_ic::PocketIc;
use serde_bytes::ByteBuf;
use serde_json::Value;
use sns_governance_canister::types::NeuronId;
use std::collections::HashMap;
use std::time::Duration;
use types::TokenSymbol;

const CONTROLLER_ID: &str = "piyk3-liaaa-aaaae-qjvsa-cai";
const GOLDAO_REWARDS_ID: &str = "iyehc-lqaaa-aaaap-ab25a-cai";

const HOUR: Duration = Duration::from_secs(60 * 60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const FULL_SHARE_BPS: u16 = 10_000;
// 2024-07-15 00:00 UTC, in Q3 2024. The test clock starts on 2024-06-18 08:00 UTC.
const START_IN_Q3_2024: u64 = 1_721_001_600_000;
// 2025-01-01 00:00 UTC
const END_OF_2024: u64 = 1_735_689_600_000;
// 2024-12-18 12:00 UTC, in the last 14 days of 2024
const IN_THE_LAST_WINDOW_OF_2024: u64 = 1_734_523_200_000;
// 2025-04-01 00:00 UTC
const END_OF_Q1_2025: u64 = 1_743_465_600_000;

fn now_ms(pic: &PocketIc) -> u64 {
    pic.get_time().as_nanos_since_unix_epoch() / 1_000_000
}

fn participation_status(
    pic: &PocketIc,
    rewards: Principal,
    ids: &[NeuronId],
) -> get_participation_status::Response {
    get_participation_status(
        pic,
        Principal::anonymous(),
        rewards,
        &get_participation_status::Args {
            neuron_ids: ids.to_vec(),
        },
    )
}

/// The controller's last participation check, as `/metrics` shows it.
fn last_participation_check(pic: &PocketIc, controller: Principal) -> Value {
    let response = http_request(
        pic,
        Principal::anonymous(),
        controller,
        &types::HttpRequest {
            method: "GET".to_string(),
            url: "/metrics".to_string(),
            headers: vec![],
            body: ByteBuf::new(),
        },
    );
    let metrics: Value = serde_json::from_slice(&response.body).unwrap();
    metrics["goldao_last_participation_check"].clone()
}

#[test]
fn test_participation_confirmation_keeps_goldao_neurons_confirmed() {
    let controller = Principal::from_text(CONTROLLER_ID).unwrap();

    let (ogy_neuron_data, _) = generate_neuron_data(0, 1, 1, &vec![controller]);
    // Neurons 0 to 2 don't dissolve and have a 5-year delay, like ORIGYN's neurons, so
    // they earn rewards. Neuron 3 is dissolving: Gold DAO doesn't reward it, and the job
    // doesn't confirm because of it.
    let (mut goldao_neuron_data, _) = generate_5y_neuron_data(0, 3, 1, &vec![controller]);
    let (dissolving, _) = generate_neuron_data(3, 4, 1, &vec![controller]);
    goldao_neuron_data.extend(dissolving);
    let ids: Vec<NeuronId> = (0..4)
        .map(|i| goldao_neuron_data[&i].id.clone().unwrap())
        .collect();
    let rewarded = &ids[0..3];

    let env = TestEnvBuilder::new()
        .add_sns(SnsConfig::new(SnsProject::Ogy).with_neurons(ogy_neuron_data))
        .add_sns(SnsConfig::new(SnsProject::GoldDao).with_neurons(goldao_neuron_data))
        .build();
    let pic = env.pic.borrow();
    let gold_dao = &env.get_sns(SnsProject::GoldDao).test_env;

    let rewards = setup_goldao_with_wasm(
        &pic,
        wasms::GOLD_REWARDS_PARTICIPATION.clone(),
        Principal::from_text(GOLDAO_REWARDS_ID).unwrap(),
        TokenSymbol::ICP.ledger_id(false),
        gold_dao.ledger_id,
        env.get_ledger_canister_id(TokenSymbol::OGY).unwrap(),
        gold_dao.governance_id,
        &env.controller,
    );
    // Gold DAO's daily update at 09:00 UTC tracks the neurons that earn rewards.
    pic.advance_time(2 * HOUR);
    tick_n_blocks(&pic, 20);
    let status = participation_status(&pic, rewards, &ids);
    assert_eq!(status.enforcement_start, None);
    let eligible: Vec<bool> = status.neurons.iter().map(|n| n.reward_eligible).collect();
    assert_eq!(eligible, vec![true, true, true, false]);

    // Gold DAO has no enforcement start yet: the job checks and confirms nothing.
    env.install_sns_neuron_controller_with_policy(
        controller,
        env.get_sns(SnsProject::Ogy).test_env.governance_id,
        gold_dao.governance_id,
        gold_dao.ledger_id,
        rewards,
        HashMap::new(),
        None,
    );
    tick_n_blocks(&pic, 50);
    let status = participation_status(&pic, rewards, &ids);
    assert!(status.neurons.iter().all(|n| n.confirmed_until.is_none()));
    let check = last_participation_check(&pic, controller);
    assert_eq!(check["error"], Value::Null, "{check}");
    assert_eq!(check["enforcement_start"], Value::Null, "{check}");
    assert_eq!(check["neurons_checked"], 4, "{check}");
    assert_eq!(check["neurons_confirmed"], 0, "{check}");

    // Gold DAO sets the enforcement start with its upgrade.
    upgrade_goldao(
        &pic,
        wasms::GOLD_REWARDS_PARTICIPATION.clone(),
        rewards,
        &env.controller,
        Some(START_IN_Q3_2024),
    )
    .expect("upgrade with an enforcement start in the future");
    tick_n_blocks(&pic, 10);

    // The next daily run confirms. Made before the end of the quarter in which
    // enforcement starts, the confirmation lasts until the end of the next quarter.
    pic.advance_time(DAY);
    tick_n_blocks(&pic, 50);
    let status = participation_status(&pic, rewards, rewarded);
    for neuron in &status.neurons {
        assert_eq!(neuron.confirmed_until, Some(END_OF_2024), "{neuron:?}");
        assert_eq!(neuron.reward_share_bps, FULL_SHARE_BPS, "{neuron:?}");
    }
    let check = last_participation_check(&pic, controller);
    assert_eq!(check["error"], Value::Null, "{check}");
    assert_eq!(check["enforcement_start"], START_IN_Q3_2024, "{check}");
    // One call confirms every neuron of the controller, the dissolving one included.
    assert_eq!(check["neurons_confirmed"], 4, "{check}");
    assert_eq!(check["earliest_confirmed_until"], END_OF_2024, "{check}");
    assert_eq!(check["lowest_reward_share_bps"], FULL_SHARE_BPS, "{check}");
    assert_eq!(
        check["unconfirmed_neuron_ids"],
        Value::Array(vec![]),
        "{check}"
    );

    // A confirmation made now would last no longer, so the next run doesn't confirm.
    pic.advance_time(DAY);
    tick_n_blocks(&pic, 50);
    let check = last_participation_check(&pic, controller);
    assert_eq!(check["error"], Value::Null, "{check}");
    assert_eq!(check["neurons_confirmed"], 0, "{check}");
    assert_eq!(check["earliest_confirmed_until"], END_OF_2024, "{check}");

    // In the last 14 days of the year a confirmation also covers Q1 2025, so the job
    // renews it there, before the current one ends.
    let now = now_ms(&pic);
    pic.advance_time(Duration::from_millis(IN_THE_LAST_WINDOW_OF_2024 - now));
    tick_n_blocks(&pic, 50);
    let status = participation_status(&pic, rewards, rewarded);
    for neuron in &status.neurons {
        assert_eq!(neuron.confirmed_until, Some(END_OF_Q1_2025), "{neuron:?}");
        assert_eq!(neuron.reward_share_bps, FULL_SHARE_BPS, "{neuron:?}");
    }
    let check = last_participation_check(&pic, controller);
    assert_eq!(check["error"], Value::Null, "{check}");
    assert_eq!(check["neurons_confirmed"], 4, "{check}");
    assert_eq!(check["earliest_confirmed_until"], END_OF_Q1_2025, "{check}");
}

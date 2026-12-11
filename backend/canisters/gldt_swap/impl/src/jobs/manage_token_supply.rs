//! The supply balancer, every 6 hours: GLDT on ICP should be the gold the canister
//! holds, times 100, less what is bridged out to Ethereum and Base. Ledger fees burn a little
//! GLDT, and the balancer mints that dust back to the fee account.
//!
//! The gold leaves out the NFTs reserved for ended swaps that are not settled
//! ([`SwapSystem::reserved_nfts`]): no GLDT is out for them, so they would read as a shortfall
//! of a whole NFT. The settlement job gives them back or refunds their GLDT
//! ([`crate::model::settlement`]).
//!
//! A run mints only fee dust: what the shortfall grew by past the ledger's known gap, when that
//! is below half of [`mint_ceiling`], the value of the smallest NFT, at most 100 GLDT: 50 GLDT
//! on mainnet, where the largest refill so far was 26.2. An NFT moves the shortfall by its
//! whole value, so a jump of half the ceiling or more is never minted: the run raises one
//! critical alert and the whole shortfall becomes the known gap, so later fee dust is minted
//! again. The gap only moves by half the ceiling or more: up on such a jump, down when the
//! shortfall drops that much. A smaller drop leaves it ([`balancer_action`]).
//!
//! What a gap holds is never minted in pieces as long as no caller picks the shortfall a run
//! reads, step by step. A run holds the `Balancer` job guard, released on drop on every path,
//! and skips when the reads cannot be trusted:
//!
//! - while a swap is active, or when one started or was still active across its reads: between
//!   a swap's NFT move and its mint or burn, the shortfall it sees is not real;
//! - when the bridge moved GLDT across its reads, or may have ([`bridge_moved`]): anyone can
//!   raise `out_pending` by any amount with a `bridge_to_evm` call the ledger then refuses.
//!
//! A settlement during the reads can still make one run read low, by the whole value of the
//! NFT whose reservation it lifts. That comes back in one jump of half the ceiling or more,
//! absorbed with an alert, never minted.
//!
//! [`SwapSystem::reserved_nfts`]: crate::model::swap_system::SwapSystem::reserved_nfts

use crate::bridge::gldt_ledger;
use crate::bridge::state::DAY_NANOS;
use crate::guards::{bridge_calls_in_flight, job_running, Job, JobGuard};
use crate::model::nft_batches::GroupedNftsByCanister;
use crate::model::nft_manager::NftCollector;
use crate::model::swap_configs::SwapConfigs;
use crate::state::{mutate_state, read_state};
use bity_ic_canister_time::{run_interval, timestamp_nanos};
use candid::{Nat, Principal};
use futures::future::join_all;
use gldt_swap_common::bridge::Severity;
use gldt_swap_common::nft::Nft;
use gldt_swap_common::{gldt::GLDT_LEDGER_FEE_ACCOUNT, swap::MANAGE_GLDT_SUPPLY_INTERVAL};
use ic_stable_structures::Storable;
use icrc_ledger_canister_c2c_client::{icrc1_total_supply, icrc1_transfer};
use icrc_ledger_types::icrc1::{
    account::Account,
    transfer::{Memo, TransferArg},
};
use std::collections::{BTreeSet, HashMap};
use std::time::Duration;
use tracing::{error, info};
use utils::env::Environment;

/// The highest ceiling, 100 GLDT, whatever the NFTs. The largest refill so far was 26.2 GLDT.
pub const MAX_BALANCER_MINT_E8S: u64 = 10_000_000_000;

/// The shortfall from which a run on `ledger` mints nothing: the value of the smallest NFT the
/// configs value on that ledger, at most [MAX_BALANCER_MINT_E8S]. An NFT held with no GLDT out
/// for it leaves a shortfall of at least its own value, so it is never minted. 100 GLDT on
/// mainnet, where the smallest NFT is 1 g. Fee dust stays far below: the most approve fees in
/// 12 hours in the last 1,808 mainnet blocks were 0.8 GLDT, the largest refill so far 26.2.
///
/// A refused shortfall stays until its cause is settled, since later fees only add to it.
pub fn mint_ceiling(configs: &SwapConfigs, ledger: Principal) -> Nat {
    let smallest = configs
        .smallest_nft_value(ledger)
        .unwrap_or(MAX_BALANCER_MINT_E8S);
    Nat::from(smallest.min(MAX_BALANCER_MINT_E8S))
}

/// What a run does on one ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BalancerAction {
    /// Nothing to mint: the supply is at or above the target, or the shortfall is within the
    /// known gap.
    Nothing,
    /// Mint this fee dust: what the shortfall grew by past the known gap, below half the
    /// ceiling.
    Mint(Nat),
    /// The shortfall grew past the known gap by `jump`, half the ceiling or more: an NFT's
    /// value, not fee dust. Mint nothing, raise a critical alert; `shortfall` is the new known
    /// gap.
    Absorb { shortfall: Nat, jump: Nat },
}

pub fn start_job() {
    run_interval(
        Duration::from_millis(MANAGE_GLDT_SUPPLY_INTERVAL),
        spawn_gldt_supply_balancer,
    );
}

/// Starts a run. It does nothing while another run holds the job guard.
pub fn spawn_gldt_supply_balancer() {
    ic_cdk::futures::spawn(balance_supply());
}

/// The GLDT the ICP ledger should hold: `expected` (the gold) less the larger of the two reads
/// of `bridged_out + out_pending`, never below zero. A transfer in progress across the reads can
/// then only make the balancer mint less.
pub fn balancer_target(expected: &Nat, s1: u128, s2: u128) -> Nat {
    let bridged = Nat::from(s1.max(s2));
    if *expected > bridged {
        expected.clone() - bridged
    } else {
        Nat::from(0u8)
    }
}

/// What a run does about the shortfall of `supply` below `target`, given the ledger's known
/// `gap`, and the known gap after the run. Half of `ceiling` is the line between fee dust and
/// an NFT's value:
///
/// - The shortfall dropped below the gap by half the ceiling or more: something the gap held
///   was settled, and the gap drops to the shortfall. A smaller drop leaves the gap as it is.
/// - Within the gap: nothing.
/// - Past it by less than half the ceiling: mint that, fee dust.
/// - Past it by half the ceiling or more: mint nothing, and the shortfall is the new gap.
pub fn balancer_action(
    target: &Nat,
    supply: &Nat,
    ceiling: &Nat,
    gap: &Nat,
) -> (BalancerAction, Nat) {
    let half = ceiling.clone() / 2u8;
    let shortfall = if supply >= target {
        Nat::from(0u8)
    } else {
        target.clone() - supply.clone()
    };
    let gap = if shortfall < *gap && gap.clone() - shortfall.clone() >= half {
        shortfall.clone()
    } else {
        gap.clone()
    };
    if shortfall <= gap {
        return (BalancerAction::Nothing, gap);
    }
    let jump = shortfall.clone() - gap.clone();
    if jump < half {
        (BalancerAction::Mint(jump), gap)
    } else {
        (
            BalancerAction::Absorb {
                shortfall: shortfall.clone(),
                jump,
            },
            shortfall,
        )
    }
}

/// The NFTs of the configured canisters in `must_hold` that are not in `owned`: gldt_swap no
/// longer holds them, though failed swaps that never sent them away still owe them to their
/// users ([`SwapSystem::nfts_that_must_be_held`]).
///
/// [`SwapSystem::nfts_that_must_be_held`]: crate::model::swap_system::SwapSystem::nfts_that_must_be_held
fn reserved_not_held(
    must_hold: &BTreeSet<Nft>,
    owned: &GroupedNftsByCanister,
    configs: &SwapConfigs,
) -> Vec<Nft> {
    must_hold
        .iter()
        .filter(|nft| configs.find_by_canister_id(&nft.canister_id).is_ok())
        .filter(|nft| {
            !owned
                .grouped
                .get(&nft.canister_id)
                .is_some_and(|ids| ids.contains(&nft.id))
        })
        .cloned()
        .collect()
}

/// What a run reads of the bridge, before and after the supply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BridgeReads {
    /// `bridged_out + out_pending`, the GLDT that is not on the ICP ledger because of the bridge.
    pub counters: u128,
    /// The id the next outbound transfer takes.
    pub next_out_id: u64,
    /// An outbound burn or an inbound mint may be in flight.
    pub busy: bool,
}

fn bridge_reads() -> BridgeReads {
    read_state(|s| BridgeReads {
        counters: s
            .data
            .bridge
            .bridged_out
            .saturating_add(s.data.bridge.out_pending),
        next_out_id: s.data.bridge.next_out_id,
        busy: bridge_calls_in_flight() || job_running(Job::Process, s.env.now_nanos()),
    })
}

/// Whether the bridge moved GLDT across a run's reads, or may have: a burn or a mint in flight
/// at either read, or a transfer that started or ended between them. The supply read may then
/// include a transfer the counters do not, by an amount a caller picks: `bridge_to_evm` raises
/// `out_pending` before its burn, even one the ledger refuses. A run that went on could read a
/// shortfall lower than it is, move the known gap down, and mint what it holds in pieces.
pub fn bridge_moved(s1: &BridgeReads, s2: &BridgeReads) -> bool {
    s1.busy || s2.busy || s1 != s2
}

/// Ends the swaps that calls which trapped left behind (older than
/// `STALE_SWAP_TIME_THRESHOLD_MINUTES`, with no NFT guard held), as every swap call does when
/// it ends. Without this, such a swap would hold the balancer until the next swap call.
pub(crate) fn end_abandoned_swaps() {
    mutate_state(|s| {
        let data = &mut s.data;
        data.swap_system.finalize_call_swaps(&[], &data.nft_guards);
    });
}

/// Whether a swap is active, or one started since `started` was read.
fn swap_overlaps(started: Option<u64>) -> bool {
    read_state(|s| {
        let swaps = &s.data.swap_system;
        !swaps.swaps.is_empty() || started.is_some_and(|started| swaps.swaps_started != started)
    })
}

async fn balance_supply() {
    let _span = tracing::info_span!("BALANCE_SUPPLY").entered();
    let now = read_state(|s| s.env.now_nanos());
    // released on drop: every return below, and a trap after an await
    let Some(_guard) = JobGuard::new(Job::Balancer, now) else {
        info!("Supply balancer already running, exiting");
        return;
    };
    end_abandoned_swaps();
    if swap_overlaps(None) {
        info!("A swap is active, skipping this run");
        return;
    }
    // The reservations are read before the gold and the supply. A settlement that lifts one
    // during the reads then leaves its NFT out of the gold whether or not the supply read saw
    // its mint, so it can only make this run mint less.
    let (swap_configs, started, reserved, must_hold) = read_state(|s| {
        (
            s.data.swap_configs.clone(),
            s.data.swap_system.swaps_started,
            s.data.swap_system.reserved_nfts(),
            s.data.swap_system.nfts_that_must_be_held(),
        )
    });
    info!("Balancing GLDT supply...");

    let owned_nfts_batch = match swap_configs
        .collect_nfts(ic_cdk::api::canister_self())
        .await
    {
        Ok(batch) => batch,
        Err(err) => {
            error!("Failed to fetch NFTs owned by canister: {:?}", err);
            return;
        }
    };
    info!(
        "Collected owned NFTs batch: {} canisters",
        owned_nfts_batch.grouped.len()
    );
    let reserved_gone = reserved_not_held(&must_hold, &owned_nfts_batch, &swap_configs);
    // the reserved NFTs back no GLDT
    let owned_nfts_batch = owned_nfts_batch.filter(&reserved);

    let expected_amounts: HashMap<Principal, Nat> =
        match owned_nfts_batch.calculate_token_equivalent() {
            Ok(amounts) => amounts,
            Err(err) => {
                error!("Failed to calculate expected token amounts: {:?}", err);
                return;
            }
        };

    let s1 = bridge_reads();
    let real_supplies: Vec<(Principal, Nat)> = join_all(expected_amounts.keys().cloned().map(
        |ledger_principal| async move {
            match icrc1_total_supply(ledger_principal).await {
                Ok(supply) => {
                    info!(
                        "Fetched real supply for ledger {}: {}",
                        ledger_principal, supply
                    );
                    Some((ledger_principal, supply))
                }
                Err(err) => {
                    error!(
                        "Failed to fetch total supply for ledger {}: {:?}",
                        ledger_principal, err
                    );
                    None
                }
            }
        },
    ))
    .await
    .into_iter()
    .flatten()
    .collect();
    let s2 = bridge_reads();

    if swap_overlaps(Some(started)) {
        info!("A swap overlapped the reads, skipping this run");
        return;
    }
    if bridge_moved(&s1, &s2) {
        info!(
            ?s1,
            ?s2,
            "The bridge moved GLDT across the reads, skipping this run"
        );
        return;
    }

    if !reserved_gone.is_empty() {
        mutate_state(|s| {
            let now = s.env.now_nanos();
            // once a day: the balancer runs every 6 hours
            s.data.bridge.push_alert_unless_recent(
                now,
                Severity::Critical,
                format!(
                    "supply balancer: gldt_swap no longer holds NFTs that unsettled swaps still owe their users: {reserved_gone:?}"
                ),
                DAY_NANOS,
            );
        });
    }

    // the bridge counters belong to the GLDT ledger only
    let bridge_ledger = gldt_ledger(&swap_configs).ok();
    if bridge_ledger.is_none() && s1.counters > 0 {
        error!("GLDT is bridged out but the swap configs name no single GLDT ledger; skipping this run");
        return;
    }

    let mut mints = Vec::new();
    for (ledger, supply) in real_supplies {
        let Some(expected) = expected_amounts.get(&ledger) else {
            error!(
                "Skipping mint for ledger {}: expected amount not calculated",
                ledger
            );
            continue;
        };
        let target = if Some(ledger) == bridge_ledger {
            balancer_target(expected, s1.counters, s2.counters)
        } else {
            expected.clone()
        };
        let ceiling = mint_ceiling(&swap_configs, ledger);
        let no_gap = Nat::from(0u8);
        let gap = read_state(|s| s.data.supply_gaps.get(&ledger).cloned())
            .unwrap_or_else(|| no_gap.clone());
        let (action, new_gap) = balancer_action(&target, &supply, &ceiling, &gap);
        if new_gap != gap {
            info!(%ledger, from = %gap, to = %new_gap, "supply balancer: known gap moved");
            mutate_state(|s| {
                if new_gap == no_gap {
                    s.data.supply_gaps.remove(&ledger);
                } else {
                    s.data.supply_gaps.insert(ledger, new_gap.clone());
                }
            });
        }
        match action {
            BalancerAction::Nothing => {
                info!("Ledger {} has sufficient supply, skipping mint", ledger);
            }
            BalancerAction::Absorb { shortfall, jump } => {
                error!(
                    "Ledger {} is {} below its target, up {} past its known gap, not below half the ceiling {}; minting nothing",
                    ledger, shortfall, jump, ceiling
                );
                mutate_state(|s| {
                    let now = s.env.now_nanos();
                    s.data.bridge.push_alert(
                        now,
                        Severity::Critical,
                        format!(
                            "supply balancer: ledger {ledger} is {shortfall} e8s below its target (gold {expected}, supply {supply}), up {jump} e8s past its known gap, not fee dust; minted nothing. Find what moved: an NFT held with no GLDT out for it, or GLDT sent to the minting account. The shortfall is now the known gap, and only fee dust past it is minted"
                        ),
                    );
                });
            }
            BalancerAction::Mint(amount) => {
                info!(
                    "Ledger {} needs minting: target {}, real {}, minting {}",
                    ledger, target, supply, amount
                );
                mints.push(mint_to_fee_account(ledger, amount));
            }
        }
    }
    join_all(mints).await;
    info!("GLDT supply balancer finished");
}

async fn mint_to_fee_account(ledger_canister_id: Principal, amount: Nat) {
    let _span = tracing::info_span!("MINT_TO_FEE_ACCOUNT").entered();

    let this_canister_id = read_state(|s| s.env.canister_id());
    // FIXME: think on the memo, I would rather make random nonce
    let memo_str = format!("AUTO_BALANCE {:?}", ic_cdk::api::time());

    let args = TransferArg {
        from_subaccount: None,
        to: Account {
            owner: this_canister_id,
            subaccount: Some(GLDT_LEDGER_FEE_ACCOUNT),
        },
        amount: amount.clone(),
        fee: None,
        created_at_time: Some(timestamp_nanos()),
        memo: Some(Memo::from(memo_str.to_bytes().to_vec())),
    };

    info!(
        "Minting {} tokens to fee account on ledger {}",
        amount, ledger_canister_id
    );

    match icrc1_transfer(ledger_canister_id, &args).await {
        Ok(res) => match res {
            Ok(_) => {
                info!(
                    "Successfully minted {} tokens to fee account on ledger {}",
                    amount, ledger_canister_id
                );
            }
            Err(e) => {
                error!(
                    "Mint failed for ledger {}: {:?}, amount: {}",
                    ledger_canister_id, e, amount
                );
            }
        },
        Err(e) => {
            error!(
                "Mint call failed for ledger {}: {:?}, amount: {}",
                ledger_canister_id, e, amount
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GLDT: u64 = 100_000_000;

    fn gldt(n: u64) -> Nat {
        Nat::from(n * GLDT)
    }

    #[test]
    fn target_subtracts_larger_counter_read() {
        let expected = gldt(1000);
        let (s1, s2) = (u128::from(100 * GLDT), u128::from(150 * GLDT));
        assert_eq!(balancer_target(&expected, s1, s2), gldt(850));
        assert_eq!(balancer_target(&expected, s2, s1), gldt(850));
        // nothing bridged: the target is the gold
        assert_eq!(balancer_target(&expected, 0, 0), expected);
        // never below zero
        assert_eq!(balancer_target(&gldt(1), u128::MAX, 0), Nat::from(0u8));
        assert_eq!(
            balancer_target(&gldt(1), u128::from(GLDT), 0),
            Nat::from(0u8)
        );
    }

    use gldt_swap_common::swap_canister_config::{
        CustomFractionalizationConfig, FractionalizationConfig, GeneralFractionalizationConfig,
        SwapCanisterConfig,
    };
    use std::collections::BTreeMap;

    fn ledger() -> Principal {
        Principal::from_text("6c7su-kiaaa-aaaar-qaira-cai").unwrap()
    }

    fn general(canister: &str, division: u64, ledger_id: Principal) -> SwapCanisterConfig {
        SwapCanisterConfig {
            icrc7_canister_id: Principal::from_text(canister).unwrap(),
            fractionalization_config: FractionalizationConfig::General(
                GeneralFractionalizationConfig {
                    division,
                    swap_fee: Nat::from(90_000_000u64),
                    ledger_id,
                },
            ),
        }
    }

    /// The swap configs on mainnet on 2026-12-08: 1 g, 10 g, 100 g and 1 kg NFTs, all on GLDT.
    fn mainnet_configs() -> SwapConfigs {
        SwapConfigs::from_vec(vec![
            general("7i7jl-6qaaa-aaaam-abjma-cai", 10_000_000_000_000, ledger()),
            general("io7gn-vyaaa-aaaak-qcbiq-cai", 10_000_000_000, ledger()),
            general("sy3ra-iqaaa-aaaao-aixda-cai", 100_000_000_000, ledger()),
            general("zhfjc-liaaa-aaaal-acgja-cai", 1_000_000_000_000, ledger()),
        ])
    }

    #[test]
    fn the_ceiling_is_the_smallest_nft_at_most_100_gldt() {
        // mainnet: 1 g
        assert_eq!(mint_ceiling(&mainnet_configs(), ledger()), gldt(100));
        // only 1 kg NFTs: the 100 GLDT bound
        let kilo = SwapConfigs::from_vec(vec![general(
            "7i7jl-6qaaa-aaaam-abjma-cai",
            10_000_000_000_000,
            ledger(),
        )]);
        assert_eq!(mint_ceiling(&kilo, ledger()), gldt(100));
        // a custom config's smallest NFT counts too
        let custom = SwapConfigs::from_vec(vec![SwapCanisterConfig {
            icrc7_canister_id: Principal::from_slice(&[1; 10]),
            fractionalization_config: FractionalizationConfig::Custom(
                CustomFractionalizationConfig {
                    per_token_config: BTreeMap::from([
                        (
                            Nat::from(1u8),
                            GeneralFractionalizationConfig {
                                division: 4 * GLDT,
                                swap_fee: Nat::from(0u8),
                                ledger_id: ledger(),
                            },
                        ),
                        (
                            Nat::from(2u8),
                            GeneralFractionalizationConfig {
                                division: GLDT,
                                swap_fee: Nat::from(0u8),
                                ledger_id: Principal::from_slice(&[9; 10]),
                            },
                        ),
                    ]),
                },
            ),
        }]);
        assert_eq!(mint_ceiling(&custom, ledger()), gldt(4));
        // no NFT on the ledger: the 100 GLDT bound
        assert_eq!(
            mint_ceiling(&mainnet_configs(), Principal::from_slice(&[9; 10])),
            gldt(100)
        );
        // an NFT valued at 0 issues nothing and does not make the ceiling 0
        let mut with_worthless = mainnet_configs();
        with_worthless.configs.push(SwapCanisterConfig {
            icrc7_canister_id: Principal::from_slice(&[3; 10]),
            fractionalization_config: FractionalizationConfig::General(
                GeneralFractionalizationConfig {
                    division: 0,
                    swap_fee: Nat::from(0u8),
                    ledger_id: ledger(),
                },
            ),
        });
        assert_eq!(mint_ceiling(&with_worthless, ledger()), gldt(100));
    }

    fn zero() -> Nat {
        Nat::from(0u8)
    }

    #[test]
    fn a_shortfall_below_the_ceiling_is_minted_in_full() {
        let ceiling = gldt(100);
        // the largest refill so far, 26.2 GLDT
        let refill = Nat::from(2_620_000_000u64);
        assert_eq!(
            balancer_action(
                &gldt(1000),
                &(gldt(1000) - refill.clone()),
                &ceiling,
                &zero()
            ),
            (BalancerAction::Mint(refill), zero())
        );
        assert_eq!(
            balancer_action(
                &gldt(1000),
                &(gldt(1000) - Nat::from(1u8)),
                &ceiling,
                &zero()
            ),
            (BalancerAction::Mint(Nat::from(1u8)), zero())
        );
        // up to half the smallest NFT
        assert_eq!(
            balancer_action(
                &gldt(1000),
                &(gldt(950) + Nat::from(1u8)),
                &ceiling,
                &zero()
            ),
            (BalancerAction::Mint(gldt(50) - Nat::from(1u8)), zero())
        );
    }

    #[test]
    fn a_jump_of_an_nft_or_more_is_never_minted_and_becomes_the_known_gap() {
        let ceiling = gldt(100);
        // a 1 g NFT whose GLDT is not out: the M.1 case the old cap of 100 GLDT minted in full
        assert_eq!(
            balancer_action(&gldt(1000), &gldt(900), &ceiling, &zero()),
            (
                BalancerAction::Absorb {
                    shortfall: gldt(100),
                    jump: gldt(100)
                },
                gldt(100)
            )
        );
        // with fee dust on top
        let dusty = gldt(100) + Nat::from(10_000_000u64);
        assert_eq!(
            balancer_action(
                &gldt(1000),
                &(gldt(1000) - dusty.clone()),
                &ceiling,
                &zero()
            ),
            (
                BalancerAction::Absorb {
                    shortfall: dusty.clone(),
                    jump: dusty.clone()
                },
                dusty
            )
        );
        // the next run: the gap is known, nothing to mint and no new alert
        assert_eq!(
            balancer_action(&gldt(1000), &gldt(900), &ceiling, &gldt(100)),
            (BalancerAction::Nothing, gldt(100))
        );
        // fee dust past the gap is minted again
        assert_eq!(
            balancer_action(
                &gldt(1000),
                &(gldt(900) - Nat::from(5u8)),
                &ceiling,
                &gldt(100)
            ),
            (BalancerAction::Mint(Nat::from(5u8)), gldt(100))
        );
        // another NFT on top: one more alert, the gap grows
        assert_eq!(
            balancer_action(&gldt(1000), &gldt(800), &ceiling, &gldt(100)),
            (
                BalancerAction::Absorb {
                    shortfall: gldt(200),
                    jump: gldt(100)
                },
                gldt(200)
            )
        );
    }

    #[test]
    fn half_an_nft_past_the_gap_is_not_fee_dust() {
        let ceiling = gldt(100);
        assert!(matches!(
            balancer_action(&gldt(1000), &gldt(950), &ceiling, &zero()).0,
            BalancerAction::Absorb { .. }
        ));
    }

    #[test]
    fn the_known_gap_drops_by_half_an_nft_or_more() {
        let ceiling = gldt(100);
        // the stuck swap is settled while a little fee dust built up: the gap follows
        assert_eq!(
            balancer_action(
                &gldt(1000),
                &(gldt(1000) - Nat::from(3u8)),
                &ceiling,
                &gldt(100)
            ),
            (BalancerAction::Nothing, Nat::from(3u8))
        );
        assert_eq!(
            balancer_action(&gldt(1000), &gldt(1000), &ceiling, &gldt(100)),
            (BalancerAction::Nothing, zero())
        );
        // a smaller dip, as a read during a transfer makes, leaves the gap
        assert_eq!(
            balancer_action(&gldt(1000), &gldt(930), &ceiling, &gldt(100)),
            (BalancerAction::Nothing, gldt(100))
        );
    }

    /// What a gap holds never comes out in small mints when each dip in the reads comes back
    /// whole, as a settlement's does: any amount minted is fee dust past the gap, and the gap
    /// moves only by half the ceiling or more. A caller who could raise the reads step by step
    /// could get it minted; that is why a run skips when the bridge moves ([`bridge_moved`]).
    #[test]
    fn a_gap_is_never_minted_in_pieces() {
        let ceiling = gldt(100);
        let target = gldt(1000);
        // a 1 g NFT is stuck; the true shortfall is 100 GLDT. Reads during transfers dip by
        // any amount, then come back.
        let true_supply = gldt(900);
        let mut gap = zero();
        let mut minted = zero();
        for dip in [0u64, 50, 49, 99, 100, 150, 30, 0, 120, 0, 1, 0, 51, 0] {
            for supply in [
                true_supply.clone() + minted.clone() + gldt(dip),
                true_supply.clone() + minted.clone(),
            ] {
                let (action, new_gap) = balancer_action(&target, &supply, &ceiling, &gap);
                if let BalancerAction::Mint(amount) = action {
                    minted += amount;
                }
                gap = new_gap;
            }
        }
        assert_eq!(minted, zero(), "nothing of the stuck NFT was minted");
        assert_eq!(gap, gldt(100));
    }

    /// `bridge_to_evm` raises `out_pending` before its burn, even one the ledger refuses: a run
    /// that reads the bridge while a call is in flight, or across one, skips.
    #[test]
    fn a_run_skips_when_the_bridge_moves_across_its_reads() {
        let quiet = BridgeReads {
            counters: 150 * u128::from(GLDT),
            next_out_id: 7,
            busy: false,
        };
        assert!(!bridge_moved(&quiet, &quiet));
        let busy = BridgeReads {
            busy: true,
            ..quiet
        };
        assert!(bridge_moved(&busy, &quiet));
        assert!(bridge_moved(&quiet, &busy));
        // a refused burn that started and ended between the reads
        let next = BridgeReads {
            next_out_id: 8,
            ..quiet
        };
        assert!(bridge_moved(&quiet, &next));
        // an inbound mint whose reply came back between the reads
        let minted = BridgeReads {
            counters: 140 * u128::from(GLDT),
            ..quiet
        };
        assert!(bridge_moved(&quiet, &minted));
    }

    #[test]
    fn no_mint_when_supply_at_or_above_target() {
        let ceiling = gldt(100);
        for (target, supply) in [
            (gldt(1000), gldt(1000)),
            (gldt(1000), gldt(1001)),
            (zero(), zero()),
            // bridged GLDT is not minted again: 850 expected on ICP, 850 there
            (
                balancer_target(&gldt(1000), u128::from(150 * GLDT), 0),
                gldt(850),
            ),
        ] {
            assert_eq!(
                balancer_action(&target, &supply, &ceiling, &zero()),
                (BalancerAction::Nothing, zero())
            );
        }
    }

    /// A 1 g NFT came in and its mint failed. Counted as gold, it reads as a 100 GLDT shortfall;
    /// reserved, it is left out and the gold matches the supply.
    #[test]
    fn a_reserved_nft_is_left_out_of_the_gold() {
        let configs = mainnet_configs();
        let gram = Principal::from_text("io7gn-vyaaa-aaaak-qcbiq-cai").unwrap();
        let nft = |id: u64| Nft {
            id: Nat::from(id),
            canister_id: gram,
        };
        let flat = |batch: &GroupedNftsByCanister| -> Vec<Nft> {
            batch
                .grouped
                .iter()
                .flat_map(|(canister_id, ids)| {
                    ids.iter().map(|id| Nft {
                        canister_id: *canister_id,
                        id: id.clone(),
                    })
                })
                .collect()
        };
        // the canister holds three 1 g NFTs; the supply backs two
        let owned = GroupedNftsByCanister::from_nfts(vec![nft(1), nft(2), nft(3)]);
        let supply = gldt(200);
        let ceiling = mint_ceiling(&configs, ledger());

        let all = configs.token_equivalent(&flat(&owned)).unwrap();
        assert!(matches!(
            balancer_action(&all[&ledger()], &supply, &ceiling, &Nat::from(0u8)).0,
            BalancerAction::Absorb { .. }
        ));

        let reserved = BTreeSet::from([nft(3)]);
        assert!(reserved_not_held(&reserved, &owned, &configs).is_empty());
        let backing = configs
            .token_equivalent(&flat(&owned.filter(&reserved)))
            .unwrap();
        assert_eq!(
            balancer_action(&backing[&ledger()], &supply, &ceiling, &Nat::from(0u8)).0,
            BalancerAction::Nothing
        );
    }

    #[test]
    fn a_reserved_nft_no_longer_held_is_reported() {
        let configs = mainnet_configs();
        let gram = Principal::from_text("io7gn-vyaaa-aaaak-qcbiq-cai").unwrap();
        let nft = |id: u64| Nft {
            id: Nat::from(id),
            canister_id: gram,
        };
        let owned = GroupedNftsByCanister::from_nfts(vec![nft(1)]);
        // an NFT of a canister no config names is not the balancer's to report
        let other = Nft {
            id: Nat::from(1u8),
            canister_id: Principal::from_slice(&[7; 10]),
        };
        let reserved = BTreeSet::from([nft(1), nft(2), other]);
        assert_eq!(reserved_not_held(&reserved, &owned, &configs), vec![nft(2)]);
    }

    /// A swap left by a call that trapped (old, NFT not guarded) is ended before the balancer
    /// checks for active swaps; a swap whose call still runs (guarded) or that is new still
    /// holds it.
    #[test]
    fn swaps_left_by_trapped_calls_do_not_hold_the_balancer() {
        use crate::bridge::test_state::install;
        use crate::model::swap_configs::SwapConfigs;
        use crate::state::RuntimeState;
        use gldt_swap_common::swap::{SwapStatus, SwapType};
        use gldt_swap_common::swap_canister_config::{
            FractionalizationConfig, GeneralFractionalizationConfig, SwapCanisterConfig,
        };

        let nft_canister = Principal::from_slice(&[1; 10]);
        let configs = SwapConfigs::from_vec(vec![SwapCanisterConfig {
            icrc7_canister_id: nft_canister,
            fractionalization_config: FractionalizationConfig::General(
                GeneralFractionalizationConfig {
                    division: 100_000_000_000,
                    swap_fee: Nat::from(100_000_000u64),
                    ledger_id: Principal::from_slice(&[2; 10]),
                },
            ),
        }]);
        let nft = |id: u64| gldt_swap_common::nft::Nft {
            id: Nat::from(id),
            canister_id: nft_canister,
        };
        let user = Principal::from_slice(&[3; 29]);
        let mut state = RuntimeState::default();
        let swaps = state
            .data
            .swap_system
            .create_swaps_batch(
                SwapType::Reverse,
                user,
                vec![nft(1), nft(2), nft(3)],
                &configs,
            )
            .unwrap();
        let id_of = |n: u64| {
            swaps
                .iter()
                .find(|(_, swap)| swap.nft == nft(n))
                .map(|(id, _)| id.clone())
                .unwrap()
        };
        let (abandoned, running, new) = (id_of(1), id_of(2), id_of(3));
        // as on mainnet: reverse swaps stuck at BurnFailed by a call that ended long ago
        for id in [&abandoned, &running] {
            let swap = state.data.swap_system.swaps.get_mut(id).unwrap();
            swap.created_at = 0;
            swap.status = SwapStatus::BurnFailed("InsufficientAllowance".to_string());
        }
        state.data.nft_guards.insert(nft(2));
        install(state);

        end_abandoned_swaps();
        read_state(|s| {
            let system = &s.data.swap_system;
            assert!(system.failed_swaps.contains_key(&abandoned));
            assert!(system.swaps.contains_key(&running));
            assert!(system.swaps.contains_key(&new));
        });
        assert!(swap_overlaps(None));

        // the guarded call ends, the new swap completes: nothing holds the balancer any more
        mutate_state(|s| {
            s.data.nft_guards.clear();
            s.data.swap_system.swaps.get_mut(&new).unwrap().created_at = 0;
        });
        end_abandoned_swaps();
        assert!(!swap_overlaps(None));
        read_state(|s| assert_eq!(s.data.swap_system.failed_swaps.len(), 3));
    }
}

use crate::model::settlement::Settlement;
use crate::model::swap_configs::SwapConfigs;
use bity_ic_canister_time::timestamp_millis;
use candid::{Nat, Principal};
use gldt_swap_common::nft::Nft;
use gldt_swap_common::swap::{SwapIndex, SwapInfo, SwapStatus, SwapType};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::mem::discriminant;
use types::TimestampMillis;

#[derive(Serialize, Deserialize)]
pub struct SwapSystem {
    pub swaps: HashMap<SwapIndex, SwapInfo>,
    pub failed_swaps: HashMap<SwapIndex, SwapInfo>,
    pub latest_timestamp: TimestampMillis,
    pub last_index: SwapIndex,
    /// Every swap ever inserted. The supply balancer skips a run when it changes across the
    /// run's reads.
    #[serde(default)]
    pub swaps_started: u64,
    /// The settlement of each failed swap that is being settled: its refund timestamp, its
    /// attempts, and whether it waits for an SNS resolution. An entry goes when the swap is
    /// settled. See [`crate::model::settlement`].
    #[serde(default)]
    pub settlements: BTreeMap<SwapIndex, Settlement>,
    /// Whether the statuses written before the settlement existed are read the way it reads
    /// them ([`Self::migrate_legacy_statuses`]). False only in state from 2.1.2 and earlier,
    /// which has no such field; a new canister starts with it set.
    #[serde(default)]
    pub legacy_statuses_migrated: bool,
}

impl Default for SwapSystem {
    fn default() -> Self {
        let now = timestamp_millis();
        Self {
            swaps: HashMap::new(),
            failed_swaps: HashMap::new(),
            latest_timestamp: now,
            last_index: Nat::from(0_u64),
            swaps_started: 0,
            settlements: BTreeMap::new(),
            legacy_statuses_migrated: true,
        }
    }
}

impl SwapSystem {
    pub fn create_swap(
        &mut self,
        swap_type: SwapType,
        user: Principal,
        nft: &Nft,
        swap_configs: &SwapConfigs,
    ) -> Result<SwapIndex, gldt_swap_common::general_error::GeneralError> {
        // Generate new index
        let index = self.get_new_index();

        // Get token equivalent for this NFT
        let nft_token_equivalent = swap_configs.get_nft_equivalent(nft)?;

        // Build SwapInfo
        let swap_info = SwapInfo::new(
            index.clone(),
            swap_type,
            user.into(),
            nft.clone(),
            nft_token_equivalent,
        );

        // Insert it immediately
        self.insert_swap(index.clone(), swap_info);

        Ok(index)
    }

    pub fn create_swaps_batch<I>(
        &mut self,
        swap_type: SwapType,
        user: Principal,
        nfts: I,
        swap_configs: &SwapConfigs,
    ) -> Result<HashMap<SwapIndex, SwapInfo>, gldt_swap_common::general_error::GeneralError>
    where
        I: IntoIterator<Item = Nft>,
    {
        // every value first: an NFT the configs do not value creates no swap at all, so none
        // is left behind holding its NFT
        let valued = nfts
            .into_iter()
            .map(|nft| swap_configs.get_nft_equivalent(&nft).map(|eq| (nft, eq)))
            .collect::<Result<Vec<_>, _>>()?;
        let mut results = HashMap::with_capacity(valued.len());

        for (nft, eq) in valued {
            let index = self.get_new_index();

            let swap_info = SwapInfo::new(index.clone(), swap_type, user.into(), nft, eq);

            self.insert_swap(index.clone(), swap_info.clone());

            results.insert(index, swap_info);
        }

        self.latest_timestamp = timestamp_millis();

        Ok(results)
    }

    pub fn get_new_index(&self) -> SwapIndex {
        self.last_index.clone()
    }

    /// The one place a new swap is inserted.
    pub fn insert_swap(&mut self, swap_id: SwapIndex, info: SwapInfo) {
        self.latest_timestamp = timestamp_millis();
        self.swaps.insert(swap_id.clone(), info.clone());
        self.last_index += SwapIndex::from(1u64);
        self.swaps_started = self.swaps_started.wrapping_add(1);
    }

    pub fn get_swap(&self, swap_id: &SwapIndex) -> Option<&SwapInfo> {
        self.swaps.get(swap_id)
    }

    pub fn get_active_swap_by_ids(&self, ids: &HashSet<SwapIndex>) -> HashMap<SwapIndex, SwapInfo> {
        self.swaps
            .iter()
            .filter(|(index, _)| ids.contains(*index))
            .map(|(index, swap_info)| (index.clone(), swap_info.clone()))
            .collect()
    }

    pub fn get_failed_swap_by_ids(&self, ids: &HashSet<SwapIndex>) -> HashMap<SwapIndex, SwapInfo> {
        self.failed_swaps
            .iter()
            .filter(|(index, _)| ids.contains(*index))
            .map(|(index, swap_info)| (index.clone(), swap_info.clone()))
            .collect()
    }

    pub fn get_mut_swap(&mut self, swap_id: &SwapIndex) -> Option<&mut SwapInfo> {
        self.swaps.get_mut(swap_id)
    }

    pub fn get_all_swaps(&self) -> HashMap<SwapIndex, SwapInfo> {
        self.swaps.clone()
    }

    pub fn get_failed_swaps(&self) -> HashMap<SwapIndex, SwapInfo> {
        self.failed_swaps.clone()
    }

    pub fn get_active_swaps_by_user_principal(
        &self,
        user_principal: Principal,
    ) -> HashMap<SwapIndex, SwapInfo> {
        self.swaps
            .iter()
            .filter(|(_, swap_info)| swap_info.user_account.owner == user_principal)
            .map(|(swap_id, swap_info)| (swap_id.clone(), swap_info.clone()))
            .collect()
    }

    pub fn get_failed_swaps_by_user_principal(
        &self,
        user_principal: Principal,
    ) -> HashMap<SwapIndex, SwapInfo> {
        self.failed_swaps
            .iter()
            .filter(|(_, swap_info)| swap_info.user_account.owner == user_principal)
            .map(|(swap_id, swap_info)| (swap_id.clone(), swap_info.clone()))
            .collect()
    }

    pub fn update_swaps_statuses(&mut self, swap_ids: &[SwapIndex], new_status: SwapStatus) {
        for swap_id in swap_ids {
            if let Some(swap) = self.get_mut_swap(swap_id) {
                // Attempt to update, ignore errors
                let _ = swap.update_status(new_status.clone());
            }
        }
    }

    pub fn update_swaps_status(&mut self, swap_id: &SwapIndex, new_status: SwapStatus) {
        if let Some(swap) = self.get_mut_swap(swap_id) {
            let _ = swap.update_status(new_status.clone());
        }
    }

    pub fn filter_swaps_to_reimburse(&self, ids: &[SwapIndex]) -> HashMap<SwapIndex, SwapInfo> {
        self.filter_swaps_by(ids, |status| {
            matches!(
                status,
                SwapStatus::NftTransferFailed(_) | SwapStatus::MintFailed(_)
            )
        })
    }

    pub fn filter_completed_swaps(&self, ids: &[SwapIndex]) -> HashMap<SwapIndex, SwapInfo> {
        self.filter_swaps_by(ids, |status| matches!(status, SwapStatus::Complete))
    }

    pub fn filter_swaps_by<F>(
        &self,
        ids: &[SwapIndex],
        predicate: F,
    ) -> HashMap<SwapIndex, SwapInfo>
    where
        F: Fn(&SwapStatus) -> bool,
    {
        ids.iter()
            .filter_map(|id| {
                self.swaps.get(id).and_then(|s| {
                    if predicate(&s.status) {
                        Some((id.clone(), s.clone()))
                    } else {
                        None
                    }
                })
            })
            .collect()
    }

    pub fn remove_swap(&mut self, swap_id: &SwapIndex) -> Option<SwapInfo> {
        self.latest_timestamp = timestamp_millis();
        self.swaps.remove(swap_id)
    }

    /// Ends the swaps of one call, `swap_ids`: each leaves the active swaps, removed when
    /// `Complete` and moved to `failed_swaps` in any other status. Swaps of other calls stay
    /// active, except those older than
    /// [`gldt_swap_common::swap::STALE_SWAP_TIME_THRESHOLD_MINUTES`] whose NFT is not in
    /// `guarded`: a call holds its NFTs' guards until it ends, also when it traps after an
    /// await, so such a swap was left behind by a call that trapped, and it is ended the same
    /// way. A call still running keeps its swaps however long it takes.
    pub fn finalize_call_swaps(&mut self, swap_ids: &[SwapIndex], guarded: &BTreeSet<Nft>) {
        self.latest_timestamp = timestamp_millis();

        let stale: Vec<SwapIndex> = self
            .swaps
            .iter()
            .filter(|(_, swap)| swap.is_swap_over_time_threshold() && !guarded.contains(&swap.nft))
            .map(|(swap_id, _)| swap_id.clone())
            .collect();

        for swap_id in swap_ids.iter().chain(&stale) {
            if let Some(swap) = self.swaps.remove(swap_id) {
                // a swap that ended settled has nothing left to settle: the timestamps its call
                // stored for its mint, burn or refund go
                if !swap.reserves_nft() {
                    self.settlements.remove(swap_id);
                }
                if swap.status != SwapStatus::Complete {
                    self.failed_swaps.insert(swap_id.clone(), swap);
                }
            }
        }
    }

    /// The NFTs gldt_swap holds for ended swaps that are not settled, those whose
    /// [`SwapInfo::reserves_nft`] holds. They back no GLDT: the supply balancer leaves them out
    /// of the gold, and reverse swaps may not take them. An active swap's NFT is held by its
    /// call's NFT guard instead.
    pub fn reserved_nfts(&self) -> BTreeSet<Nft> {
        self.failed_swaps
            .values()
            .filter(|swap| swap.reserves_nft())
            .map(|swap| swap.nft.clone())
            .collect()
    }

    /// The reserved NFTs gldt_swap must still hold: those of failed swaps that never sent a
    /// call that could move their NFT away ([`SwapInfo::nft_must_be_held`]).
    pub fn nfts_that_must_be_held(&self) -> BTreeSet<Nft> {
        self.failed_swaps
            .values()
            .filter(|swap| swap.nft_must_be_held())
            .map(|swap| swap.nft.clone())
            .collect()
    }

    /// Once, on the upgrade from 2.1.2: a reverse swap there was `Burned` once its fee was
    /// taken, before the burn, and stayed `Burned` when the burn failed. The settlement reads
    /// `Burned` as burned and would refund it, so each such swap, active or failed, goes back
    /// to `Init`: its fee or burn was sent and the outcome is not known, which only an SNS
    /// resolution settles. Every other status meant then what it means now. Returns the swaps
    /// moved.
    pub fn migrate_legacy_statuses(&mut self) -> Vec<SwapIndex> {
        if self.legacy_statuses_migrated {
            return Vec::new();
        }
        self.legacy_statuses_migrated = true;
        let mut moved: Vec<SwapIndex> = self
            .swaps
            .values_mut()
            .chain(self.failed_swaps.values_mut())
            .filter(|swap| swap.swap_type == SwapType::Reverse && swap.status == SwapStatus::Burned)
            .map(|swap| {
                swap.status = SwapStatus::Init;
                swap.index.clone()
            })
            .collect();
        moved.sort();
        moved
    }

    /// The swaps the call that made `swap` made on the same ledger that are in the same status,
    /// `swap` included, active or failed, by index, and their total value in e8s. A call makes
    /// all its swaps at the same time, for one user, and sends one transfer per ledger for the
    /// swaps that reached that step, which a trap leaves in the same status; this finds them by
    /// user, type, ledger, creation time and status.
    pub fn swaps_of_call(&self, swap: &SwapInfo) -> (Vec<SwapIndex>, u128) {
        let mut indexes: Vec<SwapIndex> = self
            .swaps
            .values()
            .chain(self.failed_swaps.values())
            .filter(|other| {
                other.user_account == swap.user_account
                    && other.swap_type == swap.swap_type
                    && other.created_at == swap.created_at
                    && other.tokens_amount.ledger_id == swap.tokens_amount.ledger_id
                    && discriminant(&other.status) == discriminant(&swap.status)
            })
            .map(|other| other.index.clone())
            .collect();
        indexes.sort();
        indexes.dedup();
        let total = indexes
            .iter()
            .filter_map(|index| {
                self.swaps
                    .get(index)
                    .or_else(|| self.failed_swaps.get(index))
            })
            .map(|other| u128::from(other.tokens_amount.division))
            .sum();
        (indexes, total)
    }

    /// The swap `index`, active or failed.
    pub fn swap_mut_anywhere(&mut self, index: &SwapIndex) -> Option<&mut SwapInfo> {
        match self.swaps.get_mut(index) {
            Some(swap) => Some(swap),
            None => self.failed_swaps.get_mut(index),
        }
    }

    /// The NFTs no swap may take: those of active swaps, whose calls still run or trapped and
    /// are not swept yet, and the [reserved](Self::reserved_nfts) ones.
    pub fn nfts_in_use(&self) -> BTreeSet<Nft> {
        self.swaps
            .values()
            .map(|swap| swap.nft.clone())
            .chain(self.reserved_nfts())
            .collect()
    }

    pub fn swaps_by_status(&self, status: SwapStatus) -> Vec<SwapInfo> {
        self.swaps
            .values()
            .filter(|swap| swap.status == status)
            .cloned()
            .collect()
    }

    pub fn bump_timestamp(&mut self) {
        self.latest_timestamp = timestamp_millis();
    }

    pub fn get_stuck_swaps(&self) -> Vec<(SwapIndex, SwapInfo)> {
        self.swaps
            .clone()
            .into_iter()
            .filter(|(_, swap_info)| swap_info.is_swap_over_time_threshold())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::swap_configs::SwapConfigs;
    use gldt_swap_common::swap_canister_config::{
        FractionalizationConfig, GeneralFractionalizationConfig, SwapCanisterConfig,
    };
    use types::TimestampMillis;

    #[test]
    fn swaps_started_counts_every_inserted_swap() {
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
        let nft = |id: u64| Nft {
            id: Nat::from(id),
            canister_id: nft_canister,
        };
        let user = Principal::from_slice(&[3; 29]);
        let mut system = SwapSystem::default();
        assert_eq!(system.swaps_started, 0);
        system
            .create_swaps_batch(SwapType::Forward, user, vec![nft(1), nft(2)], &configs)
            .unwrap();
        assert_eq!(system.swaps_started, 2);
        system
            .create_swap(SwapType::Reverse, user, &nft(3), &configs)
            .unwrap();
        assert_eq!(system.swaps_started, 3);
        // finishing or removing swaps does not move it
        let all: Vec<SwapIndex> = system.swaps.keys().cloned().collect();
        system.finalize_call_swaps(&all, &BTreeSet::new());
        assert!(system.swaps.is_empty());
        assert_eq!(system.swaps_started, 3);
    }

    #[test]
    fn finalizing_a_call_leaves_other_calls_in_flight_and_sweeps_old_leftovers() {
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
        let nfts = |ids: &[u64]| -> Vec<Nft> {
            ids.iter()
                .map(|id| Nft {
                    id: Nat::from(*id),
                    canister_id: nft_canister,
                })
                .collect()
        };
        let user = Principal::from_slice(&[3; 29]);
        let mut system = SwapSystem::default();
        let ids = |swaps: HashMap<SwapIndex, SwapInfo>| -> Vec<SwapIndex> {
            let mut ids: Vec<_> = swaps.into_keys().collect();
            ids.sort();
            ids
        };

        // a call that trapped long ago left a swap behind, one `Complete` and one in flight
        let leftover = ids(system
            .create_swaps_batch(SwapType::Forward, user, nfts(&[1, 2]), &configs)
            .unwrap());
        for id in &leftover {
            system.swaps.get_mut(id).unwrap().created_at = 0;
        }
        let swap = system.swaps.get_mut(&leftover[0]).unwrap();
        swap.update_status(SwapStatus::NftTransferredFrom).unwrap();
        swap.update_status(SwapStatus::Minted).unwrap();
        swap.update_status(SwapStatus::Complete).unwrap();
        // call B is in flight
        let b = ids(system
            .create_swaps_batch(SwapType::Reverse, user, nfts(&[3, 4]), &configs)
            .unwrap());
        system.update_swaps_statuses(&b, SwapStatus::Burned);
        // call A: one swap complete, one whose NFT did not move
        let a = ids(system
            .create_swaps_batch(SwapType::Forward, user, nfts(&[5, 6]), &configs)
            .unwrap());
        system.update_swaps_status(&a[0], SwapStatus::NftTransferredFrom);
        system.update_swaps_status(&a[0], SwapStatus::Minted);
        system.update_swaps_status(&a[0], SwapStatus::Complete);
        system.update_swaps_status(&a[1], SwapStatus::NftTransferFromFailed("no".to_string()));

        system.finalize_call_swaps(&a, &BTreeSet::new());

        // B's swaps are still active, untouched
        let mut active: Vec<_> = system.swaps.keys().cloned().collect();
        active.sort();
        assert_eq!(active, b);
        assert!(b
            .iter()
            .all(|id| system.swaps[id].status == SwapStatus::Burned));
        // A's complete swap is gone, its failed one is in `failed_swaps` with its status
        assert!(!system.failed_swaps.contains_key(&a[0]));
        assert_eq!(
            system.failed_swaps[&a[1]].status,
            SwapStatus::NftTransferFromFailed("no".to_string())
        );
        // the old leftovers are swept: the complete one removed, the other failed
        assert!(!system.failed_swaps.contains_key(&leftover[0]));
        assert_eq!(system.failed_swaps[&leftover[1]].status, SwapStatus::Init);
        assert_eq!(system.failed_swaps.len(), 2);

        // B finalizes its own swaps later
        system.finalize_call_swaps(&b, &BTreeSet::new());
        assert!(system.swaps.is_empty());
        assert_eq!(system.failed_swaps.len(), 4);
    }

    #[test]
    fn a_slow_call_keeps_its_swaps_while_it_holds_their_nft_guards() {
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
        let nft = |id: u64| Nft {
            id: Nat::from(id),
            canister_id: nft_canister,
        };
        let user = Principal::from_slice(&[3; 29]);
        let mut system = SwapSystem::default();

        // call A started long ago and is still waiting on a canister: it holds its NFT's guard
        let slow: Vec<SwapIndex> = system
            .create_swaps_batch(SwapType::Forward, user, vec![nft(1)], &configs)
            .unwrap()
            .into_keys()
            .collect();
        system.swaps.get_mut(&slow[0]).unwrap().created_at = 0;
        system.update_swaps_status(&slow[0], SwapStatus::NftTransferredFrom);
        // call B ends
        let b: Vec<SwapIndex> = system
            .create_swaps_batch(SwapType::Forward, user, vec![nft(2)], &configs)
            .unwrap()
            .into_keys()
            .collect();
        system.finalize_call_swaps(&b, &BTreeSet::from([nft(1)]));

        // A's swap is still active, so A's later steps still find it
        assert_eq!(system.swaps.keys().cloned().collect::<Vec<_>>(), slow);
        assert_eq!(
            system.swaps[&slow[0]].status,
            SwapStatus::NftTransferredFrom
        );
        // once A's guard is gone, the old swap is a leftover and is swept
        system.finalize_call_swaps(&[], &BTreeSet::new());
        assert!(system.swaps.is_empty());
        assert!(system.failed_swaps.contains_key(&slow[0]));
    }

    #[test]
    fn reserved_nfts_are_those_of_ended_swaps_that_are_not_settled() {
        let nft_canister = Principal::from_slice(&[1; 10]);
        let configs = SwapConfigs::from_vec(vec![SwapCanisterConfig {
            icrc7_canister_id: nft_canister,
            fractionalization_config: FractionalizationConfig::General(
                GeneralFractionalizationConfig {
                    division: 10_000_000_000,
                    swap_fee: Nat::from(90_000_000u64),
                    ledger_id: Principal::from_slice(&[2; 10]),
                },
            ),
        }]);
        let nft = |id: u64| Nft {
            id: Nat::from(id),
            canister_id: nft_canister,
        };
        let user = Principal::from_slice(&[3; 29]);
        let mut system = SwapSystem::default();
        let mut swap = |swap_type: SwapType, id: u64, statuses: &[SwapStatus]| {
            let index = system
                .create_swap(swap_type, user, &nft(id), &configs)
                .unwrap();
            for status in statuses {
                system.update_swaps_status(&index, status.clone());
            }
            index
        };
        let e = || "e".to_string();
        use SwapStatus::*;
        let ended = vec![
            // the NFT came in, the mint failed: reserved
            swap(SwapType::Forward, 1, &[NftTransferredFrom, MintFailed(e())]),
            // the mint failed, the NFT was given back: settled
            swap(
                SwapType::Forward,
                2,
                &[NftTransferredFrom, MintFailed(e()), Reimbursed],
            ),
            // burned, the NFT was not sent: reserved
            swap(SwapType::Reverse, 3, &[Burned, NftTransferFailed(e())]),
            // the fee transfer failed, nothing moved
            swap(SwapType::Reverse, 4, &[BurnFailed(e())]),
            // completed
            swap(SwapType::Reverse, 6, &[Burned, NftTransferred, Complete]),
        ];
        let in_flight = swap(SwapType::Reverse, 5, &[Burned]);
        // what the calls stored for their mints, burns or refunds
        for index in ended.iter().chain([&in_flight]) {
            system.settlements.insert(
                index.clone(),
                Settlement {
                    burn_created_at: Some(1),
                    ..Settlement::default()
                },
            );
        }
        system.finalize_call_swaps(&ended, &BTreeSet::new());
        // a swap that ended settled has nothing left to settle; one in flight keeps its entry
        assert_eq!(
            system.settlements.keys().cloned().collect::<BTreeSet<_>>(),
            BTreeSet::from([ended[0].clone(), ended[2].clone(), in_flight.clone()])
        );

        // the swap still in flight is held by its call's guard, not reserved; no reverse swap
        // may take its NFT either
        assert_eq!(system.reserved_nfts(), BTreeSet::from([nft(1), nft(3)]));
        assert_eq!(
            system.nfts_in_use(),
            BTreeSet::from([nft(1), nft(3), nft(5)])
        );

        // it ends without its NFT sent: reserved too
        system.update_swaps_status(&in_flight, NftTransferFailed(e()));
        system.finalize_call_swaps(&[in_flight], &BTreeSet::new());
        assert_eq!(
            system.reserved_nfts(),
            BTreeSet::from([nft(1), nft(3), nft(5)])
        );
        assert_eq!(system.nfts_in_use(), system.reserved_nfts());
    }

    /// The failed swaps on mainnet on 2026-12-08: fifteen reverse swaps whose fee transfer
    /// failed, so nothing moved. None reserves its NFT: the upgrade that brings reservations
    /// in changes nothing for them.
    #[test]
    fn the_mainnet_failed_swaps_reserve_nothing() {
        let gram = Principal::from_text("io7gn-vyaaa-aaaak-qcbiq-cai").unwrap();
        let kilo = Principal::from_text("7i7jl-6qaaa-aaaam-abjma-cai").unwrap();
        let value = |canister: Principal| {
            if canister == gram {
                10_000_000_000
            } else {
                10_000_000_000_000
            }
        };
        let failed: [(u64, Principal, u64); 15] = [
            (38, gram, 36),
            (39, kilo, 2),
            (44, kilo, 2),
            (45, kilo, 2),
            (46, kilo, 4),
            (47, gram, 36),
            (48, kilo, 2),
            (49, gram, 36),
            (50, gram, 36),
            (51, gram, 36),
            (52, gram, 36),
            (53, kilo, 2),
            (54, gram, 36),
            (55, gram, 36),
            (56, gram, 36),
        ];
        let mut system = SwapSystem::default();
        for (index, canister_id, id) in failed {
            let mut swap = SwapInfo::new(
                Nat::from(index),
                SwapType::Reverse,
                Principal::from_slice(&[3; 29]).into(),
                Nft {
                    id: Nat::from(id),
                    canister_id,
                },
                GeneralFractionalizationConfig {
                    division: value(canister_id),
                    swap_fee: Nat::from(90_000_000u64),
                    ledger_id: Principal::from_text("6c7su-kiaaa-aaaar-qaira-cai").unwrap(),
                },
            );
            swap.update_status(SwapStatus::BurnFailed(
                "Token transfer failed: InsufficientAllowance { allowance: Nat(0) }".to_string(),
            ))
            .unwrap();
            system.failed_swaps.insert(Nat::from(index), swap);
        }
        assert_eq!(system.failed_swaps.len(), 15);
        assert!(system.reserved_nfts().is_empty());
    }

    /// `SwapSystem` as deployed before the counter.
    #[derive(Serialize)]
    struct SwapSystemBefore {
        swaps: HashMap<SwapIndex, SwapInfo>,
        failed_swaps: HashMap<SwapIndex, SwapInfo>,
        latest_timestamp: TimestampMillis,
        last_index: SwapIndex,
    }

    /// `SwapSystem` as deployed before the settlements.
    #[derive(Serialize)]
    struct SwapSystemWithCounter {
        swaps: HashMap<SwapIndex, SwapInfo>,
        failed_swaps: HashMap<SwapIndex, SwapInfo>,
        latest_timestamp: TimestampMillis,
        last_index: SwapIndex,
        swaps_started: u64,
    }

    #[test]
    fn swap_system_without_settlements_deserializes() {
        let old = SwapSystemWithCounter {
            swaps: HashMap::new(),
            failed_swaps: HashMap::new(),
            latest_timestamp: 9,
            last_index: Nat::from(57u8),
            swaps_started: 57,
        };
        let mut buf = Vec::new();
        bity_ic_serializer::serialize(&old, &mut buf).unwrap();
        let system: SwapSystem = bity_ic_serializer::deserialize(buf.as_slice()).unwrap();
        assert!(system.settlements.is_empty());
        assert!(
            !system.legacy_statuses_migrated,
            "state from 2.1.2 is migrated once"
        );
        assert!(
            SwapSystem::default().legacy_statuses_migrated,
            "a new canister has nothing to migrate"
        );
        assert_eq!(system.swaps_started, 57);
        assert_eq!(system.last_index, Nat::from(57u8));

        // and a settlement survives a round trip
        let mut system = system;
        system.settlements.insert(
            Nat::from(3u8),
            Settlement {
                refund_created_at: Some(7),
                refund_sent: true,
                failures: 2,
                last_attempt_at: Some(5),
                last_error: Some("e".to_string()),
                manual_check: None,
                mint_created_at: Some(11),
                burn_created_at: Some(13),
            },
        );
        let mut buf = Vec::new();
        bity_ic_serializer::serialize(&system, &mut buf).unwrap();
        let back: SwapSystem = bity_ic_serializer::deserialize(buf.as_slice()).unwrap();
        assert_eq!(back.settlements, system.settlements);
    }

    #[test]
    fn a_reverse_swap_burned_before_the_upgrade_goes_back_to_init_once() {
        let nft_canister = Principal::from_slice(&[1; 10]);
        let ledger = Principal::from_slice(&[2; 10]);
        let configs = SwapConfigs::from_vec(vec![SwapCanisterConfig {
            icrc7_canister_id: nft_canister,
            fractionalization_config: FractionalizationConfig::General(
                GeneralFractionalizationConfig {
                    division: 10_000_000_000,
                    swap_fee: Nat::from(90_000_000u64),
                    ledger_id: ledger,
                },
            ),
        }]);
        let nft = |id: u64| Nft {
            id: Nat::from(id),
            canister_id: nft_canister,
        };
        let user = Principal::from_slice(&[3; 29]);
        let mut system = SwapSystem {
            legacy_statuses_migrated: false,
            ..SwapSystem::default()
        };
        let mut swap = |swap_type: SwapType, id: u64, statuses: &[SwapStatus]| {
            let index = system
                .create_swap(swap_type, user, &nft(id), &configs)
                .unwrap();
            for status in statuses {
                system.update_swaps_status(&index, status.clone());
            }
            index
        };
        let e = || "e".to_string();
        // as 2.1.2 left them: the fee was taken and the burn failed or was never answered
        let failed_burned = swap(SwapType::Reverse, 1, &[SwapStatus::Burned]);
        let active_burned = swap(SwapType::Reverse, 2, &[SwapStatus::Burned]);
        let transfer_failed = swap(
            SwapType::Reverse,
            3,
            &[SwapStatus::Burned, SwapStatus::NftTransferFailed(e())],
        );
        let forward = swap(SwapType::Forward, 4, &[SwapStatus::NftTransferredFrom]);
        system.finalize_call_swaps(
            &[
                failed_burned.clone(),
                transfer_failed.clone(),
                forward.clone(),
            ],
            &BTreeSet::new(),
        );

        assert_eq!(
            system.migrate_legacy_statuses(),
            vec![failed_burned.clone(), active_burned.clone()]
        );
        assert_eq!(system.failed_swaps[&failed_burned].status, SwapStatus::Init);
        assert_eq!(system.swaps[&active_burned].status, SwapStatus::Init);
        assert!(matches!(
            system.failed_swaps[&transfer_failed].status,
            SwapStatus::NftTransferFailed(_)
        ));
        assert_eq!(
            system.failed_swaps[&forward].status,
            SwapStatus::NftTransferredFrom
        );

        // a swap `Burned` after the upgrade is burned: never moved again
        system.update_swaps_status(&active_burned, SwapStatus::Burned);
        assert!(system.migrate_legacy_statuses().is_empty());
        assert_eq!(system.swaps[&active_burned].status, SwapStatus::Burned);
    }

    #[test]
    fn the_swaps_of_a_call_share_its_user_type_ledger_time_and_status() {
        let ledger = Principal::from_slice(&[2; 10]);
        let user = Principal::from_slice(&[3; 29]);
        let mk = |index: u64, user: Principal, swap_type: SwapType, created_at: u64| SwapInfo {
            index: Nat::from(index),
            status: SwapStatus::Init,
            created_at,
            swap_type,
            user_account: user.into(),
            nft: Nft {
                id: Nat::from(index),
                canister_id: Principal::from_slice(&[1; 10]),
            },
            tokens_amount: GeneralFractionalizationConfig {
                division: 100 * index,
                swap_fee: Nat::from(0u8),
                ledger_id: ledger,
            },
        };
        let mut system = SwapSystem::default();
        for swap in [
            mk(1, user, SwapType::Forward, 5),
            mk(2, user, SwapType::Forward, 6),
            mk(3, Principal::from_slice(&[4; 29]), SwapType::Forward, 5),
            mk(4, user, SwapType::Reverse, 5),
        ] {
            system.failed_swaps.insert(swap.index.clone(), swap);
        }
        system
            .swaps
            .insert(Nat::from(5u8), mk(5, user, SwapType::Forward, 5));
        // the same call's swap in another status took no part in the same transfer
        let mut other_step = mk(6, user, SwapType::Forward, 5);
        other_step.status = SwapStatus::NftTransferFromFailed("e".to_string());
        system.failed_swaps.insert(Nat::from(6u8), other_step);
        let one = system.failed_swaps[&Nat::from(1u8)].clone();
        assert_eq!(
            system.swaps_of_call(&one),
            (vec![Nat::from(1u8), Nat::from(5u8)], 100 + 500)
        );
    }

    #[test]
    fn old_swap_system_without_counter_deserializes() {
        let old = SwapSystemBefore {
            swaps: HashMap::new(),
            failed_swaps: HashMap::new(),
            latest_timestamp: 9,
            last_index: Nat::from(41u8),
        };
        let mut buf = Vec::new();
        bity_ic_serializer::serialize(&old, &mut buf).unwrap();
        let system: SwapSystem = bity_ic_serializer::deserialize(buf.as_slice()).unwrap();
        assert_eq!(system.swaps_started, 0);
        assert_eq!(system.last_index, Nat::from(41u8));
        assert_eq!(system.latest_timestamp, 9);
    }
}

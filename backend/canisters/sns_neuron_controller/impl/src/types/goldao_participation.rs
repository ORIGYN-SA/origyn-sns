/*!
# Confirmation of participation on Gold DAO (Gold DAO SNS motion 428)

From the enforcement start set in Gold DAO's rewards canister (`iyehc`, sns_rewards 1.2.0
and later), a GOLDAO neuron keeps its full share of the weekly rewards only while it is
confirmed. A confirmation lasts until the end of the calendar quarter; one made in the
last 14 days of a quarter also covers the next quarter. After it expires, the neuron's
share falls from 100% to 0% over 28 days.

`confirm_participation` confirms every neuron on which the caller holds a permission, so
one call from the controller covers all ORIGYN neurons. The ORIGYN neurons follow the
neuron chosen by ORIGYN DAO (proposal 199), which is the "I chose the neuron I follow"
case of the motion. The daily job asks for the status of its neurons and confirms only
when a confirmation made now would last longer than the current one, which happens once
a quarter when the 14-day window opens.

The types below are the parts of Gold DAO's sns_rewards Candid interface that the
controller uses. Fields it doesn't read are left out, so new fields on their side don't
break decoding.
*/

use candid::CandidType;
use ic_cdk::call::Call;
use serde::{Deserialize, Serialize};
use sns_governance_canister::types::NeuronId;
use tracing::{error, info};
use types::{CanisterId, TimestampMillis};

pub mod confirm_participation {
    use super::*;

    pub type Response = Result<ConfirmParticipationSuccess, ConfirmParticipationError>;

    #[derive(CandidType, Deserialize, Debug, Clone, PartialEq, Eq)]
    pub struct ConfirmParticipationSuccess {
        pub neuron_ids: Vec<NeuronId>,
        pub confirmed_until: TimestampMillis,
    }

    #[derive(CandidType, Deserialize, Debug, Clone, PartialEq, Eq)]
    pub enum ConfirmParticipationError {
        AnonymousCaller,
        NotActive,
        RateLimited { retry_at: TimestampMillis },
        NoNeurons,
    }
}

pub mod get_participation_status {
    use super::*;

    /// Gold DAO accepts at most 500 neuron IDs per call.
    pub const MAX_NEURON_IDS: usize = 500;

    #[derive(CandidType, Deserialize, Debug, Clone)]
    pub struct Args {
        pub neuron_ids: Vec<NeuronId>,
    }

    #[derive(CandidType, Deserialize, Debug, Clone, PartialEq, Eq)]
    pub struct Response {
        pub enforcement_start: Option<TimestampMillis>,
        /// Until when a confirmation made now would be valid, `None` while confirmations
        /// are not open.
        pub confirmation_valid_until: Option<TimestampMillis>,
        pub neurons: Vec<NeuronParticipation>,
    }

    #[derive(CandidType, Deserialize, Debug, Clone, PartialEq, Eq)]
    pub struct NeuronParticipation {
        pub neuron_id: NeuronId,
        pub confirmed_until: Option<TimestampMillis>,
        /// Share of the neuron's maturity gain that counts towards rewards right now.
        pub reward_share_bps: u16,
        /// Whether the neuron met the conditions for rewards at Gold DAO's last daily
        /// update. A neuron that didn't earns nothing, confirmed or not.
        pub reward_eligible: bool,
    }
}

use get_participation_status::Response as ParticipationStatus;

/// 100% in basis points.
const FULL_SHARE_BPS: u16 = 10_000;

/// Calls `get_participation_status` on Gold DAO's rewards canister. The calls in this
/// module wait at most 300 seconds, so they can't hold up an upgrade of the controller.
/// Both are safe to repeat: a timeout is reported and the next daily run checks again.
pub async fn get_participation_status(
    rewards_canister_id: CanisterId,
    neuron_ids: Vec<NeuronId>,
) -> Result<ParticipationStatus, String> {
    Call::bounded_wait(rewards_canister_id, "get_participation_status")
        .with_arg(get_participation_status::Args { neuron_ids })
        .await
        .map_err(|err| err.to_string())?
        .candid()
        .map_err(|err| err.to_string())
}

/// Calls `confirm_participation` on Gold DAO's rewards canister, which takes no argument.
pub async fn confirm_participation(
    rewards_canister_id: CanisterId,
) -> Result<confirm_participation::Response, String> {
    Call::bounded_wait(rewards_canister_id, "confirm_participation")
        .await
        .map_err(|err| err.to_string())?
        .candid()
        .map_err(|err| err.to_string())
}

/// The two calls the daily check makes to Gold DAO's rewards canister. The job uses
/// [`GoldDaoRewards`]; the tests use a fake to reach the failures.
pub(crate) trait RewardsCanister {
    async fn get_participation_status(
        &self,
        neuron_ids: Vec<NeuronId>,
    ) -> Result<ParticipationStatus, String>;

    async fn confirm_participation(&self) -> Result<confirm_participation::Response, String>;
}

/// Gold DAO's rewards canister, called with bounded-wait calls.
pub(crate) struct GoldDaoRewards(pub CanisterId);

impl RewardsCanister for GoldDaoRewards {
    async fn get_participation_status(
        &self,
        neuron_ids: Vec<NeuronId>,
    ) -> Result<ParticipationStatus, String> {
        get_participation_status(self.0, neuron_ids).await
    }

    async fn confirm_participation(&self) -> Result<confirm_participation::Response, String> {
        confirm_participation(self.0).await
    }
}

/// Outcome of the daily participation check, kept for the metrics.
#[derive(CandidType, Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct ParticipationCheck {
    pub timestamp: TimestampMillis,
    /// Gold DAO's enforcement start. `None` while it is not set, or while the rewards
    /// canister doesn't support confirmations yet (see `error`).
    pub enforcement_start: Option<TimestampMillis>,
    pub neurons_checked: u32,
    /// Neurons confirmed by the call made in this run, 0 when no call was needed.
    pub neurons_confirmed: u32,
    /// Earliest end of confirmation over the reward-eligible neurons after this run.
    pub earliest_confirmed_until: Option<TimestampMillis>,
    /// Lowest share of the maturity gain counted towards rewards over the
    /// reward-eligible neurons, in basis points (10_000 is 100%).
    pub lowest_reward_share_bps: Option<u16>,
    /// Reward-eligible neurons (hex IDs) that a confirmation made now would still
    /// extend. Empty after a successful run.
    pub unconfirmed_neuron_ids: Vec<String>,
    pub error: Option<String>,
}

/// Returns the reward-eligible neurons that a confirmation made now would extend: those
/// never confirmed and those whose confirmation ends before `confirmation_valid_until`.
/// Empty while Gold DAO has no enforcement start.
pub fn neurons_to_confirm(status: &ParticipationStatus) -> Vec<&NeuronId> {
    let Some(valid_until) = status.confirmation_valid_until else {
        return Vec::new();
    };
    status
        .neurons
        .iter()
        .filter(|neuron| {
            neuron.reward_eligible
                && neuron
                    .confirmed_until
                    .is_none_or(|confirmed_until| confirmed_until < valid_until)
        })
        .map(|neuron| &neuron.neuron_id)
        .collect()
}

/// Builds the report of a run from the last status read from Gold DAO.
pub fn participation_check(
    status: &ParticipationStatus,
    timestamp: TimestampMillis,
    neurons_confirmed: u32,
    error: Option<String>,
) -> ParticipationCheck {
    let eligible = || {
        status
            .neurons
            .iter()
            .filter(|neuron| neuron.reward_eligible)
    };
    ParticipationCheck {
        timestamp,
        enforcement_start: status.enforcement_start,
        neurons_checked: status.neurons.len() as u32,
        neurons_confirmed,
        // A neuron that never confirmed counts as 0, the earliest possible end.
        earliest_confirmed_until: eligible()
            .map(|neuron| neuron.confirmed_until.unwrap_or(0))
            .min(),
        lowest_reward_share_bps: eligible().map(|neuron| neuron.reward_share_bps).min(),
        unconfirmed_neuron_ids: neurons_to_confirm(status)
            .into_iter()
            .map(|neuron_id| hex::encode(&neuron_id.id))
            .collect(),
        error,
    }
}

/// Applies a confirmation that went through to a status read before it, the way Gold DAO
/// records it: each confirmed neuron keeps the later of its date and the new one, and a
/// neuron confirmed beyond `now` counts its full share again.
fn apply_confirmation(
    status: &mut ParticipationStatus,
    success: &confirm_participation::ConfirmParticipationSuccess,
    now: TimestampMillis,
) {
    for neuron in status
        .neurons
        .iter_mut()
        .filter(|neuron| success.neuron_ids.contains(&neuron.neuron_id))
    {
        let confirmed_until = neuron
            .confirmed_until
            .map_or(success.confirmed_until, |current| {
                current.max(success.confirmed_until)
            });
        neuron.confirmed_until = Some(confirmed_until);
        if confirmed_until > now {
            neuron.reward_share_bps = FULL_SHARE_BPS;
        }
    }
}

/// Reads the status of `neuron_ids` and confirms only when a confirmation made now would
/// last longer than the current one. One confirmation covers every neuron of the
/// controller, so the first `MAX_NEURON_IDS` neurons are enough to decide. Failures end
/// up in the report and the next daily run tries again.
pub(crate) async fn renew_confirmation(
    rewards: &impl RewardsCanister,
    neuron_ids: Vec<NeuronId>,
    now: TimestampMillis,
) -> ParticipationCheck {
    let status = match rewards.get_participation_status(neuron_ids.clone()).await {
        Ok(status) => status,
        Err(err) => {
            let msg = format!("get_participation_status failed: {err}");
            error!("[participation] {msg}");
            return ParticipationCheck {
                timestamp: now,
                neurons_checked: neuron_ids.len() as u32,
                error: Some(msg),
                ..Default::default()
            };
        }
    };

    let to_confirm = neurons_to_confirm(&status).len();
    if to_confirm == 0 {
        return participation_check(&status, now, 0, None);
    }

    info!("[participation] {to_confirm} neurons need a confirmation, confirming");
    let mut error = None;
    let mut confirmation = None;
    match rewards.confirm_participation().await {
        Ok(Ok(success)) => {
            info!(
                "[participation] {} neurons confirmed until {}",
                success.neuron_ids.len(),
                success.confirmed_until
            );
            confirmation = Some(success);
        }
        Ok(Err(refused)) => error = Some(format!("confirm_participation refused: {refused:?}")),
        Err(err) => error = Some(format!("confirm_participation failed: {err}")),
    }
    let neurons_confirmed = confirmation
        .as_ref()
        .map_or(0, |success| success.neuron_ids.len() as u32);

    // Read the status again, so the report shows what Gold DAO recorded. If that fails,
    // the report takes the confirmation into account on the status read before it.
    let status = match &confirmation {
        None => status,
        Some(success) => match rewards.get_participation_status(neuron_ids).await {
            Ok(after) => after,
            Err(err) => {
                error = Some(format!(
                    "get_participation_status after the confirmation failed: {err}"
                ));
                let mut status = status;
                apply_confirmation(&mut status, success, now);
                status
            }
        },
    };

    let check = participation_check(&status, now, neurons_confirmed, error);
    if let Some(msg) = &check.error {
        error!("[participation] {msg}");
    }
    for neuron_id in &check.unconfirmed_neuron_ids {
        error!("[participation] neuron {neuron_id} is not confirmed");
    }
    check
}

#[cfg(test)]
mod tests {
    use super::confirm_participation::{ConfirmParticipationError, ConfirmParticipationSuccess};
    use super::get_participation_status::NeuronParticipation;
    use super::*;
    use futures::executor::block_on;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;

    // 2027-04-01 00:00 UTC and 2027-07-01 00:00 UTC
    const END_OF_Q1: TimestampMillis = 1_806_537_600_000;
    const END_OF_Q2: TimestampMillis = 1_814_400_000_000;
    const DAY: TimestampMillis = 24 * 60 * 60 * 1000;

    fn neuron(n: u8, confirmed_until: Option<TimestampMillis>) -> NeuronParticipation {
        NeuronParticipation {
            neuron_id: NeuronId { id: vec![n; 32] },
            confirmed_until,
            reward_share_bps: FULL_SHARE_BPS,
            reward_eligible: true,
        }
    }

    fn status(
        confirmation_valid_until: Option<TimestampMillis>,
        neurons: Vec<NeuronParticipation>,
    ) -> ParticipationStatus {
        ParticipationStatus {
            enforcement_start: confirmation_valid_until.map(|_| 1_801_440_000_000),
            confirmation_valid_until,
            neurons,
        }
    }

    #[test]
    fn nothing_to_confirm_before_gold_dao_sets_an_enforcement_start() {
        let status = status(None, vec![neuron(1, None)]);

        assert!(neurons_to_confirm(&status).is_empty());
        let check = participation_check(&status, 7, 0, None);
        assert_eq!(check.enforcement_start, None);
        assert!(check.unconfirmed_neuron_ids.is_empty());
    }

    #[test]
    fn never_confirmed_neurons_need_a_confirmation() {
        let status = status(Some(END_OF_Q2), vec![neuron(1, None), neuron(2, None)]);

        assert_eq!(neurons_to_confirm(&status).len(), 2);
    }

    #[test]
    fn a_confirmation_that_lasts_as_long_needs_no_renewal() {
        // Early in a quarter, a confirmation made now lasts until the end of it, the same
        // date the one made in the last window already has.
        let status = status(
            Some(END_OF_Q2),
            vec![neuron(1, Some(END_OF_Q2)), neuron(2, Some(END_OF_Q2 + DAY))],
        );

        assert!(neurons_to_confirm(&status).is_empty());
        let check = participation_check(&status, 7, 0, None);
        assert_eq!(check.earliest_confirmed_until, Some(END_OF_Q2));
        assert_eq!(check.lowest_reward_share_bps, Some(FULL_SHARE_BPS));
    }

    #[test]
    fn the_renewal_window_opening_triggers_a_confirmation() {
        // In the last 14 days of Q1 a confirmation made now lasts until the end of Q2,
        // longer than the current one.
        let status = status(
            Some(END_OF_Q2),
            vec![neuron(1, Some(END_OF_Q1)), neuron(2, Some(END_OF_Q2))],
        );

        let to_confirm = neurons_to_confirm(&status);
        assert_eq!(to_confirm, vec![&NeuronId { id: vec![1; 32] }]);
        let check = participation_check(&status, 7, 0, None);
        assert_eq!(check.unconfirmed_neuron_ids, vec![hex::encode([1u8; 32])]);
        assert_eq!(check.earliest_confirmed_until, Some(END_OF_Q1));
    }

    #[test]
    fn neurons_without_rewards_are_ignored() {
        let mut dissolving = neuron(1, None);
        dissolving.reward_eligible = false;
        dissolving.reward_share_bps = 0;
        let status = status(
            Some(END_OF_Q2),
            vec![dissolving, neuron(2, Some(END_OF_Q2))],
        );

        assert!(neurons_to_confirm(&status).is_empty());
        let check = participation_check(&status, 7, 0, None);
        assert_eq!(check.neurons_checked, 2);
        assert_eq!(check.lowest_reward_share_bps, Some(FULL_SHARE_BPS));
        assert_eq!(check.earliest_confirmed_until, Some(END_OF_Q2));
    }

    /// Stands in for Gold DAO's rewards canister: answers the status calls in order from
    /// `statuses` and the confirmation with `confirm`, and counts the confirmations.
    struct FakeRewards {
        statuses: RefCell<VecDeque<Result<ParticipationStatus, String>>>,
        confirm: Result<confirm_participation::Response, String>,
        confirm_calls: Cell<u32>,
    }

    impl FakeRewards {
        fn new(
            statuses: Vec<Result<ParticipationStatus, String>>,
            confirm: Result<confirm_participation::Response, String>,
        ) -> Self {
            Self {
                statuses: RefCell::new(statuses.into()),
                confirm,
                confirm_calls: Cell::new(0),
            }
        }
    }

    impl RewardsCanister for FakeRewards {
        async fn get_participation_status(
            &self,
            _neuron_ids: Vec<NeuronId>,
        ) -> Result<ParticipationStatus, String> {
            self.statuses
                .borrow_mut()
                .pop_front()
                .expect("unexpected get_participation_status call")
        }

        async fn confirm_participation(&self) -> Result<confirm_participation::Response, String> {
            self.confirm_calls.set(self.confirm_calls.get() + 1);
            self.confirm.clone()
        }
    }

    fn ids(ns: &[u8]) -> Vec<NeuronId> {
        ns.iter().map(|&n| NeuronId { id: vec![n; 32] }).collect()
    }

    /// A confirmation call that went through for the neurons `ns`.
    fn confirmed(
        ns: &[u8],
        until: TimestampMillis,
    ) -> Result<confirm_participation::Response, String> {
        Ok(Ok(ConfirmParticipationSuccess {
            neuron_ids: ids(ns),
            confirmed_until: until,
        }))
    }

    /// In the last 14 days of Q1: both neurons are confirmed until the end of Q1, and a
    /// confirmation made now lasts until the end of Q2.
    fn renewal_due() -> ParticipationStatus {
        status(
            Some(END_OF_Q2),
            vec![neuron(1, Some(END_OF_Q1)), neuron(2, Some(END_OF_Q1))],
        )
    }

    fn renewed() -> ParticipationStatus {
        status(
            Some(END_OF_Q2),
            vec![neuron(1, Some(END_OF_Q2)), neuron(2, Some(END_OF_Q2))],
        )
    }

    #[test]
    fn a_failed_status_call_is_reported_without_confirming() {
        let rewards = FakeRewards::new(
            vec![Err("method not found".to_string())],
            confirmed(&[1, 2], END_OF_Q2),
        );

        let check = block_on(renew_confirmation(&rewards, ids(&[1, 2]), 7));

        assert_eq!(rewards.confirm_calls.get(), 0);
        assert_eq!(check.neurons_checked, 2);
        assert_eq!(check.neurons_confirmed, 0);
        assert_eq!(
            check.error.as_deref(),
            Some("get_participation_status failed: method not found")
        );
    }

    #[test]
    fn no_confirmation_while_the_current_one_lasts_as_long() {
        let rewards = FakeRewards::new(vec![Ok(renewed())], confirmed(&[1, 2], END_OF_Q2));

        let check = block_on(renew_confirmation(&rewards, ids(&[1, 2]), 7));

        assert_eq!(rewards.confirm_calls.get(), 0);
        assert_eq!(check.error, None);
        assert_eq!(check.earliest_confirmed_until, Some(END_OF_Q2));
    }

    #[test]
    fn a_renewal_is_confirmed_and_read_back() {
        let rewards = FakeRewards::new(
            vec![Ok(renewal_due()), Ok(renewed())],
            confirmed(&[1, 2], END_OF_Q2),
        );

        let check = block_on(renew_confirmation(&rewards, ids(&[1, 2]), 7));

        assert_eq!(rewards.confirm_calls.get(), 1);
        assert_eq!(check.error, None);
        assert_eq!(check.neurons_confirmed, 2);
        assert_eq!(check.earliest_confirmed_until, Some(END_OF_Q2));
        assert!(check.unconfirmed_neuron_ids.is_empty());
    }

    #[test]
    fn a_refused_confirmation_is_reported() {
        let rewards = FakeRewards::new(
            vec![Ok(renewal_due())],
            Ok(Err(ConfirmParticipationError::RateLimited { retry_at: 99 })),
        );

        let check = block_on(renew_confirmation(&rewards, ids(&[1, 2]), 7));

        assert_eq!(rewards.confirm_calls.get(), 1);
        assert_eq!(check.neurons_confirmed, 0);
        assert_eq!(
            check.error.as_deref(),
            Some("confirm_participation refused: RateLimited { retry_at: 99 }")
        );
        assert_eq!(check.unconfirmed_neuron_ids.len(), 2);
        assert_eq!(check.earliest_confirmed_until, Some(END_OF_Q1));
    }

    #[test]
    fn a_failed_confirmation_call_is_reported() {
        let rewards = FakeRewards::new(
            vec![Ok(renewal_due())],
            Err("timeout, the outcome is unknown".to_string()),
        );

        let check = block_on(renew_confirmation(&rewards, ids(&[1, 2]), 7));

        assert_eq!(rewards.confirm_calls.get(), 1);
        assert_eq!(check.neurons_confirmed, 0);
        assert_eq!(
            check.error.as_deref(),
            Some("confirm_participation failed: timeout, the outcome is unknown")
        );
        assert_eq!(check.unconfirmed_neuron_ids.len(), 2);
    }

    #[test]
    fn a_confirmation_counts_when_the_status_cant_be_read_again() {
        let rewards = FakeRewards::new(
            vec![Ok(renewal_due()), Err("timeout".to_string())],
            confirmed(&[1, 2], END_OF_Q2),
        );

        let check = block_on(renew_confirmation(&rewards, ids(&[1, 2]), 7));

        assert_eq!(check.neurons_confirmed, 2);
        assert_eq!(
            check.error.as_deref(),
            Some("get_participation_status after the confirmation failed: timeout")
        );
        assert!(check.unconfirmed_neuron_ids.is_empty(), "{check:?}");
        assert_eq!(check.earliest_confirmed_until, Some(END_OF_Q2));
    }

    #[test]
    fn without_a_second_status_only_the_confirmed_neurons_count_as_confirmed() {
        // Neuron 1 has been losing its share since its confirmation ended; neuron 2 is
        // not among the neurons Gold DAO confirmed, such as a neuron the controller got
        // after Gold DAO's last daily update.
        let mut decaying = neuron(1, Some(END_OF_Q1 - 14 * DAY));
        decaying.reward_share_bps = 5_000;
        let status = status(Some(END_OF_Q2), vec![decaying, neuron(2, Some(END_OF_Q1))]);
        let rewards = FakeRewards::new(
            vec![Ok(status), Err("timeout".to_string())],
            confirmed(&[1], END_OF_Q2),
        );

        let check = block_on(renew_confirmation(&rewards, ids(&[1, 2]), END_OF_Q1 - DAY));

        assert_eq!(check.neurons_confirmed, 1);
        assert_eq!(check.unconfirmed_neuron_ids, vec![hex::encode([2u8; 32])]);
        assert_eq!(check.earliest_confirmed_until, Some(END_OF_Q1));
        assert_eq!(check.lowest_reward_share_bps, Some(FULL_SHARE_BPS));
    }

    #[test]
    fn report_shows_a_decaying_neuron() {
        let mut late = neuron(1, Some(END_OF_Q1));
        late.reward_share_bps = 5_000;
        let status = status(Some(END_OF_Q2), vec![late, neuron(2, None)]);

        let check = participation_check(&status, 7, 0, Some("rate limited".to_string()));
        assert_eq!(check.lowest_reward_share_bps, Some(5_000));
        assert_eq!(check.earliest_confirmed_until, Some(0));
        assert_eq!(check.unconfirmed_neuron_ids.len(), 2);
        assert_eq!(check.error.as_deref(), Some("rate limited"));
    }
}

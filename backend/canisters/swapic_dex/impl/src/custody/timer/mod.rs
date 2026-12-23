//! The settle timer, the only timer of the DEX. It runs only while transfers are open or a
//! ledger is down: a commit that writes a record, a deposit call that enters the waiting list,
//! or a ledger call whose answer is lost, which closes its token's switch, makes sure it is
//! scheduled, and each run schedules the next one before it calls anything, so a run whose
//! callback traps never stops it. A run with nothing open and no ledger down stops it.
//!
//! Each run turns waiting deposits whose answer was lost into journal records, then takes up
//! to `settle_batch` records that are due: it sends their identical calls again on DFINITY
//! ledgers, or marks them Stuck on other ledgers. A token whose ledger is down gets no resend;
//! the run asks that ledger for its fee instead, and any answer reopens the token's switch,
//! so resends resume in the next run. That next run takes every due record of the reopened
//! token, past `settle_batch`: the records a down ledger left hold the token's room, and
//! they must not wait a batch a run while every new transfer of the token is refused. The
//! room bounds them. Pauses do not stop it: it only finishes transfers already started. Stuck records wait for an SNS upgrade, so they alone keep no run going,
//! and neither do waiting entries whose bytes do not decode, which it leaves in place.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use candid::Principal;
use futures::future::{join, join_all};
use swapic_dex_core::journal::{
    on_reply, timer_step, DepositFee, ErrorText, LedgerReply, Settlement, TimerStep, TransferKind,
    TransferRecord, TransferState,
};
use swapic_dex_core::store::{Store, StoreScan};
use swapic_dex_core::types::{EventId, TokenId, TokenInfo, TransferId};

use super::answer::answer;
use super::books::Closing;
use super::deposits::transfer_from_arg;
use super::heap::{self, Counted, Counts, Held, HoldGuard, RecordCount};
use super::{with_waiting, Custody, NANOS_PER_SECOND};
use crate::env::Env;
use crate::ledger::{LedgerClient, LedgerOutcome};
use crate::state::read_state;

/// Records a run reads at most to find the due ones.
const SCAN_PER_RUN: usize = 1_000;

/// The answer the DEX records for a deposit call whose callback never saved one.
const NO_ANSWER: &str = "no answer was saved for this deposit call";

/// A record the timer acts on now.
enum Due {
    /// Its answer was lost on a ledger the DEX does not resend to.
    MarkStuck(TransferRecord),
    /// Send the identical call again; the record counts its last answer as lost.
    Resend(TransferRecord),
}

impl<E: Env + Clone + 'static, L: LedgerClient + Clone + 'static> Custody<E, L> {
    /// Makes sure a settle run is scheduled. A run due longer ago than the call timeout plus
    /// 60 seconds counts as lost and is replaced.
    pub fn ensure_timer(&self) {
        let now = self.env.now();
        let stale_after = self.stale_after();
        let scheduled = heap::timer_at().is_some_and(|at| now <= at.saturating_add(stale_after));
        if !scheduled {
            self.schedule_run();
        }
    }

    /// Schedules the next run one settle interval from now. A run whose time is no longer the
    /// scheduled one does nothing, so only one chain of runs goes on.
    fn schedule_run(&self) {
        let seconds = u64::from(self.limits().settle_interval_seconds);
        let at = self
            .env
            .now()
            .saturating_add(seconds.saturating_mul(NANOS_PER_SECOND));
        heap::set_timer_at(Some(at));
        let custody = self.clone();
        let run = async move { custody.settle_run(at).await };
        self.env
            .schedule(Duration::from_secs(seconds), Box::pin(run));
    }

    /// One run of the settle timer, scheduled for `at`.
    pub async fn settle_run(self, at: u64) {
        if heap::timer_at() != Some(at) {
            return;
        }
        heap::set_timer_at(None);
        if !anything_open() {
            heap::set_cursor(None);
            return;
        }
        self.schedule_run();
        self.save_stale_deposits();
        let mut due = self.due_records();
        let drained = self.drained_records(&due);
        due.extend(drained);
        let settles = join_all(
            due.into_iter()
                .map(|(due, token)| self.settle_due(due, token)),
        );
        let pings = join_all(
            heap::down_ledgers()
                .into_iter()
                .map(|(token, ledger)| self.ping(token, ledger)),
        );
        join(settles, pings).await;
    }

    /// Asks `ledger`, the down ledger of `token`, for its fee, one read at a time. Any reply,
    /// even one that does not decode, shows the ledger runs again and reopens the token's
    /// switch, and the next run sends all the token's due records; a CanisterError or a
    /// CanisterReject, a refused call or a wait that ran out leaves it closed until the next
    /// run asks again. The run that reopens sends nothing to the ledger: it picked its
    /// records before the read answered.
    async fn ping(&self, token: TokenId, ledger: Principal) {
        let Some(_ping) = heap::ping(token) else {
            return;
        };
        let outcome = self.ledger.icrc1_fee(ledger, self.timeout()).await;
        if matches!(
            outcome,
            LedgerOutcome::Ok(_) | LedgerOutcome::DecodeFailed { .. }
        ) {
            heap::reopen_switch(token);
            heap::drain_next(token);
        }
    }

    /// Saves waiting deposits whose callbacks never saved an answer (a trap after the call,
    /// or an answer later than the hold) as journal records with a lost answer, at most
    /// `settle_batch` per run. A call that still runs learns which record its deposit became.
    /// A held entry counts as lost only once its hold no longer counts, judged by the wait
    /// its call was sent with; an entry no call holds belongs to a call that ended, so no
    /// answer of it can still come.
    fn save_stale_deposits(&self) {
        let now = self.env.now();
        let stale_after = self.stale_after();
        let batch = usize::try_from(self.limits().settle_batch).unwrap_or(usize::MAX);
        let stale: Vec<_> = with_waiting(|waiting| waiting.entries())
            .into_iter()
            .filter(|(attempt, entry)| {
                now.saturating_sub(entry.sent_at) > stale_after
                    && !heap::is_held(Held::Waiting(*attempt), now)
            })
            .filter_map(|(attempt, entry)| {
                let token = read_state(|state| state.store.token(entry.call.token))?;
                Some((attempt, entry, token))
            })
            .take(batch)
            .collect();
        let reply = LedgerReply::Unknown {
            message: ErrorText::new(NO_ANSWER),
        };
        for (attempt, entry, token) in stale {
            let probe = entry.call.record_with(TransferId(0), EventId(0), entry.fee);
            let record = match on_reply(&probe, token.ledger_kind, &reply, now) {
                Settlement::Stuck => probe.after_stuck(Some(&reply), now),
                _ => probe.after_unknown(&reply, now),
            };
            if let Ok(saved) = self.save_deposit(attempt, &entry.call, &record, &reply) {
                heap::note_taken(attempt, saved);
            }
        }
    }

    /// Up to `settle_batch` due records, read from the record after the last run's last one.
    /// A record of a token whose ledger is down waits until its switch reopens.
    fn due_records(&self) -> Vec<(Due, TokenInfo)> {
        let now = self.env.now();
        let stale_after = self.stale_after();
        let batch = usize::try_from(self.limits().settle_batch).unwrap_or(usize::MAX);
        let records = read_state(|state| state.store.transfers_after(heap::cursor(), SCAN_PER_RUN));
        let reached_end = records.len() < SCAN_PER_RUN;
        let mut tokens: BTreeMap<TokenId, Option<TokenInfo>> = BTreeMap::new();
        let mut due = Vec::new();
        let mut last = None;
        for record in records {
            last = Some(record.id);
            let token = tokens
                .entry(record.token)
                .or_insert_with(|| read_state(|state| state.store.token(record.token)))
                .clone();
            let found = token
                .filter(|_| !heap::is_down(record.token))
                .and_then(|token| {
                    let step = timer_step(&record, token.ledger_kind, now, stale_after);
                    Some((due_now(record, step)?, token))
                });
            if let Some(found) = found {
                due.extend([found]);
                if due.len() >= batch {
                    break;
                }
            }
        }
        let full = due.len() >= batch;
        heap::set_cursor(if full || !reached_end { last } else { None });
        due
    }

    /// Every due record of each token a fee read reopened since the last run, and whose
    /// ledger is still up, that `taken`, the run's batch, does not hold: past `settle_batch`,
    /// as they waited while the ledger was down and hold the token's room. That room bounds
    /// them. It reads the journal once, a page at a time, as `any_record_to_settle` may; only
    /// a run after a reopen does.
    fn drained_records(&self, taken: &[(Due, TokenInfo)]) -> Vec<(Due, TokenInfo)> {
        let tokens: BTreeMap<TokenId, TokenInfo> = heap::take_drains()
            .into_iter()
            .filter(|token| !heap::is_down(*token))
            .filter_map(|token| Some((token, read_state(|state| state.store.token(token))?)))
            .collect();
        if tokens.is_empty() {
            return Vec::new();
        }
        let now = self.env.now();
        let stale_after = self.stale_after();
        let taken: BTreeSet<TransferId> = taken.iter().map(|(due, _)| due.id()).collect();
        let mut due = Vec::new();
        let mut after = None;
        loop {
            let page = read_state(|state| state.store.transfers_after(after, SCAN_PER_RUN));
            let last_page = page.len() < SCAN_PER_RUN;
            after = page.last().map(|record| record.id);
            for record in page {
                let Some(token) = tokens.get(&record.token) else {
                    continue;
                };
                if taken.contains(&record.id) {
                    continue;
                }
                let step = timer_step(&record, token.ledger_kind, now, stale_after);
                if let Some(found) = due_now(record, step) {
                    due.push((found, token.clone()));
                }
            }
            if last_page {
                return due;
            }
        }
    }

    /// Marks one due record Stuck, or sends its call again and settles the answer. A late
    /// deposit that goes back to its wallet is sent back in the same run.
    async fn settle_due(&self, due: Due, token: TokenInfo) {
        let now = self.env.now();
        let id = due.id();
        let Some(hold) = heap::hold(Held::Transfer(id), now, self.timeout()) else {
            return;
        };
        let refund = match due {
            Due::MarkStuck(record) => {
                self.stuck(record.after_stuck(None, now));
                None
            }
            Due::Resend(record) => {
                heap::note_resend(record.id);
                self.resend(record, &token, &hold).await
            }
        };
        drop(hold);
        if let Some(refund) = refund {
            self.send_withdrawal(refund, &token).await;
        }
    }

    /// Sends the identical call of `record` again and settles the answer. Returns the refund
    /// of a late deposit that goes back to its wallet.
    async fn resend(
        &self,
        record: TransferRecord,
        token: &TokenInfo,
        hold: &HoldGuard,
    ) -> Option<TransferRecord> {
        match record.kind {
            TransferKind::Withdrawal { to } => {
                self.withdrawal_attempts(record, token, to, hold).await;
                None
            }
            TransferKind::Deposit { from } => {
                let call = swapic_dex_core::journal::DepositCall {
                    token: record.token,
                    from,
                    amount: record.amount,
                    purpose: record.purpose,
                    memo: record.memo,
                    created_at_time: record.created_at_time,
                };
                let fee = record.fee.map(DepositFee);
                let arg = transfer_from_arg(&call, fee, self.env.canister_id());
                let outcome = self
                    .ledger
                    .icrc2_transfer_from(token.ledger, arg, hold.timeout())
                    .await;
                self.note_outcome(record.token, token.ledger, &outcome);
                let reply = answer(outcome).reply();
                match self.settle(&record, &reply, hold).await {
                    Closing::Executed { refund, .. } => refund,
                    _ => None,
                }
            }
        }
    }

    /// After an upgrade: counts the open transfers of each token, the open deposits of each
    /// payer and the damaged waiting entries again from the journal and the waiting list, and
    /// starts the settle timer if any transfer is open. `refunds` are the late
    /// deposits the upgrade's resolutions sent back, committed and not sent yet: an upgrade
    /// cannot call a ledger, so they go out in a task of their own once it has finished, as
    /// the settle timer sends a late deposit back in the run that settles it. A refund that
    /// task never sends is left to the settle timer, as any withdrawal whose call trapped.
    pub fn restore(&self, refunds: Vec<TransferId>) {
        heap::set_counts(counts());
        if anything_open() {
            self.schedule_run();
        }
        if refunds.is_empty() {
            return;
        }
        let custody = self.clone();
        let send = async move { custody.send_refunds(refunds).await };
        self.env.schedule(Duration::ZERO, Box::pin(send));
    }

    /// Sends the refund withdrawals `refunds` that are still open.
    async fn send_refunds(&self, refunds: Vec<TransferId>) {
        let records = read_state(|state| {
            let store = &state.store;
            refunds
                .iter()
                .filter_map(|id| {
                    let record = store.transfer(*id)?;
                    let token = store.token(record.token)?;
                    Some((record, token))
                })
                .collect()
        });
        self.send_withdrawals(records).await;
    }
}

/// Every count custody derives from stable memory: the open transfers of each token (every
/// journal record that is not Stuck, and every waiting deposit call that decodes), the open
/// deposits of each payer (the deposits among them), the Stuck records of each user and of
/// each token in all (`RecordCount::of`), and the waiting entries whose bytes do not decode.
/// Those stay in place: such an entry may be a deposit the ledger executed, which an upgrade
/// with code that reads it can still settle. It names no token and no payer, so it counts
/// nowhere else.
///
/// It reads each journal record and each waiting entry once, and updates one count map entry
/// or two for each, so it is linear in them. Both are bounded for each approved token: the
/// records that are not Stuck and the waiting entries hold places in its room, and admission
/// refuses new deposits of a token with `MAX_STUCK_PER_TOKEN` Stuck records, so free calls
/// leave at most that many, its room more. Past that cap only withdrawals and SNS executors
/// add Stuck records: each needs an outage of the ledger, and a withdrawal locks
/// `amount + fee` of its owner's balance until it is settled. Tokens are approved only by SNS
/// proposals.
pub(super) fn counts() -> Counts {
    let records = read_state(|state| state.store.scan_transfers());
    let (waiting, damaged) = with_waiting(|waiting| (waiting.entries(), waiting.damaged_count()));
    let mut counts = Counts {
        damaged,
        ..Counts::default()
    };
    for (_, record) in &records {
        counts.add_record(RecordCount::of(record));
    }
    for (_, entry) in &waiting {
        counts.add(Counted::call(&entry.call));
    }
    counts
}

impl Due {
    fn id(&self) -> TransferId {
        match self {
            Self::MarkStuck(record) | Self::Resend(record) => record.id,
        }
    }
}

/// What the timer does with a record now, if anything.
fn due_now(record: TransferRecord, step: TimerStep) -> Option<Due> {
    match step {
        TimerStep::Wait => None,
        TimerStep::MarkStuck => Some(Due::MarkStuck(record)),
        TimerStep::Resend(record) => Some(Due::Resend(*record)),
    }
}

/// Whether the timer has work: a ledger that is down, a waiting deposit call that decodes, or
/// a journal record that is not Stuck.
fn anything_open() -> bool {
    !heap::down_ledgers().is_empty()
        || with_waiting(|waiting| waiting.has_entries())
        || any_record_to_settle()
}

/// Whether any journal record is not Stuck, read a page at a time. It stops at the first
/// record that is not Stuck, so it reads the Stuck records before it, at most every record:
/// linear in the journal, which admission bounds (see `counts`). The rest of a settle run
/// reads at most `SCAN_PER_RUN` records, `settle_batch` waiting entries and one fee for each
/// down ledger.
fn any_record_to_settle() -> bool {
    let mut after = None;
    loop {
        let page = read_state(|state| state.store.transfers_after(after, SCAN_PER_RUN));
        if page
            .iter()
            .any(|record| !matches!(record.state, TransferState::Stuck { .. }))
        {
            return true;
        }
        if page.len() < SCAN_PER_RUN {
            return false;
        }
        after = page.last().map(|record| record.id);
    }
}

#[cfg(test)]
mod tests;

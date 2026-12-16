//! `solvency`: each approved token's balance on its ledger against the DEX's books.
//!
//! The books are every DEX balance, every pool reserve, the protocol fees and the open
//! withdrawals (`amount + fee` each, held until the ledger executes them). An open transfer
//! may already have executed on its ledger: an open withdrawal may have left, and an open
//! deposit may have landed. So the ledger balance must lie within
//! `books - open withdrawals ..= books + open deposits`, and equal the books exactly when no
//! transfer is open. Below is a shortfall, a failure. Above is a surplus (tokens sent straight
//! to the DEX, or a deposit that landed while its call still waits): information only.
//!
//! The DEX keeps writing events while the tool reads the ledgers, so each balance is judged
//! against the states the ledger could have seen when it answered: the state of the log's
//! first download, and each state the DEX wrote after it, up to the time of that balance's
//! certificate. A page certified after the last balance read brings those states. A balance
//! is short only when it lies below the lower bound of every one of them. A state written
//! after a read never counts for it: the ledger had not seen it.

use std::collections::BTreeMap;

use candid::Principal;
use serde::Serialize;
use swapic_dex_core::invariants::{self, Violation};
use swapic_dex_core::journal::TransferKind;
use swapic_dex_core::replay::{self, ReplayError};
use swapic_dex_core::store::{apply, MemStore, StoreScan};
use swapic_dex_core::types::{EventId, TokenId};

use crate::command::{
    dex_account, stand, token_name, CommandError, EXIT_ERROR, EXIT_FAILED, EXIT_OK,
};
use crate::log;
use crate::pins::{self, LogReport, Pins};
use crate::source::{CertTime, Source, SourceError};

#[cfg(test)]
mod tests;

/// Where a token's ledger balance lies against its bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Standing {
    /// No transfer is open and the balance equals the books, in every state it is judged
    /// against.
    Exact,
    /// The balance lies within the bounds of the states it is judged against.
    WithinBounds,
    /// The balance is `missing` below the lower bound of every state it is judged against.
    Shortfall { missing: u128 },
    /// The balance is `extra` above the upper bound of every state it is judged against.
    Surplus { extra: u128 },
}

/// One token's ledger balance and books, in raw units.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TokenSolvency {
    pub ledger: Principal,
    pub symbol: String,
    pub ledger_balance: u128,
    /// The books in the last state the balance is judged against.
    pub books: u128,
    /// `amount + fee` of every open withdrawal, in that state.
    pub open_withdrawals: u128,
    /// `amount` of every open deposit, in that state.
    pub open_deposits: u128,
    /// The lowest lower bound of the states the balance is judged against.
    pub lower_bound: u128,
    /// The highest upper bound of those states.
    pub upper_bound: u128,
    pub standing: Standing,
}

/// A token whose ledger balance could not be read: it is not checked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UnreadLedger {
    pub ledger: Principal,
    pub symbol: String,
    /// The read error as it prints, escaped.
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SolvencyOutcome {
    #[serde(flatten)]
    pub log: LogReport,
    /// The states the run saw: the state of the first download, and one more after each
    /// event the DEX wrote until the last page. Each balance is judged against those written
    /// up to its own read.
    pub states: usize,
    pub tokens: Vec<TokenSolvency>,
    pub unread: Vec<UnreadLedger>,
}

/// The open transfers of one token.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Open {
    withdrawals: u128,
    deposits: u128,
}

/// One token over some states: the widest bounds, and its books and open transfers in the
/// last of them.
#[derive(Clone, Copy, Debug)]
struct Bounds {
    lower: u128,
    upper: u128,
    books: u128,
    open: Open,
}

impl Bounds {
    /// These bounds widened by `later`'s, with `later`'s books and open transfers.
    fn widen(self, later: Self) -> Self {
        Self {
            lower: self.lower.min(later.lower),
            upper: self.upper.max(later.upper),
            ..later
        }
    }
}

/// One state of the DEX: the time of the event that made it, `None` for the state of the
/// first download, and each token's bounds in it.
struct State {
    time: Option<u64>,
    tokens: BTreeMap<TokenId, Bounds>,
}

/// The states of the DEX the run saw while it read the ledgers, in log order.
#[derive(Default)]
struct Window {
    states: Vec<State>,
}

impl Window {
    /// Adds the state `store`, made by an event written at `time` (`None` for the state of
    /// the first download).
    fn add(&mut self, store: &MemStore, time: Option<u64>) -> Result<(), CommandError> {
        let books = invariants::holdings(store).map_err(CommandError::Holdings)?;
        let open = open_transfers(store)?;
        let mut tokens = BTreeMap::new();
        for (id, _) in store.scan_tokens() {
            let books = books.get(&id).copied().unwrap_or(0);
            let open = open.get(&id).copied().unwrap_or_default();
            let (lower, upper) = state_bounds(books, open, id)?;
            let bounds = Bounds {
                lower,
                upper,
                books,
                open,
            };
            tokens.insert(id, bounds);
        }
        self.states.push(State { time, tokens });
        Ok(())
    }

    /// `token`'s bounds over the states a balance certified at `read` could have seen: the
    /// state of the first download and every later one written at or before `read`.
    fn seen_by(&self, token: TokenId, read: CertTime) -> Option<Bounds> {
        self.states
            .iter()
            .filter(|state| state.time.is_none_or(|time| time <= read.0))
            .filter_map(|state| state.tokens.get(&token).copied())
            .reduce(Bounds::widen)
    }
}

/// The bounds of one state: `books - open withdrawals ..= books + open deposits`.
fn state_bounds(books: u128, open: Open, token: TokenId) -> Result<(u128, u128), CommandError> {
    let overflow = || CommandError::Holdings(Violation::HoldingsOverflow { token });
    let lower = books.checked_sub(open.withdrawals).ok_or_else(overflow)?;
    let upper = books.checked_add(open.deposits).ok_or_else(overflow)?;
    Ok((lower, upper))
}

/// Runs `solvency` on a log of at most `max_events` events. The books come from the log and
/// the balances from the ledgers, as certified update calls, one per token. Then a page
/// certified after the last balance read brings the events the DEX wrote meanwhile, and
/// each balance is judged against the state of the first download and the states written
/// up to its own read. A ledger that cannot be read is named, and the others keep their
/// verdicts.
pub async fn solvency<S: Source>(
    source: &S,
    max_events: u64,
    pins: &Pins,
) -> Result<SolvencyOutcome, CommandError> {
    let first = log::download(source, None, max_events, pins.read_at).await?;
    let mut failed =
        LogReport::new(source.root_key(), &first, pins.code.clone(), pins.tip).history_failures();
    let stood = |error: CommandError| stand(&failed, error);
    let mut store =
        replay::rebuild(first.events.iter().cloned()).map_err(|error| stood(error.into()))?;
    let mut window = Window::default();
    window.add(&store, None).map_err(stood)?;
    let mut floor = first.certified_at;
    let mut read = Vec::new();
    let mut unread = Vec::new();
    for (id, info) in store.scan_tokens() {
        let not_read = |reason: String| UnreadLedger {
            ledger: info.ledger,
            symbol: info.symbol.clone(),
            reason,
        };
        match source
            .ledger_balance(info.ledger, dex_account(source.dex()))
            .await
        {
            Ok(balance) => {
                floor = floor.max(balance.time);
                match u128::try_from(&balance.value.0) {
                    Ok(amount) => {
                        read.push((id, info.ledger, info.symbol.clone(), amount, balance.time))
                    }
                    Err(_) => unread.push(not_read(format!(
                        "the ledger answered a balance of {}, which does not fit 128 bits",
                        balance.value.0.to_str_radix(10)
                    ))),
                }
            }
            Err(error @ SourceError::Untrusted { .. }) => return Err(stood(error.into())),
            Err(error) => unread.push(not_read(error.to_string())),
        }
    }
    let held = first.events.len();
    let last = log::download(source, Some(first), max_events, floor)
        .await
        .map_err(|error| stood(error.into()))?;
    for (event, number) in last.events.iter().zip(0u64..).skip(held) {
        apply(&mut store, &event.changes).map_err(|error| {
            stood(CommandError::Replay(ReplayError::Apply {
                event: EventId(number),
                error,
            }))
        })?;
        window.add(&store, Some(event.time)).map_err(stood)?;
    }
    let tokens: Vec<TokenSolvency> = read
        .into_iter()
        .filter_map(|(id, ledger, symbol, balance, time)| {
            let bounds = window.seen_by(id, time)?;
            Some(token(ledger, symbol, balance, bounds))
        })
        .collect();
    // Each shortfall stands even if the code cannot be read again.
    failed.extend(
        tokens
            .iter()
            .filter(|token| matches!(token.standing, Standing::Shortfall { .. }))
            .map(TokenSolvency::line),
    );
    let code = pins::read_code_again(source, &pins.code, last.certified_at)
        .await
        .map_err(|error| stand(&failed, error))?;
    Ok(SolvencyOutcome {
        log: LogReport::new(source.root_key(), &last, code, pins.tip),
        states: window.states.len(),
        tokens,
        unread,
    })
}

/// Sums the open transfers per token. Stuck records are open too: only an upgrade settles
/// them, and until then they may or may not have executed.
fn open_transfers(store: &MemStore) -> Result<BTreeMap<TokenId, Open>, CommandError> {
    let mut open: BTreeMap<TokenId, Open> = BTreeMap::new();
    for (_, record) in store.scan_transfers() {
        let token = record.token;
        let entry = open.entry(token).or_default();
        match record.kind {
            TransferKind::Withdrawal { .. } => {
                entry.withdrawals = add(entry.withdrawals, record.in_transit(), token)?;
            }
            TransferKind::Deposit { .. } => {
                entry.deposits = add(entry.deposits, Some(record.amount), token)?;
            }
        }
    }
    Ok(open)
}

fn add(total: u128, amount: Option<u128>, token: TokenId) -> Result<u128, CommandError> {
    amount
        .and_then(|amount| total.checked_add(amount))
        .ok_or(CommandError::Holdings(Violation::HoldingsOverflow {
            token,
        }))
}

fn token(ledger: Principal, symbol: String, ledger_balance: u128, bounds: Bounds) -> TokenSolvency {
    let Bounds {
        lower,
        upper,
        books,
        open,
    } = bounds;
    let standing = if ledger_balance < lower {
        Standing::Shortfall {
            missing: lower.abs_diff(ledger_balance),
        }
    } else if ledger_balance > upper {
        Standing::Surplus {
            extra: ledger_balance.abs_diff(upper),
        }
    } else if lower == upper {
        Standing::Exact
    } else {
        Standing::WithinBounds
    };
    TokenSolvency {
        ledger,
        symbol,
        ledger_balance,
        books,
        open_withdrawals: open.withdrawals,
        open_deposits: open.deposits,
        lower_bound: lower,
        upper_bound: upper,
        standing,
    }
}

impl TokenSolvency {
    pub fn line(&self) -> String {
        let name = token_name(&self.symbol, self.ledger);
        let balance = self.ledger_balance;
        let bounds = format!(
            "books {}, open withdrawals {}, open deposits {}, allowed {} to {}",
            self.books,
            self.open_withdrawals,
            self.open_deposits,
            self.lower_bound,
            self.upper_bound
        );
        match self.standing {
            Standing::Exact => format!(
                "{name}: ledger {balance}, books {}, no open transfer: exact",
                self.books
            ),
            Standing::WithinBounds => {
                format!("{name}: ledger {balance}, {bounds}: within the bounds")
            }
            Standing::Shortfall { missing } => {
                format!("{name}: ledger {balance}, {bounds}: SHORTFALL of {missing}")
            }
            Standing::Surplus { extra } => format!(
                "{name}: ledger {balance}, {bounds}: surplus of {extra}, for information only"
            ),
        }
    }
}

impl UnreadLedger {
    pub fn line(&self) -> String {
        format!(
            "{}: NOT CHECKED, the balance could not be read: {}",
            token_name(&self.symbol, self.ledger),
            self.reason
        )
    }
}

impl SolvencyOutcome {
    fn shortfalls(&self) -> usize {
        self.tokens
            .iter()
            .filter(|token| matches!(token.standing, Standing::Shortfall { .. }))
            .count()
    }

    /// 1 when a check failed, 2 when none failed but a ledger was not read, 0 otherwise.
    pub fn exit_code(&self) -> u8 {
        if !self.log.passed() || self.shortfalls() > 0 {
            EXIT_FAILED
        } else if !self.unread.is_empty() {
            EXIT_ERROR
        } else {
            EXIT_OK
        }
    }

    pub fn passed(&self) -> bool {
        self.exit_code() == EXIT_OK
    }

    pub fn lines(&self) -> Vec<String> {
        let mut lines = self.log.lines();
        if self.states > 1 {
            lines.push(format!(
                "window: the DEX wrote {} events while the tool read the ledgers, so each balance is judged against the state of the first page and the states written up to its own read",
                self.states.saturating_sub(1)
            ));
        }
        lines.extend(self.tokens.iter().map(TokenSolvency::line));
        lines.extend(self.unread.iter().map(UnreadLedger::line));
        let not_read = match self.unread.len() {
            0 => String::new(),
            1 => ", 1 ledger not read".to_owned(),
            count => format!(", {count} ledgers not read"),
        };
        lines.push(match (self.exit_code(), self.shortfalls()) {
            (EXIT_OK, _) => "result: ok".to_owned(),
            (EXIT_FAILED, 0) => format!("result: FAILED{not_read}"),
            (EXIT_FAILED, count) => format!("result: FAILED, {count} tokens short{not_read}"),
            _ => format!("result: NOT COMPLETE{not_read}"),
        });
        lines
    }
}

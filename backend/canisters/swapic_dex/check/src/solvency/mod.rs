//! `solvency`: each approved token's balance on its ledger against the DEX's books.
//!
//! The books are every DEX balance, every pool reserve, the protocol fees and the open
//! withdrawals (`amount + fee` each, held until the ledger executes them). An open transfer
//! may already have executed on its ledger: an open withdrawal may have left, and an open
//! deposit may have landed. So the ledger balance must lie within
//! `books - open withdrawals ..= books + open deposits`, and equal the books exactly when no
//! transfer is open. Below is a shortfall, a failure. Above is a surplus (tokens sent straight
//! to the DEX, or a deposit that landed while its call still waits): information only.

use std::collections::BTreeMap;

use candid::Principal;
use serde::Serialize;
use swapic_dex_core::invariants::{self, Violation};
use swapic_dex_core::journal::TransferKind;
use swapic_dex_core::replay;
use swapic_dex_core::store::{MemStore, StoreScan};
use swapic_dex_core::types::TokenId;

use crate::command::{dex_account, token_name, CommandError, ATTEMPTS};
use crate::hash::Hash256;
use crate::log;
use crate::source::{RootKey, Source};

#[cfg(test)]
mod tests;

/// Where a token's ledger balance lies against its bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Standing {
    /// No transfer is open and the balance equals the books.
    Exact,
    /// Transfers are open and the balance lies within the bounds.
    WithinBounds,
    /// The balance is `missing` below the lower bound.
    Shortfall { missing: u128 },
    /// The balance is `extra` above the upper bound.
    Surplus { extra: u128 },
}

/// One token's ledger balance and books, in raw units.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TokenSolvency {
    pub ledger: Principal,
    pub symbol: String,
    pub ledger_balance: u128,
    pub books: u128,
    /// `amount + fee` of every open withdrawal.
    pub open_withdrawals: u128,
    /// `amount` of every open deposit.
    pub open_deposits: u128,
    pub lower_bound: u128,
    pub upper_bound: u128,
    pub standing: Standing,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SolvencyOutcome {
    pub root_key: RootKey,
    pub events: u64,
    pub tip: Hash256,
    pub tokens: Vec<TokenSolvency>,
}

/// The open transfers of one token.
#[derive(Clone, Copy, Debug, Default)]
struct Open {
    withdrawals: u128,
    deposits: u128,
}

/// Runs `solvency` on a log of at most `max_events` events. The books come from the log and
/// the balances from the ledgers, as certified update calls; when the DEX writes events
/// between the two, it starts again from the new log, at most `ATTEMPTS` times.
pub async fn solvency<S: Source>(
    source: &S,
    max_events: u64,
) -> Result<SolvencyOutcome, CommandError> {
    let mut known = Vec::new();
    for _ in 0..ATTEMPTS {
        let log = log::download(source, known, max_events).await?;
        let rebuilt = replay::rebuild(log.events.iter().cloned())?;
        let books = invariants::holdings(&rebuilt).map_err(CommandError::Holdings)?;
        let open = open_transfers(&rebuilt)?;
        let mut tokens = Vec::new();
        for (id, info) in rebuilt.scan_tokens() {
            let balance = source
                .ledger_balance(info.ledger, dex_account(source.dex()))
                .await?;
            let ledger_balance =
                u128::try_from(&balance.0).map_err(|_| CommandError::BalanceTooLarge {
                    ledger: info.ledger,
                    balance: balance.0.to_str_radix(10),
                })?;
            let books = books.get(&id).copied().unwrap_or(0);
            let open = open.get(&id).copied().unwrap_or_default();
            tokens.push(token(
                id,
                info.ledger,
                info.symbol,
                ledger_balance,
                books,
                open,
            )?);
        }
        let events = log.event_count();
        if log::current_length(source, events).await? != events {
            known = log.blocks;
            continue;
        }
        return Ok(SolvencyOutcome {
            root_key: source.root_key(),
            events,
            tip: log.tip,
            tokens,
        });
    }
    Err(CommandError::KeptChanging { attempts: ATTEMPTS })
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

fn token(
    id: TokenId,
    ledger: Principal,
    symbol: String,
    ledger_balance: u128,
    books: u128,
    open: Open,
) -> Result<TokenSolvency, CommandError> {
    let overflow = CommandError::Holdings(Violation::HoldingsOverflow { token: id });
    let lower_bound = books
        .checked_sub(open.withdrawals)
        .ok_or(overflow.clone())?;
    let upper_bound = books.checked_add(open.deposits).ok_or(overflow)?;
    let standing = if ledger_balance < lower_bound {
        Standing::Shortfall {
            missing: lower_bound.abs_diff(ledger_balance),
        }
    } else if ledger_balance > upper_bound {
        Standing::Surplus {
            extra: ledger_balance.abs_diff(upper_bound),
        }
    } else if lower_bound == upper_bound {
        Standing::Exact
    } else {
        Standing::WithinBounds
    };
    Ok(TokenSolvency {
        ledger,
        symbol,
        ledger_balance,
        books,
        open_withdrawals: open.withdrawals,
        open_deposits: open.deposits,
        lower_bound,
        upper_bound,
        standing,
    })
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

impl SolvencyOutcome {
    fn shortfalls(&self) -> usize {
        self.tokens
            .iter()
            .filter(|token| matches!(token.standing, Standing::Shortfall { .. }))
            .count()
    }

    pub fn passed(&self) -> bool {
        self.shortfalls() == 0
    }

    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!(
            "event log: {} events, tip {}, {} and chained from the first event",
            self.events, self.tip, self.root_key
        )];
        lines.extend(self.tokens.iter().map(TokenSolvency::line));
        lines.push(match self.shortfalls() {
            0 => "result: ok".to_owned(),
            count => format!("result: FAILED, {count} tokens short"),
        });
        lines
    }
}

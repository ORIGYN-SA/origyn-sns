use std::iter::Peekable;

use crate::types::{PoolId, TickInfo};

use super::{Store, TickRows};

/// Rows a walk skips to reach an asked tick before it opens a new range at that tick: a new
/// range costs about one read by key and a skipped row about an eighth of one, so no ask
/// costs much more than a read by key.
const SKIP_LIMIT: u32 = 8;

/// Reads one pool's tick rows, for ticks asked in one direction, through a range read of the
/// store. Every answer is the row `Store::tick` reads: an ask the range has passed, and every
/// ask to a store without range reads, is read by key. The range opens at the first ask.
pub(crate) struct TickWalk<'a, S: Store> {
    store: &'a S,
    pool: PoolId,
    upward: bool,
    rows: Option<Peekable<TickRows<'a>>>,
    /// The store reads tick rows only by key.
    by_key: bool,
    /// The last tick the range answered: the range has passed every tick up to it.
    last: Option<i32>,
}

impl<'a, S: Store> TickWalk<'a, S> {
    /// A walk over `pool`'s rows, upward or downward, that has read nothing yet.
    pub(crate) fn new(store: &'a S, pool: PoolId, upward: bool) -> Self {
        Self {
            store,
            pool,
            upward,
            rows: None,
            by_key: false,
            last: None,
        }
    }

    pub(crate) fn pool(&self) -> PoolId {
        self.pool
    }

    /// The row of `tick`, as `Store::tick` reads it.
    pub(crate) fn read(&mut self, tick: i32) -> Option<TickInfo> {
        let ahead = self.last.is_none_or(|last| before(self.upward, last, tick));
        if !ahead {
            return self.store.tick(self.pool, tick);
        }
        self.last = Some(tick);
        match self.read_range(tick) {
            Some(row) => row,
            None => self.store.tick(self.pool, tick),
        }
    }

    /// The row of `tick` from the range: the rows come in key order, so a tick the range
    /// reaches without finding it has no row. `None` when the range cannot answer.
    fn read_range(&mut self, tick: i32) -> Option<Option<TickInfo>> {
        let upward = self.upward;
        let mut skipped = 0u32;
        loop {
            let rows = self.rows_from(tick)?;
            match rows.peek() {
                Some(&(at, _)) if before(upward, at, tick) => {
                    if skipped < SKIP_LIMIT {
                        rows.next();
                        skipped = skipped.saturating_add(1);
                    } else if skipped == SKIP_LIMIT {
                        // A new range starts at `tick`, so it skips nothing.
                        self.rows = None;
                        skipped = skipped.saturating_add(1);
                    } else {
                        return None;
                    }
                }
                Some(&(at, row)) if at == tick => {
                    rows.next();
                    return Some(Some(row));
                }
                _ => return Some(None),
            }
        }
    }

    /// The open range, or one opened at `from` toward the far end of the walk.
    fn rows_from(&mut self, from: i32) -> Option<&mut Peekable<TickRows<'a>>> {
        if self.rows.is_none() && !self.by_key {
            let end = if self.upward { i32::MAX } else { i32::MIN };
            self.rows = self
                .store
                .tick_rows(self.pool, from, end)
                .map(Iterator::peekable);
            self.by_key = self.rows.is_none();
        }
        self.rows.as_mut()
    }
}

/// Whether tick `a` comes before tick `b` in a walk upward or downward.
fn before(upward: bool, a: i32, b: i32) -> bool {
    if upward {
        a < b
    } else {
        a > b
    }
}

#[cfg(test)]
mod tests;

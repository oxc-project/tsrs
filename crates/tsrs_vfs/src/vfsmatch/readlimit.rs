//! tsrs-only: how many directory reads the include glob's listing prefetch runs at once
//! (notes/perf-dir-read-concurrency.md).
//!
//! More concurrent reads are not always faster. On macOS, opening directories does not scale with the threads: past
//! a machine-dependent number of readers the walk gets slower (11.5k directories on an M4: 64 ms with 4 readers,
//! 119 ms with 10). Linux contends too (notes/perf-front-end-fixed-costs.md: kernel lock time from `opendir` with 64
//! threads), at another number. Instead of a number per machine, the walk measures: after every `WINDOW_READS`
//! reads it computes the read rate at the current limit, doubles the limit while the rate improves (halves it while
//! that improves, if doubling did not), then tries the unmeasured neighbours of the best limit until neither is
//! better, and keeps the best.
//!
//! A window counts only if, all through it, the limit was what held the reads back: a window in which a reader found
//! nothing queued, or in which fewer readers were running than the limit allowed (their pool was busy with other
//! work), says nothing about the limit and is discarded.
//!
//! A walk starts its search where the last walk of the process on a pool of the same size settled (`tsc -b`, watch
//! and the language server walk again and again), so later walks usually spend their first windows confirming it.
//!
//! Only scheduling depends on any of this: every directory is read exactly once whatever the limit.

use std::sync::Mutex;
use std::time::Instant;

/// Reads per measurement window.
///
/// A window must hold enough reads that the directories' different sizes average out (next-root's windows at the
/// same limit differ by a few percent at 256), and few enough that a walk of a few thousand directories settles: the
/// search takes about five windows.
pub const WINDOW_READS: usize = 256;

/// A larger limit is taken as better only if its rate is higher by more than this fraction (noise).
const MIN_GAIN: f64 = 0.03;

/// The limit the last settled walk of the process chose, by its maximum (the pool size).
static SETTLED: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Search {
    /// Doubling the limit while the rate improves.
    Up,
    /// Halving it while the rate improves (when doubling from the start did not).
    Down,
    /// Trying the unmeasured neighbours of the best limit.
    Neighbours,
    Settled,
}

#[derive(Debug)]
pub struct ReadLimit {
    max: usize,
    start: usize,
    limit: usize,
    search: Search,
    /// The rate measured at each limit (reads per second), 0 where none was.
    rates: Vec<f64>,
    /// Set by the first finished read: thread start-up is not part of any window.
    window_start: Option<Instant>,
    window_reads: usize,
    window_invalid: bool,
}

impl ReadLimit {
    /// A limit for a walk of at most `max` concurrent readers, starting where the last settled walk of the process
    /// with the same maximum did, or at 2.
    pub fn new(max: usize) -> ReadLimit {
        let remembered =
            SETTLED.lock().unwrap().iter().find(|(m, _)| *m == max).map(|&(_, limit)| limit);
        Self::starting_at(max, remembered.unwrap_or(2))
    }

    /// A limit for a walk of at most `max` concurrent readers whose search starts at `start`.
    pub fn starting_at(max: usize, start: usize) -> ReadLimit {
        let max = max.max(1);
        let start = start.clamp(1, max);
        ReadLimit {
            max,
            start,
            limit: start,
            search: if max == 1 { Search::Settled } else { Search::Up },
            rates: vec![0.0; max + 1],
            window_start: None,
            window_reads: 0,
            window_invalid: false,
        }
    }

    /// How many reads may run at once now.
    pub fn limit(&self) -> usize {
        self.limit
    }

    pub fn is_settled(&self) -> bool {
        self.search == Search::Settled
    }

    /// The current window says nothing about the limit: a reader could have started a read but nothing was queued,
    /// or fewer readers were running than the limit allows.
    pub fn invalidate_window(&mut self) {
        self.window_invalid = true;
    }

    /// One read finished at `now`.
    pub fn read_done(&mut self, now: Instant) {
        if self.search == Search::Settled {
            return;
        }
        let Some(window_start) = self.window_start else {
            self.window_start = Some(now);
            return;
        };
        self.window_reads += 1;
        if self.window_reads < WINDOW_READS {
            return;
        }
        let elapsed = now.duration_since(window_start).as_secs_f64();
        let invalid = self.window_invalid;
        self.window_start = Some(now);
        self.window_reads = 0;
        self.window_invalid = false;
        if invalid || elapsed <= 0.0 {
            return;
        }
        self.measured(WINDOW_READS as f64 / elapsed);
    }

    /// After the walk: a settled limit becomes where the next walk of the process with the same maximum starts.
    pub fn remember(&self) {
        if self.search != Search::Settled || self.max == 1 {
            return;
        }
        let mut settled = SETTLED.lock().unwrap();
        settled.retain(|&(max, _)| max != self.max);
        settled.push((self.max, self.limit));
    }

    fn best(&self) -> usize {
        // The highest rate; a larger limit must beat a smaller one by `MIN_GAIN`.
        let mut best = 0;
        for (limit, &rate) in self.rates.iter().enumerate() {
            if rate > 0.0 && (best == 0 || rate > self.rates[best] * (1.0 + MIN_GAIN)) {
                best = limit;
            }
        }
        best
    }

    fn unmeasured(&self, limit: usize) -> bool {
        (1..=self.max).contains(&limit) && self.rates[limit] == 0.0
    }

    fn measured(&mut self, rate: f64) {
        self.rates[self.limit] = rate;
        let best = self.best();
        if self.search == Search::Up {
            let next = (self.limit * 2).min(self.max);
            if best == self.limit && self.unmeasured(next) {
                self.limit = next;
                return;
            }
            self.search = if best == self.start { Search::Down } else { Search::Neighbours };
        }
        if self.search == Search::Down {
            // Halving goes on while it improves: the best is the limit just measured, or, coming from `Up`, the start
            // below the doubled limit that was not better.
            let next = (best / 2).max(1);
            if best <= self.limit && self.unmeasured(next) {
                self.limit = next;
                return;
            }
            self.search = Search::Neighbours;
        }
        if let Some(next) = [best + 1, best - 1].into_iter().find(|&limit| self.unmeasured(limit)) {
            self.limit = next;
            return;
        }
        self.limit = best;
        self.search = Search::Settled;
    }
}

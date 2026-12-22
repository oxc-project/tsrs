//! tsrs-only: how many directory reads the include glob's listing prefetch runs at once
//! (notes/perf-dir-read-concurrency.md).
//!
//! More concurrent reads are not always faster. On macOS, opening a directory is serialized in the kernel: past a
//! machine-dependent number of readers the walk gets slower (11.5k directories: 64 ms with 4 readers, 119 ms with 10
//! on an M4), while on Linux the reads scale with the threads. Instead of a number per machine, the walk measures:
//! after every `WINDOW_READS` reads it computes the read rate at the current limit, doubles the limit while the rate
//! improves, then tries the neighbours of the best limit until neither is better, and keeps the best. A window in
//! which a reader found nothing to read says nothing about the limit and is discarded. The limit a walk settles on is
//! where the next walk of the process starts (`tsc -b` and watch walk once per project or rebuild).
//!
//! Only scheduling depends on it: every directory is read exactly once whatever the limit.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

/// Reads per measurement window.
pub const WINDOW_READS: usize = 256;

/// A larger limit is taken as better only if its rate is higher by more than this fraction (noise).
const MIN_GAIN: f64 = 0.03;

/// The limit the last walk of the process settled on; 0 before any did.
static SETTLED: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Search {
    /// Doubling the limit while the rate improves.
    Doubling,
    /// Trying the unmeasured neighbours of the best limit.
    Neighbours,
    Settled,
}

#[derive(Debug)]
pub struct ReadLimit {
    max: usize,
    limit: usize,
    search: Search,
    /// The rate measured at each limit (reads per second), 0 where none was.
    rates: Vec<f64>,
    window_start: Instant,
    window_reads: usize,
    window_starved: bool,
}

impl ReadLimit {
    /// A limit for a walk of at most `max` concurrent readers, starting where the last walk of the process settled.
    pub fn new(max: usize, now: Instant) -> ReadLimit {
        // Relaxed: a hint; any value is a valid start.
        Self::starting_at(max, SETTLED.load(Ordering::Relaxed), now)
    }

    /// `new` with the start given: `settled` is a limit an earlier walk settled on, or 0 to search from 2.
    pub fn starting_at(max: usize, settled: usize, now: Instant) -> ReadLimit {
        let max = max.max(1);
        let (limit, search) = if settled > 0 {
            (settled.min(max), Search::Settled)
        } else if max <= 2 {
            (max, Search::Settled)
        } else {
            (2, Search::Doubling)
        };
        ReadLimit {
            max,
            limit,
            search,
            rates: vec![0.0; max + 1],
            window_start: now,
            window_reads: 0,
            window_starved: false,
        }
    }

    /// How many reads may run at once now.
    pub fn limit(&self) -> usize {
        self.limit
    }

    pub fn is_settled(&self) -> bool {
        self.search == Search::Settled
    }

    /// A reader could start a read (fewer than `limit` were running) but nothing was queued.
    pub fn starved(&mut self) {
        self.window_starved = true;
    }

    /// One read finished at `now`.
    pub fn read_done(&mut self, now: Instant) {
        if self.search == Search::Settled {
            return;
        }
        self.window_reads += 1;
        if self.window_reads < WINDOW_READS {
            return;
        }
        let elapsed = now.duration_since(self.window_start).as_secs_f64();
        let starved = self.window_starved;
        self.window_start = now;
        self.window_reads = 0;
        self.window_starved = false;
        if starved || elapsed <= 0.0 {
            return;
        }
        self.measured(WINDOW_READS as f64 / elapsed);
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

    fn measured(&mut self, rate: f64) {
        self.rates[self.limit] = rate;
        let best = self.best();
        if self.search == Search::Doubling {
            if best == self.limit && self.limit < self.max {
                self.limit = (self.limit * 2).min(self.max);
                return;
            }
            self.search = Search::Neighbours;
        }
        let unmeasured = |limit: usize| (1..=self.max).contains(&limit) && self.rates[limit] == 0.0;
        if let Some(next) = [best + 1, best - 1].into_iter().find(|&limit| unmeasured(limit)) {
            self.limit = next;
            return;
        }
        self.limit = best;
        self.search = Search::Settled;
        // Relaxed: see `new`.
        SETTLED.store(best, Ordering::Relaxed);
    }
}

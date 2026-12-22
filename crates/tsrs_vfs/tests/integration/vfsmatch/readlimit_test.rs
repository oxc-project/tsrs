// tsrs-only: the include glob's adaptive read concurrency (vfsmatch/readlimit.rs), driven with synthetic read rates.
// `starting_at` and the search do not touch the process-wide memory of settled limits (only `remember` does), so
// these tests change no state that other tests of this binary see.

use std::time::{Duration, Instant};

use tsrs_vfs::vfsmatch::readlimit::{ReadLimit, WINDOW_READS};

// Runs whole windows at the rate `rate(limit)` (reads per second) until the limit settles; returns it and the
// limits measured, in order.
fn settle(mut limit: ReadLimit, rate: impl Fn(usize) -> f64) -> (usize, Vec<usize>) {
    let mut now = Instant::now();
    // The first finished read opens the first window.
    limit.read_done(now);
    let mut measured = Vec::new();
    while !limit.is_settled() {
        assert!(measured.len() < 100, "did not settle: {limit:?}");
        measured.push(limit.limit());
        let per_read = Duration::from_secs_f64(1.0 / rate(limit.limit()));
        for _ in 0..WINDOW_READS {
            now += per_read;
            limit.read_done(now);
        }
    }
    (limit.limit(), measured)
}

// Reads per millisecond on an M4 (4 performance cores), opening 11.5k directories with 1-10 threads. 7 and 9 threads
// were not measured; their values are interpolated.
fn m4(limit: usize) -> f64 {
    let per_ms = [0.0, 73.0, 117.0, 151.0, 180.0, 126.0, 115.0, 112.0, 110.0, 104.0, 97.0];
    per_ms[limit] * 1000.0
}

#[test]
fn settles_on_the_peak_when_more_readers_are_slower() {
    let (limit, measured) = settle(ReadLimit::starting_at(10, 2), m4);
    assert_eq!(limit, 4);
    assert_eq!(measured, [2, 4, 8, 5, 3]);
}

#[test]
fn confirms_a_remembered_limit() {
    let (limit, measured) = settle(ReadLimit::starting_at(10, 4), m4);
    assert_eq!(limit, 4);
    assert_eq!(measured, [4, 8, 2, 5, 3]);
}

#[test]
fn recovers_from_a_remembered_limit_that_is_too_low() {
    // Remembered from a walk whose reads did not scale (e.g. an in-memory file system).
    let (limit, _) = settle(ReadLimit::starting_at(10, 1), m4);
    assert_eq!(limit, 4);
}

#[test]
fn recovers_from_a_remembered_limit_that_is_too_high() {
    let (limit, _) = settle(ReadLimit::starting_at(10, 10), m4);
    assert_eq!(limit, 4);
}

#[test]
fn goes_to_the_maximum_when_reads_scale() {
    let (limit, _) = settle(ReadLimit::starting_at(32, 2), |limit| limit as f64 * 10_000.0);
    assert_eq!(limit, 32);
}

#[test]
fn keeps_the_fewest_readers_when_more_gain_nothing() {
    let (limit, measured) = settle(ReadLimit::starting_at(16, 2), |_| 50_000.0);
    assert_eq!(limit, 1);
    assert_eq!(measured, [2, 4, 1]);
}

#[test]
fn discards_windows_that_say_nothing_about_the_limit() {
    let mut limit = ReadLimit::starting_at(10, 2);
    let mut now = Instant::now();
    limit.read_done(now);
    for _ in 0..3 {
        // A reader found nothing queued, or the pool ran fewer readers than the limit allows.
        limit.invalidate_window();
        for _ in 0..WINDOW_READS {
            now += Duration::from_micros(10);
            limit.read_done(now);
        }
        assert_eq!(limit.limit(), 2);
        assert!(!limit.is_settled());
    }
}

#[test]
fn clamps_the_start_to_the_readers() {
    assert_eq!(ReadLimit::starting_at(2, 4).limit(), 2);
    assert_eq!(ReadLimit::starting_at(10, 0).limit(), 1);
}

#[test]
fn one_reader_needs_no_search() {
    for max in [0, 1] {
        let limit = ReadLimit::starting_at(max, 2);
        assert!(limit.is_settled());
        assert_eq!(limit.limit(), 1);
    }
}

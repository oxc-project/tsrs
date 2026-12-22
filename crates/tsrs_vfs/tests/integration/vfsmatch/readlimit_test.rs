// tsrs-only: the include glob's adaptive read concurrency (vfsmatch/readlimit.rs), driven with synthetic read rates.

use std::time::{Duration, Instant};

use tsrs_vfs::vfsmatch::readlimit::{ReadLimit, WINDOW_READS};

// Runs whole windows at the rate `rate(limit)` (reads per second) until the limit settles; returns it and the
// number of windows measured.
fn settle(mut limit: ReadLimit, start: Instant, rate: impl Fn(usize) -> f64) -> (usize, usize) {
    let mut now = start;
    let mut windows = 0;
    while !limit.is_settled() {
        assert!(windows < 100, "did not settle: {limit:?}");
        let per_read = Duration::from_secs_f64(1.0 / rate(limit.limit()));
        for _ in 0..WINDOW_READS {
            now += per_read;
            limit.read_done(now);
        }
        windows += 1;
    }
    (limit.limit(), windows)
}

// Reads per millisecond on an M4 (4 performance cores), opening 11.5k directories with 1-10 threads.
fn m4(limit: usize) -> f64 {
    let per_ms = [0.0, 73.0, 117.0, 151.0, 180.0, 126.0, 115.0, 112.0, 110.0, 104.0, 97.0];
    per_ms[limit] * 1000.0
}

#[test]
fn settles_on_the_peak_when_more_readers_are_slower() {
    let start = Instant::now();
    let (limit, windows) = settle(ReadLimit::starting_at(10, 0, start), start, m4);
    assert_eq!(limit, 4);
    // 2, 4, 8, then the neighbours 5 and 3.
    assert_eq!(windows, 5);
}

#[test]
fn goes_to_the_maximum_when_reads_scale() {
    let start = Instant::now();
    let (limit, _) =
        settle(ReadLimit::starting_at(32, 0, start), start, |limit| limit as f64 * 10_000.0);
    assert_eq!(limit, 32);
}

#[test]
fn keeps_the_fewest_readers_when_more_gain_nothing() {
    let start = Instant::now();
    let (limit, _) = settle(ReadLimit::starting_at(16, 0, start), start, |_| 50_000.0);
    assert_eq!(limit, 1);
}

#[test]
fn ignores_windows_in_which_a_reader_found_nothing_to_read() {
    let start = Instant::now();
    let mut limit = ReadLimit::starting_at(10, 0, start);
    let mut now = start;
    for _ in 0..3 {
        limit.starved();
        for _ in 0..WINDOW_READS {
            now += Duration::from_micros(10);
            limit.read_done(now);
        }
        assert_eq!(limit.limit(), 2);
        assert!(!limit.is_settled());
    }
}

#[test]
fn starts_settled_where_an_earlier_walk_settled() {
    let start = Instant::now();
    let limit = ReadLimit::starting_at(10, 4, start);
    assert!(limit.is_settled());
    assert_eq!(limit.limit(), 4);
    // Clamped to this walk's readers.
    assert_eq!(ReadLimit::starting_at(2, 4, start).limit(), 2);
}

#[test]
fn one_or_two_readers_need_no_search() {
    let start = Instant::now();
    for max in [0, 1, 2] {
        let limit = ReadLimit::starting_at(max, 0, start);
        assert!(limit.is_settled());
        assert_eq!(limit.limit(), max.max(1));
    }
}

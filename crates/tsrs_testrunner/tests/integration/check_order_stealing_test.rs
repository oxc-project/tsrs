// Fast mode's work stealing, as the command line schedules it, with the check orders' queries and emit before the
// type-check pass: a file its checker has already worked on must be checked there (checkerpool.rs `pin_touched`), as Go
// checks every file on the checker its assignment gives it. Checked on another checker, the post-emit program of
// bigintArbirtraryIdentifier(checkorder=typesfirst) reported 16 diagnostics where the pre-emit one reported 17, and
// checkOrderEmitBeforeCheck's circularity moved to where a fresh checker reports it. Steals happen when a checker runs
// out of files while another still has some, so each case runs many times at once, keeping every core busy as the
// conformance runs do: without the pinning, 9 to 16 of each round's 32 runs differed from Go on a 32-core machine.
// Each round runs in a process of its own, whose programs go with it.

use std::sync::Mutex;
use std::sync::atomic::Ordering;

use tsrs_testrunner::baseline::Class;
use tsrs_testrunner::compiler_runner::{enumerate_test_files, expand_test_file, repo_root};
use tsrs_testrunner::{
    EXTRA_BASELINES, EXTRA_JS, EXTRA_SYMBOLS, EXTRA_TYPES, compile, options, worker,
};

use crate::isolated;

const FAST_MODE: [(&str, &str); 3] = [
    ("TSRS_FAST", "1"),
    ("TS_TEST_PROGRAM_SINGLE_THREADED", "false"),
    ("TSRS_HISTORY", "canonical"),
];

// Concurrent runs per core in a round, and rounds.
const RUNS_PER_CORE: usize = 1;
const ROUNDS: usize = 3;

/// The typesfirst order asks every node of every file for its type on the file's checker before checking.
#[test]
fn queried_files_are_checked_on_their_checker_with_work_stealing() {
    for _ in 0..ROUNDS {
        if isolated::in_child(
            "check_order_stealing_test::queried_files_are_checked_on_their_checker_with_work_stealing",
            &FAST_MODE,
        ) {
            run_like_go_under_load(
                "bigintArbirtraryIdentifier.ts",
                "bigintArbirtraryIdentifier(checkorder=typesfirst)",
            );
            return;
        }
    }
}

/// The default order's post-emit program emits every file on its checker before checking (checkOrderEmitBeforeCheck,
/// last of five files of one checker's group, testdata/check-order-stealing; its baselines are Go's).
#[test]
fn emitted_files_are_checked_on_their_checker_with_work_stealing() {
    let testdata = repo_root().join("testdata/check-order-stealing");
    let mut env = FAST_MODE.to_vec();
    env.push(("TSRS_TESTDATA", testdata.to_str().unwrap()));
    for _ in 0..ROUNDS {
        if isolated::in_child(
            "check_order_stealing_test::emitted_files_are_checked_on_their_checker_with_work_stealing",
            &env,
        ) {
            run_like_go_under_load(
                "checkOrderEmitBeforeCheckStealing.ts",
                "checkOrderEmitBeforeCheckStealing",
            );
            return;
        }
    }
}

// Runs the compiler test variant `name` of the file `file_name` many times at once in fast mode with work stealing (one
// round), and asserts that every run gives Go's error, `.types`, `.symbols` and `.js` baselines.
fn run_like_go_under_load(file_name: &str, name: &str) {
    tsrs_core::compat::use_go_history_for_tsgo_baselines();
    assert!(!tsrs_core::compat::go_compatible_history(), "fast mode's canonical history");
    assert_eq!(
        compile::no_work_stealing_reason(file_name),
        None,
        "the runner keeps work stealing for {file_name}"
    );
    EXTRA_BASELINES.store(EXTRA_TYPES | EXTRA_SYMBOLS | EXTRA_JS, Ordering::Relaxed);
    let table = options::tsoptions_option_table();
    let path = enumerate_test_files("compiler")
        .into_iter()
        .find(|path| path.ends_with(&format!("/{file_name}")))
        .unwrap_or_else(|| panic!("no compiler test {file_name}"));
    let item = expand_test_file("compiler", &path, &table)
        .unwrap()
        .into_iter()
        .find(|item| item.name == name)
        .unwrap_or_else(|| panic!("no variant {name}"));
    let runs =
        RUNS_PER_CORE * std::thread::available_parallelism().map_or(4, std::num::NonZero::get);
    let differences: Mutex<Vec<String>> = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..runs {
            std::thread::Builder::new()
                .stack_size(worker::WORKER_STACK_SIZE)
                .spawn_scoped(s, || {
                    let result = worker::run_item(&table, &item);
                    let mut found = Vec::new();
                    if result.class != Class::Pass {
                        found.push(format!("errors: {}", result.diff));
                    }
                    for (ext, extra) in
                        [("types", &result.types), ("symbols", &result.symbols), ("js", &result.js)]
                    {
                        match extra {
                            Some(extra) if extra.class == Class::Pass => {}
                            Some(extra) => found.push(format!("{ext}: {}", extra.diff)),
                            None => found.push(format!("{ext}: not compared")),
                        }
                    }
                    if !found.is_empty() {
                        differences.lock().unwrap().push(found.join("; "));
                    }
                })
                .unwrap();
        }
    });
    let differences = differences.into_inner().unwrap();
    assert!(
        differences.is_empty(),
        "{} of {runs} runs of {name} differ from Go, e.g. {}",
        differences.len(),
        differences[0]
    );
}

// testdata/regressions/shared-results-reuse: shared.ts has 200 top-level consts whose inferred types are in the
// shared-results category (literal unions, tuples, references to declared classes and interfaces), and eight files
// read all of them. With four checkers, the first checker to finish a type publishes it and the others rebuild it from
// the store (crates/tsrs_checker/src/sharedresults.rs). Each file prints five of the types in errors, so a type rebuilt
// wrongly changes the diagnostics. Which checker finishes a type first depends on timing, so each test retries until a
// run has imported (or, in shadow mode, compared) at least one result.

use std::path::{Path, PathBuf};
use std::process::Command;

const ATTEMPTS: usize = 5;

fn case() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/regressions/shared-results-reuse")
}

/// The diagnostics and the shared-results total named `counter` ("imported", "shadow checks equal", ...).
fn tsrs(shared_results: Option<&str>, counter: &str) -> (String, u64) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tsrs"));
    cmd.current_dir(case()).args(["-p", ".", "--pretty", "false", "--fast", "--checkers", "4"]);
    for var in ["TSRS_FAST", "TSRS_CHECKER_ASSIGNMENT", "TSRS_HISTORY", "TSRS_SHARED_RESULTS"] {
        cmd.env_remove(var);
    }
    if let Some(value) = shared_results {
        cmd.env("TSRS_SHARED_RESULTS", value);
    }
    let out = cmd.env("TSRS_SHARED_RESULTS_STATS", "1").output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    // Shadow mode panics when a rebuilt type differs from the one the checker computed.
    assert_eq!(out.status.code(), Some(2), "TSRS_SHARED_RESULTS={shared_results:?}: {stderr}");
    let total = stderr
        .lines()
        .find_map(|line| line.strip_prefix("tsrs: shared results: "))
        .and_then(|totals| {
            totals.split(", ").find_map(|t| t.strip_suffix(counter)?.strip_suffix(' '))
        })
        .unwrap_or_else(|| panic!("no shared results {counter} total in stderr: {stderr}"))
        .parse()
        .unwrap();
    (String::from_utf8_lossy(&out.stdout).into_owned(), total)
}

fn expected() -> String {
    std::fs::read_to_string(case().join("expected.txt")).unwrap()
}

/// Runs until `counter` is at least 1, checking the diagnostics of every run.
fn assert_reused(shared_results: Option<&str>, counter: &str) {
    let expected = expected();
    let mut seen = 0;
    for _ in 0..ATTEMPTS {
        let (output, total) = tsrs(shared_results, counter);
        assert_eq!(
            output.trim_end(),
            expected.trim_end(),
            "TSRS_SHARED_RESULTS={shared_results:?}"
        );
        seen = total;
        if seen > 0 {
            return;
        }
    }
    panic!(
        "TSRS_SHARED_RESULTS={shared_results:?}: {counter} was {seen} in each of {ATTEMPTS} runs"
    );
}

#[test]
fn imported_results_print_the_same_diagnostics() {
    assert_reused(Some("1"), "imported");
}

#[test]
fn shadow_mode_rebuilds_the_computed_types() {
    assert_reused(Some("shadow"), "shadow checks equal");
}

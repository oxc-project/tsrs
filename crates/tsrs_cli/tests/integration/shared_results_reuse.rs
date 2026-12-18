// testdata/regressions/shared-results-reuse: shared.ts has 200 top-level consts whose inferred types are in the
// shared-results category (literal unions, tuples, references to declared classes and interfaces), and eight files
// read all of them. With four checkers, the first checker to finish a type publishes it and the others rebuild it from
// the store (crates/tsrs_checker/src/sharedresults.rs). Each file prints five of the types in errors, so a type rebuilt
// wrongly changes the diagnostics. Which checker finishes a type first depends on timing, so each test retries until a
// run has imported (or, in shadow mode, compared) at least one result.
//
// testdata/regressions/shared-results-deferred-call: the same shape with Effect-like consts,
// `base.pipe(brand("Id0"))`, each first computed while another call is being resolved. Inferring `pipe`'s type
// argument skips the generic call `brand(...)` on its first pass and leaves it marked as being resolved; the second
// pass asks for it again. That call was never on the resolving stack, so it is not an outer call the result could
// depend on, and the results are published.

use std::path::{Path, PathBuf};
use std::process::Command;

const ATTEMPTS: usize = 5;

const REUSE: &str = "shared-results-reuse";
const DEFERRED_CALL: &str = "shared-results-deferred-call";

fn case(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/regressions").join(name)
}

/// The diagnostics and the shared-results total named `counter` ("imported", "shadow checks equal", ...).
fn tsrs(name: &str, shared_results: Option<&str>, counter: &str) -> (String, u64) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tsrs"));
    cmd.current_dir(case(name)).args(["-p", ".", "--pretty", "false", "--fast", "--checkers", "4"]);
    for var in ["TSRS_FAST", "TSRS_CHECKER_ASSIGNMENT", "TSRS_HISTORY", "TSRS_SHARED_RESULTS"] {
        cmd.env_remove(var);
    }
    if let Some(value) = shared_results {
        cmd.env("TSRS_SHARED_RESULTS", value);
    }
    let out = cmd.env("TSRS_SHARED_RESULTS_STATS", "1").output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    // Shadow mode panics when a rebuilt type differs from the one the checker computed.
    assert_eq!(
        out.status.code(),
        Some(2),
        "{name} TSRS_SHARED_RESULTS={shared_results:?}: {stderr}"
    );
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

fn expected(name: &str) -> String {
    std::fs::read_to_string(case(name).join("expected.txt")).unwrap()
}

/// Runs until `counter` is at least 1, checking the diagnostics of every run.
fn assert_reused(name: &str, shared_results: Option<&str>, counter: &str) {
    let expected = expected(name);
    let mut seen = 0;
    for _ in 0..ATTEMPTS {
        let (output, total) = tsrs(name, shared_results, counter);
        assert_eq!(
            output.trim_end(),
            expected.trim_end(),
            "{name} TSRS_SHARED_RESULTS={shared_results:?}"
        );
        seen = total;
        if seen > 0 {
            return;
        }
    }
    panic!(
        "{name} TSRS_SHARED_RESULTS={shared_results:?}: {counter} was {seen} in each of {ATTEMPTS} runs"
    );
}

#[test]
fn imported_results_print_the_same_diagnostics() {
    assert_reused(REUSE, None, "imported");
}

#[test]
fn shadow_mode_rebuilds_the_computed_types() {
    assert_reused(REUSE, Some("shadow"), "shadow checks equal");
}

#[test]
fn results_computed_under_a_deferred_call_are_imported() {
    assert_reused(DEFERRED_CALL, None, "imported");
}

#[test]
fn shadow_mode_rebuilds_results_computed_under_a_deferred_call() {
    assert_reused(DEFERRED_CALL, Some("shadow"), "shadow checks equal");
}

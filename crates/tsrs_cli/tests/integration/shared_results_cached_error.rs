// `--fast` checkers share finished results (crates/tsrs_checker/src/sharedresults.rs), and only the checker that checks
// a file reports the file's diagnostics. In the fixtures under testdata/regressions, `f`'s inferred return type
// reports TS2705 in lib.ts (no `Promise` constructor in `--lib es5`), and `v = !f()` reads that cached return type
// without reporting anything itself. lib.ts reads `v`: when its checker imported `v` from a checker that had computed
// `f`'s return type first, it never computed it and lib.ts lost TS2705.
//
// - shared-results-cached-error: publisher.ts, checked before lib.ts, calls `f()` and declares `v`. checkers.txt puts
//   the lib files and lib.ts on checker 1 and publisher.ts on checker 0; checker 1 checks lib.es5.d.ts first, so
//   checker 0 has published `v` before lib.ts reads it. A single-threaded check reports the error while checking
//   publisher.ts, before lib.ts, so the program adds checker 0's report to lib.ts's diagnostics.
// - shared-results-cached-error-later: q.ts, checked after lib.ts, calls `f()` and reads `v`. A single-threaded check
//   reports the error while checking publisher.ts, before lib.ts; here the checker that has q.ts can report it first,
//   and adding a report found while checking a later file could print an error a single-threaded check drops, so that
//   checker publishes nothing after it while lib.ts is still to be collected. Its checkers.txt puts q.ts alone on
//   checker 0. In each seed's `random` assignment the other checker imported `v` while checking lib.ts before
//   publisher.ts (with the dev profile; timing decides it in other builds).
// - shared-results-cached-error-ignored: the same files and schedule with `// @ts-ignore` above `f`. The error can
//   never print, so checker 0 keeps publishing and lib.ts's checker imports `v`.
// - shared-results-cached-error-return: the first fixture with `v` replaced by a function `g` returning `!f()`, whose
//   inferred return type checkers share too. checkers.txt is the first fixture's.
//
// On main, lib.ts lost TS2705 in nearly every run of the first fixture's schedule and of the later fixture's seeds.
// Which checker gets there first still depends on timing, so the tests check the output of every run and require the
// import or the pause in at least one run of each schedule.

use std::path::{Path, PathBuf};
use std::process::Command;

const RUNS: usize = 5;
const LATER_SEEDS: [&str; 3] = ["13", "35", "56"];

fn case(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/regressions").join(name)
}

/// The stdout and stderr of one run.
fn tsrs(name: &str, args: &[&str], env: &[(&str, &str)]) -> (String, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tsrs"));
    cmd.current_dir(case(name)).args(["-p", ".", "--pretty", "false"]).args(args);
    for (var, _) in std::env::vars_os() {
        if var.to_string_lossy().starts_with("TSRS_") {
            cmd.env_remove(var);
        }
    }
    let out = cmd.envs(env.iter().copied()).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(2), "{name} {args:?}: {stderr}");
    (String::from_utf8(out.stdout).unwrap(), stderr)
}

fn expected(name: &str) -> String {
    std::fs::read_to_string(case(name).join("expected.txt")).unwrap()
}

/// The `imported` total of `TSRS_SHARED_RESULTS_STATS`.
fn imported(stderr: &str) -> u64 {
    stderr
        .lines()
        .find_map(|l| l.strip_prefix("tsrs: shared results: ")?.split_once(" imported,"))
        .unwrap_or_else(|| panic!("no shared results totals in stderr: {stderr}"))
        .0
        .parse()
        .unwrap()
}

#[test]
fn single_threaded_reports_ts2705_in_lib() {
    for name in [
        "shared-results-cached-error",
        "shared-results-cached-error-later",
        "shared-results-cached-error-ignored",
        "shared-results-cached-error-return",
    ] {
        assert_eq!(tsrs(name, &["--singleThreaded"], &[]).0, expected(name), "{name}");
    }
}

#[test]
fn an_error_found_while_checking_an_earlier_file_reaches_its_file() {
    pinned_schedule_keeps_the_error("shared-results-cached-error");
}

#[test]
fn an_error_a_shared_return_type_skipped_reaches_its_file() {
    pinned_schedule_keeps_the_error("shared-results-cached-error-return");
}

fn pinned_schedule_keeps_the_error(name: &str) {
    let expected = expected(name);
    let assignment = format!("file:{}", case(name).join("checkers.txt").display());
    let build_info =
        std::env::temp_dir().join(format!("tsrs-{name}-{}.tsbuildinfo", std::process::id()));
    let build_info = build_info.to_str().unwrap();
    let fast = ["--fast", "--checkers", "2", "--checkerAssignment", assignment.as_str()];
    let incremental = [&fast[..], &["--incremental", "--tsBuildInfoFile", build_info]].concat();
    for args in [&fast[..], &incremental] {
        let mut importing_runs = 0;
        for run in 0..RUNS {
            let _ = std::fs::remove_file(build_info);
            let (stdout, stderr) = tsrs(name, args, &[("TSRS_SHARED_RESULTS_STATS", "1")]);
            assert_eq!(stdout, expected, "{name} {args:?} run {run}");
            importing_runs += usize::from(imported(&stderr) >= 1);
        }
        // lib.ts's checker imported the result, so the schedule is the one that lost the error.
        assert!(importing_runs > 0, "{name} {args:?}: no run imported the result");
    }
    let _ = std::fs::remove_file(build_info);
}

#[test]
fn a_checker_that_reported_an_error_in_an_earlier_file_publishes_nothing() {
    let name = "shared-results-cached-error-later";
    let expected = expected(name);
    let pinned = format!("file:{}", case(name).join("checkers.txt").display());
    let mut paused_runs = 0;
    for run in 0..RUNS {
        let args = ["--fast", "--checkers", "2", "--checkerAssignment", pinned.as_str()];
        let (stdout, stderr) = tsrs(name, &args, &[("TSRS_SHARED_RESULTS_LOG", "1")]);
        assert_eq!(stdout, expected, "{pinned} run {run}");
        paused_runs += usize::from(stderr.lines().any(|l| {
            l.starts_with("tsrs: shared results: v ")
                && l.contains("a diagnostic in an earlier file not collected yet")
        }));
    }
    // Checker 0 reported TS2705 in lib.ts while checking q.ts, before checker 1 collected lib.ts.
    assert!(paused_runs > 0, "{pinned}: no run kept checker 0 from publishing `v`");
    for seed in LATER_SEEDS {
        let assignment = format!("random:{seed}");
        let args = ["--fast", "--checkers", "2", "--checkerAssignment", assignment.as_str()];
        for run in 0..RUNS {
            assert_eq!(tsrs(name, &args, &[]).0, expected, "{assignment} run {run}");
        }
    }
}

#[test]
fn an_error_a_ts_ignore_hides_does_not_stop_publishing() {
    let name = "shared-results-cached-error-ignored";
    let expected = expected(name);
    let pinned = format!("file:{}", case(name).join("checkers.txt").display());
    let args = ["--fast", "--checkers", "2", "--checkerAssignment", pinned.as_str()];
    let env = [("TSRS_SHARED_RESULTS_LOG", "1"), ("TSRS_SHARED_RESULTS_STATS", "1")];
    let mut importing_runs = 0;
    for run in 0..RUNS {
        let (stdout, stderr) = tsrs(name, &args, &env);
        assert_eq!(stdout, expected, "run {run}");
        assert!(!stderr.contains("publishing pauses"), "run {run}: {stderr}");
        importing_runs += usize::from(imported(&stderr) >= 1);
    }
    assert!(importing_runs > 0, "no run imported `v`");
}

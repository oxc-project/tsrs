// testdata/regressions/shared-results-diagnostics: `f`'s inferred return type reports TS2705 in lib.ts (no `Promise`
// in `--lib es5`). A `--fast` checker that computed it while checking publisher.ts must not share it: the checker that
// owns lib.ts would import it while checking consumer.ts, cache the type of `xs = [f()]`, and then check lib.ts from
// that cache without ever reporting TS2705 (crates/tsrs_checker/src/sharedresults.rs). Each seed's `random` assignment
// puts publisher.ts first on one checker and consumer.ts before lib.ts on the other, behind lib.es5.d.ts; `warm()`
// takes the one-time global TS2468 first, so that computing `f` in publisher.ts reports only TS2705.

use std::path::{Path, PathBuf};
use std::process::Command;

const SEEDS: [&str; 3] = ["34", "140", "586"];

fn case() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/regressions/shared-results-diagnostics")
}

fn tsrs(args: &[&str]) -> String {
    tsrs_with_pool(args, None)
}

fn tsrs_with_pool(args: &[&str], workers: Option<&str>) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tsrs"));
    cmd.current_dir(case()).args(["-p", ".", "--pretty", "false"]).args(args);
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("TSRS_") {
            cmd.env_remove(name);
        }
    }
    if let Some(width) = workers {
        cmd.env("RAYON_NUM_THREADS", width);
    }
    let out = cmd.output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn single_threaded_reports_ts2705_in_both_files() {
    let expected = std::fs::read_to_string(case().join("expected.txt")).unwrap();
    assert_eq!(tsrs(&["--singleThreaded"]), expected);
}

#[test]
fn fast_checkers_do_not_share_a_return_type_that_reported_diagnostics() {
    let expected = std::fs::read_to_string(case().join("expected.txt")).unwrap();
    for seed in SEEDS {
        let assignment = format!("random:{seed}");
        for _ in 0..5 {
            assert_eq!(
                tsrs(&["--fast", "--checkers", "2", "--checkerAssignment", &assignment]),
                expected,
                "--checkerAssignment {assignment}"
            );
        }
    }
}

#[test]
fn two_checkers_report_the_same_diagnostics_with_different_parser_pool_widths() {
    let expected = std::fs::read_to_string(case().join("expected.txt")).unwrap();
    // Under capacity the driver needs dedicated workers. A wider parser pool
    // must dispatch exactly the two requested checker indices.
    for width in ["1", "2", "4"] {
        let args = ["--fast", "--noEmit", "--checkers", "2", "--checkerAssignment", "random:34"];
        assert_eq!(tsrs_with_pool(&args, Some(width)), expected, "parser pool width {width}");
    }
}

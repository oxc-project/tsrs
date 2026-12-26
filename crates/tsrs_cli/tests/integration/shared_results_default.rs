// `--fast` does not share finished types between its checkers, since that can hide an error (issue #1481).
// `TSRS_SHARED_RESULTS=1` turns it on; default mode (Go-compatible history) and a compilation with one checker never
// share, whatever the variable says (crates/tsrs_checker/src/sharedresults.rs, notes/design-shared-results.md).
// `TSRS_SHARED_RESULTS_STATS=1` prints how many results were published: `color` in shared.ts is a top-level const
// whose type, `"red" | "blue"`, is in the shared category, and both a.ts and b.ts need it. Whether the second checker
// imports it depends on timing, so the test checks that it was published, and that the diagnostics, which print that
// union, are the same with sharing off.

use std::path::{Path, PathBuf};
use std::process::Command;

fn scratch() -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("tsrs-shared-results-default-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let files = [
        (
            "tsconfig.json",
            r#"{"compilerOptions":{"noEmit":true,"strict":true},"include":["*.ts"]}"#,
        ),
        (
            "shared.ts",
            "declare const flag: boolean;\nexport const color = flag ? \"red\" : \"blue\";\n",
        ),
        ("a.ts", "import { color } from \"./shared\";\nexport const a: \"green\" = color;\n"),
        ("b.ts", "import { color } from \"./shared\";\nexport const b: \"green\" = color;\n"),
    ];
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
    dir
}

/// The diagnostics and the number of shared results published.
fn tsrs(dir: &Path, args: &[&str], shared_results: Option<&str>) -> (String, u64) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tsrs"));
    cmd.current_dir(dir).args(["-p", ".", "--pretty", "false"]).args(args);
    for var in ["TSRS_FAST", "TSRS_CHECKER_ASSIGNMENT", "TSRS_HISTORY", "TSRS_SHARED_RESULTS"] {
        cmd.env_remove(var);
    }
    if let Some(value) = shared_results {
        cmd.env("TSRS_SHARED_RESULTS", value);
    }
    let out = cmd.env("TSRS_SHARED_RESULTS_STATS", "1").output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "{args:?} TSRS_SHARED_RESULTS={shared_results:?}: {stderr}"
    );
    let published = stderr
        .lines()
        .find_map(|line| line.strip_prefix("tsrs: shared results: "))
        .and_then(|totals| totals.split(", ").find_map(|t| t.strip_suffix(" published")))
        .unwrap_or_else(|| panic!("no shared results totals in stderr: {stderr}"))
        .parse()
        .unwrap();
    (String::from_utf8_lossy(&out.stdout).into_owned(), published)
}

#[test]
fn fast_compilation_shares_results_only_when_asked() {
    let dir = scratch();
    let (shared_output, published) = tsrs(&dir, &["--fast", "--checkers", "2"], Some("1"));
    assert!(published >= 1, "TSRS_SHARED_RESULTS=1 published {published} shared results");
    assert!(
        shared_output.contains(r#"Type '"blue" | "red"' is not assignable to type '"green"'."#),
        "{shared_output}"
    );

    let batch = &["--fast", "--checkers", "2"][..];
    let incremental = &["--fast", "--checkers", "2", "--incremental"][..];
    for args in [batch, incremental] {
        let (unshared_output, published) = tsrs(&dir, args, None);
        assert_eq!(published, 0, "{args:?}");
        assert_eq!(shared_output, unshared_output);
    }

    // One checker: nothing could import what it publishes.
    for one_checker in [&["--fast", "--singleThreaded"][..], &["--fast", "--checkers", "1"]] {
        let (output, published) = tsrs(&dir, one_checker, Some("1"));
        assert_eq!(published, 0, "{one_checker:?} with TSRS_SHARED_RESULTS=1");
        assert_eq!(shared_output, output);
    }

    let (default_mode_output, published) = tsrs(&dir, &["--checkers", "2"], Some("1"));
    assert_eq!(published, 0, "default mode with TSRS_SHARED_RESULTS=1");
    assert_eq!(shared_output, default_mode_output);
    let _ = std::fs::remove_dir_all(&dir);
}

// Issue #1481: with sharing, the checker of main.ts takes the type of an exported value from the other checker instead
// of computing it, creates the types that it compares in another order, and accepts them. In each of these assignments
// that hid the error of both cases in every run.
#[test]
fn fast_reports_a_mistake_three_levels_deep() {
    for case in ["shared-results-nested-iterables", "shared-results-nested-records"] {
        let dir =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/regressions").join(case);
        let expected = std::fs::read_to_string(dir.join("expected.txt")).unwrap();
        for seed in ["2", "16", "17"] {
            let assignment = format!("random:{seed}");
            for _ in 0..3 {
                let args = ["--fast", "--checkers", "2", "--checkerAssignment", &assignment];
                assert_eq!(tsrs(&dir, &args, None).0, expected, "{case} {assignment}");
            }
        }
    }
}

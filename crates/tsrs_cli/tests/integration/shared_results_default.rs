// A one-shot `--fast` compilation shares finished top-level variable types between its checkers unless
// `TSRS_SHARED_RESULTS=0`; default mode (Go-compatible history) and a compilation with one checker never do, whatever
// the variable says (crates/tsrs_checker/src/sharedresults.rs, notes/design-shared-results.md). `TSRS_SHARED_RESULTS_STATS=1` prints how
// many results were published: `color` in shared.ts is a top-level const whose type, `"red" | "blue"`, is in the shared
// category, and both a.ts and b.ts need it. Whether the second checker imports it depends on timing, so the test checks
// that it was published, and that the diagnostics, which print that union, are the same with sharing off.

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
fn one_shot_fast_compilation_shares_results_unless_turned_off() {
    let dir = scratch();
    let (shared_output, published) = tsrs(&dir, &["--fast", "--checkers", "2"], None);
    assert!(published >= 1, "--fast published {published} shared results");
    assert!(
        shared_output.contains(r#"Type '"blue" | "red"' is not assignable to type '"green"'."#),
        "{shared_output}"
    );

    let (unshared_output, published) = tsrs(&dir, &["--fast", "--checkers", "2"], Some("0"));
    assert_eq!(published, 0, "--fast with TSRS_SHARED_RESULTS=0");
    assert_eq!(shared_output, unshared_output);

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

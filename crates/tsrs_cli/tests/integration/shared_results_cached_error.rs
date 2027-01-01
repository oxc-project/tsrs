// Checking publisher.ts calls f() before computing v = !f(). Only the first call reports TS2705
// in lib.ts. Put lib.es5.d.ts on lib.ts's checker to give the other checker time to publish v.
// In the return type case, g() returns !f() instead of assigning it to v.
// Each run must have Go's output, even if the two checkers happen to race.
use std::path::{Path, PathBuf};
use std::process::Command;

fn case(suffix: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/regressions")
        .join(format!("shared-results-cached-error{suffix}"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Check,
    Incremental,
    NoEmitOnError,
}

fn check(dir: &Path, assignment: &str, mode: Mode) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tsrs"));
    cmd.env("TSRS_STAT_CACHE_DIR", crate::test_stat_cache_dir());
    cmd.current_dir(dir).args([
        "-p",
        ".",
        "--pretty",
        "false",
        "--fast",
        "--checkers",
        "2",
        "--checkerAssignment",
        assignment,
    ]);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("TSRS_") {
            cmd.env_remove(key);
        }
    }
    let info =
        std::env::temp_dir().join(format!("tsrs-cross-file-{}.tsbuildinfo", std::process::id()));
    let out_dir = info.with_extension("out");
    if mode == Mode::Incremental {
        let _ = std::fs::remove_file(&info);
        cmd.args(["--incremental", "--tsBuildInfoFile"]).arg(&info);
    } else if mode == Mode::NoEmitOnError {
        cmd.args(["--noEmit", "false", "--noEmitOnError", "--outDir"]).arg(&out_dir);
        assert!(!out_dir.exists());
    }
    let output = cmd
        .env("TSRS_SHARED_RESULTS_STATS", "1")
        .env("TSRS_SHARED_RESULTS_LOG", "1")
        .output()
        .unwrap();
    if mode == Mode::Incremental {
        let _ = std::fs::remove_file(info);
    } else if mode == Mode::NoEmitOnError {
        assert!(!out_dir.exists(), "emitted files despite errors");
    }
    let stderr = String::from_utf8(output.stderr).unwrap();
    let status = if mode == Mode::NoEmitOnError { 1 } else { 2 };
    assert_eq!(output.status.code(), Some(status), "{} {assignment}: {stderr}", dir.display());
    let expected = std::fs::read_to_string(dir.join("expected.txt")).unwrap();
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        expected,
        "{} {assignment}: {stderr}",
        dir.display()
    );
    stderr
}

#[test]
fn importing_a_cached_type_keeps_the_error_and_uses_its_directive() {
    for (suffix, mode) in [
        ("", Mode::Check),
        ("", Mode::Incremental),
        ("-return", Mode::Check),
        ("-return", Mode::Incremental),
        ("-expected", Mode::Check),
        ("-expected", Mode::NoEmitOnError),
        ("-ignored", Mode::Check),
    ] {
        let dir = case(suffix);
        let mut imported = false;
        for _ in 0..5 {
            let log = check(&dir, "file:checkers.txt", mode);
            imported |= log.contains("tsrs: shared results: 1 imported,");
        }
        assert!(imported, "{} {mode:?}: no run imported a shared result", dir.display());
    }
}

#[test]
fn a_later_caller_does_not_hide_an_earlier_error() {
    // q.ts runs first on its checker but comes after lib.ts in Go. Its cached return type must
    // not let lib.ts import v before lib.ts has collected its diagnostics.
    let dir = case("-later");
    let mut paused = false;
    for _ in 0..5 {
        let log = check(&dir, "file:checkers.txt", Mode::Check);
        paused |= log.contains("a diagnostic in an earlier file not collected yet");
    }
    assert!(paused, "no run prevented q.ts from publishing v");
    for seed in [13, 35, 56] {
        check(&dir, &format!("random:{seed}"), Mode::Check);
    }
}

#[test]
fn a_call_after_the_declaration_file_is_collected_does_not_add_an_error() {
    // Without the import back to publisher.ts, Go collects lib.ts before the call to f().
    // The same output as the suppressed case is required here without any directive.
    let source = case("-expected");
    let dir = std::env::temp_dir().join(format!("tsrs-late-call-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["tsconfig.json", "publisher.ts", "checkers.txt", "expected.txt"] {
        std::fs::copy(source.join(name), dir.join(name)).unwrap();
    }
    std::fs::write(dir.join("lib.ts"), "export async function f() {}\n").unwrap();
    check(&dir, "file:checkers.txt", Mode::Check);
    std::fs::remove_dir_all(dir).unwrap();
}

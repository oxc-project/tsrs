// `--maxMemory` (tsrs_compiler checkerpool.rs `retire_checker`, notes/mem-recycle-checkers.md): above the target,
// the `--noEmit` type-check pass retires its largest checker and checks the rest of that checker's files with a fresh
// one. With a 1 MiB target and no minimum checker size (TSRS_RETIRE_MIN=0) checkers are retired after nearly every
// file. Each case of
// testdata/regressions must still print its expected output (expected.txt, tsgo-ref's, or expected.fast.txt where
// --fast's history differs), also in poison mode (TSRS_ARENA_POISON=1:
// a retired checker's region is filled with 0xA5 and kept, so any later read of it crashes), and with the relation
// caches emptied after every file. A case with a base-type cycle has expected.canonical.txt: `--fast` checks it the way
// default mode does, which retires no checker, so it runs with a named assignment, which keeps `--fast`'s history.

use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

fn run(dir: &Path, checkers: &str, poison: bool, extended: bool) -> String {
    run_with(dir, checkers, poison, extended, None)
}

// `relation_limit`: TSRS_RELATION_CACHE_LIMIT (Some(0): the relation caches are emptied after every file).
fn run_with(
    dir: &Path,
    checkers: &str,
    poison: bool,
    extended: bool,
    relation_limit: Option<&str>,
) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tsrs"));
    cmd.current_dir(dir).args([
        "-p",
        ".",
        "--pretty",
        "false",
        "--checkers",
        checkers,
        "--maxMemory",
        "1M",
        "--fast",
    ]);
    cmd.env("TSRS_RETIRE_MIN", "0");
    if extended {
        cmd.arg("--extendedDiagnostics");
    }
    if dir.join("expected.canonical.txt").is_file() {
        cmd.args(["--checkerAssignment", "locality"]);
    }
    for var in ["TSRS_CHECKER_ASSIGNMENT", "TSRS_FILE_TIMES", "TSRS_MAX_MEMORY"] {
        cmd.env_remove(var);
    }
    match relation_limit {
        Some(limit) => cmd.env("TSRS_RELATION_CACHE_LIMIT", limit),
        None => cmd.env_remove("TSRS_RELATION_CACHE_LIMIT"),
    };
    if poison {
        cmd.env("TSRS_ARENA_POISON", "1");
    } else {
        cmd.env_remove("TSRS_ARENA_POISON");
    }
    let out = cmd.output().expect("run tsrs");
    assert!(
        matches!(out.status.code(), Some(0 | 2)),
        "{}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    // Resolution traces print absolute paths; expected.txt has <dir> for the case's directory (tools/regressions.sh).
    let here = std::fs::canonicalize(dir).unwrap();
    String::from_utf8_lossy(&out.stdout).replace(here.to_str().unwrap(), "<dir>")
}

#[test]
fn retired_checkers_report_what_one_checker_reports() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/regressions");
    let mut cases: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.join("expected.txt").is_file())
        .collect();
    cases.sort();
    // The cases are independent processes; run them on all cores (serially this test was most of `cargo test`).
    let next = AtomicUsize::new(0);
    let retired = AtomicUsize::new(0);
    let threads =
        std::thread::available_parallelism().map_or(4, std::num::NonZero::get).min(cases.len());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                while let Some(dir) = cases.get(next.fetch_add(1, Ordering::Relaxed)) {
                    retired.fetch_add(check_case(dir), Ordering::Relaxed);
                }
            });
        }
    });
    let retired = retired.into_inner();
    // Most cases are `--noEmit` checks that retire a checker at least once.
    assert!(retired >= cases.len(), "only {retired} checkers retired over {} cases", cases.len());
}

// Checks one case and returns how many checkers its `--extendedDiagnostics` run retired.
fn check_case(dir: &Path) -> usize {
    // These runs use --fast: a case whose fast history differs from Go's has expected.fast.txt (tools/regressions.sh).
    let expected = ["expected.canonical.txt", "expected.fast.txt", "expected.txt"]
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
        .map(|path| std::fs::read_to_string(path).unwrap())
        .unwrap();
    for (checkers, poison) in [("2", true), ("3", false)] {
        assert_eq!(
            run(dir, checkers, poison, false),
            expected,
            "{} --checkers {checkers} poison={poison}",
            dir.display()
        );
    }
    assert_eq!(
        run_with(dir, "2", false, false, Some("0")),
        expected,
        "{} relation caches emptied after every file",
        dir.display()
    );
    let stats = run(dir, "2", false, true);
    stats
        .lines()
        .find_map(|l| l.strip_prefix("Checkers: retired:"))
        .map_or(0, |n| n.trim().parse::<usize>().unwrap())
}

// The CLI's `--noEmit` check frees the tree of each leaf file once it is checked (TSRS_FREE_LEAVES, tsrs_compiler
// fileregions.rs, notes/mem-free-leaf-files.md). In testdata/regressions/leaf-alternative-containers, leaf.test.ts is
// a leaf (predicted by its name) that is checked and freed before a.ts (one checker, program order: q.ts, m.ts,
// leaf.test.ts, a.ts). a.ts's error prints `{ a: Q; }` with the object literal as the enclosing declaration; `Q` is
// not imported there, so the node builder searches every module of the program for one that re-exports it
// (getAlternativeContainingModules), which must pass over the freed leaf.test.ts (`Checker::is_unreadable_check_leaf`).
// Without that guard the poison run (TSRS_ARENA_POISON=1: freed memory is filled with 0xA5 and kept) crashes, failing
// this test. Each case runs in the default mode (Go's check history) and in fast mode: both free leaves.

use std::path::Path;
use std::process::Command;

fn case_dir(case: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/regressions").join(case)
}

fn run(case: &str, fast: bool, free_leaves: &str, poison: bool) -> (String, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tsrs"));
    cmd.current_dir(case_dir(case))
        .args(["-p", ".", "--pretty", "false", "--singleThreaded"])
        .args(["--fast", if fast { "true" } else { "false" }])
        .env("TSRS_FREE_LEAVES", free_leaves);
    for var in ["TSRS_CHECKER_ASSIGNMENT", "TSRS_FILE_TIMES", "TSRS_FAST"] {
        cmd.env_remove(var);
    }
    if poison {
        cmd.env("TSRS_ARENA_POISON", "1");
    } else {
        cmd.env_remove("TSRS_ARENA_POISON");
    }
    let out = cmd.output().expect("run tsrs");
    assert_eq!(
        out.status.code(),
        Some(2),
        "fast={fast} TSRS_FREE_LEAVES={free_leaves} poison={poison}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn freed_leaf_is_skipped_by_the_alternative_container_search() {
    let case = "leaf-alternative-containers";
    let expected = std::fs::read_to_string(case_dir(case).join("expected.txt")).unwrap();
    let cases = [
        ("1", false),
        ("0", false),
        ("keep", false),
        ("stats", false),
        ("stats", true),
        ("all,stats", false),
        ("all,stats", true),
    ];
    for (fast, (free_leaves, poison)) in
        [false, true].into_iter().flat_map(|f| cases.map(|c| (f, c)))
    {
        let (stdout, stderr) = run(case, fast, free_leaves, poison);
        assert_eq!(stdout, expected, "fast={fast} TSRS_FREE_LEAVES={free_leaves} poison={poison}");
        // leaf.test.ts and a.ts are leaves (nothing imports them); q.ts and m.ts are imported. Only leaf.test.ts is
        // predicted, unless every file gets a region (`all`).
        if free_leaves == "stats" {
            assert!(
                stderr.contains("leaf files: 1 of 4 checked files (1 more not predicted")
                    && stderr.contains("freed 1 "),
                "{stderr}"
            );
        }
        if free_leaves == "all,stats" {
            assert!(
                stderr.contains("leaf files: 2 of 4 checked files (0 more not predicted")
                    && stderr.contains("freed 2 "),
                "{stderr}"
            );
        }
    }
}

// testdata/regressions/leaf-structural-instantiation: the freed leaf.test.ts instantiates G<{ a: number }> with an
// object literal type of its own; other.ts, checked afterwards by the same checker, instantiates G with a structurally
// identical type and prints it in an error. The checker's instantiation and relation caches are keyed by type ids,
// not structure, so other.ts never reaches the leaf's types or nodes: the poison run must print tsgo-ref's output.
#[test]
fn structurally_identical_instantiation_after_a_freed_leaf() {
    let case = "leaf-structural-instantiation";
    let expected = std::fs::read_to_string(case_dir(case).join("expected.txt")).unwrap();
    let cases = [("stats", false), ("stats", true), ("0", false)];
    for (fast, (free_leaves, poison)) in
        [false, true].into_iter().flat_map(|f| cases.map(|c| (f, c)))
    {
        let (stdout, stderr) = run(case, fast, free_leaves, poison);
        assert_eq!(stdout, expected, "fast={fast} TSRS_FREE_LEAVES={free_leaves} poison={poison}");
        if free_leaves == "stats" {
            // leaf.test.ts is freed; index.ts is a leaf too, but not predicted.
            assert!(
                stderr.contains("leaf files: 1 of 4 checked files (1 more not predicted")
                    && stderr.contains("freed 1 "),
                "{stderr}"
            );
        }
    }
}

// testdata/regressions/leaf-alias-resolution-scan: a.ts's error asks every module whether it re-exports `Q`; asking
// c.ts resolves its `export =` alias, which checks the class expression, whose error asks again while that resolution
// is in progress. The inner scan is the loop that does not use the module export index, so it passes over the freed
// leaf.test.ts, whose export table has an entry. The poison run must print tsgo-ref's output, TS2303 included.
#[test]
fn freed_leaf_is_skipped_by_a_scan_inside_alias_resolution() {
    let case = "leaf-alias-resolution-scan";
    let expected = std::fs::read_to_string(case_dir(case).join("expected.txt")).unwrap();
    let cases = [("stats", false), ("stats", true), ("0", false)];
    for (fast, (free_leaves, poison)) in
        [false, true].into_iter().flat_map(|f| cases.map(|c| (f, c)))
    {
        let (stdout, stderr) = run(case, fast, free_leaves, poison);
        assert_eq!(stdout, expected, "fast={fast} TSRS_FREE_LEAVES={free_leaves} poison={poison}");
        if free_leaves == "stats" {
            assert!(stderr.contains("freed 1 "), "{stderr}");
        }
    }
}

// A warm `--incremental` run checks the files without stored diagnostics, and frees the clean leaves among them as a
// cold run does. Here the edit changes what lib.ts exports, so lib.test.ts (a predicted leaf that imports it) is
// checked again and freed; other.test.ts imports nothing that changed, keeps its stored diagnostics and is not
// checked. The diagnostics and the tsbuildinfo must equal those of a run that frees nothing, also in the poison run.
#[test]
fn warm_incremental_run_frees_the_leaves_it_checks() {
    let dir =
        std::env::temp_dir().join(format!("tsrs-warm-incremental-leaves-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
    write(
        "tsconfig.json",
        r#"{ "compilerOptions": { "strict": true, "noEmit": true, "incremental": true, "tsBuildInfoFile": "./out.tsbuildinfo" } }"#,
    );
    write(
        "lib.ts",
        "export interface Shape { side: number }\nexport const unit: Shape = { side: 1 };\n",
    );
    write("user.ts", "import { unit } from \"./lib\";\nexport const doubled = unit.side * 2;\n");
    write(
        "lib.test.ts",
        "import { unit } from \"./lib\";\nexport const checked: number = unit.side;\n",
    );
    write("standalone.ts", "export const one = 1;\n");
    write(
        "other.test.ts",
        "import { one } from \"./standalone\";\nexport const two: number = one + 1;\n",
    );

    let run = |free_leaves: &str, poison: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_tsrs"));
        cmd.current_dir(&dir)
            .args(["-p", ".", "--pretty", "false", "--singleThreaded"])
            .env("TSRS_STAT_CACHE_DIR", crate::test_stat_cache_dir())
            .env("TSRS_FREE_LEAVES", free_leaves);
        for var in ["TSRS_CHECKER_ASSIGNMENT", "TSRS_FILE_TIMES", "TSRS_FAST"] {
            cmd.env_remove(var);
        }
        if poison {
            cmd.env("TSRS_ARENA_POISON", "1");
        } else {
            cmd.env_remove("TSRS_ARENA_POISON");
        }
        let out = cmd.output().expect("run tsrs");
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
            std::fs::read(dir.join("out.tsbuildinfo")).unwrap(),
        )
    };

    // Cold: both predicted leaves are checked and freed.
    let (status, stdout, stderr, cold_info) = run("stats", false);
    assert_eq!((status, stdout.as_str()), (Some(0), ""), "{stderr}");
    assert!(stderr.contains("freed 2 "), "{stderr}");

    // The edit: `side` becomes a string, so lib.ts, user.ts and lib.test.ts report errors or are checked again.
    write(
        "lib.ts",
        "export interface Shape { side: string }\nexport const unit: Shape = { side: \"1\" };\n",
    );
    let mut results = Vec::new();
    for (free_leaves, poison) in [("0", false), ("stats", false), ("stats", true)] {
        std::fs::write(dir.join("out.tsbuildinfo"), &cold_info).unwrap();
        let (status, stdout, stderr, info) = run(free_leaves, poison);
        assert_eq!(status, Some(2), "TSRS_FREE_LEAVES={free_leaves} poison={poison}: {stderr}");
        assert!(stdout.contains("lib.test.ts(2,14): error TS2322"), "{stdout}");
        if free_leaves == "stats" {
            // lib.test.ts has an error, so its tree stays for the build info; nothing else is a checked leaf.
            assert!(stderr.contains("freed 0 "), "{stderr}");
        }
        results.push((stdout, info));
    }
    assert!(results.iter().all(|r| r == &results[0]), "runs differ");

    // An edit that keeps lib.test.ts clean: it is checked again and freed; other.test.ts is not checked.
    write(
        "lib.ts",
        "export interface Shape { side: number; name?: string }\nexport const unit: Shape = { side: 1 };\n",
    );
    let mut results = Vec::new();
    for (free_leaves, poison) in [("0", false), ("stats", false), ("stats", true)] {
        std::fs::write(dir.join("out.tsbuildinfo"), &cold_info).unwrap();
        let (status, stdout, stderr, info) = run(free_leaves, poison);
        assert_eq!((status, stdout.as_str()), (Some(0), ""), "{stderr}");
        if free_leaves == "stats" {
            assert!(stderr.contains("freed 1 "), "{stderr}");
        }
        results.push((stdout, info));
    }
    assert!(results.iter().all(|r| r == &results[0]), "runs differ");
    assert_ne!(results[0].1, cold_info, "the edit changes the build info");
    let _ = std::fs::remove_dir_all(&dir);
}

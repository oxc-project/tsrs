// `--checkerCostCache` (crates/tsrs_compiler/src/checkerpool.rs, notes/perf-balance.md): with a cache written at the
// same checker count, each group of files starts on the checker that ran it last time, and then single groups move off
// the slowest checker while that lowers the predicted maximum. Two big files on one checker cannot be separated that
// way (moving either makes its destination the slowest), so `spread_big_groups` moves big groups apart first.
// The test seeds a cache in which big_a.ts and big_b.ts (1 s each) ran on checker 0 and 27 small files (0.1 s each) on
// checkers 1-3, checks that the planned assignment (TSRS_ASSIGNMENT_DUMP) puts the two big files on different
// checkers, and that the diagnostics are the same without the cache, with the seeded cache, and over runs that rewrite
// it.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

const CHECKERS: usize = 4;
const SMALL_FILES: usize = 27;

fn scratch() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tsrs-checker-cost-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut files = vec![
        (
            "tsconfig.json".to_string(),
            r#"{"compilerOptions":{"strict":true,"noEmit":true,"skipLibCheck":true},"include":["*.ts"]}"#
                .to_string(),
        ),
        (
            "big_a.ts".into(),
            "export interface Shape { kind: \"circle\" | \"square\"; size: number }\n\
             export function area(s: Shape): number { return s.kind === \"circle\" ? 3 * s.size * s.size : s.size * s.size; }\n\
             export const triangle: Shape = { kind: \"triangle\", size: 1 };\n"
                .into(),
        ),
        (
            "big_b.ts".into(),
            "import { area, type Shape } from \"./big_a\";\n\
             export type Pair<T> = { first: T; second: T };\n\
             export const shapes: Pair<Shape> = { first: { kind: \"circle\", size: 1 }, second: { kind: \"square\", size: \"2\" } };\n\
             export const label: string = area(shapes.first);\n"
                .into(),
        ),
    ];
    for i in 0..SMALL_FILES {
        files.push((
            format!("small_{i:02}.ts"),
            format!(
                "import type {{ Shape }} from \"./big_a\";\n\
                 import type {{ Pair }} from \"./big_b\";\n\
                 export const kinds{i}: Pair<Shape[\"kind\"]> = {{ first: \"circle\", second: \"hexagon{i}\" }};\n"
            ),
        ));
    }
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
    dir
}

fn is_big(path: &str) -> bool {
    path.ends_with("/big_a.ts") || path.ends_with("/big_b.ts")
}

/// The exit code and diagnostics of `tsrs --fast --checkers 4 <args>`.
fn tsrs(dir: &Path, args: &[&str], dump: Option<&Path>) -> (Option<i32>, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tsrs"));
    cmd.current_dir(dir)
        .args(["-p", ".", "--pretty", "false", "--fast", "--checkers", &CHECKERS.to_string()])
        .args(args);
    for var in [
        "TSRS_FAST",
        "TSRS_CHECKER_ASSIGNMENT",
        "TSRS_CHECKER_COST_CACHE",
        "TSRS_HISTORY",
        "TSRS_ASSIGNMENT_DUMP",
    ] {
        cmd.env_remove(var);
    }
    if let Some(dump) = dump {
        cmd.env("TSRS_ASSIGNMENT_DUMP", dump);
    }
    let out = cmd.output().unwrap();
    assert!(
        matches!(out.status.code(), Some(1 | 2)),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code(), String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Rewrites the cache a run wrote: the big files cost 1 s each on checker 0, the small ones 0.1 s each on checkers 1-3.
fn seed(cache: &Path) {
    let text = std::fs::read_to_string(cache).unwrap();
    let mut lines = text.lines();
    let header = lines.next().unwrap();
    assert!(header.ends_with(&format!(" checkers={CHECKERS}")), "{text}");
    let mut seeded = format!("{header}\n");
    let (mut big, mut small) = (0, 0);
    for line in lines {
        let path = line.splitn(3, '\t').nth(2).unwrap();
        let (seconds, checker) = if is_big(path) {
            big += 1;
            (1.0, 0)
        } else {
            small += 1;
            (0.1, 1 + small % (CHECKERS - 1))
        };
        writeln!(seeded, "{seconds:.6}\t{checker}\t{path}").unwrap();
    }
    assert_eq!((big, small), (2, SMALL_FILES), "{text}");
    std::fs::write(cache, seeded).unwrap();
}

#[test]
fn big_files_from_one_checker_are_spread_and_output_is_unchanged() {
    let dir = scratch();
    let cache = dir.join("cost-cache.txt");
    let cache_args = ["--checkerCostCache", cache.to_str().unwrap()];
    let expected = tsrs(&dir, &[], None);
    assert!(expected.1.contains("error TS"), "{}", expected.1);

    assert_eq!(tsrs(&dir, &cache_args, None), expected, "first run with an empty cache");
    seed(&cache);
    let plan = dir.join("plan");
    assert_eq!(tsrs(&dir, &cache_args, Some(&plan)), expected, "run with the seeded cache");
    let mut big_files = [0usize; CHECKERS];
    for line in std::fs::read_to_string(dir.join("plan.files.tsv")).unwrap().lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        if is_big(fields[7]) {
            big_files[fields[6].parse::<usize>().unwrap()] += 1;
        }
    }
    assert_eq!(big_files.iter().sum::<usize>(), 2, "{big_files:?}");
    assert!(
        !(big_files.contains(&0) && big_files.iter().any(|&n| n > 1)),
        "a checker holds two big files while another holds none: {big_files:?}"
    );

    for run in 1..=3 {
        assert_eq!(tsrs(&dir, &cache_args, None), expected, "run {run} after the seeded one");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

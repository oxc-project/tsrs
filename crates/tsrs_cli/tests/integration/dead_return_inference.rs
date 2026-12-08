// Return-type inference that cannot add a candidate (crates/tsrs_checker/src/deadreturn.rs). In
// testdata/regressions/return-inference-class-copies, `plugin()`'s declared return type names none of its type
// parameters, yet tsgo walks the two copies of `App` for 383,600 steps when inferring from `use`'s parameter type.
// Default mode makes that walk as tsgo does, to the same instantiation count; --fast stops it after 100,000 steps and
// reports TS2589 at the call. expected.txt is tsgo-ref's output, expected.fast.txt tsrs's.

use std::path::{Path, PathBuf};
use std::process::Command;

/// tsgo-ref's `Instantiations:` for the fixture single-threaded and at its default 4 checkers.
const TSGO_INSTANTIATIONS_1: u64 = 1_106_032;
const TSGO_INSTANTIATIONS_4: u64 = 1_107_287;

fn case() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/regressions/return-inference-class-copies")
}

fn expected(file: &str) -> String {
    std::fs::read_to_string(case().join(file)).unwrap()
}

/// The diagnostics and the instantiation count of one run.
fn run(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> (String, u64) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tsrs"));
    cmd.current_dir(dir).args(["-p", ".", "--pretty", "false", "--extendedDiagnostics"]).args(args);
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("TSRS_") {
            cmd.env_remove(name);
        }
    }
    let out = cmd.envs(env.iter().copied()).output().unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    let mut diagnostics = String::new();
    for line in stdout.lines().take_while(|l| l.contains(": error TS") || l.starts_with(' ')) {
        diagnostics.push_str(line);
        diagnostics.push('\n');
    }
    let expected_code = if diagnostics.is_empty() { 0 } else { 2 };
    assert_eq!(out.status.code(), Some(expected_code), "{args:?} {env:?}: {stdout}");
    let instantiations = stdout
        .lines()
        .find_map(|l| l.strip_prefix("Instantiations:"))
        .expect("an Instantiations: line")
        .trim()
        .parse()
        .unwrap();
    (diagnostics, instantiations)
}

#[test]
fn default_mode_walks_to_the_end_as_tsgo_does() {
    let tsgo = expected("expected.txt");
    assert_eq!(run(&case(), &["--singleThreaded"], &[]), (tsgo.clone(), TSGO_INSTANTIATIONS_1));
    assert_eq!(run(&case(), &[], &[]), (tsgo, TSGO_INSTANTIATIONS_4));
}

#[test]
fn fast_mode_stops_the_walk_and_reports_ts2589() {
    let off = [("TSRS_DEAD_RETURN_INFERENCE", "0")];
    for args in [&["--fast", "--singleThreaded"][..], &["--fast", "--checkers", "4"], &["--fast"]] {
        let (diagnostics, instantiations) = run(&case(), args, &[]);
        assert_eq!(diagnostics, expected("expected.fast.txt"), "{args:?}");
        let (_, walked_to_the_end) = run(&case(), args, &off);
        assert!(
            instantiations < walked_to_the_end,
            "{args:?}: {instantiations} vs {walked_to_the_end}"
        );
    }
}

#[test]
fn fast_mode_walks_to_the_end_under_the_budget_or_when_off() {
    let tsgo = (expected("expected.txt"), TSGO_INSTANTIATIONS_1);
    let args = ["--fast", "--singleThreaded"];
    assert_eq!(run(&case(), &args, &[("TSRS_DEAD_RETURN_BUDGET", "400000")]), tsgo);
    assert_eq!(run(&case(), &args, &[("TSRS_DEAD_RETURN_INFERENCE", "0")]), tsgo);
}

// A return type that names a type parameter is inferred from the contextual type even with a budget of one step: only
// `none()`'s walk, which can add nothing, stops (tsgo-ref reports no error here).
const LIB: &str = "export interface Box<T> { value: T }
export declare function box<T>(): { value: T };
export declare function boxed<T>(): Box<T>;
export declare function nested<T>(): { inner: { value: T[] } };
export declare function none<T>(options?: T): { value: string };
";

const SOURCE: &str = "import { box, boxed, nested, none, type Box } from \"./lib\";
export const a: { value: string } = box();
export const b: Box<number> = boxed();
export const c: { inner: { value: boolean[] } } = nested();
export const d: { value: string } = none();
";

#[test]
fn only_walks_that_cannot_add_a_candidate_stop() {
    let dir =
        std::env::temp_dir().join(format!("tsrs-dead-return-inference-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("lib.d.ts"), LIB).unwrap();
    std::fs::write(dir.join("a.ts"), SOURCE).unwrap();
    std::fs::write(
        dir.join("tsconfig.json"),
        r#"{"compilerOptions":{"strict":true,"noEmit":true,"types":[]},"files":["a.ts"]}"#,
    )
    .unwrap();
    let budget = [("TSRS_DEAD_RETURN_BUDGET", "1")];
    assert_eq!(run(&dir, &["--singleThreaded"], &budget).0, "");
    assert_eq!(
        run(&dir, &["--fast", "--singleThreaded"], &budget).0,
        "a.ts(5,37): error TS2589: Type instantiation is excessively deep and possibly infinite.\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

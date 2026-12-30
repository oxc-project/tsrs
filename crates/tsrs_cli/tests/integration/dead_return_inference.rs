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

fn regression(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/regressions").join(name)
}

fn case() -> PathBuf {
    regression("return-inference-class-copies")
}

fn expected(file: &str) -> String {
    std::fs::read_to_string(case().join(file)).unwrap()
}

/// The diagnostics and the instantiation count of one run.
fn run(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> (String, u64) {
    run_project(dir, ".", args, env)
}

/// `run` for the project `project` (a directory or a tsconfig file) in `dir`.
fn run_project(dir: &Path, project: &str, args: &[&str], env: &[(&str, &str)]) -> (String, u64) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tsrs"));
    cmd.current_dir(dir)
        .args(["-p", project, "--pretty", "false", "--extendedDiagnostics"])
        .args(args);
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

// The whole walk makes tsgo's instantiations one for one. --fast also skips counted instantiations that are not part of
// that decision (`lazy_members`: here the extends types of deferred conditional types with `infer`), so the count is
// compared with tsgo's with those shortcuts off. With them on, a walk under the budget must equal a walk without one.
#[test]
fn fast_mode_walks_to_the_end_under_the_budget_or_when_off() {
    let tsgo = (expected("expected.txt"), TSGO_INSTANTIATIONS_1);
    let args = ["--fast", "--singleThreaded"];
    let under_budget = ("TSRS_DEAD_RETURN_BUDGET", "400000");
    let off = ("TSRS_DEAD_RETURN_INFERENCE", "0");
    for walk in [under_budget, off] {
        assert_eq!(run(&case(), &args, &[walk, ("TSRS_LAZY_MEMBERS", "0")]), tsgo, "{walk:?}");
    }
    let walked_to_the_end = run(&case(), &args, &[off]);
    assert_eq!(walked_to_the_end.0, tsgo.0);
    assert_eq!(run(&case(), &args, &[under_budget]), walked_to_the_end);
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

/// Which of call.ts and heavy.ts the program of `project` lists, and so one checker checks, first.
fn checked_first(dir: &Path, project: &str) -> &'static str {
    let out = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .current_dir(dir)
        .args(["-p", project, "--listFilesOnly"])
        .output()
        .unwrap();
    let files = String::from_utf8(out.stdout).unwrap();
    let position = |name: &str| files.find(name).unwrap_or_else(|| panic!("{name} in {files}"));
    if position("call.ts") < position("heavy.ts") { "call.ts" } else { "heavy.ts" }
}

// testdata/regressions/return-inference-nested-resolution: `trivial()`'s budgeted walk from `Context` to its return
// type takes three steps of its own, but when call.ts is checked before heavy.ts its step into `p` resolves
// `typeof heavy` and so checks `heavy`'s initializer, whose own walk has no budget and takes 383,600 steps. Only the
// budgeted walk's own steps count, so --fast prints tsgo-ref's output (expected.txt) whichever file is checked first,
// at every checker count and assignment.
#[test]
fn steps_of_other_walks_made_during_the_walk_do_not_count() {
    let dir = regression("return-inference-nested-resolution");
    let tsgo = std::fs::read_to_string(dir.join("expected.txt")).unwrap();
    for (project, first) in
        [("tsconfig.json", "call.ts"), ("tsconfig.heavy-first.json", "heavy.ts")]
    {
        assert_eq!(checked_first(&dir, project), first, "{project}");
        let runs: [&[&str]; 5] = [
            &["--fast", "--singleThreaded"],
            &["--fast", "--checkers", "2"],
            &["--fast", "--checkers", "4"],
            &["--fast", "--checkers", "4", "--checkerAssignment", "random:1"],
            &["--fast", "--checkers", "4", "--checkerAssignment", "random:2"],
        ];
        for args in runs {
            assert_eq!(run_project(&dir, project, args, &[]).0, tsgo, "{project} {args:?}");
        }
    }
}

// In return-inference-class-copies/memoized.ts, relating `plugin` to two function types makes the walk that
// `plugin()`'s budgeted walk makes, but with no budget, and the inference memo stores the second of them. The budgeted
// walk does not use the memo, so --fast reports the TS2589 at the call with the memo on, off or in shadow mode (shadow
// mode would walk a hit again with the budget). Default mode prints tsgo-ref's output (expected.memoized.txt).
#[test]
fn the_budgeted_walk_does_not_use_the_inference_memo() {
    let project = "tsconfig.memoized.json";
    let fast = expected("expected.memoized.fast.txt");
    for memo in ["1", "0", "shadow"] {
        let env = [("TSRS_INFER_MEMO", memo)];
        let args = ["--fast", "--singleThreaded"];
        assert_eq!(run_project(&case(), project, &args, &env).0, fast, "{memo}");
    }
    assert_eq!(run_project(&case(), project, &["--fast", "--checkers", "4"], &[]).0, fast);
    let tsgo = expected("expected.memoized.txt");
    assert_eq!(run_project(&case(), project, &["--singleThreaded"], &[]).0, tsgo);
}

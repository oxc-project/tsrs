// testdata/regressions/base-type-cycle-entry: the global interfaces `ProcessEnv` and `Env` extend each other
// (declared in env-a.d.ts, env-b.d.ts and env-c.d.ts, as @types/node, bun-types and expo do on drizzle-orm). Go
// resolves the cycle from whichever member a checker asks about first, and that member drops its base in the cycle:
// read-env.ts enters at `Env` (then `ProcessEnv` inherits `Env`'s optional `NODE_ENV`), spawn.ts at `ProcessEnv` (then
// it inherits `RequiredEnv`'s required one and spawn.ts gets a TS2322). So spawn.ts's error depends on whether
// read-env.ts was checked before it on its checker: tsgo 7.1.1-rc prints nothing single-threaded and at 1, 2 and 4
// checkers (expected.txt), and the error at 3 and 8. `--fast` finds the cycle before checking and checks the program
// the way default mode does (tsrs_checker cyclescan.rs), so it prints what tsgo prints at each checker count. With a
// named checker assignment `--fast` keeps its rule of entering every cycle at the member declared first in program
// order (`ProcessEnv`, which is also what tsgo-ref does with `--skipLibCheck false`): expected.canonical.txt
// (notes/fix-history-dependent-diagnostics.md).

use std::path::Path;
use std::process::Command;

fn case() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/regressions/base-type-cycle-entry")
}

fn run(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .current_dir(case())
        .args(["-p", ".", "--pretty", "false", "--fast"])
        .args(args)
        .env_remove("TSRS_CHECKER_ASSIGNMENT")
        .env_remove("TSRS_HISTORY")
        .env_remove("TSRS_BASE_CYCLE_SCAN")
        .output()
        .unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    let expected_code = if stdout.is_empty() { 0 } else { 2 };
    assert_eq!(
        out.status.code(),
        Some(expected_code),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    stdout
}

#[test]
fn fast_mode_checks_a_base_type_cycle_in_go_order() {
    let entered_at_env = std::fs::read_to_string(case().join("expected.txt")).unwrap();
    let entered_at_process_env =
        std::fs::read_to_string(case().join("expected.canonical.txt")).unwrap();
    assert_eq!(run(&["--singleThreaded"]), entered_at_env, "--singleThreaded");
    assert_eq!(run(&[]), entered_at_env, "Go's default checker count");
    for (checkers, expected) in [
        ("1", &entered_at_env),
        ("2", &entered_at_env),
        ("3", &entered_at_process_env),
        ("4", &entered_at_env),
        ("8", &entered_at_process_env),
    ] {
        assert_eq!(&run(&["--checkers", checkers]), expected, "--checkers {checkers}");
    }
}

#[test]
fn a_named_assignment_enters_the_cycle_at_its_first_declared_member() {
    let expected = std::fs::read_to_string(case().join("expected.canonical.txt")).unwrap();
    assert_eq!(run(&["--singleThreaded", "--checkerAssignment", "locality"]), expected);
    for checkers in ["1", "2", "3", "4"] {
        for seed in 1..=8 {
            let assignment = format!("random:{seed}");
            assert_eq!(
                run(&["--checkers", checkers, "--checkerAssignment", &assignment]),
                expected,
                "--checkers {checkers} {assignment}"
            );
        }
    }
    // Go's history: one checker checks read-env.ts first and enters the cycle at `Env`, as tsgo does.
    assert_eq!(run(&["--checkers", "1", "--checkerAssignment", "go"]), "");
}

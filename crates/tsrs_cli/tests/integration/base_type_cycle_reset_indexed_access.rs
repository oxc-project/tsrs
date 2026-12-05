// testdata/regressions/base-type-cycle-reset-indexed-access: `A` and `B` extend each other (cycle.ts), and `C`'s second
// base clause reads `B["a" | "b"]` while `C`'s base types are being resolved. Go resolves the cycle from whichever
// member a checker asks about first, and that member drops its base in the cycle:
// - entered at `B` (cycle.ts checked first, through `C`): `A` inherits `b`, `B` does not inherit `a`, so `B["a"]` is
//   the index signature's type and use.ts gets TS2322 (tsgo 7.1.1-rc single-threaded and at 1, 2 and 3 checkers:
//   expected.txt);
// - entered at `A` (use.ts on a checker of its own reads `A["b"]` first): `A` has no `b` (TS2339) and `B` inherits
//   `a` (tsgo at 4 and 8 checkers: expected.canonical.txt).
// `--fast` finds the cycle before checking and checks the program the way default mode does (tsrs_checker
// cyclescan.rs), so it prints what tsgo prints at each checker count. With a named checker assignment it keeps its
// rule of entering every cycle at the member declared first in program order, `A`
// (notes/fix-history-dependent-diagnostics.md), so expected.canonical.txt at every checker count. That rule resolves
// the cycle again when a checker entered it elsewhere, and the indexed-access memo (`TSRS_IA_MEMO`, on under
// `--fast`) used to keep the `B["a" | "b"]` that `C`'s base clause read before: one checker printed both errors, which
// no order of resolution gives, and `TSRS_IA_MEMO=shadow` panicked.

use std::path::Path;
use std::process::Command;

fn case() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/regressions/base-type-cycle-reset-indexed-access")
}

fn run(memo: Option<&str>, args: &[&str]) -> String {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tsrs"));
    command
        .current_dir(case())
        .args(["-p", ".", "--pretty", "false"])
        .args(args)
        .env_remove("TSRS_FAST")
        .env_remove("TSRS_CHECKER_ASSIGNMENT")
        .env_remove("TSRS_HISTORY")
        .env_remove("TSRS_BASE_CYCLE_SCAN")
        .env_remove("TSRS_IA_MEMO");
    if let Some(memo) = memo {
        command.env("TSRS_IA_MEMO", memo);
    }
    let out = command.output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "{memo:?} {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn fast_mode_resolves_indexed_accesses_again_after_a_base_type_cycle_reset() {
    let expected = std::fs::read_to_string(case().join("expected.canonical.txt")).unwrap();
    for memo in [None, Some("shadow")] {
        assert_eq!(
            run(memo, &["--fast", "--singleThreaded", "--checkerAssignment", "locality"]),
            expected,
            "{memo:?} --singleThreaded"
        );
        for checkers in ["1", "2", "3", "4"] {
            assert_eq!(
                run(memo, &["--fast", "--checkers", checkers, "--checkerAssignment", "locality"]),
                expected,
                "{memo:?} --checkers {checkers}"
            );
        }
    }
    for checkers in ["2", "4"] {
        for seed in 1..=4 {
            let assignment = format!("random:{seed}");
            assert_eq!(
                run(None, &["--fast", "--checkers", checkers, "--checkerAssignment", &assignment]),
                expected,
                "--checkers {checkers} {assignment}"
            );
        }
    }
}

#[test]
fn fast_mode_checks_a_base_type_cycle_in_go_order() {
    let entered_at_b = std::fs::read_to_string(case().join("expected.txt")).unwrap();
    let entered_at_a = std::fs::read_to_string(case().join("expected.canonical.txt")).unwrap();
    for memo in [None, Some("shadow")] {
        for (args, expected) in [
            (&["--singleThreaded"][..], &entered_at_b),
            (&["--checkers", "1"], &entered_at_b),
            (&["--checkers", "2"], &entered_at_b),
            (&["--checkers", "3"], &entered_at_b),
            (&["--checkers", "4"], &entered_at_a),
            (&["--checkers", "8"], &entered_at_a),
            (&[], &entered_at_a),
        ] {
            assert_eq!(
                &run(memo, &[&["--fast"][..], args].concat()),
                expected,
                "{memo:?} {args:?}"
            );
            // Default mode is the same.
            assert_eq!(&run(memo, args), expected, "{memo:?} default mode {args:?}");
        }
    }
}

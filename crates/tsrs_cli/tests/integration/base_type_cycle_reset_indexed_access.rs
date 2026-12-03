// testdata/regressions/base-type-cycle-reset-indexed-access: `A` and `B` extend each other (cycle.ts), and `C`'s second
// base clause reads `B["a" | "b"]` while `C`'s base types are being resolved. Go resolves the cycle from whichever
// member a checker asks about first, and that member drops its base in the cycle:
// - entered at `B` (cycle.ts checked first, through `C`): `A` inherits `b`, `B` does not inherit `a`, so `B["a"]` is
//   the index signature's type and use.ts gets TS2322 (tsgo-ref at 1, 2, 3 and 5 checkers);
// - entered at `A` (use.ts on a checker of its own reads `A["b"]` first): `A` has no `b` (TS2339) and `B` inherits
//   `a` (tsgo-ref at 4 and 8 checkers; expected.txt is its output at 4).
// With --fast tsrs enters every cycle at the member declared first in program order, `A`
// (notes/fix-history-dependent-diagnostics.md), so expected.txt at every checker count. The indexed-access memo
// (`TSRS_IA_MEMO`, on under --fast) used to keep the `B["a" | "b"]` that `C`'s base clause read before the cycle was
// resolved again from `A`: one checker printed both errors, which no order of resolution gives, and
// `TSRS_IA_MEMO=shadow` panicked.

use std::path::Path;
use std::process::Command;

const GO_ENTERED_AT_B: &str = "use.ts(3,7): error TS2322: Type 'ReadB<B, \"a\" | \"b\">' is not assignable to type 'FromA | FromB'.\n  Type 'FromIdx' is not assignable to type 'FromA | FromB'.\n";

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
    let expected = std::fs::read_to_string(case().join("expected.txt")).unwrap();
    for memo in [None, Some("shadow")] {
        assert_eq!(
            run(memo, &["--fast", "--singleThreaded"]),
            expected,
            "{memo:?} --singleThreaded"
        );
        for checkers in ["1", "2", "3", "4"] {
            assert_eq!(
                run(memo, &["--fast", "--checkers", checkers]),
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
    // Go's history, as tsgo-ref: one checker enters at `B`, four enter at `A` on use.ts's checker.
    assert_eq!(run(None, &["--checkers", "1"]), GO_ENTERED_AT_B);
    assert_eq!(run(None, &["--checkers", "4"]), expected);
}

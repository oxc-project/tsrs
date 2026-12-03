// testdata/regressions/indexed-access-during-base-cycle: resolving `C`'s base types resolves the cycle through `A` and
// `B`, and `C`'s second base clause asks for `B["a" | "b"]` while those base types are still being resolved. tsgo-ref
// enters the cycle at `B`, so `B` does not inherit `a` and reports TS2322 on the final assignment (expected.txt, the
// same at 1 and 4 checkers). With --fast tsrs enters every cycle at the member declared first in program order, `A`
// (notes/fix-history-dependent-diagnostics.md): `B` inherits `a` and the program checks (expected.fast.txt). The
// memos tsrs adds (`TSRS_IA_MEMO`, the template literal memo) must not keep an answer read before the cycle was
// resolved, in either mode.

use std::path::Path;
use std::process::Command;

fn case() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/regressions/indexed-access-during-base-cycle")
}

fn run(mode: &[&str], args: &[&str]) -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .current_dir(case())
        .args(["-p", ".", "--pretty", "false"])
        .args(mode)
        .args(args)
        .env_remove("TSRS_FAST")
        .env_remove("TSRS_CHECKER_ASSIGNMENT")
        .env_remove("TSRS_HISTORY")
        .env_remove("TSRS_IA_MEMO")
        .output()
        .unwrap();
    (out.status.code(), String::from_utf8(out.stdout).unwrap())
}

#[test]
fn indexed_access_during_base_type_cycle_matches_expected_output() {
    for (mode, file) in [(&[][..], "expected.txt"), (&["--fast"][..], "expected.fast.txt")] {
        let expected = std::fs::read_to_string(case().join(file)).unwrap();
        let expected = (Some(if expected.contains("error TS") { 2 } else { 0 }), expected);
        assert_eq!(run(mode, &["--singleThreaded"]), expected, "{mode:?} --singleThreaded");
        for checkers in ["1", "4"] {
            assert_eq!(
                run(mode, &["--checkers", checkers]),
                expected,
                "{mode:?} --checkers {checkers}"
            );
        }
    }
}

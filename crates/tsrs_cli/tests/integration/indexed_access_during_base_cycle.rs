// testdata/regressions/indexed-access-during-base-cycle: resolving `C`'s base types resolves the cycle through `A` and
// `B`, and `C`'s second base clause asks for `B["a" | "b"]` while those base types are still being resolved. tsgo-ref
// reports TS2322 on the final assignment (expected.txt, the same at 1 and 4 checkers). Under --fast, tsrs's
// indexed-access memo (`TSRS_IA_MEMO`) answers `ReadB<B, "a" | "b">`: refusing to store answers computed during
// base-type resolution changes which answer it gets and loses the error.

use std::path::Path;
use std::process::Command;

fn case() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/regressions/indexed-access-during-base-cycle")
}

fn run(mode: &[&str], args: &[&str]) -> String {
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
    assert_eq!(
        out.status.code(),
        Some(2),
        "{mode:?} {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn indexed_access_during_base_type_cycle_matches_go() {
    let expected = std::fs::read_to_string(case().join("expected.txt")).unwrap();
    for mode in [&[][..], &["--fast"][..]] {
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

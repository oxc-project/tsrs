// testdata/regressions/indexed-access-during-member-resolution: resolving the members of the type literal `B` installs
// an empty member table, resolves the index signature's type, whose `Force<B, "a" | "b">` reads `B["a" | "b"]` from
// that empty table, and then installs the real members. TypeScript resolves `B["a" | "b"]` again for
// `Read<B, "a" | "b">`, so the program checks. The indexed-access memo (`TSRS_IA_MEMO`, on under --fast) used to keep
// the answer read from the empty table: --fast reported TS2322 and `TSRS_IA_MEMO=shadow` panicked.

use std::path::Path;
use std::process::Command;

fn run(memo: Option<&str>, args: &[&str]) -> (Option<i32>, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tsrs"));
    command
        .current_dir(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../testdata/regressions/indexed-access-during-member-resolution"),
        )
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
    let output = String::from_utf8_lossy(&out.stdout).into_owned()
        + String::from_utf8_lossy(&out.stderr).as_ref();
    (out.status.code(), output)
}

#[test]
fn indexed_access_read_during_member_resolution_is_resolved_again() {
    let checks = (Some(0), String::new());
    for memo in [None, Some("shadow")] {
        assert_eq!(run(memo, &["--fast", "--singleThreaded"]), checks, "{memo:?} --singleThreaded");
        for checkers in ["1", "4"] {
            assert_eq!(
                run(memo, &["--fast", "--checkers", checkers]),
                checks,
                "{memo:?} --checkers {checkers}"
            );
        }
    }
    // Go's history, as tsgo-ref.
    for checkers in ["1", "4"] {
        assert_eq!(run(None, &["--checkers", checkers]), checks, "default --checkers {checkers}");
    }
}

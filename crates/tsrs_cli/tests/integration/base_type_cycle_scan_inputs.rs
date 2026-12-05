// Programs without a base-type loop that `--fast`'s loop scan (tsrs_checker cyclescan.rs) must leave alone; each
// expected.txt is tsgo 7.1.1-rc's output.
// - testdata/regressions/base-type-scan-self-reference-unused: `interface Self extends Base<Self>` and a class like it,
//   both unused, under `noUnusedLocals`. The scan resolves names from outside each declaration, where a reference to
//   the declaration itself counts as a use; the checker that ran the scan checks the program, so the scan must not
//   leave those marks behind, or the TS6196s go missing.
// - testdata/regressions/base-type-scan-deep-defaults: 40 aliases whose two parameter defaults name the previous one,
//   and 40 variables declared as `typeof` the previous one twice. A walk that follows each name again takes 2^40 steps.
// - testdata/regressions/base-type-scan-circular-defaults-typeof: parameter defaults and a `typeof` that name
//   themselves.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn case(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/regressions").join(name)
}

// `tsrs -p . --fast` with `args` in the case; fails if it takes more than 60 s.
fn run(name: &str, args: &[&str]) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .current_dir(case(name))
        .args(["-p", ".", "--pretty", "false", "--fast"])
        .args(args)
        .env_remove("TSRS_FAST")
        .env_remove("TSRS_CHECKER_ASSIGNMENT")
        .env_remove("TSRS_BASE_CYCLE_SCAN")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("{name} {args:?}: still running after 60 s");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "{name} {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn fast_mode_prints_tsgos_output_for_programs_without_a_loop() {
    for name in [
        "base-type-scan-self-reference-unused",
        "base-type-scan-deep-defaults",
        "base-type-scan-circular-defaults-typeof",
    ] {
        let expected = std::fs::read_to_string(case(name).join("expected.txt")).unwrap();
        for args in [&["--singleThreaded"][..], &["--checkers", "1"], &["--checkers", "2"], &[]] {
            assert_eq!(run(name, args), expected, "{name} {args:?}");
        }
    }
}

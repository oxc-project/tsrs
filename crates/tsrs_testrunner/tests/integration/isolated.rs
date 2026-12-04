// Tests that need process-wide settings (fast mode, checker history) run alone in a fresh process of this test binary.

use std::process::Command;

const CHILD: &str = "TSRS_ISOLATED_TEST";

/// Returns whether the caller should run its body. In the child process it returns true; otherwise it runs `test`
/// (its full name, as `--exact` takes it) alone in a child process with `env` set and the scheduling and fuzzing
/// overrides cleared, asserts that it passed and returns false.
pub fn in_child(test: &str, env: &[(&str, &str)]) -> bool {
    if std::env::var_os(CHILD).is_some_and(|name| name == test) {
        return true;
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env(CHILD, test)
        .env_remove("TSRS_CHECKER_ASSIGNMENT")
        .env_remove("TS_CHECK_ORDER_FUZZ")
        .envs(env.iter().copied())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
    assert!(stdout.contains("1 passed;"), "the child must run the isolated case:\n{stdout}");
    false
}

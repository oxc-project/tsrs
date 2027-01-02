use std::path::Path;
use std::process::Command;

#[test]
fn all_imported_rule_baselines_match() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = Command::new("node")
        .arg(root.join("tools/tsgolint/run-baselines.mjs"))
        .arg(env!("CARGO_BIN_EXE_tsrs-lint"))
        .arg(root.join("crates/tsrs_lint/tests/baselines"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    // The runner prints its totals last, so a run that ended early does not pass.
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.lines().last().is_some_and(|line| line.contains(" cases passed; ")),
        "the baseline run did not finish\n{stdout}"
    );
}

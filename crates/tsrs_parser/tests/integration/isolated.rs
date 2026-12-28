// Registered regions enable process-wide owner routing. Run each case in a fresh process.
pub fn in_child(test: &str) -> bool {
    if std::env::var_os("TSRS_ISOLATED_TEST").is_some_and(|name| name == test) {
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env("TSRS_ISOLATED_TEST", test)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
    assert!(stdout.contains("1 passed;"), "isolated case did not run: {stdout}");
    false
}

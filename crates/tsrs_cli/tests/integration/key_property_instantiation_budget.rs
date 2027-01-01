// testdata/instantiation-budget/key-property-search: subtype reduction's key-property search resolves the type of every
// property of each object constituent in Go, and each instantiation it makes counts toward the 5,000,000 TS2589
// budget of the statement being checked. The fixture's statement is just under the budget before that search, so Go
// reports TS2589 and tsrs must too. `--fast` skips the instantiations (`is_property_of_unit_type`) and reports nothing,
// so the fixture is not under testdata/regressions, which runs in fast mode.

use std::path::Path;
use std::process::Command;

const CASE: &str = "../../testdata/instantiation-budget/key-property-search";

fn run(args: &[&str]) -> String {
    let case = Path::new(env!("CARGO_MANIFEST_DIR")).join(CASE);
    let out = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .current_dir(case)
        .args(["-p", ".", "--pretty", "false"])
        .args(args)
        .env_remove("TSRS_FAST")
        .env_remove("TSRS_CHECKER_ASSIGNMENT")
        .env_remove("TSRS_HISTORY")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

fn expected() -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(CASE).join("expected.txt"))
        .unwrap()
}

#[test]
fn key_property_search_counts_toward_the_budget_single_threaded() {
    assert_eq!(run(&["--singleThreaded"]), expected());
}

#[test]
fn key_property_search_counts_toward_the_budget_default_checkers() {
    assert_eq!(run(&[]), expected());
}

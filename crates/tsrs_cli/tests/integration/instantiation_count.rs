// Every instantiation counts toward the 5,000,000 TS2589 budget of the statement or expression being checked, so the
// default mode makes exactly the instantiations tsgo makes: no fewer and no more. Each fixture under
// testdata/instantiation-budget with an `instantiations.txt` holds tsgo's `Instantiations:` line for it, with one checker
// and with the default four. `a.ts` says which check the fixture exercises.

use std::path::Path;
use std::process::Command;

fn instantiations(case: &str, args: &[&str]) -> (String, String) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/instantiation-budget")
        .join(case);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tsrs"));
    cmd.current_dir(&dir)
        .args(["-p", ".", "--pretty", "false", "--extendedDiagnostics"])
        .args(args);
    // The preset, the history, lazy members and the tsrs-only caches all change the count.
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("TSRS_") {
            cmd.env_remove(name);
        }
    }
    cmd.env("TSRS_STAT_CACHE_DIR", crate::test_stat_cache_dir());
    let out = cmd.output().unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(0), "{case} {args:?}: {stdout}");
    let line = |text: &str| {
        let line = text.lines().find(|l| l.starts_with("Instantiations:"));
        line.expect("an Instantiations: line").split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let expected = std::fs::read_to_string(dir.join("instantiations.txt")).unwrap();
    (line(&stdout), line(&expected))
}

fn assert_matches_tsgo(case: &str) {
    for args in [&["--singleThreaded"][..], &[]] {
        let (actual, expected) = instantiations(case, args);
        assert_eq!(actual, expected, "{case} {args:?}");
    }
}

#[test]
fn const_type_variable_check_instantiates_as_tsgo_does() {
    assert_matches_tsgo("const-type-variable");
}

#[test]
fn contextual_index_signature_lookup_instantiates_as_tsgo_does() {
    assert_matches_tsgo("contextual-index-signature");
}

#[test]
fn intersection_recursion_identity_walk_instantiates_as_tsgo_does() {
    assert_matches_tsgo("intersection-recursion-identity");
}

#[test]
fn widening_for_a_generic_contextual_type_instantiates_as_tsgo_does() {
    assert_matches_tsgo("widening-contextual-constraint");
}

#[test]
fn evolving_array_check_of_an_element_assignment_instantiates_as_tsgo_does() {
    let case = "evolving-array-element-assignment";
    assert_matches_tsgo(case);
    // Fast mode asks too: the question can be where a circular constraint is found.
    for args in [&["--fast"][..], &["--fast", "--checkerAssignment", "go"]] {
        let (actual, expected) = instantiations(case, args);
        assert_eq!(actual, expected, "{case} {args:?}");
    }
}

#[test]
fn recursive_indexed_access_short_circuits_only_in_fast_mode() {
    let case = "recursive-indexed-access";
    assert_matches_tsgo(case);
    for args in [&["--checkerAssignment", "locality"][..], &["--fast", "--checkerAssignment", "go"]]
    {
        let (actual, expected) = instantiations(case, args);
        assert_eq!(actual, expected, "{case} {args:?}");
    }
    let (fast, reference) = instantiations(case, &["--fast", "--singleThreaded"]);
    let count = |line: &str| line.split_whitespace().last().unwrap().parse::<u64>().unwrap();
    assert!(count(&fast) < count(&reference), "{fast} vs {reference}");
}

#[test]
fn changing_union_traversal_invalidates_incremental_diagnostics() {
    let info = std::env::temp_dir().join(format!("tsrs-union-{}.tsbuildinfo", std::process::id()));
    let _ = std::fs::remove_file(&info);
    let check = |mode: &[&str]| {
        let mut args =
            vec!["--singleThreaded", "--incremental", "--tsBuildInfoFile", info.to_str().unwrap()];
        args.extend_from_slice(mode);
        instantiations("recursive-indexed-access", &args)
    };
    // Both configurations use canonical history and eager members.
    let locality = ["--checkerAssignment", "locality"];
    let fast = ["--fast", "--noLazyMembers"];
    let (first, expected) = check(&locality);
    let (second, _) = check(&fast);
    let (third, _) = check(&locality);
    let _ = std::fs::remove_file(info);
    assert_eq!(first, expected);
    assert_ne!(second, "Instantiations: 0");
    assert_eq!(third, expected);
}

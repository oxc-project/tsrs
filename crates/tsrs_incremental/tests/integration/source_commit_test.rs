// `tsrs_version` in a program built from a checkout. The version is fixed once per process, so each test has its own.

use tsrs_incremental::{
    BuildInfo, identify_by_executable, reuses_own_build_info, set_source_commit, tsrs_version,
};

const COMMIT: &str = "e892b722499b0123456789abcdef0123456789ab";
const OTHER_COMMIT: &str = "1111111111111111111111111111111111111111";

fn is_reused(tsrs_version: &str) -> bool {
    let version = tsrs_core::version().to_string();
    BuildInfo { version, tsrs_version: tsrs_version.to_string(), ..Default::default() }
        .is_valid_version()
}

#[test]
fn a_program_that_names_no_commit_reuses_no_build_info() {
    if !crate::isolated::in_child(
        "source_commit_test::a_program_that_names_no_commit_reuses_no_build_info",
    ) {
        return;
    }
    let version = tsrs_version();
    assert!(version.ends_with(".unknown"), "{version}");
    assert!(!reuses_own_build_info());
    assert!(!is_reused(version));
    // Build info may already carry that version, so a commit named now comes too late.
    assert!(!set_source_commit(COMMIT));
    assert_eq!(tsrs_version(), version);
}

#[test]
fn a_program_reuses_build_info_of_the_commit_it_names() {
    if !crate::isolated::in_child(
        "source_commit_test::a_program_reuses_build_info_of_the_commit_it_names",
    ) {
        return;
    }
    // Anything but a full commit id names none, and leaves the name open.
    let split = format!("{}é{}", "1".repeat(11), "1".repeat(27));
    for malformed in ["", "e892b722499b", "not-a-commit", "aaaa.unknown", &split] {
        assert!(!set_source_commit(malformed), "{malformed:?}");
    }
    assert!(set_source_commit(COMMIT));
    let version = tsrs_version();
    let build = version.strip_suffix(".git.e892b722499b").expect(version);
    assert!(build.starts_with(concat!(env!("CARGO_PKG_VERSION"), "+ts.")), "{version}");
    assert!(reuses_own_build_info());
    assert!(is_reused(version));
    for other in [format!("{build}.git.111111111111"), format!("{build}.unknown"), String::new()] {
        assert!(!is_reused(&other), "{other:?}");
    }
    // Naming it again changes nothing, and another commit is refused.
    assert!(set_source_commit(COMMIT));
    assert!(!set_source_commit(OTHER_COMMIT));
    assert_eq!(tsrs_version(), version);
}

#[test]
fn a_program_can_reuse_build_info_of_its_own_executable() {
    if !crate::isolated::in_child(
        "source_commit_test::a_program_can_reuse_build_info_of_its_own_executable",
    ) {
        return;
    }
    identify_by_executable();
    let version = tsrs_version();
    let program = std::fs::read(std::env::current_exe().unwrap()).unwrap();
    let hash = format!(".exe.{:032x}", xxhash_rust::xxh3::xxh3_128(&program));
    let build = version.strip_suffix(&hash).expect(version);
    assert!(reuses_own_build_info());
    assert!(is_reused(version));
    for other in [format!("{build}.exe.{:032x}", 1), format!("{build}.unknown")] {
        assert!(!is_reused(&other), "{other:?}");
    }
}

#[test]
fn a_named_commit_wins_over_the_executable() {
    if !crate::isolated::in_child("source_commit_test::a_named_commit_wins_over_the_executable") {
        return;
    }
    assert!(set_source_commit(COMMIT));
    identify_by_executable();
    assert!(tsrs_version().ends_with(".git.e892b722499b"), "{}", tsrs_version());
}

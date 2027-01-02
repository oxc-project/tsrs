// build.rs stamps this crate's `tsrsVersion` from what `cargo package` recorded (build/identity.rs, included here).

#[path = "../../build/identity.rs"]
mod identity;

use tsrs_incremental::{BuildInfo, VersionMismatch};

const TYPESCRIPT_COMMIT: &str = "0b0aeb31e416c280bcbef7d7734aa21e7d999cdd";
const PACKAGED_COMMIT: &str = "1111111111111111111111111111111111111111";

// A published or vendored crate has the commit `cargo package` recorded, unless the package held uncommitted files. A
// checkout has no record: build.rs then names no commit and leaves that to the executable.
#[test]
fn only_a_clean_package_names_its_commit() {
    let dir = std::env::temp_dir().join(format!("tsrs-build-identity-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let info = dir.join(".cargo_vcs_info.json");
    assert_eq!(identity::packaged_commit(&info), None);

    let record = |dirty: &str| {
        format!(
            "{{\n  \"git\": {{\n    \"sha1\": \"{PACKAGED_COMMIT}\"{dirty}\n  }},\n  \"path_in_vcs\": \"crates/tsrs_incremental\"\n}}"
        )
    };
    std::fs::write(&info, record("")).unwrap();
    assert_eq!(identity::packaged_commit(&info).as_deref(), Some(PACKAGED_COMMIT));
    std::fs::write(&info, record(",\n    \"dirty\": true")).unwrap();
    assert_eq!(identity::packaged_commit(&info), None);
    let _ = std::fs::remove_dir_all(&dir);
}

// Every build of a release that names no commit, such as one from a source archive, gets the same identity, so none of
// them reuses build info, not even its own; a build that names its commit reuses only its own.
#[test]
fn a_build_that_names_no_commit_reuses_no_build_info() {
    let file_from = |build: &str| BuildInfo {
        version: tsrs_core::version().to_string(),
        tsrs_version: build.to_string(),
        ..Default::default()
    };
    let unknown = identity::build_version("7.1.0-beta.tsrs9", TYPESCRIPT_COMMIT, None);
    assert_eq!(unknown, "7.1.0-beta.tsrs9+ts.0b0aeb31e416.unknown");
    assert!(!file_from(&unknown).written_by(&unknown));
    // `--build --verbose` then says the build names no commit rather than reporting its own version twice.
    assert_eq!(file_from(&unknown).version_mismatch(&unknown), VersionMismatch::NamesNoCommit);

    let known =
        identity::build_version("7.1.0-beta.tsrs9", TYPESCRIPT_COMMIT, Some(PACKAGED_COMMIT));
    assert_eq!(known, "7.1.0-beta.tsrs9+ts.0b0aeb31e416.git.111111111111");
    assert!(file_from(&known).written_by(&known));
    assert!(!file_from(&known).written_by(&unknown));
    assert_eq!(
        file_from(&known).version_mismatch(&unknown),
        VersionMismatch::Differs(&known, &unknown)
    );
}

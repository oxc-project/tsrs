// build.rs names the tsrs commit a build comes from (build/identity.rs, included here) for `tsrsVersion`. Each test
// lays out a real Git repository or unpacked package in a scratch folder and reads it as build.rs does.

#[path = "../../build/identity.rs"]
mod identity;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use tsrs_incremental::BuildInfo;

const CRATE: &str = "crates/tsrs_incremental";
const TYPESCRIPT_COMMIT: &str = "0b0aeb31e416c280bcbef7d7734aa21e7d999cdd";
const PACKAGED_COMMIT: &str = "1111111111111111111111111111111111111111";

fn scratch(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("tsrs-build-identity-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=tsrs", "-c", "user.email=tsrs@localhost"])
        .args(["-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main"])
        .args(args)
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

// A repository holding `files`, committed once.
fn repository(name: &str, files: &[&str]) -> PathBuf {
    let root = scratch(name);
    for file in files {
        std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
        std::fs::write(root.join(file), "").unwrap();
    }
    git(&root, &["init", "-q"]);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "first"]);
    root
}

// What Cargo compares to decide whether to rerun build.rs: the newest modification time under each watched path (a
// folder counts everything inside it), or none once the path is gone.
fn watched_state(watch: &[PathBuf]) -> Vec<Option<SystemTime>> {
    fn newest(path: &Path) -> Option<SystemTime> {
        let meta = std::fs::metadata(path).ok()?;
        let children = if meta.is_dir() {
            std::fs::read_dir(path).ok()?.filter_map(|entry| newest(&entry.ok()?.path())).max()
        } else {
            None
        };
        meta.modified().ok().max(children)
    }
    watch.iter().map(|path| newest(path)).collect()
}

// After `git pack-refs --all` the branch has no loose ref, so the next commit changes neither HEAD nor packed-refs: it
// creates refs/heads/main. Cargo must still see a change and rerun build.rs, which then names the new commit.
#[test]
fn the_first_commit_after_packing_refs_reruns_build_rs() {
    let root = repository("packed", &[&format!("{CRATE}/build.rs")]);
    let krate = root.join(CRATE);
    git(&root, &["pack-refs", "--all"]);
    let before = identity::source(&krate);
    assert_eq!(before.commit, Some(git(&root, &["rev-parse", "HEAD"])));
    let state = watched_state(&before.watch);

    git(&root, &["commit", "-q", "--allow-empty", "-m", "second"]);
    assert_ne!(watched_state(&before.watch), state, "no watched path changed: {:?}", before.watch);
    let after = identity::source(&krate);
    assert_eq!(after.commit, Some(git(&root, &["rev-parse", "HEAD"])));
    assert!(after.watch.iter().any(|path| path.ends_with("refs/heads/main")), "{:?}", after.watch);
    let _ = std::fs::remove_dir_all(&root);
}

// A copy inside another project's repository takes the commit `cargo package` recorded, never that project's, and
// names no commit without that record or when the package held uncommitted files.
#[test]
fn a_copy_inside_another_repository_never_takes_its_commit() {
    let root = repository("vendored", &["vendor/tsrs_incremental/build.rs"]);
    let vendored = root.join("vendor/tsrs_incremental");
    let unrecorded = identity::source(&vendored);
    assert_eq!(unrecorded.commit, None);
    assert!(unrecorded.watch.is_empty(), "{:?}", unrecorded.watch);

    let info = vendored.join(".cargo_vcs_info.json");
    let record = |dirty: &str| {
        format!(
            "{{\n  \"git\": {{\n    \"sha1\": \"{PACKAGED_COMMIT}\"{dirty}\n  }},\n  \"path_in_vcs\": \"{CRATE}\"\n}}"
        )
    };
    std::fs::write(&info, record("")).unwrap();
    let recorded = identity::source(&vendored);
    assert_eq!(recorded.commit.as_deref(), Some(PACKAGED_COMMIT));
    assert_eq!(recorded.watch, std::slice::from_ref(&info));

    std::fs::write(&info, record(",\n    \"dirty\": true")).unwrap();
    assert_eq!(identity::source(&vendored).commit, None);
    let _ = std::fs::remove_dir_all(&root);
}

// A source archive has neither Git nor package metadata. Every such build of a release gets the same identity, so none
// of them reuses build info, not even its own; a build that names its commit reuses only its own.
#[test]
fn a_build_that_names_no_commit_reuses_no_build_info() {
    let root = scratch("archive");
    std::fs::create_dir_all(root.join(CRATE)).unwrap();
    assert_eq!(identity::source(&root.join(CRATE)).commit, None);

    let file_from =
        |build: &str| BuildInfo { tsrs_version: build.to_string(), ..Default::default() };
    let unknown = identity::build_version("7.1.0-beta.tsrs9", TYPESCRIPT_COMMIT, None);
    assert_eq!(unknown, "7.1.0-beta.tsrs9+ts.0b0aeb31e416.unknown");
    assert!(!file_from(&unknown).written_by(&unknown));

    let known =
        identity::build_version("7.1.0-beta.tsrs9", TYPESCRIPT_COMMIT, Some(PACKAGED_COMMIT));
    assert_eq!(known, "7.1.0-beta.tsrs9+ts.0b0aeb31e416.git.111111111111");
    assert!(file_from(&known).written_by(&known));
    assert!(!file_from(&known).written_by(&unknown));
    let _ = std::fs::remove_dir_all(&root);
}

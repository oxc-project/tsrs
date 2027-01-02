// build.rs names the tsrs commit a build comes from (build/identity.rs, included here) for `tsrsVersion`. Each test
// lays out a real Git repository or unpacked package in a scratch folder and reads it as build.rs does.

#[path = "../../build/identity.rs"]
mod identity;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use tsrs_incremental::{BuildInfo, VersionMismatch};

const CRATE: &str = "crates/tsrs_incremental";
const TYPESCRIPT_COMMIT: &str = "0b0aeb31e416c280bcbef7d7734aa21e7d999cdd";
const PACKAGED_COMMIT: &str = "1111111111111111111111111111111111111111";
const WORKSPACE: (&str, &str) = ("Cargo.toml", "[workspace]\n\n[workspace.metadata.typescript]\n");
const MANIFEST: &str = "crates/tsrs_incremental/Cargo.toml";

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

// A repository created with `git init <init>`, holding `files` (path and contents), committed once.
fn repository(name: &str, init: &[&str], files: &[(&str, &str)]) -> PathBuf {
    let root = scratch(name);
    for (file, contents) in files {
        std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
        std::fs::write(root.join(file), contents).unwrap();
    }
    git(&root, &[&["init", "-q"], init].concat());
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "first"]);
    root
}

// A tsrs checkout as build.rs recognizes one: its commit holds this crate and the tsrs workspace.
fn tsrs_repository(name: &str, init: &[&str]) -> PathBuf {
    repository(name, init, &[WORKSPACE, (MANIFEST, "[package]\n")])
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
    let root = tsrs_repository("packed", &loose_refs());
    let krate = root.join(CRATE);
    git(&root, &["pack-refs", "--all"]);
    if !names_no_commit_on_old_git(&krate) {
        let before = identity::source(&krate);
        assert_eq!(before.commit, Some(git(&root, &["rev-parse", "HEAD"])));
        let state = watched_state(&before.watch);

        git(&root, &["commit", "-q", "--allow-empty", "-m", "second"]);
        assert_ne!(
            watched_state(&before.watch),
            state,
            "no watched path changed: {:?}",
            before.watch
        );
        let after = identity::source(&krate);
        assert_eq!(after.commit, Some(git(&root, &["rev-parse", "HEAD"])));
        assert!(
            after.watch.iter().any(|path| path.ends_with("refs/heads/main")),
            "{:?}",
            after.watch
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

// A copy inside another project's repository takes the commit `cargo package` recorded, never that project's, and
// names no commit without that record or when the package held uncommitted files. That holds under `vendor/` and at
// this crate's own path in an ignored folder, and in a repository whose commit has the crate but not the tsrs workspace.
#[test]
fn a_copy_inside_another_repository_never_takes_its_commit() {
    let consumer = repository(
        "consumer",
        &[],
        &[
            ("Cargo.toml", "[workspace]\n"),
            (".gitignore", "/crates/\n"),
            ("vendor/tsrs_incremental/build.rs", ""),
        ],
    );
    std::fs::create_dir_all(consumer.join(CRATE)).unwrap();
    std::fs::write(consumer.join(MANIFEST), "[package]\n").unwrap();
    assert_eq!(git(&consumer.join(CRATE), &["rev-parse", "--show-prefix"]), format!("{CRATE}/"));
    let not_tsrs = repository("not-tsrs", &[], &[("Cargo.toml", "[workspace]\n"), (MANIFEST, "")]);

    for copy in
        [consumer.join("vendor/tsrs_incremental"), consumer.join(CRATE), not_tsrs.join(CRATE)]
    {
        let unrecorded = identity::source(&copy);
        assert_eq!(unrecorded.commit, None, "{copy:?}");
        assert!(unrecorded.watch.is_empty(), "{copy:?}: {:?}", unrecorded.watch);

        let info = copy.join(".cargo_vcs_info.json");
        let record = |dirty: &str| {
            format!(
                "{{\n  \"git\": {{\n    \"sha1\": \"{PACKAGED_COMMIT}\"{dirty}\n  }},\n  \"path_in_vcs\": \"{CRATE}\"\n}}"
            )
        };
        std::fs::write(&info, record("")).unwrap();
        let recorded = identity::source(&copy);
        assert_eq!(recorded.commit.as_deref(), Some(PACKAGED_COMMIT), "{copy:?}");
        assert_eq!(recorded.watch, std::slice::from_ref(&info));

        std::fs::write(&info, record(",\n    \"dirty\": true")).unwrap();
        assert_eq!(identity::source(&copy).commit, None, "{copy:?}");
    }
    let _ = std::fs::remove_dir_all(&consumer);
    let _ = std::fs::remove_dir_all(&not_tsrs);
}

// A commit, checking out another commit and returning to `branch` each change a watched path, and the next lookup
// names the new HEAD.
fn assert_follows_head(krate: &Path, branch: &str) {
    if names_no_commit_on_old_git(krate) {
        return;
    }
    let steps: [&[&str]; 3] = [
        &["commit", "-q", "--allow-empty", "-m", "next"],
        &["checkout", "-q", "--detach", "HEAD~1"],
        &["checkout", "-q", branch],
    ];
    for step in steps {
        let before = identity::source(krate);
        assert_eq!(before.commit, Some(git(krate, &["rev-parse", "HEAD"])), "before {step:?}");
        let state = watched_state(&before.watch);
        git(krate, step);
        assert_ne!(
            watched_state(&before.watch),
            state,
            "{step:?} changed no watched path: {:?}",
            before.watch
        );
    }
    assert_eq!(identity::source(krate).commit, Some(git(krate, &["rev-parse", "HEAD"])));
}

// The major and minor version of the Git these tests run.
fn git_version() -> (u32, u32) {
    // `git version 2.56.1`, `git version 2.54.0 (Apple Git-157)`, `git version 2.45.1.windows.1`
    let version = git(&std::env::temp_dir(), &["--version"]);
    let mut numbers = version.split_whitespace().nth(2).unwrap().split('.').map(str::parse::<u32>);
    let (Some(Ok(major)), Some(Ok(minor))) = (numbers.next(), numbers.next()) else {
        panic!("{version}");
    };
    (major, minor)
}

// Git before 2.31 has no `--path-format`, so build.rs names no commit and watches no Git file: such a build reuses no
// build info. Checks that for `krate` and returns true on such a Git.
fn names_no_commit_on_old_git(krate: &Path) -> bool {
    if git_version() >= (2, 31) {
        return false;
    }
    let source = identity::source(krate);
    assert_eq!(source.commit, None, "{}", krate.display());
    assert!(source.watch.is_empty(), "{}: {:?}", krate.display(), source.watch);
    true
}

// `git init` arguments for each ref format this Git can create, loose refs first. Git 2.45 and later choose the format
// at `git init` (Git 3.0 defaults to reftable); earlier ones only have loose refs.
fn ref_formats() -> Vec<Vec<&'static str>> {
    let (major, minor) = git_version();
    if (major, minor) < (2, 45) {
        eprintln!("only loose refs: Git {major}.{minor} cannot create a reftable repository");
        return vec![Vec::new()];
    }
    vec![vec!["--ref-format=files"], vec!["--ref-format=reftable"]]
}

fn loose_refs() -> Vec<&'static str> {
    ref_formats().swap_remove(0)
}

// Loose refs and reftable, each in the main worktree and a linked one. A reftable repository has a regular file at
// refs/heads and keeps every ref, HEAD included, under reftable/.
#[test]
fn every_ref_format_and_worktree_follows_head() {
    for init in ref_formats() {
        let root = tsrs_repository("formats", &init);
        let reftable = git(&root, &["rev-parse", "--show-ref-format"]) == "reftable";
        assert_follows_head(&root.join(CRATE), "main");
        let linked = root.with_extension("linked");
        let _ = std::fs::remove_dir_all(&linked);
        git(&root, &["worktree", "add", "-q", "-b", "linked", linked.to_str().unwrap()]);
        assert_follows_head(&linked.join(CRATE), "linked");
        if reftable {
            let watch = identity::source(&linked.join(CRATE)).watch;
            assert_eq!(
                watch.len(),
                2,
                "the repository's and the worktree's reftable folders: {watch:?}"
            );
            assert!(watch.iter().all(|folder| folder.ends_with("reftable")), "{watch:?}");
        }
        let _ = std::fs::remove_dir_all(&linked);
        let _ = std::fs::remove_dir_all(&root);
    }
}

// HEAD on a branch that is a symbolic ref to another branch: redirecting the middle ref would change the commit
// without touching HEAD or the end branch's file. The build names no commit, and a later move of HEAD or of the
// middle ref still reruns build.rs.
#[test]
fn a_branch_that_points_at_another_branch_names_no_commit() {
    let root = tsrs_repository("chain", &loose_refs());
    let krate = root.join(CRATE);
    git(&root, &["branch", "other"]);
    git(&root, &["symbolic-ref", "refs/heads/alias", "refs/heads/main"]);
    git(&root, &["symbolic-ref", "HEAD", "refs/heads/alias"]);
    if !names_no_commit_on_old_git(&krate) {
        let chained = identity::source(&krate);
        assert_eq!(chained.commit, None);
        let state = watched_state(&chained.watch);
        git(&root, &["symbolic-ref", "refs/heads/alias", "refs/heads/other"]);
        assert_ne!(watched_state(&chained.watch), state, "{:?}", chained.watch);

        let state = watched_state(&chained.watch);
        git(&root, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        assert_ne!(watched_state(&chained.watch), state, "{:?}", chained.watch);
        assert_eq!(identity::source(&krate).commit, Some(git(&root, &["rev-parse", "HEAD"])));
    }
    let _ = std::fs::remove_dir_all(&root);
}

// A source archive has neither Git nor package metadata. Every such build of a release gets the same identity, so none
// of them reuses build info, not even its own; a build that names its commit reuses only its own.
#[test]
fn a_build_that_names_no_commit_reuses_no_build_info() {
    let root = scratch("archive");
    std::fs::create_dir_all(root.join(CRATE)).unwrap();
    assert_eq!(identity::source(&root.join(CRATE)).commit, None);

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
    let _ = std::fs::remove_dir_all(&root);
}

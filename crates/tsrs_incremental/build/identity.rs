// The tsrs commit a build of this crate comes from, for the `tsrsVersion` that build.rs stamps. The crate's integration
// tests include this file and run it against real Git repositories.

use std::path::{Path, PathBuf};
use std::process::Command;

// Ends the identity of a build that cannot name its tsrs commit. Such a build cannot tell itself from another build of
// the same release, so it reuses no build info, not even its own (`BuildInfo::written_by` checks the same suffix).
const UNKNOWN_SOURCE: &str = ".unknown";

pub struct Source {
    // The tsrs commit, or `None` when nothing names it reliably: a source archive without Git or package metadata, a
    // package made from uncommitted files, a copy inside another project's repository, Git before 2.31, or HEAD on a
    // branch that is a symbolic ref to another.
    pub commit: Option<String>,
    // What Cargo watches to rerun build.rs when the commit may have changed.
    pub watch: Vec<PathBuf>,
}

// The `.cargo_vcs_info.json` that `cargo package` writes comes first: a published or vendored crate keeps the commit it
// was packaged from wherever it is unpacked, even inside another repository. Otherwise Git, but only when the commit
// is one of tsrs itself, with this crate at crates/tsrs_incremental; a copy inside another project would otherwise
// name that project's commit. Uncommitted edits keep their commit's identity.
pub fn source(manifest_dir: &Path) -> Source {
    let package_info = manifest_dir.join(".cargo_vcs_info.json");
    if let Ok(info) = std::fs::read_to_string(&package_info) {
        return Source { commit: packaged_commit(&info), watch: vec![package_info] };
    }
    git_source(manifest_dir).unwrap_or(Source { commit: None, watch: Vec::new() })
}

pub fn build_version(
    release: &str,
    typescript_commit: &str,
    source_commit: Option<&str>,
) -> String {
    let typescript = &typescript_commit[..12];
    match source_commit {
        Some(commit) => format!("{release}+ts.{typescript}.git.{}", &commit[..12]),
        None => format!("{release}+ts.{typescript}{UNKNOWN_SOURCE}"),
    }
}

// `{"git": {"sha1": "<commit>", "dirty": true}, "path_in_vcs": "crates/tsrs_incremental"}`, where `dirty` means the
// package holds uncommitted files.
fn packaged_commit(info: &str) -> Option<String> {
    if json_value(info, "dirty") == Some("true") {
        return None;
    }
    json_value(info, "sha1").filter(|sha| is_commit(sha)).map(str::to_string)
}

// The string or literal value of the first `"key"` in a flat JSON text.
fn json_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let value =
        text.split(&format!("\"{key}\"")).nth(1)?.trim_start().strip_prefix(':')?.trim_start();
    match value.strip_prefix('"') {
        Some(string) => string.split('"').next(),
        None => value.split([',', '}']).next().map(str::trim),
    }
}

fn git_source(dir: &Path) -> Option<Source> {
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            // A build started from a Git hook would otherwise inspect the hook's repository.
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim_end().to_string())
    };
    // One line each: this folder's place in its work tree, the worktree's Git folder, the Git folder that linked
    // worktrees share, the ref storage format, the commit, and the ref HEAD leads to (`HEAD` when detached). Git
    // before 2.31 prints `--path-format=absolute` back as an extra line, so the build names no commit. Git before
    // 2.45 prints `--show-ref-format` back, which reads as loose refs: that Git cannot open a reftable repository.
    let layout = git(&[
        "rev-parse",
        "--path-format=absolute",
        "--show-prefix",
        "--git-dir",
        "--git-common-dir",
        "--show-ref-format",
        "HEAD",
        "--symbolic-full-name",
        "HEAD",
    ])?;
    let [prefix, git_dir, common_dir, ref_format, commit, branch] =
        <[&str; 6]>::try_from(layout.lines().collect::<Vec<_>>()).ok()?;
    if prefix != "crates/tsrs_incremental/" || !is_commit(commit) {
        return None;
    }
    // The commit must hold this crate and the tsrs workspace. A copy unpacked at the same path inside another
    // project's ignored folder would otherwise take that project's commit.
    git(&["cat-file", "-e", &format!("{commit}:crates/tsrs_incremental/Cargo.toml")])?;
    let workspace = git(&["cat-file", "blob", &format!("{commit}:Cargo.toml")])?;
    if !workspace.lines().any(|line| line.trim() == "[workspace.metadata.typescript]") {
        return None;
    }
    let commit = Some(commit.to_string());
    let (git_dir, common_dir) = (Path::new(git_dir), Path::new(common_dir));

    // A reftable repository keeps every ref, HEAD included, in the reftable folder of the repository and in that of
    // a linked worktree, and rewrites tables.list there on every update. Its HEAD file and refs/heads never change.
    if ref_format == "reftable" {
        let mut watch = vec![common_dir.join("reftable")];
        if git_dir != common_dir {
            watch.push(git_dir.join("reftable"));
        }
        return watch.iter().all(|folder| folder.is_dir()).then_some(Source { commit, watch });
    }

    // Loose refs. Checking out another commit rewrites HEAD, and a commit on a branch rewrites the branch's file, or
    // creates it when the branch is only in packed-refs: then neither HEAD nor packed-refs changes, so Cargo watches
    // the nearest existing folder above that file instead, which it scans for changes.
    let mut watch = vec![git_dir.join("HEAD")];
    watch.extend(Some(common_dir.join("packed-refs")).filter(|packed| packed.exists()));
    if branch == "HEAD" {
        return Some(Source { commit, watch });
    }
    // HEAD on a branch that is itself a symbolic ref to another (or on a ref outside refs/heads): moving a ref further
    // along touches none of these files. That is rare, so the build names no commit until HEAD is on a plain branch.
    // The HEAD file names the ref HEAD points at directly (`ref: refs/heads/main`); `git symbolic-ref --no-recurse`
    // reads the same but needs Git 2.39.
    let head = std::fs::read_to_string(&watch[0]).unwrap_or_default();
    let direct = head.strip_prefix("ref:").map(str::trim);
    if direct != Some(branch) || !branch.starts_with("refs/heads/") {
        watch.extend(
            direct.map(|ref_name| common_dir.join(ref_name)).filter(|ref_file| ref_file.is_file()),
        );
        return Some(Source { commit: None, watch });
    }
    let mut nearest = common_dir.join(branch);
    while !nearest.exists() && nearest.pop() {}
    watch.push(nearest);
    Some(Source { commit, watch })
}

// SHA-1 or SHA-256 object names.
fn is_commit(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

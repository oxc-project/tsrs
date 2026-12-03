// The tsrs commit a build of this crate comes from, for the `tsrsVersion` that build.rs stamps. The crate's integration
// tests include this file and run it against real Git repositories.

use std::path::{Path, PathBuf};
use std::process::Command;

// Ends the identity of a build that cannot name its tsrs commit. Such a build cannot tell itself from another build of
// the same release, so it reuses no build info, not even its own (`BuildInfo::written_by` checks the same suffix).
const UNKNOWN_SOURCE: &str = ".unknown";

pub struct Source {
    // The tsrs commit, or `None` when nothing names it: a source archive without Git or package metadata, a package
    // made from uncommitted files, or a copy inside another project's repository.
    pub commit: Option<String>,
    // What Cargo watches to rerun build.rs when the commit may have changed.
    pub watch: Vec<PathBuf>,
}

// The `.cargo_vcs_info.json` that `cargo package` writes comes first: a published or vendored crate keeps the commit it
// was packaged from wherever it is unpacked, even inside another repository. Otherwise Git, but only when the
// repository is tsrs itself, with this crate at crates/tsrs_incremental; in a copy inside another project, Git would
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
    if git(&["rev-parse", "--show-prefix"])? != "crates/tsrs_incremental/" {
        return None;
    }
    let commit = git(&["rev-parse", "HEAD"]).filter(|commit| is_commit(commit))?;
    let path = |name: &str| {
        git(&["rev-parse", "--path-format=absolute", "--git-path", name]).map(PathBuf::from)
    };
    // Checking out another commit rewrites HEAD. A commit on a branch rewrites the branch's loose ref, or creates it
    // when the ref is only in packed-refs: then neither HEAD nor packed-refs changes, so Cargo watches the nearest
    // existing folder above the ref instead, which it scans for changes. Repositories in the reftable format keep
    // every ref under reftable/.
    let mut watch = vec![path("HEAD")?];
    watch.extend(["packed-refs", "reftable"].into_iter().filter_map(path).filter(|p| p.exists()));
    if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"]) {
        let refs = path("refs")?;
        let mut nearest = path(&branch)?;
        while !nearest.exists() && nearest != refs {
            if !nearest.pop() {
                break;
            }
        }
        if nearest.exists() {
            watch.push(nearest);
        }
    }
    Some(Source { commit: Some(commit), watch })
}

// SHA-1 or SHA-256 object names.
fn is_commit(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

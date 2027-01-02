// The tsrs commit that an executable built from a checkout comes from. The build scripts of tsrs_cli and tsrs_wasm
// include this file and name their own package folder as `CRATE`; tsrs_cli's integration tests include it too and run it
// against real Git repositories. A published crate has no commit here and needs none: tsrs_incremental's own package
// records it (crates/tsrs_incremental/build/identity.rs).

use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Source {
    // The tsrs commit, or `None` when Git does not name it reliably: a source archive or a published crate, a copy
    // inside another project's repository, Git before 2.31, or HEAD on a branch that is a symbolic ref to another.
    pub commit: Option<String>,
    // What Cargo watches to rerun build.rs when the commit may have changed.
    pub watch: Vec<PathBuf>,
}

// The commit counts only when it is one of tsrs itself, with this crate at `CRATE`; a copy inside another project would
// otherwise name that project's commit. Uncommitted edits keep their commit's identity.
pub fn source(manifest_dir: &Path) -> Source {
    git_source(manifest_dir).unwrap_or(Source { commit: None, watch: Vec::new() })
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
    if prefix.strip_suffix('/') != Some(super::CRATE) || !is_commit(commit) {
        return None;
    }
    // The commit must hold this crate and the tsrs workspace. A copy unpacked at the same path inside another
    // project's ignored folder would otherwise take that project's commit.
    git(&["cat-file", "-e", &format!("{commit}:{}/Cargo.toml", super::CRATE)])?;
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

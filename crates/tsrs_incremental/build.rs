// Stamps TSRS_BUILD_VERSION, which `.tsbuildinfo` records as `tsrsVersion`: the tsrs release, the TypeScript commit it
// ports and the tsrs commit it was built from (`7.1.0-beta.tsrs9+ts.0b0aeb31e416.git.e892b722499b`). Builds that differ
// in any of them can report different diagnostics for unchanged files, so they never reuse each other's caches.
include!("src/release_generated.rs");

use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=src/release_generated.rs");
    let release = std::env::var("CARGO_PKG_VERSION").unwrap();
    let mut version = format!("{release}+ts.{}", &TYPESCRIPT_COMMIT[..12]);
    if let Some(commit) = source_commit(Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap())) {
        version.push_str(".git.");
        version.push_str(&commit[..12]);
    }
    println!("cargo:rustc-env=TSRS_BUILD_VERSION={version}");
}

// From git in a checkout, or from the `.cargo_vcs_info.json` that `cargo package` writes. Uncommitted edits keep the
// commit's identity.
fn source_commit(dir: &Path) -> Option<String> {
    let git = |args: &[&str]| {
        let out = Command::new("git").args(args).current_dir(dir).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    if let Some(commit) = git(&["rev-parse", "HEAD"]).filter(|c| is_commit(c)) {
        // A checkout rewrites HEAD; a commit rewrites the branch's ref file, or packed-refs once refs are packed.
        let mut watched = vec!["HEAD".to_string(), "packed-refs".to_string()];
        watched.extend(git(&["symbolic-ref", "-q", "HEAD"]));
        for name in watched {
            if let Some(path) = git(&["rev-parse", "--path-format=absolute", "--git-path", &name])
                && Path::new(&path).exists()
            {
                println!("cargo:rerun-if-changed={path}");
            }
        }
        return Some(commit);
    }
    let info = std::fs::read_to_string(dir.join(".cargo_vcs_info.json")).ok()?;
    let sha = info.split("\"sha1\"").nth(1)?.split('"').nth(1)?;
    is_commit(sha).then(|| sha.to_string())
}

fn is_commit(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

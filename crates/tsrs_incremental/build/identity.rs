// The identity of this crate as built, for the `tsrsVersion` that build.rs stamps. The crate's integration tests include
// this file.

use std::path::Path;

// Ends the identity of a build that cannot name its tsrs commit. Such a build cannot tell itself from another build of
// the same release, so it reuses no build info, not even its own (`BuildInfo::written_by` checks the same suffix).
const UNKNOWN_SOURCE: &str = ".unknown";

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

// The commit in the `.cargo_vcs_info.json` that `cargo package` writes, so a published or vendored crate keeps the commit
// it was packaged from wherever it is unpacked, even inside another repository:
// `{"git": {"sha1": "<commit>", "dirty": true}, "path_in_vcs": "crates/tsrs_incremental"}`, where `dirty` means the
// package holds uncommitted files. None in a checkout, which has no such file, and for a dirty package.
pub fn packaged_commit(package_info: &Path) -> Option<String> {
    let info = std::fs::read_to_string(package_info).ok()?;
    if json_value(&info, "dirty") == Some("true") {
        return None;
    }
    json_value(&info, "sha1").filter(|sha| is_commit(sha)).map(str::to_string)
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

// SHA-1 or SHA-256 object names.
fn is_commit(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

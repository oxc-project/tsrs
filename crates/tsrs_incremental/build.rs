// Stamps TSRS_BUILD_VERSION, this crate's own `tsrsVersion`: the tsrs release, the TypeScript commit it ports and the
// tsrs commit it was packaged from (`7.1.0-beta.tsrs9+ts.0b0aeb31e416.git.e892b722499b`). Builds that differ in any of
// them can report different diagnostics for unchanged files, so they never reuse each other's caches. A checkout has no
// packaged commit, so there it ends in `.unknown` until the executable names the commit (`set_source_commit`). Never
// read Git here: each commit would recompile this crate and every crate above it.
include!("src/release_generated.rs");

#[path = "build/identity.rs"]
mod identity;

fn main() {
    println!("cargo:rerun-if-changed=src/release_generated.rs");
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let package_info = std::path::Path::new(&manifest_dir).join(".cargo_vcs_info.json");
    if package_info.exists() {
        println!("cargo:rerun-if-changed={}", package_info.display());
    }
    let release = std::env::var("CARGO_PKG_VERSION").unwrap();
    let commit = identity::packaged_commit(&package_info);
    let version = identity::build_version(&release, TYPESCRIPT_COMMIT, commit.as_deref());
    println!("cargo:rustc-env=TSRS_BUILD_VERSION={version}");
}

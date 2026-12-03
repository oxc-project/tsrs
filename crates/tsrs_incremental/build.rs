// Stamps TSRS_BUILD_VERSION, which `.tsbuildinfo` records as `tsrsVersion`: the tsrs release, the TypeScript commit it
// ports and the tsrs commit it was built from (`7.1.0-beta.tsrs9+ts.0b0aeb31e416.git.e892b722499b`). Builds that differ
// in any of them can report different diagnostics for unchanged files, so they never reuse each other's caches. A
// build that cannot name its tsrs commit ends in `.unknown` instead and reuses no cache (build/identity.rs).
include!("src/release_generated.rs");

#[path = "build/identity.rs"]
mod identity;

fn main() {
    println!("cargo:rerun-if-changed=src/release_generated.rs");
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let source = identity::source(std::path::Path::new(&manifest_dir));
    for path in &source.watch {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    let release = std::env::var("CARGO_PKG_VERSION").unwrap();
    let version = identity::build_version(&release, TYPESCRIPT_COMMIT, source.commit.as_deref());
    println!("cargo:rustc-env=TSRS_BUILD_VERSION={version}");
}

// Names the tsrs commit `tsrs` is built from, which `tsrs_cli::set_source_commit` passes on for the `tsrsVersion` in
// `.tsbuildinfo`. Empty when Git names none (build/source_commit.rs). Only this crate embeds it, so a new commit
// recompiles this crate alone.

// This package's folder in the tsrs repository, which build/source_commit.rs checks.
const CRATE: &str = "crates/tsrs_cli";

#[path = "build/source_commit.rs"]
mod source_commit;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let source = source_commit::source(std::path::Path::new(&manifest_dir));
    for path in &source.watch {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    println!("cargo:rustc-env=TSRS_SOURCE_COMMIT={}", source.commit.unwrap_or_default());
}

// The module's shadow stack (address-taken locals; the first thing in linear memory, so an overflow traps instead of
// corrupting data). notes/wasm-build.md has the census that chose the size. TSRS_WASM_STACK_SIZE overrides it (bytes;
// for the census). Only for wasm targets: native test builds of this crate link as usual.

const STACK_SIZE: u64 = 80 << 20;

// This package's folder in the tsrs repository, for the commit that `tsrsVersion` names (crates/tsrs_cli/build.rs).
const CRATE: &str = "crates/tsrs_wasm";

#[path = "../tsrs_cli/build/source_commit.rs"]
mod source_commit;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let source = source_commit::source(std::path::Path::new(&manifest_dir));
    for path in &source.watch {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    println!("cargo:rustc-env=TSRS_SOURCE_COMMIT={}", source.commit.unwrap_or_default());
    println!("cargo:rerun-if-env-changed=TSRS_WASM_STACK_SIZE");
    let family = std::env::var("CARGO_CFG_TARGET_FAMILY").unwrap_or_default();
    if family.split(',').any(|f| f == "wasm") {
        let size = std::env::var("TSRS_WASM_STACK_SIZE")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(STACK_SIZE);
        println!("cargo:rustc-cdylib-link-arg=-zstack-size={size}");
    }
}

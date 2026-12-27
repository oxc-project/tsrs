// The shadow stack of crates/tsrs_wasm/build.rs, for the same recursion.

const STACK_SIZE: u64 = 80 << 20;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let family = std::env::var("CARGO_CFG_TARGET_FAMILY").unwrap_or_default();
    if family.split(',').any(|f| f == "wasm") {
        println!("cargo:rustc-cdylib-link-arg=-zstack-size={STACK_SIZE}");
    }
}

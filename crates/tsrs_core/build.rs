// The compressed arena reserves 32 GiB (notes/mem-pointer-compression.md).
// A native pointer is already four bytes on a 32-bit target.
fn main() {
    println!("cargo:rustc-check-cfg=cfg(compressed_ptrs)");
    let on = std::env::var_os("CARGO_FEATURE_PLAIN_PTRS").is_none()
        && std::env::var("CARGO_CFG_TARGET_POINTER_WIDTH").as_deref() == Ok("64")
        && std::env::var("CARGO_CFG_TARGET_FAMILY")
            .is_ok_and(|f| f.split(',').any(|f| f == "unix"));
    if on {
        println!("cargo:rustc-cfg=compressed_ptrs");
    }
}

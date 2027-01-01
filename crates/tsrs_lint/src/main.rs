#![forbid(unsafe_code)]

#[cfg(all(feature = "mimalloc", not(any(miri, target_family = "wasm"))))]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> std::process::ExitCode {
    #[cfg(all(feature = "mimalloc", target_os = "linux", not(miri)))]
    {
        tsrs_core::allocator::init_mimalloc();
        tsrs_core::allocator::restart_lint_with_huge_heap_pages();
    }
    // `std::env::args()` panics on an argument that isn't UTF-8; convert as `tsrs --lint` does.
    let code = tsrs_lint::cli::main(
        std::env::args_os()
            .skip(1)
            .map(|arg| tsrs_core::gocompat::to_valid_utf8(arg.as_encoded_bytes()))
            .collect(),
    );
    // Return rather than call `process::exit`: on Windows that skips the exit handlers, so a PGO-instrumented build
    // would write no profile.
    std::process::ExitCode::from(code as u8)
}

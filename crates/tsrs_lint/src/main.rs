#[cfg(not(any(miri, target_family = "wasm")))]
#[global_allocator]
static GLOBAL: mimalloc_safe::MiMalloc = mimalloc_safe::MiMalloc;

fn main() -> std::process::ExitCode {
    // `std::env::args()` panics on an argument that isn't UTF-8; convert as `tsrs --lint` does.
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| tsrs_core::gocompat::to_valid_utf8(arg.as_encoded_bytes()))
        .collect();
    #[cfg(all(target_os = "linux", not(miri)))]
    {
        tsrs_core::allocator::init_mimalloc();
        if !tsrs_lint::cli::is_list_rules_request(&args) {
            tsrs_core::allocator::restart_lint_with_huge_heap_pages();
        }
    }
    let code = tsrs_lint::cli::main(args);
    // Return rather than call `process::exit`: on Windows that skips the exit handlers, so a PGO-instrumented build
    // would write no profile.
    std::process::ExitCode::from(code as u8)
}

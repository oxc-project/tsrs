#![deny(unsafe_code)]

// Miri (which cannot run mimalloc) and `system-alloc` builds (sanitizers, which see only the system allocator's
// blocks) keep the system allocator.
#[cfg(not(any(feature = "system-alloc", miri)))]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::sync::Arc;

use tsrs_cli::{api, lsp, signals};
use tsrs_execute::{execute, sys, tsc};

// A typed snapshot avoids walking native heap metadata while workers are alive.
// These counters can lag allocations still on a thread's current page.
#[cfg(not(any(feature = "system-alloc", miri)))]
fn mimalloc_heap_stats() -> Option<tsrs_core::memsplit::HeapStats> {
    #[derive(serde::Deserialize)]
    struct Counter {
        current: usize,
    }
    #[derive(serde::Deserialize)]
    struct Snapshot {
        pages: Counter,
        page_committed: Counter,
        allocated: Counter,
        committed: Counter,
    }
    // Publish deferred page counters on the reporting thread as well.
    mimalloc::collect(false);
    let json = mimalloc::stats_json()?;
    let stats: Snapshot = serde_json::from_str(json.as_str()).ok()?;
    Some(tsrs_core::memsplit::HeapStats {
        pages: stats.pages.current,
        capacity: stats.page_committed.current,
        used: stats.allocated.current,
        committed: stats.committed.current,
    })
}

/// # Safety
///
/// `tsrs_cli::memmove::memmove`'s.
#[cfg(all(target_arch = "aarch64", target_env = "musl"))]
#[expect(unsafe_code, reason = "exports the C memmove boundary for the aarch64 musl CLI")]
#[unsafe(no_mangle)]
unsafe extern "C" fn memmove(
    dest: *mut std::ffi::c_void,
    src: *const std::ffi::c_void,
    n: usize,
) -> *mut std::ffi::c_void {
    // SAFETY: the caller's.
    unsafe { tsrs_cli::memmove::memmove(dest, src, n) }
}

fn main() -> std::process::ExitCode {
    // `std::env::args()` panics on an argument that isn't UTF-8. tsgo keeps the bytes and its diagnostics format them
    // with `strings.ToValidUTF8`, so converting the same way up front prints the same text.
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| tsrs_core::gocompat::to_valid_utf8(arg.as_encoded_bytes()))
        .collect();
    // `--lint` is the type-aware linter that oxlint runs (`tsrs-lint`, tools/tsgolint/README.md). It returns before
    // any compiler command-line setup, so it runs exactly as the `tsrs-lint` binary does.
    if args.first().map(String::as_str) == Some("--lint") {
        #[cfg(all(target_os = "linux", not(any(feature = "system-alloc", miri))))]
        tsrs_core::allocator::restart_lint_with_huge_heap_pages();
        return std::process::ExitCode::from(tsrs_lint::cli::main(args[1..].to_vec()) as u8);
    }
    #[cfg(not(any(feature = "system-alloc", miri)))]
    tsrs_core::memsplit::set_heap_hooks(mimalloc_heap_stats, mimalloc::collect);
    // main.go runMain: every command runs under signals::run_with_signals.
    signals::notify_interrupts();
    // main.go:65: `--lsp` runs the language server (its threads have their own stacks); `--api` runs the
    // native API server (docs/NODE_API.md). Type checking recurses deeply, so each command runs on a thread with a
    // large stack (Go's goroutine stacks grow on demand). Long-lived `--lsp` and `--api` servers never register the
    // huge-heap-page upgrade hook, so their heap stays on 4 KiB pages.
    let command = args.first().map(String::as_str);
    if matches!(command, Some("--lsp" | "--api")) {
        // TSRS_MEM_SPLIT: a server's request threads allocate at any time, so no program reports.
        tsrs_core::memsplit::set_concurrent_programs(true);
    }
    match command {
        // A panic ends the language server with Rust's panic status, as when it ran on the main thread.
        Some("--lsp") => {
            let status =
                signals::run_with_signals(512 << 20, 101, move |ctx| lsp::run_lsp(ctx, &args[1..]));
            return std::process::ExitCode::from(status as u8);
        }
        Some("--api") => {
            let status =
                signals::run_with_signals(512 << 20, 1, move |ctx| api::run_api(ctx, &args[1..]));
            return std::process::ExitCode::from(status as u8);
        }
        _ => {}
    }
    let status =
        signals::run_with_signals(512 << 20, tsc::ExitStatus::NotImplemented as i32, move |ctx| {
            let sys = Arc::new(sys::new_system());
            tsrs_compiler::checkerpool::register_cli_driver();
            with_command_graph(|db| {
                let result =
                    execute::command_line_shared(db, ctx, Arc::<sys::OsSys>::clone(&sys), args);
                tsc::System::flush(&*sys);
                tsrs_compiler::dump_site_counts();
                result.status as i32
            })
        });
    // TSRS_UNION_CACHE_STATS / TSRS_UNION_CACHE=shadow: the union front cache's totals.
    tsrs_compiler::Checker::union_cache_finish();
    // TSRS_INFER_MEMO_STATS / TSRS_INFER_MEMO=shadow: the inference memo's totals.
    tsrs_compiler::Checker::infer_memo_finish();
    tsrs_compiler::Checker::keyof_memo_finish();
    // TSRS_SHARED_RESULTS_STATS / TSRS_SHARED_RESULTS=shadow: the shared-results prototype's totals.
    tsrs_compiler::Checker::shared_results_finish();
    tsrs_core::memsplit::report("exit");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let _ = std::io::Write::flush(&mut std::io::stderr());
    // Return through the C runtime so LLVM's atexit handler writes PGO profiles on Windows too.
    std::process::ExitCode::from(status as u8)
}

// One compiler invocation owns the process. Keep the graph borrow local to
// this invocation even though its storage survives until the process exits.
fn with_command_graph<R>(run: impl for<'db> FnOnce(tsrs_compiler::ProgramDb<'db>) -> R) -> R {
    use std::sync::LazyLock;
    static CONFIG: LazyLock<tsrs_compiler::ConfigStorage<'static>> =
        LazyLock::new(tsrs_compiler::ConfigStorage::new);
    static STORAGE: LazyLock<tsrs_compiler::ProgramStorage<'static>> =
        LazyLock::new(|| tsrs_compiler::ProgramStorage::new(&CONFIG));
    STORAGE.checker.process_lifetime();
    run(&STORAGE)
}

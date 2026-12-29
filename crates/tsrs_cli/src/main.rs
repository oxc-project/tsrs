#![deny(unsafe_code)]

// Miri (which cannot run mimalloc) and `system-alloc` builds (sanitizers, which see only the system allocator's
// blocks) keep the system allocator.
#[cfg(not(any(feature = "system-alloc", miri)))]
#[global_allocator]
static GLOBAL: mimalloc_safe::MiMalloc = mimalloc_safe::MiMalloc;

use std::sync::Arc;

use tsrs_cli::{api, lsp, signals};
use tsrs_execute::{execute, sys, tsc};

/// Replaces musl's, for the whole binary. Defined here because a library's symbol can lose to the one in libc.a.
///
/// # Safety
///
/// `tsrs_cli::memmove::memmove`'s.
#[cfg(all(target_arch = "aarch64", target_env = "musl"))]
#[unsafe(no_mangle)]
unsafe extern "C" fn memmove(
    dest: *mut std::ffi::c_void,
    src: *const std::ffi::c_void,
    n: usize,
) -> *mut std::ffi::c_void {
    // SAFETY: the caller's.
    unsafe { tsrs_cli::memmove::memmove(dest, src, n) }
}

// TSRS_MEM_SPLIT (tsrs_core::memsplit): mimalloc's view of its heap, every page of every thread.
#[cfg(not(feature = "system-alloc"))]
#[expect(unsafe_code, reason = "enumerates native heap areas through mimalloc")]
fn mimalloc_heap_stats() -> tsrs_core::memsplit::HeapStats {
    extern "C" fn visit(
        _heap: *const mimalloc_safe::ffi::mi_heap_t,
        area: *const mimalloc_safe::ffi::mi_heap_area_t,
        _block: *mut std::ffi::c_void,
        _size: usize,
        arg: *mut std::ffi::c_void,
    ) -> bool {
        // SAFETY: mimalloc passes a valid area and our `arg`, a `HeapStats`.
        let (area, stats) = unsafe { (&*area, &mut *arg.cast::<tsrs_core::memsplit::HeapStats>()) };
        stats.pages += 1;
        stats.capacity += area.committed;
        stats.used += area.used * area.full_block_size;
        // The page's header lies in front of its blocks, inside the same 4 KiB page.
        let start = area.blocks.addr() & !4095;
        stats.resident +=
            tsrs_core::memsplit::resident(start, area.blocks.addr() + area.reserved - start);
        true
    }
    unsafe extern "C" {
        fn mi_heap_main() -> *const mimalloc_safe::ffi::mi_heap_t;
    }
    let mut stats = tsrs_core::memsplit::HeapStats::default();
    // mimalloc v3 rejects a null heap here, so the main heap is named explicitly.
    // SAFETY: `mi_heap_main` is the live main heap; the visitor only reads areas, and other threads are parked.
    unsafe {
        mimalloc_safe::ffi::mi_heap_visit_blocks(
            mi_heap_main(),
            false,
            Some(visit),
            (&raw mut stats).cast(),
        );
    }
    stats
}

#[cfg(not(feature = "system-alloc"))]
#[expect(unsafe_code, reason = "requests collection through mimalloc")]
fn mimalloc_collect(force: bool) {
    // SAFETY: collects the calling thread's heap; no arguments to get wrong.
    #[cfg(not(miri))]
    unsafe {
        mimalloc_safe::ffi::mi_collect(force);
    };
    #[cfg(miri)]
    let _ = force;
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
    #[cfg(not(feature = "system-alloc"))]
    tsrs_core::memsplit::set_heap_hooks(mimalloc_heap_stats, mimalloc_collect);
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
    #[cfg(not(any(feature = "system-alloc", miri)))]
    register_mimalloc_heap_policy();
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

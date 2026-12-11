// Miri (which cannot run mimalloc) and `system-alloc` builds (sanitizers, which see only the system allocator's
// blocks) keep the system allocator.
#[cfg(all(
    target_os = "linux",
    target_env = "gnu",
    target_pointer_width = "64",
    not(any(feature = "system-alloc", miri))
))]
mod thp_pool;

#[cfg(all(
    target_os = "linux",
    target_env = "gnu",
    target_pointer_width = "64",
    not(any(feature = "system-alloc", miri))
))]
#[global_allocator]
static GLOBAL: thp_pool::FastThpAlloc = thp_pool::FastThpAlloc;

#[cfg(all(
    not(all(target_os = "linux", target_env = "gnu", target_pointer_width = "64")),
    not(any(feature = "system-alloc", miri))
))]
#[global_allocator]
static GLOBAL: mimalloc_safe::MiMalloc = mimalloc_safe::MiMalloc;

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
fn mimalloc_heap_stats() -> tsrs_core::memsplit::HeapStats {
    #[repr(C)]
    struct HeapArea {
        blocks: *mut std::ffi::c_void,
        reserved: usize,
        committed: usize,
        used: usize,
        block_size: usize,
        full_block_size: usize,
        reserved1: *mut std::ffi::c_void,
    }
    unsafe extern "C" {
        fn mi_heap_main() -> *mut std::ffi::c_void;
        fn mi_heap_visit_blocks(
            heap: *mut std::ffi::c_void,
            visit_blocks: bool,
            visitor: extern "C" fn(
                *const std::ffi::c_void,
                *const HeapArea,
                *mut std::ffi::c_void,
                usize,
                *mut std::ffi::c_void,
            ) -> bool,
            arg: *mut std::ffi::c_void,
        ) -> bool;
    }
    extern "C" fn visit(
        _heap: *const std::ffi::c_void,
        area: *const HeapArea,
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
    let mut stats = tsrs_core::memsplit::HeapStats::default();
    // mimalloc v3 rejects a null heap here, so the main heap is named explicitly.
    // SAFETY: `mi_heap_main` is the live main heap; the visitor only reads areas, and other threads are parked.
    unsafe { mi_heap_visit_blocks(mi_heap_main(), false, visit, (&raw mut stats).cast()) };
    stats
}

// TSRS_MEM_SPLIT: mimalloc's heap plus the `--fast` huge-page pool, whose blocks mimalloc's walk does not see.
#[cfg(not(feature = "system-alloc"))]
fn heap_stats() -> tsrs_core::memsplit::HeapStats {
    #[cfg(all(target_os = "linux", target_env = "gnu", target_pointer_width = "64", not(miri)))]
    {
        thp_pool::add_mem_split(mimalloc_heap_stats())
    }
    #[cfg(not(all(
        target_os = "linux",
        target_env = "gnu",
        target_pointer_width = "64",
        not(miri)
    )))]
    {
        mimalloc_heap_stats()
    }
}

#[cfg(not(feature = "system-alloc"))]
fn mimalloc_collect(force: bool) {
    unsafe extern "C" {
        fn mi_collect(force: bool);
    }
    // SAFETY: collects the calling thread's heap; no arguments to get wrong.
    #[cfg(not(miri))]
    unsafe {
        mi_collect(force);
    };
    #[cfg(miri)]
    let _ = force;
}

fn main() -> std::process::ExitCode {
    #[cfg(all(target_os = "linux", not(any(feature = "system-alloc", miri))))]
    tsrs_core::allocator::init_mimalloc();
    // A one-shot `--fast` compilation routes `>= 4 KiB` allocations to the shared packed huge-page pool, once the
    // command line is parsed (`tsrs_execute`).
    #[cfg(all(
        target_os = "linux",
        target_env = "gnu",
        target_pointer_width = "64",
        not(any(feature = "system-alloc", miri))
    ))]
    tsrs_core::allocator::on_one_shot_fast(thp_pool::enable);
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
    tsrs_core::memsplit::set_heap_hooks(heap_stats, mimalloc_collect);
    // main.go runMain: every command runs under signals::run_with_signals.
    signals::notify_interrupts();
    // main.go:65: `--lsp` runs the language server (its threads have their own stacks); `--api` runs the
    // native API server (docs/NODE_API.md). Type checking recurses deeply, so each command runs on a thread with a
    // large stack (Go's goroutine stacks grow on demand).
    match args.first().map(String::as_str) {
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
            let sys: &'static sys::OsSys = Box::leak(Box::new(sys::new_system()));
            let result = execute::command_line(ctx, sys, args);
            tsc::System::flush(sys);
            tsrs_compiler::dump_site_counts();
            result.status as i32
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

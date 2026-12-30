//! Startup and heap huge-page policy shared by the binaries that use mimalloc as their global allocator.

#![forbid(unsafe_code)]

/// Restores transparent huge pages for the arena after mimalloc's startup constructor disables them.
/// Call at the start of each mimalloc binary's `main`, before spawning worker threads.
#[cfg(all(target_os = "linux", not(miri)))]
pub fn init_mimalloc() {
    // mimalloc's `no_thp` feature sets `allow_thp = 0`, which disables THP for the whole process in
    // `_mi_prim_mem_init`. Keep that allocator option to avoid huge-page amplification on its heap, but
    // restore THP for the arena's `MADV_HUGEPAGE` chunks (notes/mem-no-thp.md). An explicit environment
    // override keeps mimalloc's choice.
    if std::env::var_os("MIMALLOC_ALLOW_THP").is_some() {
        return;
    }
    // A kernel that does not support this setting can still run the compiler.
    let _ = rustix::thread::disable_transparent_huge_pages(false);
}

/// Restarts a lint run once with `MIMALLOC_ALLOW_THP=1` so that mimalloc's heap gets transparent huge pages too.
///
/// mimalloc reads its options in a constructor that runs before `main`, so the heap policy for `Arena 0` can only
/// change by executing this binary again with the variable set; the process keeps its id, arguments and standard
/// streams. A lint run keeps what it allocates until it exits, so huge pages from byte 0 pay more than they cost.
/// Does nothing when `MIMALLOC_ALLOW_THP` is already set, or with `TSRS_LINT_HUGE_PAGES=0` or
/// `TSRS_HUGE_HEAP_PAGES=0`. If the exec fails, the run continues on a 4 KiB-page heap.
#[cfg(all(target_os = "linux", not(miri)))]
pub fn restart_lint_with_huge_heap_pages() {
    use std::os::unix::process::CommandExt;
    if std::env::var_os("MIMALLOC_ALLOW_THP").is_some()
        || std::env::var_os("TSRS_LINT_HUGE_PAGES").is_some_and(|value| value == "0")
        || std::env::var_os("TSRS_HUGE_HEAP_PAGES").is_some_and(|value| value == "0")
    {
        return;
    }
    let mut args = std::env::args_os();
    let Some(program) = args.next() else { return };
    // `/proc/self/exe` still opens this binary if an update has replaced its file since the process started.
    let _ = std::process::Command::new("/proc/self/exe")
        .arg0(program)
        .args(args)
        .env("MIMALLOC_ALLOW_THP", "1")
        .exec();
}

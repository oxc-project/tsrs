//! Startup and heap huge-page policy shared by the binaries that use mimalloc as their global allocator.

#![forbid(unsafe_code)]

/// Restores the kernel's transparent huge page policy after mimalloc disables it process-wide.
/// Call at the start of each mimalloc binary's `main`, before spawning worker threads.
#[cfg(all(target_os = "linux", not(miri)))]
pub fn init_mimalloc() {
    // The no_thp feature disables transparent huge pages process-wide at
    // startup. Clear that restriction without changing mimalloc's own
    // option. The typed arenas use the global allocator and make no
    // separate page requests. Keep explicit environment overrides.
    if std::env::var_os("MIMALLOC_ALLOW_THP").is_some() {
        return;
    }
    // A kernel that does not support this setting can still run the compiler.
    let _ = rustix::thread::disable_transparent_huge_pages(false);
}

/// Restarts a lint run once with `MIMALLOC_ALLOW_THP=1` to let mimalloc request transparent huge pages.
///
/// mimalloc reads its options in a constructor that runs before `main`, so the heap policy can only change by executing
/// this binary again with the variable set; the process keeps its id, arguments and standard streams. A lint run keeps
/// what it allocates until it exits, so the per-thread huge-page waste of notes/mem-no-thp.md costs it less than the
/// page faults it saves. Does nothing when `MIMALLOC_ALLOW_THP` is already set, which also stops the restarted process
/// from restarting again, or with `TSRS_LINT_HUGE_PAGES=0`. If the exec fails, the run keeps its original heap policy.
///
/// Call right after `init_mimalloc`, which clears the THP-disable flag that the exec would otherwise carry over, and
/// before reading standard input or spawning threads.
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

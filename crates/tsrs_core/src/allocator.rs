//! Startup and heap huge-page policy shared by the binaries that use mimalloc as their global allocator.

#[cfg(all(target_os = "linux", not(miri)))]
#[doc(hidden)]
pub use libc as __libc;

#[cfg(all(target_os = "linux", not(miri)))]
use std::sync::{
    OnceLock,
    atomic::{AtomicBool, Ordering},
};

#[cfg(all(target_os = "linux", not(miri)))]
static HEAP_THP_HOOK: OnceLock<fn()> = OnceLock::new();

#[cfg(all(target_os = "linux", not(miri)))]
static HEAP_THP_ENABLED: AtomicBool = AtomicBool::new(false);

/// Default size of the initial 4 KiB-backed mimalloc starter arena (MiB) before `main`.
///
/// Small and medium builds fit inside this 4 KiB starter arena (zero extra huge-page RSS, zero slowdown); larger
/// one-shot builds naturally spill past it into 2 MiB transparent-huge-page arenas.
pub const STARTER_ARENA_MIB: usize = 256;

/// Registers the binary's hook that switches mimalloc's subsequent arenas (`Arena 1+`) to transparent huge pages.
#[cfg(all(target_os = "linux", not(miri)))]
pub fn set_heap_thp_hook(hook: fn()) {
    let _ = HEAP_THP_HOOK.set(hook);
}

/// Switches future mimalloc arenas (`Arena 1+`) to transparent huge pages at most once per process.
///
/// Sets `allow_thp = 2` with a 1 GiB arena reserve unless `TSRS_HUGE_HEAP_PAGES=0` is set. Watch, LSP, API, test
/// and other binaries do not call this, so they stay on 4 KiB heap pages. Explicit `MIMALLOC_ALLOW_THP` overrides
/// always win because `mi_option_set_default` never overrides an environment variable.
pub fn enable_huge_heap_pages() {
    #[cfg(all(target_os = "linux", not(miri)))]
    if std::env::var_os("TSRS_HUGE_HEAP_PAGES").is_none_or(|v| v != "0")
        && let Some(hook) = HEAP_THP_HOOK.get()
        && !HEAP_THP_ENABLED.swap(true, Ordering::SeqCst)
    {
        hook();
    }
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

/// Transparent huge pages for every arena chunk of a one-shot lint run (`tsrs --lint`, `tsrs-lint`).
///
/// A lint run keeps what it parses until it exits, so region slabs get the huge-page advice of large thread-arena
/// chunks (`reserve::advise_huge_slabs`). `TSRS_LINT_HUGE_PAGES=0` keeps 4 KiB slabs. Call before the run allocates.
pub fn huge_pages_for_lint() {
    #[cfg(all(target_os = "linux", compressed_ptrs))]
    if std::env::var_os("TSRS_LINT_HUGE_PAGES").is_none_or(|value| value != "0") {
        crate::reserve::advise_huge_slabs();
    }
}

/// Installs the Linux `.init_array` mimalloc heap policy hook.
///
/// - `install_mimalloc_heap_policy!()` (test runner, benchmark, oracle, lint binary): keeps the general allocator on
///   4 KiB pages without calling `prctl(PR_SET_THP_DISABLE, 1)`, preserving huge pages for tsrs's own arena.
/// - `install_mimalloc_heap_policy!(upgrade)` (`tsrs`): starts on a 4 KiB starter arena and exposes
///   `register_mimalloc_heap_policy()` so one-shot compiles can switch `Arena 1+` to 2 MiB huge pages.
#[macro_export]
macro_rules! install_mimalloc_heap_policy {
    () => {
        $crate::install_mimalloc_heap_policy!(@impl false);
    };
    (upgrade) => {
        $crate::install_mimalloc_heap_policy!(@impl true);

        #[cfg(all(target_os = "linux", not(miri)))]
        fn register_mimalloc_heap_policy() {
            fn enable_huge() {
                __tsrs_mimalloc_policy::configure(true, true);
            }
            $crate::allocator::set_heap_thp_hook(enable_huge);
        }

        #[cfg(not(all(target_os = "linux", not(miri))))]
        fn register_mimalloc_heap_policy() {}
    };
    (@impl $can_upgrade:expr) => {
        #[cfg(all(target_os = "linux", not(miri)))]
        mod __tsrs_mimalloc_policy {
            pub(super) fn configure(enable_huge: bool, can_upgrade: bool) {
                const LARGE_ARENA_KIB: ::std::ffi::c_long = 1024 * 1024;
                // SAFETY: `mi_process_init` is idempotent; `mi_option_set_default` takes typed mimalloc v3 option
                // constants from `mimalloc_safe::ffi`; `getenv` returns a NUL-terminated pointer read with zero
                // heap allocations before `Arena 0` is reserved.
                unsafe {
                    use $crate::allocator::__libc as c;
                    use mimalloc_safe::ffi;
                    if !enable_huge {
                        ffi::mi_process_init();
                        // An explicit `MIMALLOC_ALLOW_THP` (including `restart_lint_with_huge_heap_pages`'s `=1`)
                        // keeps mimalloc's own option and default 1 GiB arena reserve unchanged.
                        if !c::getenv(c"MIMALLOC_ALLOW_THP".as_ptr()).is_null() {
                            return;
                        }
                        if !can_upgrade {
                            ffi::mi_option_set_default(ffi::mi_option_allow_thp, 0);
                            return;
                        }
                        let flag = c::getenv(c"TSRS_HUGE_HEAP_PAGES".as_ptr());
                        if !flag.is_null() {
                            let ch = *flag as u8;
                            if ch != 0 && *flag.add(1) == 0 {
                                if ch == b'1' {
                                    return;
                                }
                                if ch == b'0' {
                                    ffi::mi_option_set_default(ffi::mi_option_allow_thp, 0);
                                    return;
                                }
                            }
                        }
                        ffi::mi_option_set_default(ffi::mi_option_allow_thp, 0);
                        ffi::mi_option_set_default(
                            ffi::mi_option_arena_reserve,
                            ($crate::allocator::STARTER_ARENA_MIB * 1024) as ::std::ffi::c_long,
                        );
                        return;
                    }
                    ffi::mi_option_set_default(ffi::mi_option_allow_thp, 2);
                    ffi::mi_option_set_default(ffi::mi_option_arena_reserve, LARGE_ARENA_KIB);
                }
            }

            extern "C" fn init_before_rt() {
                configure(false, $can_upgrade);
            }

            #[used]
            #[unsafe(link_section = ".init_array")]
            static INIT_MIMALLOC_BEFORE_RT: extern "C" fn() = init_before_rt;
        }
    };
}

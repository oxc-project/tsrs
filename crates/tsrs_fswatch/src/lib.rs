#![deny(unsafe_code)]

// Port of Go `internal/fswatch` (itself a Go port of @parcel/watcher): in-process filesystem watching with
// FSEvents and kqueue (macOS / BSD), inotify (Linux) and ReadDirectoryChangesW (Windows). Not ported:
// `fanotify_linux.go` (Linux uses inotify, the same fallback Go takes on kernels without fanotify),
// `walkdir_windows.go` and `walkDirGeneric` (the Windows backend does not walk directories).

pub mod canonicalize;
pub mod debounce;
pub mod event;
#[cfg(target_os = "macos")]
pub mod fsevents_darwin;
#[cfg(target_os = "macos")]
pub mod fsevents_darwin_ffi;
#[cfg(target_os = "linux")]
pub mod inotify_linux;
#[cfg(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
pub mod kqueue;
pub mod pathcompare;
pub mod pathkey;
#[cfg(unix)]
mod walkdir_unix;
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
mod watch_loop;
pub mod watcher;
#[cfg(windows)]
#[expect(unsafe_code, reason = "wraps overlapped Windows filesystem notifications")]
pub mod windows;

pub use event::{Event, EventKind};
pub use pathkey::PathComparer;
pub use watcher::{
    ERR_OVERFLOW, ERR_UNAVAILABLE, ERR_WATCH_TERMINATED, Error, IgnoreFunc, Sentinel, Watch,
    WatchCallback, WatchDirectoryRequest, WatchOption, Watcher, all_watchers, default, fsevents,
    inotify, kqueue, set_write_settling, with_ignore, with_recursive,
};

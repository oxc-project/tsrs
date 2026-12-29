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
#[expect(unsafe_code, reason = "owns the CoreServices stream and callback")]
pub mod fsevents_darwin_ffi;
#[cfg(target_os = "linux")]
#[expect(unsafe_code, reason = "manages inotify descriptors and events")]
mod inotify_linux;
#[cfg(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
#[expect(unsafe_code, reason = "manages kqueue descriptors and events")]
pub mod kqueue;
pub mod pathcompare;
pub mod pathkey;
#[cfg(unix)]
mod walkdir_unix;
pub mod watcher;
#[cfg(windows)]
pub mod windows;

pub use event::{Event, EventKind};
pub use pathkey::PathComparer;
pub use watcher::{
    ERR_OVERFLOW, ERR_UNAVAILABLE, ERR_WATCH_TERMINATED, Error, IgnoreFunc, Sentinel, Watch,
    WatchCallback, WatchDirectoryRequest, WatchOption, Watcher, all_watchers, default, fsevents,
    inotify, kqueue, set_write_settling, with_ignore, with_recursive,
};

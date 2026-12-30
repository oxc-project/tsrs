#![forbid(unsafe_code)]

// canonicalize_darwin.go and canonicalize_other.go (selected by `cfg` like Go's build tags).

use crate::pathcompare::BytePathComparer;
#[cfg(target_os = "macos")]
use crate::pathkey::PathComparer;
use crate::watcher::{Error, PlatformWatcher};

#[cfg(target_os = "macos")]
pub use crate::fsevents_darwin_ffi::NATIVE_PATH_FOLDING;
#[cfg(target_os = "macos")]
pub(crate) use crate::fsevents_darwin_ffi::fold_native_path;

#[cfg(target_os = "macos")]
// canonicalize_darwin.go:15
// canonicalizePath normalizes watch keys, subscribed filenames, and incoming
// FSEvents paths to NFC. kqueue retains on-disk child spellings for its fd
// bookkeeping and directory events; on case-insensitive volumes, the native
// path comparer handles normalization differences when filtering WatchFile.
pub(crate) fn canonicalize_path(p: &str) -> String {
    crate::fsevents_darwin_ffi::normalize_nfc(p)
}

#[cfg(target_os = "macos")]
impl PlatformWatcher {
    // canonicalize_darwin.go:17
    pub fn path_comparer(&self, dir: &str) -> Result<BytePathComparer, Error> {
        if self.name != "fsevents" && self.name != "kqueue" {
            return Ok(BytePathComparer::default());
        }
        // The volume lookup can exhaust the descriptor limit before
        // kqueue opens its first vnode. Report both failures alike.
        match path_comparer_for_path(dir) {
            Err(err) if self.name == "kqueue" && crate::kqueue::is_out_of_descriptors(&err) => {
                Err(crate::kqueue::err_out_of_descriptors(dir, &err))
            }
            result => result.map(|c| c.comparer),
        }
    }
}

#[cfg(target_os = "macos")]
// canonicalize_darwin.go:27
// path_comparer_for_path queries an existing path's volume. Errors are returned to
// the caller; a failed query must not silently enable or disable native folding.
fn path_comparer_for_path(path: &str) -> Result<PathComparer, Error> {
    if path.contains('\0') {
        return Err(Error::from_errno(libc::EINVAL));
    }
    // Read this volume's case sensitivity. An unknown capability must not
    // silently change how a watch matches paths.
    let volume = whichdisk::resolve(path).map_err(|err| {
        Error::path_error("pathconf", path, err.raw_os_error().unwrap_or(libc::EIO))
    })?;
    let sensitive = volume
        .case_sensitive()
        .ok_or_else(|| Error::path_error("pathconf", path, libc::ENOTSUP))?;
    Ok(PathComparer { comparer: BytePathComparer { ignore_case: !sensitive } })
}

#[cfg(not(target_os = "macos"))]
pub const NATIVE_PATH_FOLDING: bool = false;

#[cfg(not(target_os = "macos"))]
// canonicalize_other.go:7
pub(crate) fn fold_native_path(_: &str) -> String {
    panic!("fswatch: native path folding is only available on Darwin");
}

#[cfg(not(target_os = "macos"))]
// canonicalize_other.go:14
// canonicalizePath is a no-op on platforms whose watchers report paths
// using the same bytes the caller provided. See canonicalize_darwin.go
// for the rationale on macOS.
pub(crate) fn canonicalize_path(p: &str) -> String {
    p.to_string()
}

#[cfg(not(target_os = "macos"))]
impl PlatformWatcher {
    // canonicalize_other.go:16
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "Matches the macOS method, which reads the watcher backend and propagates volume query errors."
    )]
    pub(crate) fn path_comparer(&self, _dir: &str) -> Result<BytePathComparer, Error> {
        Ok(BytePathComparer::default())
    }
}

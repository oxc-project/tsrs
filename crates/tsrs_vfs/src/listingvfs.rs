//! Existence probes answered from directory listings (tsrs-only, notes/perf-windows-directory-listings.md).
//!
//! On Windows the file system calls of all threads together level off at about 100,000 per second, a rate that a few
//! threads reach, so program construction is as fast as it makes few calls. Module resolution probes several names per
//! directory, and the files an include glob found are probed again one by one. This file system reads a directory once
//! and answers the probes in it from the listing, where the listing decides them. The real path of a listed file is its
//! directory's real path and its name, so each directory is resolved once.
//!
//! On macOS a listing costs as much as about fifteen probes, so there it only remembers the directories that an include
//! glob read anyway (`remembering`, notes/perf-macos-glob-listings.md).
//!
//! For one-shot compilations only: like `cachedvfs`, it assumes that the inputs do not change while the program is
//! built. The first write through it turns it off.

use std::cmp::Ordering;
use std::sync::atomic::{self, AtomicBool};
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

use tsrs_core::collections::SyncMap;
use tsrs_core::tspath;

use crate::FS as VFS;
use crate::internal::{IoDirEntry, accessible_entries};
use crate::{Entries, FileInfo, FileMode};

/// A probe does not read a directory with more entries than this; its probes go to the file system.
pub const MAX_PROBED_ENTRIES: usize = 4096;

/// What `VFS::list_directory` found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DirectoryListing {
    /// The directory does not exist.
    Missing,
    /// Every entry, sorted by name; symbolic links are not followed.
    Entries(Vec<IoDirEntry>),
    /// Unreadable, over the limit, or not supported by the file system: it says nothing about any name.
    Unknown,
}

enum Listing {
    Missing,
    Entries(Names),
    Unknown,
}

struct Names {
    /// Sorted by name without ASCII case.
    entries: Vec<IoDirEntry>,
    /// A name outside ASCII may equal an ASCII one under the file system's case folding.
    ascii: bool,
    /// Whether the names listed are known to be reachable: a Unix directory can be readable without being searchable,
    /// and then its names are listed but do not exist for a probe.
    searchable: AtomicBool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lookup {
    File,
    Directory,
    Absent,
    /// Only the file system can tell.
    Unknown,
}

fn compare_ignoring_ascii_case(a: &str, b: &str) -> Ordering {
    a.bytes().map(|b| b.to_ascii_lowercase()).cmp(b.bytes().map(|b| b.to_ascii_lowercase()))
}

impl Listing {
    fn new(listing: DirectoryListing, searchable: bool) -> Self {
        match listing {
            DirectoryListing::Missing => Listing::Missing,
            DirectoryListing::Unknown => Listing::Unknown,
            DirectoryListing::Entries(mut entries) => {
                entries.sort_by(|a, b| compare_ignoring_ascii_case(&a.name, &b.name));
                let ascii = entries.iter().all(|entry| entry.name.is_ascii());
                Listing::Entries(Names { entries, ascii, searchable: AtomicBool::new(searchable) })
            }
        }
    }

    fn lookup(&self, name: &str) -> Lookup {
        let listed = match self {
            Listing::Missing => return Lookup::Absent,
            Listing::Unknown => return Lookup::Unknown,
            Listing::Entries(listed) => listed,
        };
        match listed
            .entries
            .binary_search_by(|entry| compare_ignoring_ascii_case(&entry.name, name))
        {
            // A name that differs in case may be another file: Windows has case-sensitive directories.
            Ok(index) if listed.entries[index].name != name => Lookup::Unknown,
            Ok(index) => match listed.entries[index].type_ {
                FileMode::Dir => Lookup::Directory,
                FileMode::None => Lookup::File,
                // A link: its target decides.
                _ => Lookup::Unknown,
            },
            Err(_) if listed.ascii && is_plain_name(name) => Lookup::Absent,
            Err(_) => Lookup::Unknown,
        }
    }
}

/// Reports whether a listing without `name` proves that it does not exist.
///
/// Win32 also accepts names that no listing shows: short names (`PROGRA~1`), streams (`a:b`), names with trailing dots
/// or spaces, and devices (`nul`, with an extension before Windows 11).
fn is_plain_name(name: &str) -> bool {
    if !name.is_ascii() || name.contains(['~', ':']) || name.ends_with(['.', ' ']) {
        return false;
    }
    let base = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let is = |device: &str| base.eq_ignore_ascii_case(device);
    let numbered = base.len() == 4
        && base.as_bytes()[3].is_ascii_digit()
        && (base[..3].eq_ignore_ascii_case("com") || base[..3].eq_ignore_ascii_case("lpt"));
    !(numbered || ["con", "prn", "aux", "nul", "conin$", "conout$"].into_iter().any(is))
}

/// The length of the root of a drive (`c:`) or, on systems without drives, of `/`, without its separator.
fn root_length(path: &str) -> Option<usize> {
    match path.as_bytes() {
        [drive, b':', b'/', ..] if drive.is_ascii_alphabetic() => Some(2),
        [b'/', next, ..] if cfg!(not(windows)) && *next != b'/' => Some(0),
        _ => None,
    }
}

/// Reports whether `path` is a normalized path below a root, without a trailing separator.
fn is_plain_path(path: &str) -> bool {
    root_length(path).is_some_and(|root| path.len() > root + 1)
        && !path.ends_with('/')
        && !path.contains('\\')
        && !tspath::has_relative_path_segment(path)
}

/// Splits a plain path into its directory and its last name; `None` for a name directly in a root.
fn split(path: &str) -> Option<(&str, &str)> {
    let (directory, name) = path.rsplit_once('/')?;
    (directory.len() > root_length(path)? && is_plain_path(path)).then_some((directory, name))
}

pub struct FS<T: VFS> {
    fs: T,
    enabled: AtomicBool,
    /// Whether a probe reads its directory.
    reads_for_probes: bool,
    listings: SyncMap<String, Arc<OnceLock<Listing>>>,
    real_directories: SyncMap<String, Arc<OnceLock<String>>>,
}

/// Reads the directory of a probe.
pub fn from<T: VFS>(fs: T) -> FS<T> {
    new(fs, true)
}

/// Answers probes only from the listings of `get_accessible_entries` and reads no directory for a probe.
pub fn remembering<T: VFS>(fs: T) -> FS<T> {
    new(fs, false)
}

fn new<T: VFS>(fs: T, reads_for_probes: bool) -> FS<T> {
    FS {
        fs,
        enabled: AtomicBool::new(true),
        reads_for_probes,
        listings: SyncMap::default(),
        real_directories: SyncMap::default(),
    }
}

impl<T: VFS> FS<T> {
    /// Sends every later call to the wrapped file system and drops the listings.
    pub fn disable(&self) {
        if self.enabled.swap(false, atomic::Ordering::SeqCst) {
            self.listings.clear();
            self.real_directories.clear();
        }
    }

    fn enabled(&self) -> bool {
        self.enabled.load(atomic::Ordering::SeqCst)
    }

    fn slot(&self, directory: &str) -> Arc<OnceLock<Listing>> {
        self.listings
            .load(directory)
            .unwrap_or_else(|| self.listings.load_or_store(directory.to_string(), Arc::default()).0)
    }

    /// `path` in its directory's listing, which is read on the first probe (other threads wait for it) unless this file
    /// system only remembers listings.
    fn lookup(&self, path: &str) -> Lookup {
        if !self.enabled() {
            return Lookup::Unknown;
        }
        if !self.reads_for_probes {
            return self.lookup_known(path);
        }
        let Some((directory, name)) = split(path) else { return Lookup::Unknown };
        self.slot(directory)
            .get_or_init(|| {
                if self.is_known_missing(directory) {
                    return Listing::Missing;
                }
                Listing::new(self.fs.list_directory(directory, MAX_PROBED_ENTRIES), true)
            })
            .lookup(name)
    }

    /// `path` in its directory's listing if that was already read.
    fn lookup_known(&self, path: &str) -> Lookup {
        let Some((directory, name)) = split(path) else { return Lookup::Unknown };
        let Some(slot) = self.listings.load(directory) else { return Lookup::Unknown };
        let Some(listing) = slot.get() else { return Lookup::Unknown };
        let found = listing.lookup(name);
        if let Listing::Entries(names) = listing
            // Relaxed: the flag guards no other data, and a thread that misses it only probes once more.
            && !names.searchable.load(atomic::Ordering::Relaxed)
        {
            // The first name that is found in a directory goes to the file system, which answers for the others.
            let reachable = match found {
                Lookup::File => self.fs.file_exists(path),
                Lookup::Directory => self.fs.directory_exists(path),
                Lookup::Absent | Lookup::Unknown => return found,
            };
            if !reachable {
                return Lookup::Unknown;
            }
            // Relaxed: as for the load above.
            names.searchable.store(true, atomic::Ordering::Relaxed);
        }
        found
    }

    /// Notes that something below the directory of `path` was read.
    fn mark_searchable(&self, path: &str) {
        if let Some((directory, _)) = split(path)
            && let Some(slot) = self.listings.load(directory)
            && let Some(Listing::Entries(names)) = slot.get()
        {
            // Relaxed: as in `lookup_known`.
            names.searchable.store(true, atomic::Ordering::Relaxed);
        }
    }

    /// Reports whether a listing that was already read shows that `directory` does not exist.
    fn is_known_missing(&self, directory: &str) -> bool {
        self.lookup_known(directory) == Lookup::Absent
    }

    /// The real path of `path` from its directory's: a listed name is spelled as on disk and, unless it is a link, is
    /// where its directory is.
    fn realpath_in_directory(&self, path: &str) -> Option<String> {
        if !matches!(self.lookup_known(path), Lookup::File | Lookup::Directory) {
            return None;
        }
        let (directory, name) = split(path)?;
        let slot = self.real_directories.load(directory).unwrap_or_else(|| {
            self.real_directories.load_or_store(directory.to_string(), Arc::default()).0
        });
        let real = slot.get_or_init(|| {
            self.realpath_in_directory(directory).unwrap_or_else(|| self.fs.realpath(directory))
        });
        Some(tspath::combine_paths(real, &[name]))
    }
}

impl<T: VFS> VFS for FS<T> {
    fn use_case_sensitive_file_names(&self) -> bool {
        self.fs.use_case_sensitive_file_names()
    }

    fn file_exists(&self, path: &str) -> bool {
        match self.lookup(path) {
            Lookup::File => true,
            Lookup::Directory | Lookup::Absent => false,
            Lookup::Unknown => self.fs.file_exists(path),
        }
    }

    fn directory_exists(&self, path: &str) -> bool {
        // A directory that was read exists; its parent need not be read for that.
        if self.enabled()
            && let Some(slot) = self.listings.load(path)
            && let Some(Listing::Entries(_)) = slot.get()
        {
            return true;
        }
        match self.lookup(path) {
            Lookup::Directory => true,
            Lookup::File | Lookup::Absent => false,
            Lookup::Unknown => self.fs.directory_exists(path),
        }
    }

    fn get_accessible_entries(&self, path: &str) -> Entries {
        if !self.enabled() || !is_plain_path(path) {
            return self.fs.get_accessible_entries(path);
        }
        let DirectoryListing::Entries(entries) = self.fs.list_directory(path, usize::MAX) else {
            return self.fs.get_accessible_entries(path);
        };
        let result = accessible_entries(path, &entries, |path| self.fs.stat(path), None);
        // Keeps a listing that a probe already read; if another thread is reading one, `set` waits for it.
        let listing = Listing::new(DirectoryListing::Entries(entries), self.reads_for_probes);
        let _ = self.slot(path).set(listing);
        if !self.reads_for_probes {
            self.mark_searchable(path);
        }
        result
    }

    fn list_directory(&self, path: &str, limit: usize) -> DirectoryListing {
        self.fs.list_directory(path, limit)
    }

    fn stat(&self, path: &str) -> Option<FileInfo> {
        self.fs.stat(path)
    }

    fn realpath(&self, path: &str) -> String {
        if self.enabled()
            && let Some(real) = self.realpath_in_directory(path)
        {
            return real;
        }
        self.fs.realpath(path)
    }

    fn realpath_in(&self, real_directory: &dyn Fn() -> String, name: &str) -> Option<String> {
        self.fs.realpath_in(real_directory, name)
    }

    fn read_file(&self, path: &str) -> Option<String> {
        self.fs.read_file(path)
    }

    fn write_file(&self, path: &str, data: &str) -> Result<(), String> {
        self.disable();
        self.fs.write_file(path, data)
    }

    fn append_file(&self, path: &str, data: &str) -> Result<(), String> {
        self.disable();
        self.fs.append_file(path, data)
    }

    fn remove(&self, path: &str) -> Result<(), String> {
        self.disable();
        self.fs.remove(path)
    }

    fn chtimes(&self, path: &str, a_time: SystemTime, m_time: SystemTime) -> Result<(), String> {
        self.fs.chtimes(path, a_time, m_time)
    }
}

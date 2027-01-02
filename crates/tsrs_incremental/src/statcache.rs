//! Stat-first Case-0 cache for warm `--incremental` runs.
//!
//! Stores read-time filesystem metadata (`size`, `mtime`, and on Unix `ctime`, `dev`, `ino`, plus
//! symlink `lstat` / `readlink` / target `stat`), config content hashes, watched lookup directories,
//! output-directory entry listings, missing lookup prefixes, and symlinked ancestor directories in
//! a compact binary format bound to `.tsbuildinfo` via its 128-bit xxh3 digest.
//!
//! Soundness invariants:
//! - Read-time stat capture (`StatRecordingFS`): file and directory metadata are captured when the
//!   compiler actually reads or enumerates them (requiring identical pre- and post-operation stats),
//!   preventing mid-run modifications or atomic directory swaps from poisoning the cache.
//! - Racy-clean guard: a stat is only trusted when its `mtime` (and `ctime` on Unix) is strictly
//!   older than `scan_start - RACY_WINDOW_SECS` (2 s). Recently modified or future-dated entries
//!   are recorded with `stat = None` and fall back to reading and content-hashing.
//! - Complete lookup coverage: every negative `file_exists` / `directory_exists` / `stat` /
//!   `read_file` probe observed during compilation is collapsed to either its existing parent
//!   directory (`watched_dirs` / `entry_listed_dirs`) or its shallowest missing prefix
//!   (`missing_paths`), catching shadowing files, `paths`/`rootDirs`/`moduleSuffixes`/`typeRoots`
//!   additions, new `@types` packages, and newly created `package.json` files.
//! - Output-directory isolation: directories containing `.tsbuildinfo` / `.lintcache` are validated
//!   by `(dev, ino)` plus their sorted non-cache `(name, type)` entry list so writing cache outputs
//!   never invalidates the next unchanged run.

use std::io::ErrorKind;
use std::path::{Path as FsPath, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use tsrs_checker::Program as _;
use tsrs_compiler::{Program as CompilerProgram, worker_pool};
use tsrs_core::collections::SyncMap;
use tsrs_core::tspath::{self, Path};
use tsrs_tsoptions::ParsedCommandLine;
use tsrs_vfs::{Entries, FS, FileInfo, listingvfs::DirectoryListing};
use xxhash_rust::xxh3::{Xxh3, xxh3_64, xxh3_128};

const MAGIC: &[u8; 8] = b"tsrstat4";

/// Conservative racy-clean margin in seconds (covers 1 s coarse FS timestamps + kernel clock skew).
pub const RACY_WINDOW_SECS: i64 = 2;

/// Maximum number of entries snapshotted for a cache-output parent directory.
const MAX_OUTPUT_DIR_ENTRIES: usize = 8192;

/// Retention policy for opportunistic pruning of the default CLI stat-cache directory.
const DEFAULT_SIDECAR_MAX_AGE: Duration = Duration::from_hours(14 * 24);
const DEFAULT_SIDECAR_TMP_MAX_AGE: Duration = Duration::from_hours(1);
const DEFAULT_SIDECAR_MAX_FILES: usize = 512;

/// Wall-clock timestamp captured BEFORE scanning/reading any files for an incremental run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotClock {
    /// Files must have `mtime` (and Unix `ctime`) strictly less than `(cutoff_secs, cutoff_nanos)`
    /// to be trusted by stat alone.
    pub cutoff_secs: i64,
    pub cutoff_nanos: u32,
}

impl SnapshotClock {
    pub fn now() -> SnapshotClock {
        let (secs, nanos) = system_time_to_unix(SystemTime::now());
        SnapshotClock { cutoff_secs: secs.saturating_sub(RACY_WINDOW_SECS), cutoff_nanos: nanos }
    }

    pub fn from_unix_secs(now_secs: i64, now_nanos: u32) -> SnapshotClock {
        SnapshotClock {
            cutoff_secs: now_secs.saturating_sub(RACY_WINDOW_SECS),
            cutoff_nanos: now_nanos,
        }
    }
}

fn system_time_to_unix(t: SystemTime) -> (i64, u32) {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => (i64::try_from(d.as_secs()).unwrap_or(i64::MAX), d.subsec_nanos()),
        Err(e) => {
            let d = e.duration();
            let secs = i64::try_from(d.as_secs()).unwrap_or(i64::MAX);
            if d.subsec_nanos() == 0 {
                (-secs, 0)
            } else {
                (-secs - 1, 1_000_000_000 - d.subsec_nanos())
            }
        }
    }
}

/// Cross-platform stat fingerprint of a single inode (or symlink inode itself).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStat {
    pub size: u64,
    pub mtime_secs: i64,
    pub mtime_nanos: u32,
    pub ctime_secs: i64,
    pub ctime_nanos: u32,
    pub dev: u64,
    pub ino: u64,
    pub is_dir: bool,
}

impl FileStat {
    pub fn from_metadata(meta: &std::fs::Metadata) -> Option<FileStat> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Some(FileStat {
                size: meta.len(),
                mtime_secs: meta.mtime(),
                mtime_nanos: u32::try_from(meta.mtime_nsec()).ok()?,
                ctime_secs: meta.ctime(),
                ctime_nanos: u32::try_from(meta.ctime_nsec()).ok()?,
                dev: meta.dev(),
                ino: meta.ino(),
                is_dir: meta.is_dir(),
            })
        }
        #[cfg(not(unix))]
        {
            let (mtime_secs, mtime_nanos) = system_time_to_unix(meta.modified().ok()?);
            Some(FileStat {
                size: meta.len(),
                mtime_secs,
                mtime_nanos,
                ctime_secs: mtime_secs,
                ctime_nanos: mtime_nanos,
                dev: 0,
                ino: 0,
                is_dir: meta.is_dir(),
            })
        }
    }

    pub fn is_clean_before(&self, cutoff_secs: i64, cutoff_nanos: u32) -> bool {
        let mtime_ok = (self.mtime_secs, self.mtime_nanos) < (cutoff_secs, cutoff_nanos);
        #[cfg(unix)]
        let ctime_ok = (self.ctime_secs, self.ctime_nanos) < (cutoff_secs, cutoff_nanos);
        #[cfg(not(unix))]
        let ctime_ok = true;
        mtime_ok && ctime_ok
    }
}

/// Complete stat record for a path (`lstat`, plus `readlink` hash and target `stat` for symlinks).
///
/// For a dangling symlink whose target is `NotFound | NotADirectory`, `file` is `None` and `link`
/// holds the symlink inode stat + `link_target_hash`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryStat {
    pub file: Option<FileStat>,
    pub link: Option<FileStat>,
    pub link_target_hash: u64,
}

impl EntryStat {
    pub fn is_clean_before(&self, cutoff_secs: i64, cutoff_nanos: u32) -> bool {
        self.file.is_none_or(|f| f.is_clean_before(cutoff_secs, cutoff_nanos))
            && self.link.is_none_or(|l| l.is_clean_before(cutoff_secs, cutoff_nanos))
    }
}

/// Probes a path on the OS filesystem with a single `lstat` for regular files/dirs,
/// plus `readlink` + `stat` when the path itself is a symlink (including dangling symlinks).
pub fn probe_entry_stat(path: &str) -> Option<EntryStat> {
    let path = normalize_probe_path(path);
    let lmeta = std::fs::symlink_metadata(path).ok()?;
    let lstat = FileStat::from_metadata(&lmeta)?;
    if lmeta.file_type().is_symlink() {
        let target_path = std::fs::read_link(path).ok()?;
        let link_target_hash = xxh3_64(target_path.as_os_str().as_encoded_bytes());
        match std::fs::metadata(path) {
            Ok(tmeta) => {
                let tstat = FileStat::from_metadata(&tmeta)?;
                Some(EntryStat { file: Some(tstat), link: Some(lstat), link_target_hash })
            }
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                Some(EntryStat { file: None, link: Some(lstat), link_target_hash })
            }
            Err(_) => None,
        }
    } else {
        Some(EntryStat { file: Some(lstat), link: None, link_target_hash: 0 })
    }
}

fn missing_hash(path: &str) -> u64 {
    xxh3_64(path.as_bytes())
}

fn is_still_missing(path: &str) -> bool {
    match std::fs::symlink_metadata(normalize_probe_path(path)) {
        Err(e) => matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory),
        Ok(_) => false,
    }
}

fn normalize_probe_path(path: &str) -> &str {
    if path.len() > 1 && path.ends_with('/') {
        #[cfg(windows)]
        if path.len() == 3 && path.as_bytes()[1] == b':' {
            return path;
        }
        path.trim_end_matches('/')
    } else {
        path
    }
}

fn dir_entry_kind(ft: std::fs::FileType) -> u8 {
    if ft.is_symlink() {
        3
    } else if ft.is_dir() {
        2
    } else {
        1
    }
}

/// Snapshot of a cache-output directory (`.tsbuildinfo` / `.lintcache`), validated by inode and
/// sorted non-cache entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirListingSnapshot {
    pub path: String,
    pub dev: u64,
    pub ino: u64,
    pub ignored_names: Vec<String>,
    pub entries: Vec<(String, u8)>,
}

impl DirListingSnapshot {
    pub fn capture(dir: &str, mut ignored_names: Vec<String>) -> Option<DirListingSnapshot> {
        let meta = std::fs::symlink_metadata(dir).ok()?;
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return None;
        }
        let stat = FileStat::from_metadata(&meta)?;
        ignored_names.sort_unstable();
        ignored_names.dedup();
        let read_dir = std::fs::read_dir(dir).ok()?;
        let mut entries: Vec<(String, u8)> = Vec::new();
        for entry in read_dir {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            if ignored_names.binary_search(&name).is_ok() {
                continue;
            }
            let ft = entry.file_type().ok()?;
            entries.push((name, dir_entry_kind(ft)));
            if entries.len() > MAX_OUTPUT_DIR_ENTRIES {
                return None;
            }
        }
        entries.sort_unstable();
        Some(DirListingSnapshot {
            path: dir.to_owned(),
            dev: stat.dev,
            ino: stat.ino,
            ignored_names,
            entries,
        })
    }

    pub fn matches_disk(&self) -> bool {
        let Some(current) = DirListingSnapshot::capture(&self.path, self.ignored_names.clone())
        else {
            return false;
        };
        current.dev == self.dev && current.ino == self.ino && current.entries == self.entries
    }
}

/// Groups cache output file paths by their canonical parent directory so `StatRecordingFS` can
/// snapshot those directories before compilation starts.
fn group_output_parent_dirs(cache_output_paths: &[&FsPath]) -> Vec<(String, Vec<String>)> {
    let mut by_dir: FxHashMap<String, Vec<String>> = FxHashMap::default();
    for path in cache_output_paths {
        let Some(parent) = path.parent() else { continue };
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        let parent_str = parent.to_string_lossy().replace('\\', "/");
        let norm_parent = normalize_probe_path(&parent_str).to_owned();
        by_dir.entry(norm_parent.clone()).or_default().push(name.to_owned());
        if let Ok(canon) = parent.canonicalize() {
            let canon_str = canon.to_string_lossy().replace('\\', "/");
            let norm_canon = normalize_probe_path(&canon_str).to_owned();
            if norm_canon != norm_parent {
                by_dir.entry(norm_canon).or_default().push(name.to_owned());
            }
        }
    }
    let mut out: Vec<(String, Vec<String>)> = by_dir.into_iter().collect();
    out.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Already-verified non-racy entries from a previous `StatCache` that passed `validate_and_diff`.
///
/// Passed into `StatRecordingFS` on an edit-miss fallback so unchanged entries avoid redundant
/// `lstat` probes while unused/deleted paths from earlier runs are still pruned (only paths
/// actually touched during the current run are carried into the new `StatCache`).
#[derive(Clone, Debug)]
pub struct VerifiedReuse {
    files: FxHashMap<String, (EntryStat, Option<u128>)>,
    aux_files: FxHashMap<String, EntryStat>,
    watched_dirs: FxHashMap<String, EntryStat>,
    entry_listed_dirs: FxHashSet<String>,
    missing_paths: FxHashSet<String>,
    /// `missing_hash` of every path that the previous run found missing.
    known_missing: FxHashSet<u64>,
    symlink_dirs: FxHashMap<String, EntryStat>,
    cwd: String,
}

/// Thin `FS` wrapper placed below `cachedvfs` on incremental runs to capture exact read-time
/// file/directory stats and all negative resolution probes.
pub struct StatRecordingFS<T: FS> {
    inner: T,
    read_files: SyncMap<String, (Option<EntryStat>, Option<u128>)>,
    probed_files: SyncMap<String, Option<EntryStat>>,
    watched_dirs: SyncMap<String, Option<EntryStat>>,
    enumerated_dirs: SyncMap<String, ()>,
    missing_probes: SyncMap<String, ()>,
    reused_missing: SyncMap<String, ()>,
    /// Hashes of the missing paths taken from the previous run.
    reused_missing_hashes: SyncMap<u64, ()>,
    realpathed_links: SyncMap<String, ()>,
    saw_unreadable: AtomicBool,
    ignored_output_files: SyncMap<String, ()>,
    output_dir_snapshots: Mutex<Vec<DirListingSnapshot>>,
    static_reuse: Option<VerifiedReuse>,
    has_dynamic_reuse: AtomicBool,
    dynamic_reuse: RwLock<Option<Arc<VerifiedReuse>>>,
}

impl<T: FS> StatRecordingFS<T> {
    pub fn new(inner: T, cache_output_paths: &[&FsPath]) -> StatRecordingFS<T> {
        Self::new_with_reuse(inner, cache_output_paths, None)
    }

    pub fn new_with_reuse(
        inner: T,
        cache_output_paths: &[&FsPath],
        reuse: Option<VerifiedReuse>,
    ) -> StatRecordingFS<T> {
        let rec = StatRecordingFS {
            inner,
            read_files: SyncMap::default(),
            probed_files: SyncMap::default(),
            watched_dirs: SyncMap::default(),
            enumerated_dirs: SyncMap::default(),
            missing_probes: SyncMap::default(),
            reused_missing: SyncMap::default(),
            reused_missing_hashes: SyncMap::default(),
            realpathed_links: SyncMap::default(),
            saw_unreadable: AtomicBool::new(false),
            ignored_output_files: SyncMap::default(),
            output_dir_snapshots: Mutex::new(Vec::new()),
            static_reuse: reuse,
            has_dynamic_reuse: AtomicBool::new(false),
            dynamic_reuse: RwLock::new(None),
        };
        rec.snapshot_output_dirs(cache_output_paths);
        rec
    }

    /// Sets or clears dynamic verified-entry reuse (used by multi-tsconfig `tsrs-lint` sessions
    /// where `StatRecordingFS` is created before per-tsconfig stat validation runs).
    pub fn set_verified_reuse(&self, reuse: Option<Arc<VerifiedReuse>>) {
        let is_some = reuse.is_some();
        *self.dynamic_reuse.write().unwrap() = reuse;
        self.has_dynamic_reuse.store(is_some, Ordering::SeqCst);
    }

    fn with_reuse<R>(&self, f: impl FnOnce(&VerifiedReuse) -> R) -> Option<R> {
        if let Some(r) = &self.static_reuse {
            return Some(f(r));
        }
        if !self.has_dynamic_reuse.load(Ordering::SeqCst) {
            return None;
        }
        let guard = self.dynamic_reuse.read().unwrap();
        guard.as_deref().map(f)
    }

    /// Snapshots any additional cache-output parent directories (e.g. per-tsconfig `.tsbuildinfo` /
    /// `.lintcache` paths discovered after `StatRecordingFS::new`) before cache files are written,
    /// and ignores those cache output files themselves from input file/missing tracking.
    pub fn snapshot_output_dirs(&self, cache_output_paths: &[&FsPath]) {
        for path in cache_output_paths {
            let raw = path.to_string_lossy().replace('\\', "/");
            self.ignored_output_files.store(normalize_probe_path(&raw).to_owned(), ());
            let canon = canonicalize_key_path(path);
            let canon_str = canon.to_string_lossy().replace('\\', "/");
            self.ignored_output_files.store(normalize_probe_path(&canon_str).to_owned(), ());
        }
        let groups = group_output_parent_dirs(cache_output_paths);
        if groups.is_empty() {
            return;
        }
        let mut guard = self.output_dir_snapshots.lock().unwrap();
        for (dir, names) in groups {
            if let Some(existing) = guard.iter_mut().find(|s| s.path == dir) {
                for name in names {
                    if existing.ignored_names.binary_search(&name).is_err() {
                        existing.ignored_names.push(name);
                    }
                }
                existing.ignored_names.sort_unstable();
                existing.entries.retain(|(n, _)| existing.ignored_names.binary_search(n).is_err());
            } else if let Some(snap) = DirListingSnapshot::capture(&dir, names) {
                guard.push(snap);
            }
        }
    }

    fn is_ignored_output(&self, key: &str) -> bool {
        self.ignored_output_files.load(key).is_some()
    }

    fn record_read(&self, path: &str, stat: Option<EntryStat>, content_hash: Option<u128>) {
        let key = normalize_probe_path(path);
        if key.starts_with("bundled:") || self.is_ignored_output(key) {
            return;
        }
        if let Some((prev_stat, prev_hash)) = self.read_files.load(key) {
            if prev_stat != stat || prev_hash != content_hash {
                self.read_files.store(key.to_owned(), (None, None));
            }
        } else {
            self.read_files.store(key.to_owned(), (stat, content_hash));
        }
    }

    fn record_probed_file(&self, path: &str, stat: Option<EntryStat>) {
        let key = normalize_probe_path(path);
        if key.starts_with("bundled:") || self.is_ignored_output(key) {
            return;
        }
        if self.probed_files.load(key).is_none() {
            self.probed_files.store(key.to_owned(), stat);
        }
    }

    fn record_enumerated_dir(&self, path: &str) {
        let key = normalize_probe_path(path);
        if !key.is_empty()
            && !key.starts_with("bundled:")
            && self.enumerated_dirs.load(key).is_none()
        {
            self.enumerated_dirs.store(key.to_owned(), ());
        }
    }

    fn record_watched_dir(&self, path: &str, stat: Option<EntryStat>) {
        let key = normalize_probe_path(path);
        if key.starts_with("bundled:") {
            return;
        }
        if let Some(prev) = self.watched_dirs.load(key) {
            if prev != stat {
                self.watched_dirs.store(key.to_owned(), None);
            }
        } else {
            self.watched_dirs.store(key.to_owned(), stat);
        }
    }

    fn record_missing(&self, path: &str) {
        let key = normalize_probe_path(path);
        if key.is_empty() || key.starts_with("bundled:") || self.is_ignored_output(key) {
            return;
        }
        if self.missing_probes.load(key).is_none() {
            self.missing_probes.store(key.to_owned(), ());
        }
    }

    fn record_reused_missing(&self, prefix: &str) {
        if self.reused_missing.load(prefix).is_none() {
            self.reused_missing.store(prefix.to_owned(), ());
        }
    }

    fn try_reuse_negative_probe(&self, key: &str) -> bool {
        enum Action {
            InDir(String, Option<EntryStat>),
            Below(String),
        }
        let hash = missing_hash(key);
        // Only what the previous run itself found missing: an unchanged directory can hold a link whose
        // target is missing, which a later run must watch.
        let action = self
            .with_reuse(|r| {
                if !r.known_missing.contains(&hash) {
                    return None;
                }
                let parent = parent_path_of(key)?;
                if !is_strict_ancestor_of(parent, &r.cwd) {
                    if let Some(&stat) = r.watched_dirs.get(parent) {
                        return Some(Action::InDir(parent.to_owned(), Some(stat)));
                    }
                    if r.entry_listed_dirs.contains(parent) {
                        return Some(Action::InDir(parent.to_owned(), None));
                    }
                }
                let mut cur = key;
                loop {
                    if r.missing_paths.contains(cur) {
                        return Some(Action::Below(cur.to_owned()));
                    }
                    cur = parent_path_of(cur)?;
                }
            })
            .flatten();
        match action {
            None => return false,
            Some(Action::InDir(dir, stat)) => {
                self.record_watched_dir(&dir, stat);
                // It stands for a missing path, so every cache of this run watches it, also one whose root is below.
                self.record_enumerated_dir(&dir);
            }
            Some(Action::Below(prefix)) => self.record_reused_missing(&prefix),
        }
        self.reused_missing_hashes.store(hash, ());
        true
    }

    fn record_negative_probe(&self, path: &str) {
        let key = normalize_probe_path(path);
        if key.is_empty() || key.starts_with("bundled:") || self.is_ignored_output(key) {
            return;
        }
        if self.try_reuse_negative_probe(key) {
            return;
        }
        match std::fs::symlink_metadata(key) {
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                self.record_missing(key);
            }
            Ok(m) if m.file_type().is_dir() => {
                // e.g. `file_exists("src/utils")` returned false because `src/utils` is a directory.
                self.record_watched_dir(key, probe_entry_stat(key));
            }
            Ok(m) if m.file_type().is_symlink() => match std::fs::metadata(key) {
                Ok(tm) if tm.is_dir() => self.record_watched_dir(key, probe_entry_stat(key)),
                Ok(_) => self.record_probed_file(key, probe_entry_stat(key)),
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                    self.record_probed_file(key, probe_entry_stat(key));
                }
                Err(_) => self.record_probed_file(key, None),
            },
            Ok(_) => {
                // e.g. `directory_exists("src/a.ts")` returned false because `src/a.ts` is a file.
                self.record_probed_file(key, probe_entry_stat(key));
            }
            Err(_) => {
                self.record_probed_file(key, None);
            }
        }
    }
}

impl<T: FS> FS for StatRecordingFS<T> {
    fn use_case_sensitive_file_names(&self) -> bool {
        self.inner.use_case_sensitive_file_names()
    }

    fn file_exists(&self, path: &str) -> bool {
        let ret = self.inner.file_exists(path);
        if ret {
            let key = normalize_probe_path(path);
            let reused = self
                .with_reuse(|r| {
                    r.files.get(key).map(|&(st, _)| st).or_else(|| r.aux_files.get(key).copied())
                })
                .flatten();
            self.record_probed_file(key, reused.or_else(|| probe_entry_stat(key)));
        } else {
            self.record_negative_probe(path);
        }
        ret
    }

    fn read_file(&self, path: &str) -> Option<String> {
        let key = normalize_probe_path(path);
        let reused_file = self
            .with_reuse(|r| r.files.get(key).copied())
            .flatten()
            .and_then(|(st, hash)| hash.map(|h| (st, h)));
        let before = if reused_file.is_some() { None } else { probe_entry_stat(key) };
        let content = self.inner.read_file(path);
        match &content {
            Some(text) => {
                let hash = xxh3_128(text.as_bytes());
                let verified = if let Some((vstat, vhash)) = reused_file {
                    // Only trust the previously verified stat if the bytes actually read match the
                    // exact content hash associated with that stat.
                    (hash == vhash).then_some(vstat)
                } else {
                    let after = probe_entry_stat(key);
                    match (before, after) {
                        (Some(b), Some(a)) if b == a => Some(b),
                        _ => None,
                    }
                };
                self.record_read(key, verified, Some(hash));
            }
            None => match std::fs::symlink_metadata(key) {
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                    self.record_missing(key);
                }
                Ok(m) if m.file_type().is_dir() => {
                    self.record_watched_dir(key, probe_entry_stat(key));
                }
                Ok(m) if m.file_type().is_symlink() => match std::fs::metadata(key) {
                    Ok(tm) if tm.is_dir() => {
                        self.record_watched_dir(key, probe_entry_stat(key));
                    }
                    Err(e)
                        if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
                    {
                        self.record_probed_file(key, probe_entry_stat(key));
                    }
                    _ => self.saw_unreadable.store(true, Ordering::SeqCst),
                },
                _ => {
                    self.saw_unreadable.store(true, Ordering::SeqCst);
                }
            },
        }
        content
    }

    fn write_file(&self, path: &str, data: &str) -> Result<(), String> {
        self.inner.write_file(path, data)
    }

    fn append_file(&self, path: &str, data: &str) -> Result<(), String> {
        self.inner.append_file(path, data)
    }

    fn remove(&self, path: &str) -> Result<(), String> {
        self.inner.remove(path)
    }

    fn chtimes(&self, path: &str, a_time: SystemTime, m_time: SystemTime) -> Result<(), String> {
        self.inner.chtimes(path, a_time, m_time)
    }

    fn directory_exists(&self, path: &str) -> bool {
        enum DirHit {
            Watched(EntryStat),
            EntryListed,
            Miss,
        }
        let ret = self.inner.directory_exists(path);
        if ret {
            let key = normalize_probe_path(path);
            let hit = self
                .with_reuse(|r| {
                    if let Some(&vstat) = r.watched_dirs.get(key) {
                        DirHit::Watched(vstat)
                    } else if r.entry_listed_dirs.contains(key) {
                        DirHit::EntryListed
                    } else {
                        DirHit::Miss
                    }
                })
                .unwrap_or(DirHit::Miss);
            match hit {
                DirHit::Watched(vstat) => self.record_watched_dir(key, Some(vstat)),
                DirHit::EntryListed => self.record_watched_dir(key, None),
                DirHit::Miss => self.record_watched_dir(key, probe_entry_stat(key)),
            }
        } else {
            self.record_negative_probe(path);
        }
        ret
    }

    fn get_accessible_entries(&self, path: &str) -> Entries {
        let before = probe_entry_stat(path);
        let entries = self.inner.get_accessible_entries(path);
        let after = probe_entry_stat(path);
        match (before, after) {
            (Some(b), Some(a)) if b == a => {
                self.record_enumerated_dir(path);
                self.record_watched_dir(path, Some(b));
            }
            (None, None) if is_still_missing(path) => self.record_missing(path),
            _ => {
                self.record_enumerated_dir(path);
                self.record_watched_dir(path, None);
            }
        }
        entries
    }

    fn stat(&self, path: &str) -> Option<FileInfo> {
        let info = self.inner.stat(path);
        let key = normalize_probe_path(path);
        match &info {
            Some(fi) if fi.is_dir() => {
                let reused = self.with_reuse(|r| r.watched_dirs.get(key).copied()).flatten();
                self.record_watched_dir(key, reused.or_else(|| probe_entry_stat(key)));
            }
            Some(_) => {
                let reused = self
                    .with_reuse(|r| {
                        r.files
                            .get(key)
                            .map(|&(st, _)| st)
                            .or_else(|| r.aux_files.get(key).copied())
                    })
                    .flatten();
                self.record_probed_file(key, reused.or_else(|| probe_entry_stat(key)));
            }
            None => self.record_negative_probe(key),
        }
        info
    }

    fn realpath(&self, path: &str) -> String {
        let ret = self.inner.realpath(path);
        let key = normalize_probe_path(path);
        if !key.starts_with("bundled:")
            && normalize_probe_path(&ret) != key
            && self.realpathed_links.load(key).is_none()
        {
            self.realpathed_links.store(key.to_owned(), ());
        }
        ret
    }

    fn realpath_in(&self, real_directory: &dyn Fn() -> String, name: &str) -> Option<String> {
        self.inner.realpath_in(real_directory, name)
    }

    fn list_directory(&self, path: &str, limit: usize) -> DirectoryListing {
        let before = probe_entry_stat(path);
        let listing = self.inner.list_directory(path, limit);
        match &listing {
            DirectoryListing::Missing => self.record_negative_probe(path),
            DirectoryListing::Entries(_) => {
                let after = probe_entry_stat(path);
                let verified = match (before, after) {
                    (Some(b), Some(a)) if b == a => Some(b),
                    _ => None,
                };
                self.record_enumerated_dir(path);
                self.record_watched_dir(path, verified);
            }
            DirectoryListing::Unknown => {}
        }
        listing
    }
}

/// Per-source-file entry in `StatCache`, 1:1 with `program.get_source_files()` and
/// `build_info.file_infos`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedSourceEntry {
    pub file_name: String,
    pub stat: Option<EntryStat>,
    /// 128-bit xxh3 digest of the file's text (identical to `compute_hash(text, false)`),
    /// enabling dirty-file content checks without parsing `.tsbuildinfo` JSON.
    pub content_hash: Option<u128>,
    pub is_bundled: bool,
}

/// Result of validating a `StatCache` against the live filesystem.
#[derive(Debug, PartialEq, Eq)]
pub enum StatDiff {
    /// Environment, config, directory, missing-probe, symlink, and auxiliary file checks all passed.
    /// `dirty` lists source-file indices whose stat changed or was unverified (racy window).
    Valid { dirty: Vec<usize> },
    /// Cache cannot be trusted; caller must fall back to full `Program` creation.
    Invalid,
}

/// Persistent Case-0 stat cache bound to a specific `.tsbuildinfo` via its 128-bit xxh3 digest.
#[derive(Clone, Debug)]
pub struct StatCache {
    pub build_info_hash: u128,
    pub cwd: String,
    pub default_lib_path: String,
    pub case_sensitive: bool,
    pub options_hash: u128,
    pub root_files_hash: u128,
    pub config_files: Vec<(String, u128)>,
    pub files: Vec<CachedSourceEntry>,
    pub redirects: Vec<(String, u32)>,
    pub aux_files: Vec<(String, Option<EntryStat>)>,
    pub watched_dirs: Vec<(String, Option<EntryStat>)>,
    pub entry_listed_dirs: Vec<DirListingSnapshot>,
    pub missing_paths: Vec<String>,
    /// Sorted `missing_hash` of every path found missing, for `VerifiedReuse`.
    pub missing_hashes: Vec<u64>,
    pub symlink_dirs: Vec<(String, Option<EntryStat>)>,
    pub implicit_targets: Vec<u32>,
    /// Cached CLI exit status (`0` = `Success`, `1` = `DiagnosticsPresentOutputsSkipped`,
    /// `2` = `DiagnosticsPresentOutputsGenerated`, `u8::MAX` = not populated).
    pub cached_exit_status: u8,
    /// Cached formatted CLI diagnostic output + error summary bytes for Case-0 replay.
    pub cached_output: Vec<u8>,
    pub total_lines: u64,
    pub total_identifiers: u64,
    pub total_symbols: u64,
}

/// Computes a deterministic 128-bit hash of the tsconfig root file list (order-sensitive).
pub fn hash_root_files(file_names: &[String]) -> u128 {
    let mut h = Xxh3::new();
    h.update(&(file_names.len() as u64).to_le_bytes());
    for name in file_names {
        h.update(&(name.len() as u64).to_le_bytes());
        h.update(name.as_bytes());
    }
    h.digest128()
}

/// Hashes all config files (`tsconfig.json` and `extended_source_files`) read through `fs`.
pub fn hash_config_files(config: &ParsedCommandLine, fs: &dyn FS) -> Option<Vec<(String, u128)>> {
    let mut names: Vec<String> = Vec::new();
    if !config.config_name().is_empty() {
        names.push(config.config_name().to_owned());
    }
    names.extend(config.extended_source_files());
    names.sort_unstable();
    names.dedup();
    let mut out = Vec::with_capacity(names.len());
    for name in names {
        let text = fs.read_file(&name)?;
        out.push((name, xxh3_128(text.as_bytes())));
    }
    Some(out)
}

/// Computes a comprehensive 128-bit digest of all `CompilerOptions` plus CLI formatting and
/// runtime/performance mode flags for standalone `tsrs --noEmit --incremental`.
pub fn compute_cli_options_hash(
    options: &tsrs_core::CompilerOptions,
    pretty: bool,
    quiet: bool,
) -> u128 {
    let mut normalized = options.clone();
    // Diagnostics reporting flags only print timing/count summaries and do not alter compilation.
    normalized.diagnostics = tsrs_core::Tristate::Unknown;
    normalized.extended_diagnostics = tsrs_core::Tristate::Unknown;
    let mut h = Xxh3::new();
    h.update(b"tsrs-cli-stat-v2\0");
    h.update(crate::TSRS_VERSION.as_bytes());
    h.update(b"\0");
    h.update(format!("{normalized:?}").as_bytes());
    h.update(&[
        u8::from(pretty),
        u8::from(quiet),
        u8::from(tsrs_core::fast::enabled()),
        u8::from(tsrs_core::lazymembers::enabled()),
        u8::from(tsrs_compiler::lazy_dts_allowed()),
        u8::from(tsrs_core::compat::go_compatible_history()),
        u8::from(tsrs_core::compat::fast_union_traversal()),
    ]);
    h.digest128()
}

/// Canonicalizes `path` by canonicalizing its deepest existing ancestor and joining any remaining
/// components, so the key is identical before and after `.tsbuildinfo` is created (e.g. `/tmp` vs
/// `/private/tmp` on macOS).
fn canonicalize_key_path(path: &FsPath) -> PathBuf {
    if let Ok(canon) = path.canonicalize() {
        return canon;
    }
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = path;
    while let Some(name) = cur.file_name() {
        tail.push(name.to_os_string());
        let Some(parent) = cur.parent() else {
            break;
        };
        if let Ok(mut canon) = parent.canonicalize() {
            for part in tail.into_iter().rev() {
                canon.push(part);
            }
            return canon;
        }
        cur = parent;
    }
    path.to_path_buf()
}

/// Resolves the default OS cache directory for standalone CLI stat-cache sidecars.
///
/// Per the XDG Base Directory Specification, relative `XDG_CACHE_HOME` values are ignored and fall
/// back to the platform default.
pub fn resolve_default_stat_cache_dir(
    xdg_cache_home: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
    local_app_data: Option<&std::ffi::OsStr>,
) -> PathBuf {
    let _ = (home, local_app_data);
    xdg_cache_home
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            #[cfg(target_os = "macos")]
            {
                home.filter(|h| !h.is_empty()).map(|h| PathBuf::from(h).join("Library/Caches"))
            }
            #[cfg(all(unix, not(target_os = "macos")))]
            {
                home.filter(|h| !h.is_empty()).map(|h| PathBuf::from(h).join(".cache"))
            }
            #[cfg(windows)]
            {
                local_app_data.filter(|d| !d.is_empty()).map(PathBuf::from)
            }
            #[cfg(not(any(unix, windows)))]
            {
                None
            }
        })
        .unwrap_or_else(std::env::temp_dir)
        .join("tsrs")
        .join("statcache")
}

/// Default OS cache directory for standalone CLI stat-cache sidecars.
pub fn default_stat_cache_dir() -> PathBuf {
    resolve_default_stat_cache_dir(
        std::env::var_os("XDG_CACHE_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
        std::env::var_os("LOCALAPPDATA").as_deref(),
    )
}

fn is_disabled_stat_cache_dir(val: &std::ffi::OsStr) -> bool {
    let Some(s) = val.to_str() else {
        return false;
    };
    let trimmed = s.trim();
    trimmed.is_empty()
        || trimmed == "0"
        || trimmed.eq_ignore_ascii_case("off")
        || trimmed.eq_ignore_ascii_case("none")
}

/// External OS cache path for standalone `tsrs --noEmit --incremental`, stored outside the project
/// directory so `tsc` output-file compatibility is preserved and project directories are untouched.
///
/// Returns `None` when `TSRS_STAT_CACHE_DIR` explicitly disables the stat cache (`""`, `"0"`,
/// `"off"`, or `"none"`).
pub fn stat_cache_path_for(build_info_path: &FsPath) -> Option<PathBuf> {
    let base = match std::env::var_os("TSRS_STAT_CACHE_DIR") {
        Some(val) if is_disabled_stat_cache_dir(&val) => return None,
        Some(val) => PathBuf::from(val),
        None => default_stat_cache_dir(),
    };
    let canonical = canonicalize_key_path(build_info_path);
    let key = xxh3_128(canonical.as_os_str().as_encoded_bytes());
    Some(base.join(format!("{key:032x}.statcache")))
}

/// Reads and decodes a `StatCache` bound to `build_info_text`.
pub fn read_stat_cache(path: &FsPath, build_info_text: &str) -> Option<StatCache> {
    let bytes = std::fs::read(path).ok()?;
    StatCache::decode(&bytes, build_info_text)
}

/// Opportunistically prunes stale `.statcache` (and leftover `.tmp`) files in `dir`, keeping
/// `keep` and at most `max_files` most recently modified `.statcache` files younger than `max_age`.
pub fn prune_stat_cache_dir(dir: &FsPath, keep: &FsPath, max_age: Duration, max_files: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    let keep_name = keep.file_name();
    let mut active: Vec<(SystemTime, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if keep_name.is_some() && path.file_name() == keep_name {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let modified = meta.modified().unwrap_or(UNIX_EPOCH);
        let age = now.duration_since(modified).unwrap_or(Duration::ZERO);
        let ext = path.extension().and_then(|e| e.to_str());
        match ext {
            Some("tmp") => {
                if age > DEFAULT_SIDECAR_TMP_MAX_AGE {
                    let _ = std::fs::remove_file(&path);
                }
            }
            Some("statcache") => {
                if age > max_age {
                    let _ = std::fs::remove_file(&path);
                } else {
                    active.push((modified, path));
                }
            }
            _ => {}
        }
    }
    let keep_limit = max_files.saturating_sub(1);
    if active.len() > keep_limit {
        active.sort_unstable_by_key(|a| std::cmp::Reverse(a.0));
        for (_, stale) in active.into_iter().skip(keep_limit) {
            let _ = std::fs::remove_file(stale);
        }
    }
}

/// Atomically writes `cache` to `path` via temp file + rename.
///
/// When writing into the default OS stat-cache directory, opportunistically prunes stale sidecars
/// so throwaway checkouts do not accumulate unbounded disk usage.
pub fn write_stat_cache(path: &FsPath, cache: &StatCache) -> std::io::Result<()> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    let count = COUNT.fetch_add(1, Ordering::SeqCst);
    tmp.push(format!(".{}-{count}.tmp", std::process::id()));
    let bytes = cache.encode();
    let res = std::fs::write(&tmp, &bytes).and_then(|()| std::fs::rename(&tmp, path));
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    } else if let Some(dir) = path.parent()
        && dir == default_stat_cache_dir()
    {
        prune_stat_cache_dir(dir, path, DEFAULT_SIDECAR_MAX_AGE, DEFAULT_SIDECAR_MAX_FILES);
    }
    res
}

fn filter_clean(stat: Option<EntryStat>, clock: SnapshotClock) -> Option<EntryStat> {
    stat.filter(|s| s.is_clean_before(clock.cutoff_secs, clock.cutoff_nanos))
}

fn is_strict_ancestor_of(candidate: &str, descendant: &str) -> bool {
    if candidate.is_empty() || candidate == descendant {
        return false;
    }
    if candidate == "/" {
        return descendant.starts_with('/');
    }
    descendant.strip_prefix(candidate).is_some_and(|rest| rest.starts_with('/'))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PathPresence {
    Missing,
    RealDir,
    NonDirOrSymlink,
}

fn cached_presence(cache: &mut FxHashMap<String, PathPresence>, path: &str) -> PathPresence {
    if let Some(&p) = cache.get(path) {
        return p;
    }
    let p = match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_dir() && !m.file_type().is_symlink() => PathPresence::RealDir,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            PathPresence::Missing
        }
        Ok(_) | Err(_) => PathPresence::NonDirOrSymlink,
    };
    cache.insert(path.to_owned(), p);
    p
}

fn parent_path_of(path: &str) -> Option<&str> {
    let norm = normalize_probe_path(path);
    let idx = norm.rfind('/')?;
    if idx == 0 {
        if norm == "/" { None } else { Some("/") }
    } else {
        #[cfg(windows)]
        if idx == 2 && norm.as_bytes()[1] == b':' {
            return Some(&norm[..3]);
        }
        Some(&norm[..idx])
    }
}

/// Walks every ancestor directory of `path` (deduplicated via `visited`) and records any symlinked
/// directory in `symlink_dirs`.
fn collect_symlink_ancestors(
    path: &str,
    visited: &mut FxHashSet<String>,
    symlink_dirs: &mut FxHashMap<String, Option<EntryStat>>,
    watched_dir_map: &FxHashMap<String, Option<EntryStat>>,
    reuse: Option<&VerifiedReuse>,
    clock: SnapshotClock,
) {
    let mut cur = path;
    while let Some(parent) = parent_path_of(cur) {
        if !visited.insert(parent.to_owned()) {
            break;
        }
        if let Some(r) = reuse {
            if let Some(&vstat) = r.symlink_dirs.get(parent) {
                symlink_dirs.entry(parent.to_owned()).or_insert(Some(vstat));
                cur = parent;
                continue;
            }
            if watched_dir_map.contains_key(parent)
                && let Some(&vstat) = r.watched_dirs.get(parent)
            {
                if vstat.link.is_some() {
                    symlink_dirs.entry(parent.to_owned()).or_insert(Some(vstat));
                }
                cur = parent;
                continue;
            }
        }
        if let Ok(lmeta) = std::fs::symlink_metadata(parent)
            && lmeta.file_type().is_symlink()
        {
            symlink_dirs
                .entry(parent.to_owned())
                .or_insert_with(|| filter_clean(probe_entry_stat(parent), clock));
        }
        cur = parent;
    }
}

impl StatCache {
    /// Builds a `VerifiedReuse` snapshot from this `StatCache` after `validate_and_diff` returned
    /// `StatDiff::Valid { dirty }`, capturing every verified non-dirty file, aux file, watched dir,
    /// output-dir snapshot, missing prefix, and symlink ancestor for reuse during fallback.
    pub fn build_verified_reuse(&self, dirty: &[usize]) -> VerifiedReuse {
        let dirty_set: FxHashSet<usize> = dirty.iter().copied().collect();
        let mut files = FxHashMap::with_capacity_and_hasher(
            self.files.len().saturating_sub(dirty.len()),
            rustc_hash::FxBuildHasher,
        );
        for (i, entry) in self.files.iter().enumerate() {
            if !entry.is_bundled
                && !dirty_set.contains(&i)
                && let Some(st) = entry.stat
            {
                files.insert(
                    normalize_probe_path(&entry.file_name).to_owned(),
                    (st, entry.content_hash),
                );
            }
        }
        let aux_files =
            self.aux_files.iter().filter_map(|(p, st)| st.map(|s| (p.clone(), s))).collect();
        let watched_dirs =
            self.watched_dirs.iter().filter_map(|(d, st)| st.map(|s| (d.clone(), s))).collect();
        let entry_listed_dirs =
            self.entry_listed_dirs.iter().map(|snap| snap.path.clone()).collect();
        let missing_paths = self.missing_paths.iter().cloned().collect();
        let known_missing = self.missing_hashes.iter().copied().collect();
        let symlink_dirs =
            self.symlink_dirs.iter().filter_map(|(d, st)| st.map(|s| (d.clone(), s))).collect();
        VerifiedReuse {
            files,
            aux_files,
            watched_dirs,
            entry_listed_dirs,
            missing_paths,
            known_missing,
            symlink_dirs,
            cwd: self.cwd.clone(),
        }
    }

    /// Checks whether a source file at `idx` has the same content as cached, using the stored
    /// 128-bit content hash when present (avoiding `.tsbuildinfo` JSON parsing).
    pub fn content_matches(&self, idx: usize, text: &str) -> Option<bool> {
        let expected = self.files.get(idx)?.content_hash?;
        Some(xxh3_128(text.as_bytes()) == expected)
    }
    /// Updates `build_info_hash`, cached CLI output bytes, and cached exit status after `.tsbuildinfo`
    /// has been written.
    pub fn set_cli_result(
        &mut self,
        build_info_text: &str,
        exit_status: u8,
        cached_output: Vec<u8>,
    ) {
        self.build_info_hash = xxh3_128(build_info_text.as_bytes());
        self.cached_exit_status = exit_status;
        self.cached_output = cached_output;
    }

    /// Builds a Case-0 `StatCache` from a finished `Program` and the `StatRecordingFS` that
    /// observed every filesystem read, directory enumeration, and negative lookup during the run.
    ///
    /// Returns `None` if the compilation used features excluded from stat-first skipping
    /// (content mappers, project references, missing files, processing/program diagnostics, or an
    /// unreadable/mid-run-mutated path).
    pub fn build_from_program<T: FS>(
        program: &'static CompilerProgram,
        config: &ParsedCommandLine,
        recording: &StatRecordingFS<T>,
        build_info_text: &str,
        clock: SnapshotClock,
        options_hash: u128,
        collect_line_counts: bool,
    ) -> Option<StatCache> {
        if recording.saw_unreadable.load(Ordering::SeqCst)
            || program.content_mapper_project().is_some()
            || !config.content_mappers().is_empty()
            || !config.resolved_project_reference_paths().is_empty()
        {
            return None;
        }
        let host = program.host();
        let fs = host.fs();
        let config_files = hash_config_files(config, fs)?;
        let cwd = normalize_probe_path(host.get_current_directory()).to_owned();
        let default_lib_path =
            tspath::get_normalized_absolute_path(host.default_library_path(), &cwd);
        let case_sensitive = fs.use_case_sensitive_file_names();
        let root_files_hash = hash_root_files(config.file_names());
        let build_info_hash = xxh3_128(build_info_text.as_bytes());
        let source_files = program.get_source_files();

        let mut path_to_index: FxHashMap<&'static Path, u32> =
            FxHashMap::with_capacity_and_hasher(source_files.len(), rustc_hash::FxBuildHasher);
        let mut source_name_set: FxHashSet<String> =
            FxHashSet::with_capacity_and_hasher(source_files.len(), rustc_hash::FxBuildHasher);
        let mut files: Vec<CachedSourceEntry> = Vec::with_capacity(source_files.len());
        let total_lines = if collect_line_counts { program.line_count() as u64 } else { 0 };
        let mut total_identifiers = 0u64;
        let mut total_symbols = 0u64;

        for (i, &sf) in source_files.iter().enumerate() {
            path_to_index.insert(sf.get().path(), i as u32);
            let file_name = sf.file_name().to_owned();
            let norm = normalize_probe_path(&file_name);
            source_name_set.insert(norm.to_owned());
            let is_bundled = file_name.starts_with("bundled:");
            let (stat, content_hash) = if is_bundled {
                (None, None)
            } else {
                // Strictly use the read-time stat and content hash recorded when
                // `StatRecordingFS::read_file` opened the file.
                match recording.read_files.load(norm) {
                    Some((st, hash)) => (filter_clean(st, clock), hash),
                    None => (None, None),
                }
            };
            total_identifiers += sf.identifier_count.get() as u64;
            total_symbols += sf.symbol_count.get() as u64;
            files.push(CachedSourceEntry { file_name, stat, content_hash, is_bundled });
        }

        // Collect package-deduplicated redirects (for `tsrs-lint` Case-0 lookup and aux validation).
        let raw_redirects = program.get_redirect_files();
        let mut redirects: Vec<(String, u32)> = Vec::with_capacity(raw_redirects.len());
        for (file_name, target_path) in raw_redirects {
            let &target_idx = path_to_index.get(&target_path)?;
            redirects.push((file_name, target_idx));
        }

        // Collect implicit JSX runtime / tslib helper targets (for `tsrs-lint` fingerprint).
        let mut implicit_set: FxHashSet<u32> = FxHashSet::default();
        for &sf in source_files {
            let Some(modules) = program.get_resolved_modules().get(sf.path()) else {
                continue;
            };
            let (jsx_runtime, _) = program.get_jsx_runtime_import_specifier(sf.path());
            let helpers =
                program.get_import_helpers_import_specifier(sf.path()).map_or("", |s| s.text());
            if jsx_runtime.is_empty() && helpers.is_empty() {
                continue;
            }
            for (specifier, resolved) in modules {
                let name = specifier.name();
                if (name == jsx_runtime || name == helpers)
                    && resolved.is_resolved()
                    && let Some(target_sf) =
                        program.get_source_file_for_resolved_module(resolved.resolved_file_name)
                    && let Some(&target_idx) = path_to_index.get(target_sf.path())
                {
                    implicit_set.insert(target_idx);
                }
            }
        }
        let mut implicit_targets: Vec<u32> = implicit_set.into_iter().collect();
        implicit_targets.sort_unstable();

        // Auxiliary files: every non-source file read or probed as existing (e.g. `package.json`,
        // redirect files, config files, non-included files checked by module resolution).
        let mut aux_map: FxHashMap<String, Option<EntryStat>> = FxHashMap::default();
        recording.read_files.range(|path, &(stat, _)| {
            if !source_name_set.contains(path.as_str()) {
                aux_map.insert(path.clone(), filter_clean(stat, clock));
            }
            true
        });
        recording.probed_files.range(|path, &stat| {
            if !source_name_set.contains(path.as_str()) {
                aux_map.entry(path.clone()).or_insert_with(|| filter_clean(stat, clock));
            }
            true
        });
        for (redir_name, _) in &redirects {
            let norm = normalize_probe_path(redir_name).to_owned();
            if !source_name_set.contains(&norm) {
                aux_map
                    .entry(norm.clone())
                    .or_insert_with(|| filter_clean(probe_entry_stat(&norm), clock));
            }
        }

        // Output parent directories (validated via sorted entry listings instead of mtime, ONLY
        // when the directory was actually probed during compilation so unrelated shared cache
        // directories do not cross-invalidate).
        let output_snaps = recording.output_dir_snapshots.lock().unwrap().clone();
        let mut output_snap_by_dir: FxHashMap<String, usize> = FxHashMap::default();
        for (idx, snap) in output_snaps.iter().enumerate() {
            output_snap_by_dir.insert(snap.path.clone(), idx);
            if let Ok(canon) = FsPath::new(&snap.path).canonicalize() {
                let s = canon.to_string_lossy().replace('\\', "/");
                output_snap_by_dir.insert(normalize_probe_path(&s).to_owned(), idx);
            }
        }
        let mut used_output_snaps: FxHashSet<usize> = FxHashSet::default();

        // Watched directories captured during compilation. Strict ancestors of `cwd` that were
        // only checked for existence (never enumerated via `get_accessible_entries` /
        // `list_directory`) are skipped here: their specific probed children are tracked in
        // `aux_files` / `watched_dirs` / `missing_paths` and any symlinked ancestors in
        // `symlink_dirs`, so unrelated writes in parent folders (e.g. `/tmp`) do not cause false
        // invalidations.
        let mut watched_dir_map: FxHashMap<String, Option<EntryStat>> = FxHashMap::default();
        recording.watched_dirs.range(|dir, &stat| {
            if let Some(&snap_idx) = output_snap_by_dir.get(dir.as_str()) {
                used_output_snaps.insert(snap_idx);
            } else if !is_strict_ancestor_of(dir, &cwd)
                || recording.enumerated_dirs.load(dir).is_some()
            {
                watched_dir_map.insert(dir.clone(), filter_clean(stat, clock));
            }
            true
        });

        // Collapse every recorded negative probe to either its existing parent directory
        // (`watched_dirs` / `entry_listed_dirs`) or its shallowest missing prefix (`missing_paths`).
        let mut presence_cache: FxHashMap<String, PathPresence> = FxHashMap::default();
        let mut missing_set: FxHashSet<String> = FxHashSet::default();
        recording.reused_missing.range(|prefix, ()| {
            missing_set.insert(prefix.clone());
            true
        });
        let mut raw_missing: Vec<String> = recording.missing_probes.keys();
        raw_missing.sort_unstable();
        let mut missing_hashes: Vec<u64> =
            raw_missing.iter().map(|path| missing_hash(path)).collect();
        missing_hashes.extend(recording.reused_missing_hashes.keys());
        missing_hashes.sort_unstable();
        missing_hashes.dedup();
        for path in raw_missing {
            // If a path that was missing when probed during compilation now exists, a concurrent
            // modification happened mid-run: refuse to cache.
            if cached_presence(&mut presence_cache, &path) != PathPresence::Missing {
                return None;
            }
            let mut shallowest_missing = path.as_str();
            let mut existing_ancestor: Option<(&str, PathPresence)> = None;
            while let Some(parent) = parent_path_of(shallowest_missing) {
                let p = cached_presence(&mut presence_cache, parent);
                if p != PathPresence::Missing {
                    existing_ancestor = Some((parent, p));
                    break;
                }
                shallowest_missing = parent;
            }
            match existing_ancestor {
                Some((parent, PathPresence::RealDir))
                    if shallowest_missing == path.as_str()
                        && !is_strict_ancestor_of(parent, &cwd) =>
                {
                    if let Some(&snap_idx) = output_snap_by_dir.get(parent) {
                        used_output_snaps.insert(snap_idx);
                    } else {
                        watched_dir_map.entry(parent.to_owned()).or_insert_with(|| {
                            recording.watched_dirs.load(parent).map_or_else(
                                || filter_clean(probe_entry_stat(parent), clock),
                                |st| filter_clean(st, clock),
                            )
                        });
                    }
                }
                _ => {
                    missing_set.insert(shallowest_missing.to_owned());
                }
            }
        }
        let mut used_snap_indices: Vec<usize> = used_output_snaps.into_iter().collect();
        used_snap_indices.sort_unstable();
        let entry_listed_dirs: Vec<DirListingSnapshot> =
            used_snap_indices.into_iter().map(|idx| output_snaps[idx].clone()).collect();

        // Record symlinked ancestor directories along all files, aux files, watched dirs,
        // missing paths, and realpathed links so repointing a symlinked ancestor always
        // invalidates (even under `preserveSymlinks: true`).
        let dynamic_reuse_arc = if recording.has_dynamic_reuse.load(Ordering::SeqCst) {
            recording.dynamic_reuse.read().unwrap().clone()
        } else {
            None
        };
        let active_reuse: Option<&VerifiedReuse> =
            recording.static_reuse.as_ref().or(dynamic_reuse_arc.as_deref());
        let mut visited_ancestors: FxHashSet<String> = FxHashSet::default();
        let mut symlink_dir_map: FxHashMap<String, Option<EntryStat>> = FxHashMap::default();
        for entry in &files {
            if !entry.is_bundled {
                collect_symlink_ancestors(
                    &entry.file_name,
                    &mut visited_ancestors,
                    &mut symlink_dir_map,
                    &watched_dir_map,
                    active_reuse,
                    clock,
                );
            }
        }
        #[expect(clippy::iter_over_hash_type, reason = "populates map sorted below")]
        for path in aux_map.keys() {
            collect_symlink_ancestors(
                path,
                &mut visited_ancestors,
                &mut symlink_dir_map,
                &watched_dir_map,
                active_reuse,
                clock,
            );
        }
        #[expect(clippy::iter_over_hash_type, reason = "populates map sorted below")]
        for dir in watched_dir_map.keys() {
            collect_symlink_ancestors(
                dir,
                &mut visited_ancestors,
                &mut symlink_dir_map,
                &watched_dir_map,
                active_reuse,
                clock,
            );
        }
        for snap in &entry_listed_dirs {
            collect_symlink_ancestors(
                &snap.path,
                &mut visited_ancestors,
                &mut symlink_dir_map,
                &watched_dir_map,
                active_reuse,
                clock,
            );
        }
        #[expect(clippy::iter_over_hash_type, reason = "populates map sorted below")]
        for path in &missing_set {
            collect_symlink_ancestors(
                path,
                &mut visited_ancestors,
                &mut symlink_dir_map,
                &watched_dir_map,
                active_reuse,
                clock,
            );
        }
        recording.realpathed_links.range(|path, ()| {
            if let Ok(lmeta) = std::fs::symlink_metadata(path)
                && lmeta.file_type().is_symlink()
            {
                symlink_dir_map
                    .entry(path.clone())
                    .or_insert_with(|| filter_clean(probe_entry_stat(path), clock));
            }
            collect_symlink_ancestors(
                path,
                &mut visited_ancestors,
                &mut symlink_dir_map,
                &watched_dir_map,
                active_reuse,
                clock,
            );
            true
        });

        let mut aux_files: Vec<(String, Option<EntryStat>)> = aux_map.into_iter().collect();
        aux_files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let mut watched_dirs: Vec<(String, Option<EntryStat>)> =
            watched_dir_map.into_iter().collect();
        watched_dirs.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let mut missing_paths: Vec<String> = missing_set.into_iter().collect();
        missing_paths.sort_unstable();
        let mut symlink_dirs: Vec<(String, Option<EntryStat>)> = symlink_dir_map
            .into_iter()
            .filter(|(dir, _)| watched_dirs.binary_search_by(|(w, _)| w.cmp(dir)).is_err())
            .collect();
        symlink_dirs.sort_unstable_by(|a, b| a.0.cmp(&b.0));

        Some(StatCache {
            build_info_hash,
            cwd,
            default_lib_path,
            case_sensitive,
            options_hash,
            root_files_hash,
            config_files,
            files,
            redirects,
            aux_files,
            watched_dirs,
            entry_listed_dirs,
            missing_paths,
            missing_hashes,
            symlink_dirs,
            implicit_targets,
            cached_exit_status: u8::MAX,
            cached_output: Vec::new(),
            total_lines,
            total_identifiers,
            total_symbols,
        })
    }

    /// Validates environment, configs, output-directory listings, symlink ancestors, missing
    /// lookup prefixes, watched directories, auxiliary files, and source files.
    pub fn validate_and_diff(
        &self,
        config: &ParsedCommandLine,
        fs: &dyn FS,
        cwd: &str,
        default_lib_path: &str,
        options_hash: u128,
        single_threaded: bool,
    ) -> StatDiff {
        if self.case_sensitive != fs.use_case_sensitive_file_names()
            || self.cwd != normalize_probe_path(cwd)
            || self.default_lib_path != tspath::get_normalized_absolute_path(default_lib_path, cwd)
            || self.options_hash != options_hash
            || self.root_files_hash != hash_root_files(config.file_names())
        {
            return StatDiff::Invalid;
        }
        let Some(current_configs) = hash_config_files(config, fs) else {
            return StatDiff::Invalid;
        };
        if current_configs != self.config_files {
            return StatDiff::Invalid;
        }

        // Check output-directory listings first (1-2 dirs).
        for snap in &self.entry_listed_dirs {
            if !snap.matches_disk() {
                return StatDiff::Invalid;
            }
        }

        let check_stat_entry = |(path, expected): &(String, Option<EntryStat>)| -> bool {
            let Some(expected) = *expected else { return false };
            probe_entry_stat(path).is_some_and(|cur| cur == expected)
        };

        // Check symlinked ancestor directories, missing lookup prefixes, watched directories, and
        // auxiliary files (in parallel when multi-threaded).
        let env_ok = if single_threaded {
            self.symlink_dirs.iter().all(check_stat_entry)
                && self.missing_paths.iter().all(|p| is_still_missing(p))
                && self.watched_dirs.iter().all(check_stat_entry)
                && self.aux_files.iter().all(check_stat_entry)
        } else {
            worker_pool().install(|| {
                if !self.symlink_dirs.par_iter().all(check_stat_entry) {
                    return false;
                }
                if !self.missing_paths.par_iter().all(|p| is_still_missing(p)) {
                    return false;
                }
                if !self.watched_dirs.par_iter().all(check_stat_entry) {
                    return false;
                }
                self.aux_files.par_iter().all(check_stat_entry)
            })
        };
        if !env_ok {
            return StatDiff::Invalid;
        }

        // Probe every source file in parallel; any missing/racy/changed stat is returned in `dirty`.
        let is_dirty = |(i, entry): (usize, &CachedSourceEntry)| -> Option<usize> {
            if entry.is_bundled {
                return None;
            }
            let Some(expected) = entry.stat else {
                return Some(i);
            };
            match probe_entry_stat(&entry.file_name) {
                Some(cur) if cur == expected => None,
                _ => Some(i),
            }
        };
        let mut dirty: Vec<usize> = if single_threaded || self.files.len() < 256 {
            self.files.iter().enumerate().filter_map(is_dirty).collect()
        } else {
            worker_pool()
                .install(|| self.files.par_iter().enumerate().filter_map(is_dirty).collect())
        };
        dirty.sort_unstable();
        StatDiff::Valid { dirty }
    }

    /// Updates cached `stat` for source files verified unchanged by content hash, provided their
    /// current stat is strictly before `clock`'s racy-clean cutoff.
    pub fn refresh_verified_clean(&mut self, indices: &[usize], clock: SnapshotClock) -> bool {
        let mut updated = false;
        for &idx in indices {
            if let Some(entry) = self.files.get_mut(idx)
                && !entry.is_bundled
                && let Some(cur) = filter_clean(probe_entry_stat(&entry.file_name), clock)
                && entry.stat != Some(cur)
            {
                entry.stat = Some(cur);
                updated = true;
            }
        }
        updated
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::with_capacity(self.files.len() * 64 + 1024));
        out.bytes(MAGIC);
        out.bytes(&[0u8; 8]); // checksum placeholder
        out.u128(self.build_info_hash);
        out.text(&self.cwd);
        out.text(&self.default_lib_path);
        out.u8(u8::from(self.case_sensitive));
        out.u128(self.options_hash);
        out.u128(self.root_files_hash);

        out.usize(self.config_files.len());
        for (path, hash) in &self.config_files {
            out.text(path);
            out.u128(*hash);
        }

        // Deduplicated directory table for source files, aux files, and redirects.
        let mut dirs: Vec<&str> = Vec::new();
        let mut dir_ids: FxHashMap<&str, usize> = FxHashMap::default();
        let mut file_parts: Vec<(usize, &str)> = Vec::with_capacity(self.files.len());
        for entry in &self.files {
            let (dir, base) = split_dir_base(&entry.file_name);
            let dir_id = *dir_ids.entry(dir).or_insert_with(|| {
                let id = dirs.len();
                dirs.push(dir);
                id
            });
            file_parts.push((dir_id, base));
        }
        let mut aux_parts: Vec<(usize, &str)> = Vec::with_capacity(self.aux_files.len());
        for (path, _) in &self.aux_files {
            let (dir, base) = split_dir_base(path);
            let dir_id = *dir_ids.entry(dir).or_insert_with(|| {
                let id = dirs.len();
                dirs.push(dir);
                id
            });
            aux_parts.push((dir_id, base));
        }
        let mut redir_parts: Vec<(usize, &str, u32)> = Vec::with_capacity(self.redirects.len());
        for (path, target_idx) in &self.redirects {
            let (dir, base) = split_dir_base(path);
            let dir_id = *dir_ids.entry(dir).or_insert_with(|| {
                let id = dirs.len();
                dirs.push(dir);
                id
            });
            redir_parts.push((dir_id, base, *target_idx));
        }

        out.usize(dirs.len());
        for dir in &dirs {
            out.text(dir);
        }

        out.usize(self.files.len());
        for (entry, (dir_id, base)) in self.files.iter().zip(file_parts) {
            out.usize(dir_id);
            out.text(base);
            if entry.is_bundled {
                out.u8(1);
            } else if let Some(hash) = entry.content_hash {
                out.u8(2);
                out.u128(hash);
                out.opt_entry_stat(entry.stat);
            } else {
                out.u8(0);
                out.opt_entry_stat(entry.stat);
            }
        }

        out.usize(redir_parts.len());
        for (dir_id, base, target_idx) in redir_parts {
            out.usize(dir_id);
            out.text(base);
            out.usize(target_idx as usize);
        }

        out.usize(self.aux_files.len());
        for ((_, stat), (dir_id, base)) in self.aux_files.iter().zip(aux_parts) {
            out.usize(dir_id);
            out.text(base);
            out.opt_entry_stat(*stat);
        }

        out.usize(self.watched_dirs.len());
        for (dir, stat) in &self.watched_dirs {
            out.text(dir);
            out.opt_entry_stat(*stat);
        }

        out.usize(self.entry_listed_dirs.len());
        for snap in &self.entry_listed_dirs {
            out.text(&snap.path);
            out.u64(snap.dev);
            out.u64(snap.ino);
            out.usize(snap.ignored_names.len());
            for name in &snap.ignored_names {
                out.text(name);
            }
            out.usize(snap.entries.len());
            for (name, kind) in &snap.entries {
                out.text(name);
                out.u8(*kind);
            }
        }

        out.usize(self.missing_paths.len());
        for path in &self.missing_paths {
            out.text(path);
        }

        out.usize(self.missing_hashes.len());
        for &hash in &self.missing_hashes {
            out.u64(hash);
        }

        out.usize(self.symlink_dirs.len());
        for (dir, stat) in &self.symlink_dirs {
            out.text(dir);
            out.opt_entry_stat(*stat);
        }

        out.usize(self.implicit_targets.len());
        for &idx in &self.implicit_targets {
            out.usize(idx as usize);
        }

        out.u8(self.cached_exit_status);
        out.usize(self.cached_output.len());
        out.bytes(&self.cached_output);
        out.u64(self.total_lines);
        out.u64(self.total_identifiers);
        out.u64(self.total_symbols);

        let checksum = xxh3_64(&out.0[16..]);
        out.0[8..16].copy_from_slice(&checksum.to_le_bytes());
        out.0
    }

    pub fn decode(bytes: &[u8], build_info_text: &str) -> Option<StatCache> {
        let mut input = Reader(bytes);
        if input.bytes::<8>()? != *MAGIC {
            return None;
        }
        let checksum = u64::from_le_bytes(input.bytes()?);
        if checksum != xxh3_64(input.0) {
            return None;
        }
        let build_info_hash = input.u128()?;
        if build_info_hash != xxh3_128(build_info_text.as_bytes()) {
            return None;
        }
        let cwd = input.text()?;
        let default_lib_path = input.text()?;
        let case_sensitive = match input.u8()? {
            0 => false,
            1 => true,
            _ => return None,
        };
        let options_hash = input.u128()?;
        let root_files_hash = input.u128()?;

        let config_len = input.usize()?;
        let mut config_files = Vec::with_capacity(config_len.min(input.0.len() / 17));
        for _ in 0..config_len {
            config_files.push((input.text()?, input.u128()?));
        }

        let dir_len = input.usize()?;
        let mut dirs = Vec::with_capacity(dir_len.min(input.0.len()));
        for _ in 0..dir_len {
            dirs.push(input.text()?);
        }

        let files_len = input.usize()?;
        let mut files = Vec::with_capacity(files_len.min(input.0.len() / 3));
        for _ in 0..files_len {
            let dir_id = input.usize()?;
            let dir = dirs.get(dir_id)?;
            let base = input.text()?;
            let file_name = join_dir_base(dir, &base);
            let (is_bundled, content_hash, stat) = match input.u8()? {
                0 => (false, None, input.opt_entry_stat()?),
                1 => (true, None, None),
                2 => (false, Some(input.u128()?), input.opt_entry_stat()?),
                _ => return None,
            };
            files.push(CachedSourceEntry { file_name, stat, content_hash, is_bundled });
        }

        let redir_len = input.usize()?;
        let mut redirects = Vec::with_capacity(redir_len.min(input.0.len() / 3));
        for _ in 0..redir_len {
            let dir_id = input.usize()?;
            let dir = dirs.get(dir_id)?;
            let base = input.text()?;
            let target_idx = u32::try_from(input.usize()?).ok()?;
            if (target_idx as usize) >= files.len() {
                return None;
            }
            redirects.push((join_dir_base(dir, &base), target_idx));
        }

        let aux_len = input.usize()?;
        let mut aux_files = Vec::with_capacity(aux_len.min(input.0.len() / 3));
        for _ in 0..aux_len {
            let dir_id = input.usize()?;
            let dir = dirs.get(dir_id)?;
            let base = input.text()?;
            let stat = input.opt_entry_stat()?;
            aux_files.push((join_dir_base(dir, &base), stat));
        }

        let watched_len = input.usize()?;
        let mut watched_dirs = Vec::with_capacity(watched_len.min(input.0.len() / 2));
        for _ in 0..watched_len {
            watched_dirs.push((input.text()?, input.opt_entry_stat()?));
        }

        let listed_len = input.usize()?;
        let mut entry_listed_dirs = Vec::with_capacity(listed_len.min(input.0.len() / 19));
        for _ in 0..listed_len {
            let path = input.text()?;
            let dev = input.u64()?;
            let ino = input.u64()?;
            let ign_len = input.usize()?;
            let mut ignored_names = Vec::with_capacity(ign_len.min(input.0.len()));
            for _ in 0..ign_len {
                ignored_names.push(input.text()?);
            }
            let ent_len = input.usize()?;
            let mut entries = Vec::with_capacity(ent_len.min(input.0.len() / 2));
            for _ in 0..ent_len {
                entries.push((input.text()?, input.u8()?));
            }
            entry_listed_dirs.push(DirListingSnapshot { path, dev, ino, ignored_names, entries });
        }

        let missing_len = input.usize()?;
        let mut missing_paths = Vec::with_capacity(missing_len.min(input.0.len()));
        for _ in 0..missing_len {
            missing_paths.push(input.text()?);
        }

        let hashes_len = input.usize()?;
        let mut missing_hashes = Vec::with_capacity(hashes_len.min(input.0.len() / 8));
        for _ in 0..hashes_len {
            missing_hashes.push(input.u64()?);
        }

        let sym_len = input.usize()?;
        let mut symlink_dirs = Vec::with_capacity(sym_len.min(input.0.len() / 2));
        for _ in 0..sym_len {
            symlink_dirs.push((input.text()?, input.opt_entry_stat()?));
        }

        let impl_len = input.usize()?;
        let mut implicit_targets = Vec::with_capacity(impl_len.min(input.0.len()));
        for _ in 0..impl_len {
            implicit_targets.push(u32::try_from(input.usize()?).ok()?);
        }

        let cached_exit_status = input.u8()?;
        let out_len = input.usize()?;
        let cached_output = input.slice(out_len)?.to_vec();
        let total_lines = input.u64()?;
        let total_identifiers = input.u64()?;
        let total_symbols = input.u64()?;

        if !input.0.is_empty() {
            return None;
        }

        Some(StatCache {
            build_info_hash,
            cwd,
            default_lib_path,
            case_sensitive,
            options_hash,
            root_files_hash,
            config_files,
            files,
            redirects,
            aux_files,
            watched_dirs,
            entry_listed_dirs,
            missing_paths,
            missing_hashes,
            symlink_dirs,
            implicit_targets,
            cached_exit_status,
            cached_output,
            total_lines,
            total_identifiers,
            total_symbols,
        })
    }
}

fn split_dir_base(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some((dir, base)) => (dir, base),
        None => ("", path),
    }
}

fn join_dir_base(dir: &str, base: &str) -> String {
    if dir.is_empty() {
        base.to_owned()
    } else {
        let mut out = String::with_capacity(dir.len() + 1 + base.len());
        out.push_str(dir);
        out.push('/');
        out.push_str(base);
        out
    }
}

struct Writer(Vec<u8>);

impl Writer {
    fn bytes(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }
    fn u8(&mut self, n: u8) {
        self.0.push(n);
    }
    fn u32(&mut self, n: u32) {
        self.bytes(&n.to_le_bytes());
    }
    fn u64(&mut self, n: u64) {
        self.bytes(&n.to_le_bytes());
    }
    fn i64(&mut self, n: i64) {
        self.bytes(&n.to_le_bytes());
    }
    fn u128(&mut self, n: u128) {
        self.bytes(&n.to_le_bytes());
    }
    fn usize(&mut self, n: usize) {
        let mut n = n as u64;
        while n >= 0x80 {
            self.u8((n as u8 & 0x7f) | 0x80);
            n >>= 7;
        }
        self.u8(n as u8);
    }
    fn text(&mut self, text: &str) {
        self.usize(text.len());
        self.bytes(text.as_bytes());
    }
    fn file_stat(&mut self, s: FileStat) {
        self.u64(s.size);
        self.i64(s.mtime_secs);
        self.u32(s.mtime_nanos);
        self.i64(s.ctime_secs);
        self.u32(s.ctime_nanos);
        self.u64(s.dev);
        self.u64(s.ino);
        self.u8(u8::from(s.is_dir));
    }
    fn opt_entry_stat(&mut self, s: Option<EntryStat>) {
        match s {
            Some(EntryStat { file: Some(file), link: None, .. }) => {
                self.u8(1);
                self.file_stat(file);
            }
            Some(EntryStat { file: Some(file), link: Some(link), link_target_hash }) => {
                self.u8(2);
                self.file_stat(file);
                self.file_stat(link);
                self.u64(link_target_hash);
            }
            Some(EntryStat { file: None, link: Some(link), link_target_hash }) => {
                self.u8(3);
                self.file_stat(link);
                self.u64(link_target_hash);
            }
            None | Some(EntryStat { file: None, link: None, .. }) => self.u8(0),
        }
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(*head)
    }
    fn slice(&mut self, len: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(head)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.bytes::<1>()?[0])
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.bytes()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.bytes()?))
    }
    fn i64(&mut self) -> Option<i64> {
        Some(i64::from_le_bytes(self.bytes()?))
    }
    fn u128(&mut self) -> Option<u128> {
        Some(u128::from_le_bytes(self.bytes()?))
    }
    fn usize(&mut self) -> Option<usize> {
        let mut n = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.u8()?;
            n |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return usize::try_from(n).ok();
            }
        }
        None
    }
    fn text(&mut self) -> Option<String> {
        let len = self.usize()?;
        let head = self.slice(len)?;
        Some(std::str::from_utf8(head).ok()?.to_owned())
    }
    fn file_stat(&mut self) -> Option<FileStat> {
        let size = self.u64()?;
        let mtime_secs = self.i64()?;
        let mtime_nanos = self.u32()?;
        let ctime_secs = self.i64()?;
        let ctime_nanos = self.u32()?;
        let dev = self.u64()?;
        let ino = self.u64()?;
        let is_dir = match self.u8()? {
            0 => false,
            1 => true,
            _ => return None,
        };
        Some(FileStat { size, mtime_secs, mtime_nanos, ctime_secs, ctime_nanos, dev, ino, is_dir })
    }
    #[expect(
        clippy::option_option,
        reason = "outer Option is decode failure, inner is absent stat"
    )]
    fn opt_entry_stat(&mut self) -> Option<Option<EntryStat>> {
        match self.u8()? {
            0 => Some(None),
            1 => Some(Some(EntryStat {
                file: Some(self.file_stat()?),
                link: None,
                link_target_hash: 0,
            })),
            2 => Some(Some(EntryStat {
                file: Some(self.file_stat()?),
                link: Some(self.file_stat()?),
                link_target_hash: self.u64()?,
            })),
            3 => Some(Some(EntryStat {
                file: None,
                link: Some(self.file_stat()?),
                link_target_hash: self.u64()?,
            })),
            _ => None,
        }
    }
}

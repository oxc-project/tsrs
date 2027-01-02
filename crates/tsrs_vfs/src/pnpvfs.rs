use std::borrow::Cow;
use std::io::{Cursor, Read};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime};

use rustc_hash::{FxHashMap, FxHashSet};
use tsrs_core::tspath;
use zip::ZipArchive;

use crate::{Entries, FS, FileInfo, FileMode};

/// Default raw-zip byte budget for `PnpVfs`'s archive cache (128 MiB; counts raw zip bytes
/// only, and `ZipCache::insert` always retains at least the most recently loaded archive).
const DEFAULT_MAX_ZIP_CACHE_BYTES: usize = 128 << 20;

#[derive(Default)]
struct ZipCache {
    entries: FxHashMap<String, Arc<ZipArchiveData>>,
    total_bytes: usize,
    generation: u64,
}

impl ZipCache {
    fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
        self.generation = self.generation.wrapping_add(1);
    }

    fn insert(&mut self, path: &str, archive: &Arc<ZipArchiveData>, max_bytes: usize) {
        if let Some(previous) = self.entries.insert(path.to_string(), Arc::clone(archive)) {
            self.total_bytes = self.total_bytes.saturating_sub(previous.byte_size);
        }
        self.total_bytes = self.total_bytes.saturating_add(archive.byte_size);

        // Always keep at least the newly inserted archive (including when a single archive
        // exceeds `max_bytes` or `max_bytes == 0`) so back-to-back lookups inside it hit cache.
        while self.total_bytes > max_bytes && self.entries.len() > 1 {
            let victim = self
                .entries
                .iter()
                .filter(|(key, _)| key.as_str() != path)
                .min_by(|(a_key, a_val), (b_key, b_val)| {
                    // Relaxed: recency hint for LRU eviction only; no synchronization depends on it.
                    let a_used = a_val.last_used.load(Ordering::Relaxed);
                    // Relaxed: recency hint for LRU eviction only; no synchronization depends on it.
                    let b_used = b_val.last_used.load(Ordering::Relaxed);
                    a_used.cmp(&b_used).then_with(|| a_key.as_str().cmp(b_key.as_str()))
                })
                .map(|(key, _)| key.clone());
            let Some(victim) = victim else {
                break;
            };
            if let Some(removed) = self.entries.remove(&victim) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.byte_size);
            }
        }
    }
}

/// A filesystem overlay that reads files from Yarn Plug'n'Play zip archives.
pub struct PnpVfs<F: FS> {
    fs: F,
    zip_cache: RwLock<ZipCache>,
    access_clock: AtomicU64,
    max_cache_bytes: usize,
}

impl<F: FS> PnpVfs<F> {
    pub fn new(fs: F) -> Self {
        Self::with_max_cache_bytes(fs, DEFAULT_MAX_ZIP_CACHE_BYTES)
    }

    /// Creates a `PnpVfs` with an explicit raw-byte budget for cached zip archives.
    pub fn with_max_cache_bytes(fs: F, max_cache_bytes: usize) -> Self {
        Self {
            fs,
            zip_cache: RwLock::new(ZipCache::default()),
            access_clock: AtomicU64::new(1),
            max_cache_bytes,
        }
    }

    /// Drops cached archives so later reads observe the current archive contents.
    pub fn clear_cache(&self) {
        self.zip_cache.write().unwrap().clear();
    }

    fn load_archive(&self, path: &str) -> Option<Arc<ZipArchiveData>> {
        let stamp = archive_stamp(&self.fs, path);
        let generation = {
            let cache = self.zip_cache.read().unwrap();
            if let Some(archive) = cache.entries.get(path)
                && archive.stamp == stamp
            {
                archive.touch(&self.access_clock);
                return Some(Arc::clone(archive));
            }
            cache.generation
        };

        // An archive whose size or modification time moved is read again, so a manifest that was
        // refreshed onto a new install never keeps answering from the readers of the old one.
        // Read and parse outside the cache lock so concurrent threads can load distinct archives.
        let archive = Arc::new(ZipArchiveData::new(self.fs.read_file_bytes(path)?, stamp)?);
        archive.touch(&self.access_clock);
        let mut cache = self.zip_cache.write().unwrap();
        // Do not publish an archive loaded before a concurrent `clear_cache()` into the cleared cache.
        if cache.generation != generation {
            return Some(archive);
        }
        if let Some(existing) = cache.entries.get(path) {
            if existing.stamp == stamp {
                existing.touch(&self.access_clock);
                return Some(Arc::clone(existing));
            }
            // Re-stat under the write lock to close the TOCTOU window against a concurrent on-disk
            // archive replacement before publishing a potentially stale load over a fresher entry.
            if archive_stamp(&self.fs, path) != stamp {
                return Some(archive);
            }
        }
        cache.insert(path, &archive, self.max_cache_bytes);
        Some(archive)
    }

    fn zip_location(&self, path: &str) -> Result<Option<ZipLocation>, ()> {
        if !tspath::is_zip_path(path) {
            return Ok(None);
        }

        let (zip_path, internal_path) = split_zip_path(path);
        let Some(internal_path) = normalize_internal_path(internal_path) else {
            return Err(());
        };
        let zip_path = tspath::normalize_path(zip_path);
        let Some(archive) = self.load_archive(&zip_path) else {
            return Ok(None);
        };

        Ok(Some(ZipLocation { zip_path, internal_path, archive }))
    }
}

impl<F: FS> FS for PnpVfs<F> {
    fn use_case_sensitive_file_names(&self) -> bool {
        true
    }

    fn file_exists(&self, path: &str) -> bool {
        let (path, _) = resolve_virtual(path);
        if is_zip_archive_path(&path) {
            return self.fs.file_exists(&path);
        }
        match self.zip_location(&path) {
            Ok(Some(location)) => location.archive.file_exists(&location.internal_path),
            Ok(None) => self.fs.file_exists(&path),
            Err(()) => false,
        }
    }

    fn read_file(&self, path: &str) -> Option<String> {
        let (path, _) = resolve_virtual(path);
        match self.zip_location(&path) {
            Ok(Some(location)) => location
                .archive
                .read_file(&location.internal_path)
                .map(crate::internal::decode_bytes),
            Ok(None) => self.fs.read_file(&path),
            Err(()) => None,
        }
    }

    fn read_file_bytes(&self, path: &str) -> Option<Vec<u8>> {
        let (path, _) = resolve_virtual(path);
        match self.zip_location(&path) {
            Ok(Some(location)) => location
                .archive
                .read_file(&location.internal_path)
                .map(crate::internal::decode_file_bytes),
            Ok(None) => self.fs.read_file_bytes(&path),
            Err(()) => None,
        }
    }

    fn write_file(&self, path: &str, data: &str) -> Result<(), String> {
        let (path, _) = resolve_virtual(path);
        match self.zip_location(&path) {
            Ok(Some(_)) => Err("cannot write to zip file".to_string()),
            Ok(None) => self.fs.write_file(&path, data),
            Err(()) => Err("invalid zip path".to_string()),
        }
    }

    fn append_file(&self, path: &str, data: &str) -> Result<(), String> {
        let (path, _) = resolve_virtual(path);
        match self.zip_location(&path) {
            Ok(Some(_)) => Err("cannot append to zip file".to_string()),
            Ok(None) => self.fs.append_file(&path, data),
            Err(()) => Err("invalid zip path".to_string()),
        }
    }

    fn remove(&self, path: &str) -> Result<(), String> {
        let (path, _) = resolve_virtual(path);
        match self.zip_location(&path) {
            Ok(Some(_)) => Err("cannot remove files from a zip archive".to_string()),
            Ok(None) => self.fs.remove(&path),
            Err(()) => Err("invalid zip path".to_string()),
        }
    }

    fn chtimes(&self, path: &str, a_time: SystemTime, m_time: SystemTime) -> Result<(), String> {
        let (path, _) = resolve_virtual(path);
        match self.zip_location(&path) {
            Ok(Some(_)) => Err("cannot change times in a zip archive".to_string()),
            Ok(None) => self.fs.chtimes(&path, a_time, m_time),
            Err(()) => Err("invalid zip path".to_string()),
        }
    }

    fn directory_exists(&self, path: &str) -> bool {
        let (path, _) = resolve_virtual(path);
        if is_zip_archive_path(&path) {
            return self.fs.directory_exists(&path) || self.fs.file_exists(&path);
        }
        match self.zip_location(&path) {
            Ok(Some(location)) => location.archive.directory_exists(&location.internal_path),
            Ok(None) => self.fs.directory_exists(&path),
            Err(()) => false,
        }
    }

    fn get_accessible_entries(&self, path: &str) -> Entries {
        let (path, _) = resolve_virtual(path);
        match self.zip_location(&path) {
            Ok(Some(location)) => location.archive.get_accessible_entries(&location.internal_path),
            Ok(None) => self.fs.get_accessible_entries(&path),
            Err(()) => Entries::default(),
        }
    }

    fn stat(&self, path: &str) -> Option<FileInfo> {
        let (path, _) = resolve_virtual(path);
        match self.zip_location(&path) {
            Ok(Some(location)) => {
                location.archive.stat(&location.internal_path, &location.zip_path)
            }
            Ok(None) => self.fs.stat(&path),
            Err(()) => None,
        }
    }

    fn realpath(&self, path: &str) -> String {
        let (path, virtual_path) = resolve_virtual(path);
        let realpath = match self.zip_location(&path) {
            Ok(Some(location)) => location.realpath(),
            Ok(None) => self.fs.realpath(&path),
            Err(()) => return path.into_owned(),
        };
        make_virtual_path(virtual_path, &realpath)
    }
}

struct ZipLocation {
    zip_path: String,
    internal_path: String,
    archive: Arc<ZipArchiveData>,
}

impl ZipLocation {
    fn realpath(&self) -> String {
        if self.internal_path.is_empty() {
            format!("{}/", self.zip_path.trim_end_matches('/'))
        } else {
            format!("{}/{}", self.zip_path.trim_end_matches('/'), self.internal_path)
        }
    }
}

#[derive(Clone, Copy)]
struct ZipEntry {
    index: usize,
    size: i64,
    mod_time: Option<SystemTime>,
    mode: FileMode,
}

/// Size and modification time of an archive as it stands on the file system.
type ArchiveStamp = Option<(i64, Option<SystemTime>)>;

fn archive_stamp(fs: &dyn FS, path: &str) -> ArchiveStamp {
    fs.stat(path).map(|info| (info.size, info.mod_time))
}

struct ZipArchiveData {
    /// The archive with its central directory already parsed. A clone shares that parse, so a read
    /// does not walk the whole directory again to find one entry.
    archive: ZipArchive<Cursor<Arc<[u8]>>>,
    byte_size: usize,
    last_used: AtomicU64,
    stamp: ArchiveStamp,
    files: FxHashMap<String, ZipEntry>,
    directories: FxHashMap<String, FileMode>,
    accessible_entries: FxHashMap<String, Entries>,
}

impl ZipArchiveData {
    fn touch(&self, clock: &AtomicU64) {
        // Relaxed: monotonic recency hint for LRU eviction only; no synchronization depends on it.
        let tick = clock.fetch_add(1, Ordering::Relaxed);
        // Relaxed: monotonic recency hint for LRU eviction only; no synchronization depends on it.
        self.last_used.store(tick, Ordering::Relaxed);
    }

    #[expect(
        clippy::iter_over_hash_type,
        reason = "Archive entries are sorted before they are returned, so hash iteration order is not observable."
    )]
    fn new(bytes: Vec<u8>, stamp: ArchiveStamp) -> Option<Self> {
        let byte_size = bytes.len();
        let bytes: Arc<[u8]> = bytes.into();
        let mut zip = ZipArchive::new(Cursor::new(Arc::clone(&bytes))).ok()?;
        let repeated_names =
            repeated_central_directory_names(&bytes, zip.central_directory_start());
        let mut files = FxHashMap::default();
        let mut directories = FxHashMap::default();
        directories.insert(String::new(), entry_mode(None, true));
        let mut listed = FxHashSet::default();

        for index in 0..zip.len() {
            let (raw_name, name, is_directory, size, mod_time, mode) = {
                let entry = zip.by_index(index).ok()?;
                (
                    entry.name_raw().to_vec(),
                    entry.name().ok()?.into_owned(),
                    entry.is_dir(),
                    entry.size().min(i64::MAX as u64) as i64,
                    entry.last_modified().and_then(zip_datetime_to_system_time),
                    entry_mode(entry.unix_mode(), entry.is_dir()),
                )
            };
            let Some(name) = normalize_archive_name(&name) else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            // A name the archive records twice, literally or after normalization, must not resolve:
            // serving either payload would make the read depend on the order the archive lists them.
            if repeated_names.contains(&raw_name) {
                continue;
            }
            if !listed.insert(name.clone()) {
                files.remove(&name);
                directories.remove(&name);
                continue;
            }
            if is_directory {
                directories.insert(name.clone(), mode);
            } else {
                files.insert(name.clone(), ZipEntry { index, size, mod_time, mode });
            }
        }

        // Directories the archive does not list as entries, but that its entries live in.
        let names: Vec<String> = files.keys().chain(directories.keys()).cloned().collect();
        for name in names {
            let mut parent = directory_of(&name);
            while !parent.is_empty() {
                directories.entry(parent.to_string()).or_insert_with(|| entry_mode(None, true));
                parent = directory_of(parent);
            }
        }

        let mut accessible_entries = FxHashMap::<String, Entries>::default();
        accessible_entries.entry(String::new()).or_default();
        for directory in directories.keys() {
            if directory.is_empty() {
                continue;
            }
            let (parent, name) = parent_and_name(directory);
            accessible_entries
                .entry(parent.to_string())
                .or_default()
                .directories
                .push(name.to_string());
        }
        for path in files.keys() {
            let (parent, name) = parent_and_name(path);
            accessible_entries.entry(parent.to_string()).or_default().files.push(name.to_string());
        }
        for entries in accessible_entries.values_mut() {
            entries.files.sort_unstable();
            entries.files.dedup();
            entries.directories.sort_unstable();
            entries.directories.dedup();
            entries.symlinks = Some(FxHashSet::default());
        }

        Some(Self {
            archive: zip,
            byte_size,
            last_used: AtomicU64::new(0),
            stamp,
            files,
            directories,
            accessible_entries,
        })
    }

    fn file_exists(&self, path: &str) -> bool {
        self.files.contains_key(path)
    }

    fn directory_exists(&self, path: &str) -> bool {
        self.directories.contains_key(path)
    }

    fn read_file(&self, path: &str) -> Option<Vec<u8>> {
        let entry = self.files.get(path)?;
        let mut zip = self.archive.clone();
        let mut file = zip.by_index(entry.index).ok()?;
        let mut bytes = Vec::with_capacity(entry.size.clamp(0, 1 << 20) as usize);
        file.read_to_end(&mut bytes).ok()?;
        Some(bytes)
    }

    fn get_accessible_entries(&self, path: &str) -> Entries {
        self.accessible_entries.get(path).cloned().unwrap_or_else(|| Entries {
            symlinks: Some(FxHashSet::default()),
            ..Entries::default()
        })
    }

    fn stat(&self, path: &str, archive_path: &str) -> Option<FileInfo> {
        if let Some(entry) = self.files.get(path) {
            return Some(FileInfo {
                name: name_of(path).to_string(),
                size: entry.size,
                mode: entry.mode,
                mod_time: entry.mod_time,
            });
        }
        if let Some(mode) = self.directories.get(path) {
            return Some(FileInfo {
                name: if path.is_empty() { name_of(archive_path) } else { name_of(path) }
                    .to_string(),
                size: 0,
                mode: *mode,
                mod_time: None,
            });
        }
        None
    }
}

/// The mode TypeScript reports for a zip entry: the header's Unix permission bits when the archive
/// records them, and the conventional directory/file modes otherwise.
fn entry_mode(unix_mode: Option<u32>, is_directory: bool) -> FileMode {
    let permissions = match unix_mode {
        Some(mode) => mode & FileMode::Perm.bits(),
        None if is_directory => 0o755,
        None => 0o644,
    };
    FileMode::from_bits_retain(permissions)
        | if is_directory { FileMode::Dir } else { FileMode::None }
}

const CENTRAL_RECORD_HEADER: usize = 46;
const CENTRAL_RECORD_SIGNATURE: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];

/// The raw names the archive's central directory records more than once. The zip reader keeps one
/// entry per name and overwrites the earlier record, so a name recorded twice would silently serve
/// whichever payload it parsed last; only the central directory still shows the repeat.
fn repeated_central_directory_names(bytes: &[u8], directory_start: u64) -> FxHashSet<Vec<u8>> {
    let mut names = FxHashSet::default();
    let mut repeated = FxHashSet::default();
    let Ok(mut offset) = usize::try_from(directory_start) else {
        return repeated;
    };
    while let Some(record) = bytes.get(offset..offset + CENTRAL_RECORD_HEADER) {
        if record[..4] != CENTRAL_RECORD_SIGNATURE {
            break;
        }
        let name_length = usize::from(u16::from_le_bytes([record[28], record[29]]));
        let extra_length = usize::from(u16::from_le_bytes([record[30], record[31]]));
        let comment_length = usize::from(u16::from_le_bytes([record[32], record[33]]));
        let Some(name) =
            bytes.get(offset + CENTRAL_RECORD_HEADER..offset + CENTRAL_RECORD_HEADER + name_length)
        else {
            break;
        };
        if !names.insert(name.to_vec()) {
            repeated.insert(name.to_vec());
        }
        offset += CENTRAL_RECORD_HEADER + name_length + extra_length + comment_length;
    }
    repeated
}

fn zip_datetime_to_system_time(value: zip::DateTime) -> Option<SystemTime> {
    let year = i64::from(value.year());
    let month = i64::from(value.month());
    let day = i64::from(value.day());
    let hour = u64::from(value.hour());
    let minute = u64::from(value.minute());
    let second = u64::from(value.second());
    if !(1..=12).contains(&month) || day == 0 || hour > 23 || minute > 59 || second > 59 {
        return None;
    }

    let leap_year = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month =
        [31, if leap_year { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if day > days_in_month[(month - 1) as usize] {
        return None;
    }

    let adjusted_year = year - i64::from(month <= 2);
    let era = adjusted_year / 400;
    let year_of_era = adjusted_year - era * 400;
    let adjusted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * adjusted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days_since_epoch = era * 146_097 + day_of_era - 719_468;
    let seconds = days_since_epoch * 86_400 + (hour * 3_600 + minute * 60 + second) as i64;
    if seconds < 0 {
        SystemTime::UNIX_EPOCH.checked_sub(Duration::from_secs(seconds.unsigned_abs()))
    } else {
        SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds as u64))
    }
}

#[expect(
    clippy::case_sensitive_file_extension_comparisons,
    reason = "Matches TypeScript's tspath.IsZipPath, which checks the literal .zip suffix."
)]
fn is_zip_archive_path(path: &str) -> bool {
    path.ends_with(".zip")
}

fn split_zip_path(path: &str) -> (&str, &str) {
    if let Some(index) = path.find(".zip/") {
        (&path[..index + 4], &path[index + 5..])
    } else {
        (path, "")
    }
}

fn normalize_internal_path(path: &str) -> Option<String> {
    if path.starts_with('/') || path.starts_with(char::from(92)) {
        return None;
    }
    normalize_archive_name(path)
}

fn normalize_archive_name(path: &str) -> Option<String> {
    let path = path.replace(char::from(92), "/");
    if path.starts_with('/') {
        return None;
    }
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    if parts.first().is_some_and(|part| part.len() == 2 && part.ends_with(':')) {
        return None;
    }
    Some(parts.join("/"))
}

fn resolve_virtual(path: &str) -> (Cow<'_, str>, Option<VirtualPath>) {
    if !path.contains(char::from(92)) && !path.contains("/__virtual__/") {
        return (Cow::Borrowed(path), None);
    }
    let path = if path.contains(char::from(92)) {
        Cow::Owned(path.replace(char::from(92), "/"))
    } else {
        Cow::Borrowed(path)
    };
    let Some((base, rest)) = path.split_once("/__virtual__/") else {
        return (path, None);
    };
    let mut parts = rest.splitn(3, '/');
    let (Some(hash), Some(depth), Some(subpath)) = (parts.next(), parts.next(), parts.next())
    else {
        return (path, None);
    };
    if hash.is_empty() {
        return (path, None);
    }
    let Ok(depth) = depth.parse::<usize>() else {
        return (path, None);
    };
    let base = tspath::normalize_path(base);
    if !tspath::is_rooted_disk_path(&base) {
        return (path, None);
    }
    let Some(subpath) = normalize_archive_name(subpath) else {
        return (path, None);
    };

    let mut mapped_base = base.clone();
    for _ in 0..depth {
        let parent = tspath::get_directory_path(&mapped_base);
        if parent == mapped_base {
            return (path, None);
        }
        mapped_base = parent;
    }
    let resolved =
        tspath::normalize_path(&format!("{}/{subpath}", mapped_base.trim_end_matches('/')));
    let virtual_base = if base == "/" {
        "/__virtual__".to_string()
    } else {
        format!("{}/__virtual__", base.trim_end_matches('/'))
    };
    (Cow::Owned(resolved), Some(VirtualPath { base: virtual_base, hash: hash.to_string() }))
}

struct VirtualPath {
    base: String,
    hash: String,
}

fn make_virtual_path(virtual_path: Option<VirtualPath>, target_path: &str) -> String {
    let Some(virtual_path) = virtual_path else {
        return target_path.to_string();
    };
    let parent = directory_of(&virtual_path.base);
    let relative = relative_path(parent, target_path);
    let mut segments = relative.split('/').peekable();
    let mut depth = 0;
    while segments.peek() == Some(&"..") {
        depth += 1;
        segments.next();
    }
    let subpath = segments.collect::<Vec<_>>().join("/");
    format!("{}/{}/{depth}/{subpath}", virtual_path.base, virtual_path.hash)
}

fn relative_path(from: &str, to: &str) -> String {
    let from: Vec<_> = from.split('/').filter(|part| !part.is_empty()).collect();
    let to: Vec<_> = to.split('/').filter(|part| !part.is_empty()).collect();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut parts = vec![".."; from.len() - common];
    parts.extend(to[common..].iter().copied());
    parts.join("/")
}

fn directory_of(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) => "/",
        Some(index) => &path[..index],
        None => "",
    }
}

fn parent_and_name(path: &str) -> (&str, &str) {
    (directory_of(path), name_of(path))
}

fn name_of(path: &str) -> &str {
    path.rsplit('/').find(|part| !part.is_empty()).unwrap_or(path)
}

use std::io::{Cursor, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use tsrs_vfs::pnpvfs::PnpVfs;
use tsrs_vfs::{FS, FileMode, osvfs, vfstest};
use zip::write::SimpleFileOptions;

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

/// Patches a well-formed archive so two central directory records share one name. The zip writer
/// refuses duplicates, and an archive that records one name twice is exactly the input this overlay
/// must not trust.
fn archive_with_repeated_name() -> Vec<u8> {
    let mut bytes = archive(&[
        ("pkg/a1.d.ts", b"export declare const first: 1;"),
        ("pkg/a2.d.ts", b"export declare const second: 2;"),
    ]);
    let (needle, replacement) = (b"pkg/a2.d.ts", b"pkg/a1.d.ts");
    assert_eq!(needle.len(), replacement.len());
    let mut offset = 0;
    while let Some(index) = bytes[offset..].windows(needle.len()).position(|w| w == needle) {
        let start = offset + index;
        bytes[start..start + needle.len()].copy_from_slice(replacement);
        offset = start + needle.len();
    }
    bytes
}

fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (path, contents) in files {
        writer
            .start_file(
                path,
                SimpleFileOptions::default()
                    .last_modified_time(
                        zip::DateTime::from_date_and_time(2023, 1, 2, 3, 4, 6).unwrap(),
                    )
                    .compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
        writer.write_all(contents).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[test]
fn reads_and_enumerates_zip_entries() {
    let zip_path = "/project/cache/pkg.zip";
    let base = vfstest::from_map(
        [(
            zip_path,
            archive(&[
                ("node_modules/pkg/index.d.ts", b"export declare const value: 1;"),
                ("package.json", br#"{"name":"pkg"}"#),
            ]),
        )],
        true,
    );
    let fs = PnpVfs::new(base);
    let declaration = format!("{zip_path}/node_modules/pkg/index.d.ts");

    assert!(fs.file_exists(zip_path));
    assert!(fs.directory_exists(zip_path));
    assert!(fs.file_exists(&declaration));
    assert!(!fs.file_exists(&format!("{zip_path}/node_modules/pkg/INDEX.d.ts")));
    assert_eq!(fs.read_file(&declaration).as_deref(), Some("export declare const value: 1;"));
    assert!(fs.directory_exists(&format!("{zip_path}/node_modules/pkg")));
    let file_info = fs.stat(&declaration).unwrap();
    assert_eq!(file_info.size, 30);
    assert_eq!(
        file_info.mod_time,
        Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_672_628_646))
    );
    assert_eq!(fs.get_accessible_entries(zip_path).directories, ["node_modules"]);
    assert_eq!(fs.get_accessible_entries(&format!("{zip_path}/node_modules")).directories, ["pkg"]);
    assert_eq!(
        fs.get_accessible_entries(&format!("{zip_path}/node_modules/pkg")).files,
        ["index.d.ts"]
    );
    assert_eq!(fs.realpath(&declaration), declaration);
    assert!(fs.write_file(&declaration, "x").is_err());
    assert!(fs.append_file(&declaration, "y").is_err());
}

#[test]
fn falls_back_to_plain_files_and_reports_case_sensitivity() {
    let base = vfstest::from_map(
        [
            ("/project/src/main.ts", "export {};"),
            ("/project/src/Other.ts", "export {};"),
            ("/project/src/literal.zip/index.ts", "export {};"),
        ],
        false,
    );
    let fs = PnpVfs::new(base);

    assert!(fs.use_case_sensitive_file_names());
    assert!(fs.file_exists("/project/src/main.ts"));
    assert_eq!(fs.read_file("/project/src/main.ts").as_deref(), Some("export {};"));
    assert!(fs.file_exists("/project/src/other.ts"));
    assert!(fs.directory_exists("/project/src"));
    assert!(fs.directory_exists("/project/src/literal.zip"));
    assert!(fs.file_exists("/project/src/literal.zip/index.ts"));
}

#[test]
fn malformed_archives_and_unsafe_entries_are_not_exposed() {
    let zip_path = "/project/cache/pkg.zip";
    let base = vfstest::from_map(
        [
            (
                zip_path,
                archive(&[
                    ("../outside.d.ts", b"export declare const escaped: 1;"),
                    ("pkg/../../outside.d.ts", b"export declare const escaped: 2;"),
                    ("pkg/index.d.ts", b"export declare const safe: 1;"),
                ]),
            ),
            ("/project/cache/corrupt.zip", b"not a zip archive".to_vec()),
        ],
        true,
    );
    let fs = PnpVfs::new(base);

    assert!(fs.file_exists(&format!("{zip_path}/pkg/index.d.ts")));
    assert!(!fs.file_exists(&format!("{zip_path}/../outside.d.ts")));
    assert_eq!(fs.get_accessible_entries(zip_path).directories, ["pkg"]);
    assert!(!fs.file_exists("/project/cache/corrupt.zip/missing.ts"));
    assert_eq!(fs.get_accessible_entries("/project/cache/corrupt.zip").files, Vec::<String>::new());
}

#[test]
fn duplicate_entries_are_not_served() {
    let zip_path = "/project/cache/pkg.zip";
    let base = vfstest::from_map(
        [
            (zip_path, archive_with_repeated_name()),
            (
                "/project/cache/normalized.zip",
                archive(&[
                    ("pkg/index.d.ts", b"export declare const first: 1;"),
                    ("pkg/nested/index.d.ts", b"export declare const nested: 1;"),
                    ("pkg/./nested/../nested/index.d.ts", b"export declare const rewritten: 2;"),
                    ("pkg/keep.d.ts", b"export declare const keep: 1;"),
                ]),
            ),
        ],
        true,
    );
    let fs = PnpVfs::new(base);

    let repeated = format!("{zip_path}/pkg/a1.d.ts");
    assert!(!fs.file_exists(&repeated), "{repeated} served one of its duplicate payloads");
    assert_eq!(fs.read_file(&repeated), None);
    assert!(fs.stat(&repeated).is_none());

    // "pkg/nested/index.d.ts" and "pkg/./nested/../nested/index.d.ts" normalize to one name.
    let normalized = "/project/cache/normalized.zip/pkg/nested/index.d.ts";
    assert!(!fs.file_exists(normalized), "{normalized} served one of its duplicate payloads");
    assert_eq!(fs.read_file(normalized), None);
    assert!(fs.stat(normalized).is_none());

    let kept = "/project/cache/normalized.zip/pkg/keep.d.ts";
    assert_eq!(fs.read_file(kept).as_deref(), Some("export declare const keep: 1;"));
    assert_eq!(
        fs.get_accessible_entries("/project/cache/normalized.zip/pkg").files,
        ["index.d.ts", "keep.d.ts"]
    );
}

#[test]
fn stat_keeps_the_permissions_recorded_in_the_zip_header() {
    let zip_path = "/project/cache/pkg.zip";
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file("pkg/readonly.d.ts", SimpleFileOptions::default().unix_permissions(0o444))
        .unwrap();
    writer.write_all(b"export declare const readonly: 1;").unwrap();
    writer
        .start_file("pkg/executable.js", SimpleFileOptions::default().unix_permissions(0o755))
        .unwrap();
    writer.write_all(b"module.exports = 1;").unwrap();
    writer.add_directory("pkg/sub", SimpleFileOptions::default().unix_permissions(0o700)).unwrap();
    writer.start_file("pkg/default.d.ts", SimpleFileOptions::default()).unwrap();
    writer.write_all(b"export declare const defaultMode: 1;").unwrap();
    let base = vfstest::from_map([(zip_path, writer.finish().unwrap().into_inner())], true);
    let fs = PnpVfs::new(base);

    let mode = |path: &str| fs.stat(&format!("{zip_path}/{path}")).unwrap().mode;
    assert_eq!(mode("pkg/readonly.d.ts"), FileMode::from_bits_retain(0o444));
    assert_eq!(mode("pkg/executable.js"), FileMode::from_bits_retain(0o755));
    assert_eq!(mode("pkg/sub"), FileMode::Dir | FileMode::from_bits_retain(0o700));
    assert_eq!(mode("pkg/default.d.ts"), FileMode::from_bits_retain(0o644));
}

#[test]
fn virtual_paths_resolve_without_escaping_their_root() {
    let base = vfstest::from_map(
        [
            (
                "/project/packages/pkg/index.d.ts",
                vfstest::MapFile::from("export declare const value: 1;"),
            ),
            ("/project/secret.d.ts", vfstest::MapFile::from("export declare const secret: 1;")),
            (
                "/project/packages/pkg.zip",
                vfstest::MapFile::from(archive(&[(
                    "pkg/index.d.ts",
                    b"export declare const zipValue: 1;",
                )])),
            ),
            ("/outside/secret.d.ts", vfstest::MapFile::from("export declare const secret: 1;")),
        ],
        true,
    );
    let fs = PnpVfs::new(base);
    let virtual_path = "/project/packages/sub/__virtual__/pkg-virtual-123456/1/pkg/index.d.ts";

    assert!(fs.file_exists(virtual_path));
    assert_eq!(fs.read_file(virtual_path).as_deref(), Some("export declare const value: 1;"));
    assert_eq!(fs.realpath(virtual_path), virtual_path);
    let virtual_zip_path =
        "/project/packages/sub/__virtual__/pkg-virtual-123456/1/pkg.zip/pkg/index.d.ts";
    assert_eq!(
        fs.read_file(virtual_zip_path).as_deref(),
        Some("export declare const zipValue: 1;")
    );
    assert_eq!(fs.realpath(virtual_zip_path), virtual_zip_path);

    // A `..` segment inside the subpath is rejected rather than normalized away: joining and
    // normalizing instead would reach the real /project/secret.d.ts outside the virtual root.
    for escape in [
        "/project/packages/__virtual__/pkg-virtual-123456/0/../secret.d.ts",
        "/project/packages/sub/__virtual__/pkg-virtual-123456/1/../secret.d.ts",
    ] {
        assert!(!fs.file_exists(escape), "{escape} escaped its virtual root");
        assert_eq!(fs.read_file(escape), None);
    }
}

#[test]
fn clear_cache_reloads_changed_archives() {
    let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
    let directory = std::env::temp_dir().join(format!("tsrs-pnpvfs-{}-{id}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let zip_file = directory.join("pkg.zip");
    let zip_path = zip_file.to_string_lossy().into_owned();
    let entry_path = format!("{zip_path}/pkg/index.d.ts");
    std::fs::write(&zip_file, archive(&[("pkg/index.d.ts", b"old")])).unwrap();
    let fs = PnpVfs::new(osvfs::fs());

    assert_eq!(fs.read_file(&entry_path).as_deref(), Some("old"));
    std::fs::write(&zip_file, archive(&[("pkg/index.d.ts", b"new")])).unwrap();
    // A rewritten archive is read again without any explicit invalidation.
    assert_eq!(fs.read_file(&entry_path).as_deref(), Some("new"));

    // The cache is dropped when it is asked to be: replaced under the size and modification time the
    // overlay already read, the archive keeps serving its cached readers until `clear_cache`.
    std::fs::write(&zip_file, archive(&[("pkg/index.d.ts", b"old")])).unwrap();
    assert_eq!(fs.read_file(&entry_path).as_deref(), Some("old"));
    let stamp = std::fs::metadata(&zip_file).unwrap();
    std::fs::write(&zip_file, archive(&[("pkg/index.d.ts", b"new")])).unwrap();
    assert_eq!(
        std::fs::metadata(&zip_file).unwrap().len(),
        stamp.len(),
        "the replacement must keep the archive's size for the staleness case"
    );
    std::fs::File::options()
        .write(true)
        .open(&zip_file)
        .unwrap()
        .set_modified(stamp.modified().unwrap())
        .unwrap();

    assert_eq!(
        fs.read_file(&entry_path).as_deref(),
        Some("old"),
        "an archive the file system reports unchanged stays cached"
    );
    fs.clear_cache();
    assert_eq!(fs.read_file(&entry_path).as_deref(), Some("new"));

    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn zip_cache_evicts_least_recently_used_archive_when_over_budget() {
    use std::sync::{Arc, Mutex};

    use rustc_hash::FxHashMap;

    struct CountingFs<F: FS> {
        inner: F,
        reads: Arc<Mutex<FxHashMap<String, usize>>>,
    }

    impl<F: FS> FS for CountingFs<F> {
        fn use_case_sensitive_file_names(&self) -> bool {
            self.inner.use_case_sensitive_file_names()
        }
        fn file_exists(&self, path: &str) -> bool {
            self.inner.file_exists(path)
        }
        fn read_file(&self, path: &str) -> Option<String> {
            self.inner.read_file(path)
        }
        fn read_file_bytes(&self, path: &str) -> Option<Vec<u8>> {
            *self.reads.lock().unwrap().entry(path.to_string()).or_insert(0) += 1;
            self.inner.read_file_bytes(path)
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
        fn chtimes(
            &self,
            path: &str,
            a: std::time::SystemTime,
            m: std::time::SystemTime,
        ) -> Result<(), String> {
            self.inner.chtimes(path, a, m)
        }
        fn directory_exists(&self, path: &str) -> bool {
            self.inner.directory_exists(path)
        }
        fn get_accessible_entries(&self, path: &str) -> tsrs_vfs::Entries {
            self.inner.get_accessible_entries(path)
        }
        fn stat(&self, path: &str) -> Option<tsrs_vfs::FileInfo> {
            self.inner.stat(path)
        }
        fn realpath(&self, path: &str) -> String {
            self.inner.realpath(path)
        }
    }

    let zip_a = archive(&[("a/index.d.ts", b"export const a = 1;")]);
    let zip_b = archive(&[("b/index.d.ts", b"export const b = 2;")]);
    let zip_c = archive(&[("c/index.d.ts", b"export const c = 3;")]);
    // Budget fits two archives (a + b) but forces eviction of one archive when c is loaded.
    let budget = zip_a.len() + zip_b.len();

    let base = vfstest::from_map([("/a.zip", zip_a), ("/b.zip", zip_b), ("/c.zip", zip_c)], true);
    let reads = Arc::new(Mutex::new(FxHashMap::default()));
    let fs =
        PnpVfs::with_max_cache_bytes(CountingFs { inner: base, reads: Arc::clone(&reads) }, budget);

    assert_eq!(fs.read_file("/a.zip/a/index.d.ts").as_deref(), Some("export const a = 1;"));
    assert_eq!(fs.read_file("/b.zip/b/index.d.ts").as_deref(), Some("export const b = 2;"));
    // Touch a.zip so b.zip becomes the least recently used entry.
    assert!(fs.file_exists("/a.zip/a/index.d.ts"));
    assert_eq!(fs.read_file("/c.zip/c/index.d.ts").as_deref(), Some("export const c = 3;"));

    // a.zip stayed cached; b.zip was evicted and must be read again.
    assert_eq!(fs.read_file("/a.zip/a/index.d.ts").as_deref(), Some("export const a = 1;"));
    assert_eq!(fs.read_file("/b.zip/b/index.d.ts").as_deref(), Some("export const b = 2;"));

    let counts = reads.lock().unwrap();
    assert_eq!(counts.get("/a.zip").copied(), Some(1), "hot archive should remain cached");
    assert_eq!(counts.get("/b.zip").copied(), Some(2), "LRU archive should have been evicted");
    assert_eq!(counts.get("/c.zip").copied(), Some(1));
}

#[test]
fn concurrent_reads_and_lru_eviction_never_corrupt_or_truncate() {
    use std::sync::{Arc, Barrier};

    let mut entries = Vec::new();
    let mut expected = Vec::new();
    let mut single_zip_len = 0;
    for idx in 0..8 {
        let payload = format!("export const pkg{idx} = '{}';\n", "x".repeat(4096 + idx * 137));
        let zip = archive(&[(&format!("pkg{idx}/index.d.ts"), payload.as_bytes())]);
        single_zip_len = single_zip_len.max(zip.len());
        entries.push((format!("/pkg{idx}.zip"), zip));
        expected.push((format!("/pkg{idx}.zip/pkg{idx}/index.d.ts"), payload));
    }

    let base = vfstest::from_map(entries, true);
    // Tiny budget (2 archives) forces constant eviction across 8 archives from 8 concurrent threads.
    let fs = Arc::new(PnpVfs::with_max_cache_bytes(base, single_zip_len * 2));
    let expected = Arc::new(expected);
    let start = Arc::new(Barrier::new(8));

    let handles: Vec<_> = (0..8)
        .map(|tid| {
            let fs = Arc::clone(&fs);
            let expected = Arc::clone(&expected);
            let start = Arc::clone(&start);
            std::thread::spawn(move || {
                start.wait();
                for round in 0..40 {
                    let idx = (tid + round) % expected.len();
                    let (ref path, ref body) = expected[idx];
                    assert_eq!(fs.read_file(path).as_deref(), Some(body.as_str()));
                    assert!(fs.file_exists(path));
                }
            })
        })
        .collect();

    for handle in handles {
        handle.join().unwrap();
    }
}

#[test]
fn clear_cache_during_inflight_load_does_not_poison_cache() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Barrier, Mutex};

    struct BlockingFs {
        bytes: Mutex<Vec<u8>>,
        block_first_read: AtomicBool,
        entered_read: Arc<Barrier>,
        release_read: Arc<Barrier>,
    }

    impl FS for BlockingFs {
        fn use_case_sensitive_file_names(&self) -> bool {
            true
        }
        fn file_exists(&self, path: &str) -> bool {
            path == "/pkg.zip"
        }
        fn read_file(&self, _path: &str) -> Option<String> {
            None
        }
        fn read_file_bytes(&self, path: &str) -> Option<Vec<u8>> {
            if path != "/pkg.zip" {
                return None;
            }
            let data = self.bytes.lock().unwrap().clone();
            if self.block_first_read.swap(false, Ordering::SeqCst) {
                self.entered_read.wait();
                self.release_read.wait();
            }
            Some(data)
        }
        fn write_file(&self, _path: &str, _data: &str) -> Result<(), String> {
            Ok(())
        }
        fn append_file(&self, _path: &str, _data: &str) -> Result<(), String> {
            Ok(())
        }
        fn remove(&self, _path: &str) -> Result<(), String> {
            Ok(())
        }
        fn chtimes(
            &self,
            _path: &str,
            _a: std::time::SystemTime,
            _m: std::time::SystemTime,
        ) -> Result<(), String> {
            Ok(())
        }
        fn directory_exists(&self, _path: &str) -> bool {
            false
        }
        fn get_accessible_entries(&self, _path: &str) -> tsrs_vfs::Entries {
            tsrs_vfs::Entries::default()
        }
        fn stat(&self, path: &str) -> Option<tsrs_vfs::FileInfo> {
            // Identical size and mtime across both revisions so only clear_cache invalidates it.
            (path == "/pkg.zip").then(|| tsrs_vfs::FileInfo {
                name: "pkg.zip".to_string(),
                size: 128,
                mode: FileMode::from_bits_retain(0o644),
                mod_time: Some(std::time::SystemTime::UNIX_EPOCH),
            })
        }
        fn realpath(&self, path: &str) -> String {
            path.to_string()
        }
    }

    let entered_read = Arc::new(Barrier::new(2));
    let release_read = Arc::new(Barrier::new(2));
    let backing = Arc::new(BlockingFs {
        bytes: Mutex::new(archive(&[("pkg/index.d.ts", b"old")])),
        block_first_read: AtomicBool::new(true),
        entered_read: Arc::clone(&entered_read),
        release_read: Arc::clone(&release_read),
    });
    let fs = Arc::new(PnpVfs::new(Arc::clone(&backing)));

    let fs_bg = Arc::clone(&fs);
    let reader = std::thread::spawn(move || fs_bg.read_file("/pkg.zip/pkg/index.d.ts"));

    // Wait until the background reader has read the old bytes and is paused before cache insert.
    entered_read.wait();
    *backing.bytes.lock().unwrap() = archive(&[("pkg/index.d.ts", b"new")]);
    fs.clear_cache();
    release_read.wait();

    assert_eq!(reader.join().unwrap().as_deref(), Some("old"));
    // Subsequent read must observe "new", not the stale "old" archive that finished after clear_cache.
    assert_eq!(fs.read_file("/pkg.zip/pkg/index.d.ts").as_deref(), Some("new"));
}

#[test]
fn zero_or_undersized_budget_retains_most_recent_single_archive() {
    use rustc_hash::FxHashMap;
    use std::sync::{Arc, Mutex};

    struct CountingFs<F: FS> {
        inner: F,
        reads: Arc<Mutex<FxHashMap<String, usize>>>,
    }
    impl<F: FS> FS for CountingFs<F> {
        fn use_case_sensitive_file_names(&self) -> bool {
            self.inner.use_case_sensitive_file_names()
        }
        fn file_exists(&self, path: &str) -> bool {
            self.inner.file_exists(path)
        }
        fn read_file(&self, path: &str) -> Option<String> {
            self.inner.read_file(path)
        }
        fn read_file_bytes(&self, path: &str) -> Option<Vec<u8>> {
            *self.reads.lock().unwrap().entry(path.to_string()).or_default() += 1;
            self.inner.read_file_bytes(path)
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
        fn chtimes(
            &self,
            path: &str,
            a: std::time::SystemTime,
            m: std::time::SystemTime,
        ) -> Result<(), String> {
            self.inner.chtimes(path, a, m)
        }
        fn directory_exists(&self, path: &str) -> bool {
            self.inner.directory_exists(path)
        }
        fn get_accessible_entries(&self, path: &str) -> tsrs_vfs::Entries {
            self.inner.get_accessible_entries(path)
        }
        fn stat(&self, path: &str) -> Option<tsrs_vfs::FileInfo> {
            self.inner.stat(path)
        }
        fn realpath(&self, path: &str) -> String {
            self.inner.realpath(path)
        }
    }

    let zip_a = archive(&[("a/index.d.ts", b"export const a = 1;")]);
    let zip_b = archive(&[("b/index.d.ts", b"export const b = 2;")]);
    let base = vfstest::from_map([("/a.zip", zip_a), ("/b.zip", zip_b)], true);
    let reads = Arc::new(Mutex::new(FxHashMap::default()));
    // Budget 0 is smaller than any archive; the entries.len() > 1 invariant keeps 1 entry cached.
    let fs = PnpVfs::with_max_cache_bytes(CountingFs { inner: base, reads: Arc::clone(&reads) }, 0);

    assert_eq!(fs.read_file("/a.zip/a/index.d.ts").as_deref(), Some("export const a = 1;"));
    assert_eq!(fs.read_file("/a.zip/a/index.d.ts").as_deref(), Some("export const a = 1;"));
    // Loading b.zip evicts a.zip, leaving only b.zip cached.
    assert_eq!(fs.read_file("/b.zip/b/index.d.ts").as_deref(), Some("export const b = 2;"));
    assert_eq!(fs.read_file("/b.zip/b/index.d.ts").as_deref(), Some("export const b = 2;"));
    // Reading a.zip again must reload it because b.zip evicted it.
    assert_eq!(fs.read_file("/a.zip/a/index.d.ts").as_deref(), Some("export const a = 1;"));

    let counts = reads.lock().unwrap();
    assert_eq!(
        counts.get("/a.zip").copied(),
        Some(2),
        "a.zip should stay cached until b.zip evicts it"
    );
    assert_eq!(
        counts.get("/b.zip").copied(),
        Some(1),
        "b.zip should stay cached across repeated reads"
    );
}

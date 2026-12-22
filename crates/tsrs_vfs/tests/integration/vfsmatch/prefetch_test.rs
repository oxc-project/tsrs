// Port of Go `vfs/vfsmatch/prefetch_test.go`. Go runs the prefetch with 1 and 4 workers; tsrs reads ahead on the rayon
// pool (`match_files_with_prefetch` only switches it on or off), so each case runs once with it on. Go's
// `TestPrefetchBoundsConcurrency` checks the worker count and has no counterpart.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use tsrs_vfs::iovfs::IoVFS;
use tsrs_vfs::vfsmatch::vfsmatch::*;
use tsrs_vfs::vfstest::{MapFS, MapFile, from_map, symlink};
use tsrs_vfs::{Entries, FS, FileInfo};

// countingFS counts directory reads per path. When report_symlinks is set, entries
// report which child directories are symlinks, like the OS file system does;
// otherwise Symlinks is nil and callers must use Realpath.
struct CountingFS {
    base: IoVFS<MapFS>,
    report_symlinks: bool,
    reads: Mutex<BTreeMap<String, usize>>,
    // Panics once when this directory is read.
    panic_on: Option<(&'static str, AtomicBool)>,
}

impl CountingFS {
    fn new(files: &[(&str, MapFile)], report_symlinks: bool) -> CountingFS {
        CountingFS {
            base: from_map(files.iter().map(|(path, file)| (*path, file.clone())), true),
            report_symlinks,
            reads: Mutex::default(),
            panic_on: None,
        }
    }

    fn read_counts(&self) -> BTreeMap<String, usize> {
        self.reads.lock().unwrap().clone()
    }
}

impl FS for CountingFS {
    fn use_case_sensitive_file_names(&self) -> bool {
        self.base.use_case_sensitive_file_names()
    }
    fn file_exists(&self, path: &str) -> bool {
        self.base.file_exists(path)
    }
    fn read_file(&self, path: &str) -> Option<String> {
        self.base.read_file(path)
    }
    fn write_file(&self, path: &str, data: &str) -> Result<(), String> {
        self.base.write_file(path, data)
    }
    fn append_file(&self, path: &str, data: &str) -> Result<(), String> {
        self.base.append_file(path, data)
    }
    fn remove(&self, path: &str) -> Result<(), String> {
        self.base.remove(path)
    }
    fn chtimes(&self, path: &str, a_time: SystemTime, m_time: SystemTime) -> Result<(), String> {
        self.base.chtimes(path, a_time, m_time)
    }
    fn directory_exists(&self, path: &str) -> bool {
        self.base.directory_exists(path)
    }
    fn get_accessible_entries(&self, path: &str) -> Entries {
        if let Some((panic_path, panicked)) = &self.panic_on
            && path == *panic_path
            && panicked.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok()
        {
            panic!("host failure");
        }
        *self.reads.lock().unwrap().entry(path.to_string()).or_default() += 1;
        let mut entries = self.base.get_accessible_entries(path);
        if !self.report_symlinks {
            entries.symlinks = None;
        }
        entries
    }
    fn stat(&self, path: &str) -> Option<FileInfo> {
        self.base.stat(path)
    }
    fn realpath(&self, path: &str) -> String {
        self.base.realpath(path)
    }
}

fn match_ts_files(
    fs: &CountingFS,
    path: &str,
    excludes: &[&str],
    includes: &[&str],
    depth: usize,
    prefetch: bool,
) -> Vec<String> {
    match_files_with_prefetch(path, &[".ts"], excludes, includes, true, "/", depth, fs, prefetch)
}

struct PrefetchCase {
    name: &'static str,
    path: &'static str,
    files: Vec<(&'static str, MapFile)>,
    includes: &'static [&'static str],
    excludes: &'static [&'static str],
    depth: usize,
    // reads are the expected directory reads with the prefetch enabled; each
    // directory spelling must be read at most once.
    reads: &'static [&'static str],
    // prefetch_only lists entries of reads that the serial walk alone does not read.
    prefetch_only: &'static [&'static str],
}

fn file() -> MapFile {
    MapFile::from("")
}

// prefetch_test.go:79 TestPrefetchMatchesSerialWalk
#[test]
fn prefetch_matches_serial_walk() {
    let cases = [
        PrefetchCase {
            name: "symlink cycle",
            path: "/root",
            files: vec![
                ("/root/file.ts", file()),
                ("/root/a/file.ts", file()),
                ("/root/a/b", symlink("/root/a")),
            ],
            includes: &["**/*"],
            excludes: &[],
            depth: UNLIMITED_DEPTH,
            reads: &["/root", "/root/a"],
            prefetch_only: &[],
        },
        // The walk reaches z through the alias a first, so it reads a's subtree
        // itself and skips z. The prefetch does not follow symlinks and has read
        // z's subtree under its real spelling; no spelling is read twice.
        PrefetchCase {
            name: "alias sorts before target",
            path: "/root",
            files: vec![
                ("/root/a", symlink("/root/z")),
                ("/root/z/f.ts", file()),
                ("/root/z/sub/g.ts", file()),
                ("/root/z/sub/x/h.ts", file()),
            ],
            includes: &["**/*"],
            excludes: &[],
            depth: UNLIMITED_DEPTH,
            reads: &[
                "/root",
                "/root/a",
                "/root/a/sub",
                "/root/a/sub/x",
                "/root/z",
                "/root/z/sub",
                "/root/z/sub/x",
            ],
            prefetch_only: &["/root/z", "/root/z/sub", "/root/z/sub/x"],
        },
        PrefetchCase {
            name: "alias sorts after target",
            path: "/root",
            files: vec![
                ("/root/a/f.ts", file()),
                ("/root/a/sub/g.ts", file()),
                ("/root/b", symlink("/root/a")),
            ],
            includes: &["**/*"],
            excludes: &[],
            depth: UNLIMITED_DEPTH,
            reads: &["/root", "/root/a", "/root/a/sub"],
            prefetch_only: &[],
        },
        PrefetchCase {
            name: "depth, excludes, and multiple base paths",
            path: "/root",
            files: vec![
                ("/root/src/a/b/c/deep.ts", file()),
                ("/root/src/a/shallow.ts", file()),
                ("/root/src/skip/x.ts", file()),
                ("/root/src/node_modules/m.ts", file()),
                ("/other/lib/l.ts", file()),
                ("/other/lib/inner/i.ts", file()),
            ],
            includes: &["src/**/*", "../other/lib/**/*"],
            excludes: &["src/skip"],
            depth: 3,
            reads: &[
                "/root",
                "/root/src",
                "/root/src/a",
                "/root/src/skip",
                "/other/lib",
                "/other/lib/inner",
            ],
            prefetch_only: &[],
        },
        // The base path /root/src is also below the include base path /root.
        PrefetchCase {
            name: "include in ancestor directory",
            path: "/root/src",
            files: vec![
                ("/root/top.ts", file()),
                ("/root/src/a/f.ts", file()),
                ("/root/src/a/b/g.ts", file()),
                ("/root/lib/sub/h.ts", file()),
            ],
            includes: &["../**/*"],
            excludes: &[],
            depth: UNLIMITED_DEPTH,
            reads: &[
                "/root",
                "/root/lib",
                "/root/lib/sub",
                "/root/src",
                "/root/src/a",
                "/root/src/a/b",
            ],
            prefetch_only: &[],
        },
        // Base /root/src is read with the full depth even though base /root
        // reaches it with less remaining depth.
        PrefetchCase {
            name: "include in ancestor directory with depth",
            path: "/root/src",
            files: vec![
                ("/root/src/a/f.ts", file()),
                ("/root/src/a/b/g.ts", file()),
                ("/root/src/a/b/c/h.ts", file()),
            ],
            includes: &["**/*", "../**/*"],
            excludes: &[],
            depth: 3,
            reads: &["/root", "/root/src", "/root/src/a", "/root/src/a/b"],
            prefetch_only: &[],
        },
    ];

    for tc in &cases {
        for report_symlinks in [false, true] {
            let name = format!("{}/reportSymlinks={report_symlinks}", tc.name);
            let reads: BTreeMap<String, usize> =
                tc.reads.iter().map(|path| (path.to_string(), 1)).collect();

            let serial_fs = CountingFS::new(&tc.files, report_symlinks);
            let expected =
                match_ts_files(&serial_fs, tc.path, tc.excludes, tc.includes, tc.depth, false);
            let mut serial_reads = reads.clone();
            for path in tc.prefetch_only {
                serial_reads.remove(*path);
            }
            assert_eq!(serial_fs.read_counts(), serial_reads, "{name}: serial reads");

            let fs = CountingFS::new(&tc.files, report_symlinks);
            let got = match_ts_files(&fs, tc.path, tc.excludes, tc.includes, tc.depth, true);
            assert_eq!(got, expected, "{name}: files");
            assert_eq!(fs.read_counts(), reads, "{name}: prefetch reads");
        }
    }
}

// prefetch_test.go:269 TestPrefetchRethrowsHostPanic
#[test]
fn prefetch_rethrows_host_panic() {
    let mut fs = CountingFS::new(&[("/root/a/f.ts", file()), ("/root/b/g.ts", file())], true);
    fs.panic_on = Some(("/root/a", AtomicBool::new(false)));

    // The host fails only once, so a walk that retried the directory after
    // swallowing the prefetch panic would succeed.
    let recovered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        match_ts_files(&fs, "/root", &[], &["**/*"], UNLIMITED_DEPTH, true)
    }))
    .expect_err("the host panic must reach the caller");
    assert_eq!(recovered.downcast_ref::<&str>(), Some(&"host failure"));
}

// tsrs-only: a tree large enough that the listing prefetch's readers measure and change their limit mid-walk
// (vfsmatch/readlimit.rs) and settle on one. Every directory is still read once and the result is the serial walk's.
// The settled limit is remembered for the process, so the walk runs alone in a child process.
#[test]
fn prefetch_reads_each_directory_once_while_measuring_its_limit() {
    if !crate::isolated::in_child(
        "vfsmatch::prefetch_test::prefetch_reads_each_directory_once_while_measuring_its_limit",
    ) {
        return;
    }
    let mut files = Vec::new();
    for i in 0..750 {
        files.push((format!("/root/d{i:03}/a.ts"), file()));
        files.push((format!("/root/d{i:03}/e/b.ts"), file()));
    }
    let files: Vec<(&str, MapFile)> =
        files.iter().map(|(path, file)| (path.as_str(), file.clone())).collect();
    let serial = match_ts_files(
        &CountingFS::new(&files, true),
        "/root",
        &[],
        &["**/*"],
        UNLIMITED_DEPTH,
        false,
    );
    let pool = rayon::ThreadPoolBuilder::new().num_threads(8).build().unwrap();
    for _ in 0..3 {
        let fs = CountingFS::new(&files, true);
        let prefetched =
            pool.install(|| match_ts_files(&fs, "/root", &[], &["**/*"], UNLIMITED_DEPTH, true));
        assert_eq!(prefetched, serial);
        let counts = fs.read_counts();
        assert_eq!(counts.len(), 1 + 750 * 2);
        assert!(counts.values().all(|&reads| reads == 1), "a directory was read twice");
    }
}

// tsrs-only: a host panic in a directory that the pool's readers read (past the INLINE_PREFETCH_LISTINGS read on the
// calling thread) reaches the caller, and the other readers stop.
#[test]
fn prefetch_rethrows_host_panic_from_a_pool_reader() {
    let mut files = Vec::new();
    for i in 0..600 {
        files.push((format!("/root/d{i:03}/e/a.ts"), file()));
    }
    let files: Vec<(&str, MapFile)> =
        files.iter().map(|(path, file)| (path.as_str(), file.clone())).collect();
    let mut fs = CountingFS::new(&files, true);
    fs.panic_on = Some(("/root/d500/e", AtomicBool::new(false)));
    let pool = rayon::ThreadPoolBuilder::new().num_threads(8).build().unwrap();
    let recovered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pool.install(|| match_ts_files(&fs, "/root", &[], &["**/*"], UNLIMITED_DEPTH, true))
    }))
    .expect_err("the host panic must reach the caller");
    assert_eq!(recovered.downcast_ref::<&str>(), Some(&"host failure"));
}

use std::sync::Mutex;
use std::time::SystemTime;

use tsrs_vfs::internal::IoDirEntry;
use tsrs_vfs::listingvfs::{self, DirectoryListing, MAX_PROBED_ENTRIES};
use tsrs_vfs::{Entries, FS, FileInfo, FileMode};

// Holds c:/p with a.ts, src/ and link, and c:/big with too many entries to list; records every call.
#[derive(Default)]
struct Recorder {
    calls: Mutex<Vec<String>>,
}

impl Recorder {
    fn record(&self, call: &str, path: &str) {
        self.calls.lock().unwrap().push(format!("{call} {path}"));
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.calls.lock().unwrap())
    }
}

impl FS for &Recorder {
    fn use_case_sensitive_file_names(&self) -> bool {
        false
    }
    fn file_exists(&self, path: &str) -> bool {
        self.record("file", path);
        true
    }
    fn directory_exists(&self, path: &str) -> bool {
        self.record("directory", path);
        true
    }
    fn list_directory(&self, path: &str, limit: usize) -> DirectoryListing {
        self.record("list", path);
        let entry = |name: &str, type_| IoDirEntry { name: name.to_string(), type_ };
        match path {
            "c:/p" => DirectoryListing::Entries(vec![
                entry("a.ts", FileMode::None),
                entry("link", FileMode::Symlink),
                entry("src", FileMode::Dir),
            ]),
            "c:/unicode" => DirectoryListing::Entries(vec![entry("\u{212a}.ts", FileMode::None)]),
            "c:/big" if limit <= MAX_PROBED_ENTRIES => DirectoryListing::Unknown,
            _ => DirectoryListing::Missing,
        }
    }
    fn get_accessible_entries(&self, path: &str) -> Entries {
        self.record("entries", path);
        Entries::default()
    }
    fn stat(&self, path: &str) -> Option<FileInfo> {
        self.record("stat", path);
        None
    }
    fn realpath(&self, path: &str) -> String {
        self.record("realpath", path);
        path.replace("c:/p", "C:/real")
    }
    fn read_file(&self, _path: &str) -> Option<String> {
        None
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
    fn chtimes(&self, _path: &str, _a: SystemTime, _m: SystemTime) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn test_one_listing_answers_every_probe_in_a_directory() {
    let recorder = Recorder::default();
    let fs = listingvfs::from(&recorder);
    assert!(fs.file_exists("c:/p/a.ts"));
    assert!(!fs.file_exists("c:/p/a.tsx"));
    assert!(!fs.file_exists("c:/p/src"));
    assert!(fs.directory_exists("c:/p/src"));
    assert!(!fs.directory_exists("c:/p/a.ts"));
    assert!(fs.directory_exists("c:/p"));
    assert_eq!(recorder.take(), ["list c:/p"]);

    // c:/p shows that c:/p/no does not exist, so nothing below it is asked for.
    assert!(!fs.directory_exists("c:/p/no"));
    assert!(!fs.file_exists("c:/p/no/a.ts"));
    assert!(!fs.file_exists("c:/p/no/no/a.ts"));
    assert_eq!(recorder.take(), [] as [&str; 0]);
}

#[test]
fn test_a_glob_listing_answers_probes() {
    let recorder = Recorder::default();
    let fs = listingvfs::from(&recorder);
    let entries = fs.get_accessible_entries("c:/p");
    assert_eq!((entries.files, entries.directories), (vec!["a.ts".into()], vec!["src".into()]));
    assert!(fs.file_exists("c:/p/a.ts"));
    assert_eq!(recorder.take(), ["list c:/p", "stat c:/p/link"]);
}

#[test]
fn test_a_directory_is_resolved_once() {
    let recorder = Recorder::default();
    let fs = listingvfs::from(&recorder);
    // Nothing is listed for a real path alone.
    assert_eq!(fs.realpath("c:/p/a.ts"), "C:/real/a.ts");
    assert_eq!(recorder.take(), ["realpath c:/p/a.ts"]);

    fs.file_exists("c:/p/a.ts");
    recorder.take();
    assert_eq!(fs.realpath("c:/p/a.ts"), "C:/real/a.ts");
    assert_eq!(fs.realpath("c:/p/src"), "C:/real/src");
    assert_eq!(recorder.take(), ["realpath c:/p"]);

    // Another case, a link and a missing name are the file system's to resolve.
    for path in ["c:/p/A.ts", "c:/p/link", "c:/p/none.ts"] {
        fs.realpath(path);
        assert_eq!(recorder.take(), [format!("realpath {path}")]);
    }
}

#[test]
fn test_undecided_probes_reach_the_file_system() {
    let recorder = Recorder::default();
    let fs = listingvfs::from(&recorder);
    fs.file_exists("c:/p/a.ts");
    fs.file_exists("c:/unicode/other.ts");
    fs.file_exists("c:/big/a.ts");
    recorder.take();
    for path in [
        "c:/p/A.ts", // another case: the directory may be case-sensitive
        "c:/p/link", // a link: its target decides
        "c:/p/LONGNA~1.TS",
        "c:/p/a.ts:stream",
        "c:/p/a.ts.",
        "c:/p/a.ts ",
        "c:/p/nul",
        "c:/p/Aux.ts",
        "c:/p/com1.d.ts",
        "c:/p/\u{e4}.ts",
        "c:/unicode/k.ts", // the Kelvin sign may fold to k
        "c:/big/a.ts",
        "c:/a.ts",
        "c:/p/../a.ts",
        "//server/share/a.ts",
        "/a/b.ts",
    ] {
        assert!(fs.file_exists(path));
        assert_eq!(recorder.take(), [format!("file {path}")]);
    }
}

#[test]
fn test_the_first_write_turns_listings_off() {
    let recorder = Recorder::default();
    let fs = listingvfs::from(&recorder);
    assert!(!fs.file_exists("c:/p/out.d.ts"));
    fs.write_file("c:/p/out.d.ts", "").unwrap();
    recorder.take();
    assert!(fs.file_exists("c:/p/out.d.ts"));
    assert_eq!(recorder.take(), ["file c:/p/out.d.ts"]);
}

// Every answer is the operating system's, whichever probe reads the directory first.
#[cfg(windows)]
#[test]
fn test_answers_match_the_operating_system() {
    use tsrs_core::tspath;
    use tsrs_vfs::osvfs;

    let root = std::env::temp_dir().join(format!("tsrs_listingvfs_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("dir/inner")).unwrap();
    std::fs::create_dir_all(root.join("empty")).unwrap();
    for file in ["index.ts", "Upper.ts", "a long file name.ts", "\u{e4}.ts", "dir/x.d.ts"] {
        std::fs::write(root.join(file), "").unwrap();
    }
    // Junctions need no privilege, unlike symbolic links.
    for (link, target) in [("junction", "dir"), ("dangling", "gone")] {
        std::fs::create_dir_all(root.join(target)).unwrap();
        let status = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([root.join(link), root.join(target)])
            .output()
            .unwrap()
            .status;
        assert!(status.success());
    }
    std::fs::remove_dir(root.join("gone")).unwrap();

    let base = tspath::normalize_slashes(&root.to_string_lossy());
    let names = [
        "index.ts",
        "INDEX.TS",
        "index.tsx",
        "index.ts.",
        "index.ts ",
        "index.ts::$DATA",
        "Upper.ts",
        "upper.ts",
        "a long file name.ts",
        "ALONGF~1.TS",
        "\u{e4}.ts",
        "\u{c4}.ts",
        "nul",
        "nul.ts",
        "aux",
        "con.d.ts",
        "com1",
        "dir",
        "DIR",
        "dir/x.d.ts",
        "dir/x.ts",
        "dir/inner",
        "dir/none/x.ts",
        "index.ts/x.ts",
        "empty",
        "empty/x.ts",
        "junction",
        "junction/x.d.ts",
        "junction/none.ts",
        "junction/inner",
        "dangling",
        "dangling/x.ts",
        "gone",
        "gone/x.ts",
        "dir/",
        "dir//x.d.ts",
        "dir/../index.ts",
    ];
    let os = osvfs::fs();
    for glob_first in [false, true] {
        let fs = listingvfs::from(os);
        for directory in ["", "/dir", "/empty", "/junction", "/dangling", "/gone", "/index.ts"] {
            if glob_first {
                let path = format!("{base}{directory}");
                assert_eq!(
                    fs.get_accessible_entries(&path),
                    os.get_accessible_entries(&path),
                    "{path}"
                );
            }
        }
        for name in names {
            let path = format!("{base}/{name}");
            assert_eq!(fs.file_exists(&path), os.file_exists(&path), "file_exists {path}");
            assert_eq!(
                fs.directory_exists(&path),
                os.directory_exists(&path),
                "directory_exists {path}"
            );
            assert_eq!(fs.realpath(&path), os.realpath(&path), "realpath {path}");
        }
    }
    std::fs::remove_dir_all(&root).unwrap();
}

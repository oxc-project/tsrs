use tsrs_vfs::bundled::*;

use tsrs_vfs::FS;
use tsrs_vfs::osvfs;

// TestingLibPath returns the path to the source bundled libs directory.
fn testing_lib_path() -> String {
    tsrs_core::tspath::normalize_slashes(concat!(env!("CARGO_MANIFEST_DIR"), "/libs"))
}

#[test]
fn test_testing_lib_path() {
    let p = testing_lib_path();

    std::fs::metadata(&p).unwrap();

    let libdts = format!("{p}/lib.d.ts");

    std::fs::metadata(libdts).unwrap();
}

#[test]
fn test_embedded_libs() {
    #[cfg(feature = "noembed")]
    tsrs_vfs::bundled::noembed::use_testing_lib_path(testing_lib_path());
    let fs = wrap_fs(osvfs::fs());

    let mut files = fs.get_accessible_entries(&lib_path()).files;
    files.sort();
    assert_eq!(files, LIB_NAMES);
}

#[test]
#[cfg(not(feature = "noembed"))]
fn test_embedded_contents_match_source() {
    let fs = wrap_fs(osvfs::fs());
    let os = osvfs::fs();
    let lib = lib_path();
    assert_eq!(lib, "bundled:///libs");
    assert!(is_bundled(&lib));
    assert!(fs.directory_exists(&lib));
    for name in LIB_NAMES {
        let path = format!("{lib}/{name}");
        assert!(fs.file_exists(&path));
        let contents = fs.read_file(&path).unwrap();
        let expected = os.read_file(&format!("{}/{}", testing_lib_path(), name)).unwrap();
        assert_eq!(contents, expected, "{name}");
        let stat = fs.stat(&path).unwrap();
        assert_eq!(stat.name(), *name);
        assert_eq!(stat.size(), contents.len() as i64);
        assert_eq!(fs.realpath(&path), path);
    }
    assert!(!fs.file_exists(&format!("{lib}/lib.nope.d.ts")));
    assert_eq!(fs.get_accessible_entries("bundled:///").directories, vec!["libs"]);
}

#[test]
fn test_default_lib_path() {
    #[cfg(feature = "noembed")]
    tsrs_vfs::bundled::noembed::use_testing_lib_path(testing_lib_path());
    assert_eq!(default_lib_path_from(None), lib_path());
    assert_eq!(default_lib_path_from(Some(String::new())), lib_path());
    assert_eq!(default_lib_path_from(Some("/x/../libs".to_string())), "/libs");
}

#[test]
#[cfg(feature = "noembed")]
fn test_noembed_executable_realpath_uses_compiler_path_spelling() {
    let executable = std::env::current_exe().unwrap();
    let realpath = tsrs_vfs::bundled::noembed::executable_realpath(&executable).unwrap();
    let directory = realpath.parent().unwrap();
    let path = tsrs_core::tspath::normalize_slashes(&directory.to_string_lossy());
    assert!(!path.starts_with("//?/"), "verbatim prefix escaped into compiler path: {path}");
    assert!(osvfs::fs().directory_exists(&path));
}

#[test]
#[cfg(feature = "noembed")]
fn test_noembed() {
    tsrs_vfs::bundled::noembed::use_testing_lib_path(testing_lib_path());
    assert!(is_bundled("bundled:///libs/lib.d.ts"));
    assert!(embedded_file("bundled:///libs/lib.d.ts").is_none());
    let fs = wrap_fs(osvfs::fs());
    assert!(fs.read_file(&format!("{}/lib.es5.d.ts", lib_path())).is_some());
    assert!(fs.read_file("bundled:///libs/lib.es5.d.ts").is_none());
}

// Port of tsc/internal/project/snapshotfs_test.go. Only TestRealpathAliasLifecycle's "expandRealpathAliases expands
// change events" subtest is ported so far.

use std::sync::Arc;

use tsrs_core::tspath;
use tsrs_lsproto as lsproto;
use tsrs_vfs::vfstest;

use tsrs_project::filechange::FileChangeSummary;
use tsrs_project::overlayfs::{FsRef, ToPath, new_overlay_fs};
use tsrs_project::snapshotfs::{
    FileHandleSource, SnapshotFS, SnapshotFSBuilder, new_snapshot_fs_builder_from_source,
};

// snapshotfs_test.go:18 newSnapshotFSBuilder, over a case-insensitive host with no overlays and an empty cache.
fn new_snapshot_fs_builder(files: &[(&str, &str)]) -> SnapshotFSBuilder {
    let test_fs = Arc::new(vfstest::from_map(
        files.iter().map(|(k, v)| match v.strip_prefix("symlink:") {
            Some(target) => (k.to_string(), vfstest::symlink(target)),
            None => (k.to_string(), vfstest::MapFile::from(v.to_string())),
        }),
        false, /* useCaseSensitiveFileNames */
    ));
    let to_path: ToPath = Arc::new(|file_name: &str| tspath::to_path(file_name, "", false));
    let layered_fs = Arc::new(new_overlay_fs(
        FsRef::Host(test_fs),
        Arc::default(),
        lsproto::PositionEncodingKind::UTF16,
        Arc::clone(&to_path),
    ));
    new_snapshot_fs_builder_from_source(
        layered_fs,
        Arc::default(),
        Arc::default(),
        Arc::default(),
        to_path,
    )
}

fn uri(s: &str) -> lsproto::DocumentUri {
    lsproto::DocumentUri(s.to_string())
}

fn snapshot_reading(files: &[(&str, &str)], file_name: &str) -> SnapshotFS {
    let builder = new_snapshot_fs_builder(files);
    builder.get_file(file_name);
    builder.finalize().0
}

// snapshotfs_test.go:1164 TestRealpathAliasLifecycle/expandRealpathAliases expands change events
#[test]
fn realpath_alias_lifecycle_expand_realpath_aliases_expands_change_events() {
    let snapshot = snapshot_reading(
        &[
            ("/project/node_modules/mylib", "symlink:/packages/mylib"),
            ("/packages/mylib/package.json", r#"{"name": "mylib"}"#),
        ],
        "/project/node_modules/mylib/package.json",
    );

    // Simulate a watch event on the REALPATH.
    let mut change = FileChangeSummary::default();
    change.changed.add(uri("file:///packages/mylib/package.json"));
    change.disk_changed.add(uri("file:///packages/mylib/package.json"));

    let expanded = snapshot.expand_realpath_aliases(change);

    // Should now also contain the symlink path.
    assert!(
        expanded.changed.has(&uri("file:///packages/mylib/package.json")),
        "original event should remain"
    );
    assert!(
        expanded.changed.has(&uri("file:///project/node_modules/mylib/package.json")),
        "symlink event should be added"
    );
    assert!(
        expanded.disk_changed.has(&uri("file:///packages/mylib/package.json")),
        "original disk event should remain"
    );
    assert!(
        expanded.disk_changed.has(&uri("file:///project/node_modules/mylib/package.json")),
        "symlink disk event should be added"
    );
}

// tsrs-only: Go records the file name a symlinked file was read through beside its lookup key and expands a realpath
// event to that spelling, so an event already reported in that spelling is not added again in lower case.
#[test]
fn realpath_alias_expansion_keeps_the_spelling_the_file_was_read_through() {
    let snapshot = snapshot_reading(
        &[
            ("/project/node_modules/MyLib", "symlink:/packages/mylib"),
            ("/packages/mylib/package.json", r#"{"name": "mylib"}"#),
        ],
        "/project/node_modules/MyLib/package.json",
    );

    let mut change = FileChangeSummary::default();
    change.disk_changed.add(uri("file:///packages/mylib/package.json"));
    change.disk_changed.add(uri("file:///project/node_modules/MyLib/package.json"));

    let expanded = snapshot.expand_realpath_aliases(change);

    let mut disk_changed: Vec<String> =
        expanded.disk_changed.keys().iter().map(|uri| uri.0.clone()).collect();
    disk_changed.sort();
    assert_eq!(
        disk_changed,
        ["file:///packages/mylib/package.json", "file:///project/node_modules/MyLib/package.json"]
    );
}

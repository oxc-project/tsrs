use std::sync::Arc;

use rustc_hash::FxHashMap;
use tsrs_core::ScriptKind;
use tsrs_core::tspath::Path;
use tsrs_lsproto as lsproto;
use tsrs_vfs::{FS, vfstest};

use tsrs_project::filechange::{FileChange, FileChangeKind};
use tsrs_project::overlayfs::*;
use tsrs_project::snapshotfs::FileHandleSource;

// Helper to create test overlayFS
fn create_overlay_fs() -> OverlayFS {
    let test_fs = vfstest::from_map(
        [
            ("/test1.ts", "// existing content"),
            ("/test2.ts", "// existing content"),
            ("/script", "// extensionless content"),
        ],
        false, /* useCaseSensitiveFileNames */
    );
    new_overlay_fs(
        FsRef::Host(Arc::new(test_fs)),
        Arc::default(),
        lsproto::PositionEncodingKind::UTF16,
        Arc::new(|file_name: &str| Path::from(file_name)),
    )
}

fn test_uri1() -> lsproto::DocumentUri {
    lsproto::DocumentUri("file:///test1.ts".to_string())
}

fn test_uri2() -> lsproto::DocumentUri {
    lsproto::DocumentUri("file:///test2.ts".to_string())
}

fn open(
    uri: lsproto::DocumentUri,
    version: i32,
    content: &str,
    language_kind: lsproto::LanguageKind,
) -> FileChange {
    FileChange {
        kind: FileChangeKind::Open,
        uri,
        version,
        content: content.to_string(),
        language_kind,
        changes: Vec::new(),
    }
}

fn change(kind: FileChangeKind, uri: lsproto::DocumentUri) -> FileChange {
    FileChange { kind, uri, ..Default::default() }
}

// overlayfs_test.go:39 TestProcessChanges/multiple opens should panic
#[test]
fn process_changes_multiple_opens_should_panic() {
    let fs = create_overlay_fs();

    let changes = vec![
        open(test_uri1(), 1, "const x = 1;", lsproto::LanguageKind::TYPE_SCRIPT),
        open(test_uri2(), 1, "const y = 2;", lsproto::LanguageKind::TYPE_SCRIPT),
    ];

    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        fs.process_changes(&changes);
    }))
    .is_err();
    assert!(panicked);
}

// overlayfs_test.go:70 TestProcessChanges/watch create then delete becomes nothing
#[test]
fn process_changes_watch_create_then_delete_becomes_nothing() {
    let fs = create_overlay_fs();
    let (result, _) = fs.process_changes(&[
        change(FileChangeKind::WatchCreate, test_uri1()),
        change(FileChangeKind::WatchDelete, test_uri1()),
    ]);
    assert!(result.is_empty());
}

// overlayfs_test.go:89 TestProcessChanges/watch delete then create becomes change
#[test]
fn process_changes_watch_delete_then_create_becomes_change() {
    let fs = create_overlay_fs();
    let (result, _) = fs.process_changes(&[
        change(FileChangeKind::WatchDelete, test_uri1()),
        change(FileChangeKind::WatchCreate, test_uri1()),
    ]);

    assert_eq!(result.created.len(), 0);
    assert_eq!(result.deleted.len(), 0);
    assert!(result.changed.has(&test_uri1()));
}

// overlayfs_test.go:112 TestProcessChanges/multiple watch changes deduplicated
#[test]
fn process_changes_multiple_watch_changes_deduplicated() {
    let fs = create_overlay_fs();
    let (result, _) = fs.process_changes(&[
        change(FileChangeKind::WatchChange, test_uri1()),
        change(FileChangeKind::WatchChange, test_uri1()),
        change(FileChangeKind::WatchChange, test_uri1()),
    ]);

    assert!(result.changed.has(&test_uri1()));
    assert_eq!(result.changed.len(), 1);
    assert!(result.disk_changed.has(&test_uri1()));
}

// overlayfs_test.go:137 TestProcessChanges/save marks overlay as matching disk
#[test]
fn process_changes_save_marks_overlay_as_matching_disk() {
    let fs = create_overlay_fs();

    // First create an overlay
    fs.process_changes(&[open(test_uri1(), 1, "const x = 1;", lsproto::LanguageKind::TYPE_SCRIPT)]);
    // Then save
    fs.write_file(&test_uri1().file_name(), "const x = 1;").unwrap();
    let (result, _) = fs.process_changes(&[change(FileChangeKind::Save, test_uri1())]);
    assert_eq!(result.changed.len(), 0);
    assert!(result.disk_changed.has(&test_uri1()));
    assert!(!result.is_empty());

    // Check that the overlay is marked as matching disk text
    let fh = fs.get_file(&test_uri1().file_name()).unwrap();
    assert!(fh.matches_disk_text());
}

// overlayfs_test.go:167 TestProcessChanges/save followed by edit records disk change
#[test]
fn process_changes_save_followed_by_edit_records_disk_change() {
    const SAVED_CONTENT: &str = "const x = 1;";
    let fs = create_overlay_fs();
    fs.process_changes(&[open(test_uri1(), 1, SAVED_CONTENT, lsproto::LanguageKind::TYPE_SCRIPT)]);
    let previous = fs.get_file(&test_uri1().file_name()).unwrap();
    let old_hash = previous.hash();
    fs.write_file(&test_uri1().file_name(), SAVED_CONTENT).unwrap();

    let (result, _) = fs.process_changes(&[
        change(FileChangeKind::Save, test_uri1()),
        FileChange {
            kind: FileChangeKind::Change,
            uri: test_uri1(),
            version: 2,
            changes: vec![lsproto::TextDocumentContentChangePartialOrWholeDocument {
                whole_document: Some(lsproto::TextDocumentContentChangeWholeDocument {
                    text: "const x = 2;".to_string(),
                }),
                ..Default::default()
            }],
            ..Default::default()
        },
    ]);

    assert!(result.disk_changed.has(&test_uri1()));
    let edited = fs.get_file(&test_uri1().file_name()).unwrap();
    assert!(!edited.matches_disk_text());
    assert_eq!(edited.version(), 2);
    assert_eq!(edited.content(), "const x = 2;");
    assert_eq!(edited.hash(), new_cached_file_handle(edited.file_name(), edited.content()).hash());
    assert_eq!(previous.version(), 1);
    assert_eq!(previous.content(), SAVED_CONTENT);
    assert_eq!(previous.hash(), old_hash);
}

// overlayfs_test.go:198 TestProcessChanges/watch then open, save then reopen, save then close
#[test]
fn process_changes_disk_change_then_transition_records_disk_change() {
    const SAVED_CONTENT: &str = "const x = 1;";
    for (name, disk_change, transition) in [
        ("watch then open", FileChangeKind::WatchChange, FileChangeKind::Open),
        ("save then reopen", FileChangeKind::Save, FileChangeKind::Open),
        ("save then close", FileChangeKind::Save, FileChangeKind::Close),
    ] {
        let fs = create_overlay_fs();
        if disk_change == FileChangeKind::Save {
            fs.process_changes(&[open(
                test_uri1(),
                1,
                SAVED_CONTENT,
                lsproto::LanguageKind::TYPE_SCRIPT,
            )]);
        }
        fs.write_file(&test_uri1().file_name(), SAVED_CONTENT).unwrap();

        let (result, _) = fs.process_changes(&[
            change(disk_change, test_uri1()),
            FileChange {
                kind: transition,
                uri: test_uri1(),
                version: 2,
                content: SAVED_CONTENT.to_string(),
                language_kind: lsproto::LanguageKind::TYPE_SCRIPT,
                changes: Vec::new(),
            },
        ]);

        assert!(result.disk_changed.has(&test_uri1()), "{name}");
        assert_eq!(result.changed.len(), 0, "{name}");
    }
}

// overlayfs_test.go:166 TestProcessChanges/open falls back to file extension for unknown language kind
#[test]
fn process_changes_open_falls_back_to_file_extension_for_unknown_language_kind() {
    let fs = create_overlay_fs();
    let uri = lsproto::DocumentUri("file:///test1.mts".to_string());

    fs.process_changes(&[open(
        uri.clone(),
        1,
        "export const x = 1;",
        lsproto::LanguageKind("mts".into()),
    )]);

    let fh = fs.get_file(&uri.file_name()).unwrap();
    assert_eq!(fh.kind(), ScriptKind::TS);
}

// overlayfs_test.go:186 TestProcessChanges/open extensionless file preserves unknown script kind
#[test]
fn process_changes_open_extensionless_file_preserves_unknown_script_kind() {
    let fs = create_overlay_fs();
    let uri = lsproto::DocumentUri("file:///script".to_string());

    fs.process_changes(&[open(
        uri.clone(),
        1,
        "const x = 1;",
        lsproto::LanguageKind("plaintext".into()),
    )]);

    let fh = fs.get_file(&uri.file_name()).unwrap();
    assert_eq!(fh.kind(), ScriptKind::Unknown);
}

// overlayfs_test.go:206 TestProcessChanges/extensionless disk file preserves unknown script kind
#[test]
fn process_changes_extensionless_disk_file_preserves_unknown_script_kind() {
    let fs = create_overlay_fs();

    let fh = fs.get_file("/script").unwrap();
    assert_eq!(fh.kind(), ScriptKind::Unknown);
}

// overlayfs_test.go:216 TestProcessChanges/watch change on overlay marks as not matching disk
#[test]
fn process_changes_watch_change_on_overlay_marks_as_not_matching_disk() {
    let fs = create_overlay_fs();

    // First create an overlay
    fs.process_changes(&[open(test_uri1(), 1, "const x = 1;", lsproto::LanguageKind::TYPE_SCRIPT)]);
    assert!(!fs.get_file(&test_uri1().file_name()).unwrap().matches_disk_text());

    // Then save
    fs.write_file(&test_uri1().file_name(), "const x = 1;").unwrap();
    fs.process_changes(&[change(FileChangeKind::Save, test_uri1())]);
    assert!(fs.get_file(&test_uri1().file_name()).unwrap().matches_disk_text());

    // Now process a watch change
    fs.write_file(&test_uri1().file_name(), "const x = 2;").unwrap();
    let (result, _) = fs.process_changes(&[change(FileChangeKind::WatchChange, test_uri1())]);
    assert_eq!(result.changed.len(), 0);
    assert!(result.disk_changed.has(&test_uri1()));
    assert!(!fs.get_file(&test_uri1().file_name()).unwrap().matches_disk_text());
}

fn save_and_watch_create_compare_overlay_with_disk(changes: &[FileChange]) {
    const OVERLAY_CONTENT: &str = "const value = 'overlay';";
    let fs = create_overlay_fs();
    fs.process_changes(&[open(
        test_uri1(),
        1,
        OVERLAY_CONTENT,
        lsproto::LanguageKind::TYPE_SCRIPT,
    )]);
    fs.write_file(&test_uri1().file_name(), "const value = 'disk';").unwrap();

    fs.process_changes(changes);

    let file = fs.get_file(&test_uri1().file_name()).unwrap();
    assert_eq!(file.content(), OVERLAY_CONTENT);
    assert!(!file.matches_disk_text());
}

// overlayfs_test.go:252 TestProcessChanges/save and watch create compare overlay with disk in either order/save then create
#[test]
fn process_changes_save_then_watch_create_compares_overlay_with_disk() {
    save_and_watch_create_compare_overlay_with_disk(&[
        change(FileChangeKind::Save, test_uri1()),
        change(FileChangeKind::WatchCreate, test_uri1()),
    ]);
}

// overlayfs_test.go:252 TestProcessChanges/save and watch create compare overlay with disk in either order/create then save
#[test]
fn process_changes_watch_create_then_save_compares_overlay_with_disk() {
    save_and_watch_create_compare_overlay_with_disk(&[
        change(FileChangeKind::WatchCreate, test_uri1()),
        change(FileChangeKind::Save, test_uri1()),
    ]);
}

// overlayfs_test.go:252 TestProcessChanges/save without overlay should not panic
#[test]
fn process_changes_save_without_overlay_should_not_panic() {
    let fs = create_overlay_fs();

    // Save a file that was never opened (no overlay exists).
    // This can happen when an editor sends didSave for a file
    // that is not managed by the LSP server (e.g., package.json).
    let (result, _) = fs.process_changes(&[change(FileChangeKind::Save, test_uri1())]);
    // Should be treated as a disk change
    assert!(result.changed.has(&test_uri1()));
}

// overlayfs_test.go:269 TestProcessChanges/close and change without overlay should not panic
#[test]
fn process_changes_close_and_change_without_overlay_should_not_panic() {
    let fs = create_overlay_fs();

    fs.process_changes(&[open(test_uri1(), 1, "const x = 1;", lsproto::LanguageKind::TYPE_SCRIPT)]);
    fs.process_changes(&[change(FileChangeKind::Close, test_uri1())]);

    let (result, _) = fs.process_changes(&[change(FileChangeKind::Close, test_uri1())]);

    assert!(result.is_empty());

    let (result, _) = fs.process_changes(&[FileChange {
        kind: FileChangeKind::Change,
        uri: test_uri1(),
        version: 2,
        changes: vec![lsproto::TextDocumentContentChangePartialOrWholeDocument {
            whole_document: Some(lsproto::TextDocumentContentChangeWholeDocument {
                text: "const x = 1;".to_string(),
            }),
            ..Default::default()
        }],
        ..Default::default()
    }]);

    assert!(result.is_empty());
}

// tsrs-only: a change after a close in the same batch (a client that edits a document it closed) is dropped; Go
// asserts that there is none, which ended the session.
#[test]
fn process_changes_change_after_close_in_same_batch_is_dropped() {
    let fs = create_overlay_fs();
    fs.process_changes(&[open(test_uri1(), 1, "const x = 1;", lsproto::LanguageKind::TYPE_SCRIPT)]);
    let edit = FileChange {
        kind: FileChangeKind::Change,
        uri: test_uri1(),
        version: 2,
        changes: vec![lsproto::TextDocumentContentChangePartialOrWholeDocument {
            whole_document: Some(lsproto::TextDocumentContentChangeWholeDocument {
                text: "const x = 2;".to_string(),
            }),
            ..Default::default()
        }],
        ..Default::default()
    };

    let (result, overlays) =
        fs.process_changes(&[change(FileChangeKind::Close, test_uri1()), edit]);

    assert!(result.closed.has(&test_uri1()));
    assert!(!result.changed.has(&test_uri1()));
    assert!(overlays.is_empty(), "the closed document keeps no overlay");
    assert_eq!(fs.get_file(&test_uri1().file_name()).unwrap().content(), "// existing content");
}

// overlayfs_test.go:314 TestProcessChanges/close then open in same batch marks as changed
#[test]
fn process_changes_close_then_open_in_same_batch_marks_as_changed() {
    let fs = create_overlay_fs();

    // First create an overlay
    fs.process_changes(&[open(test_uri1(), 1, "const x = 1;", lsproto::LanguageKind::TYPE_SCRIPT)]);

    // Now close and reopen in the same batch (like Neovim does for file reload)
    let (result, _) = fs.process_changes(&[
        change(FileChangeKind::Close, test_uri1()),
        open(test_uri1(), 0, "const x = 2;", lsproto::LanguageKind::TYPE_SCRIPT),
    ]);

    // Should not be marked as opened since it was already open
    assert!(result.opened.0.is_empty(), "close then open should not mark as opened");
    // Should also be marked as changed since it was closed and reopened
    assert!(result.changed.has(&test_uri1()), "close then open should mark as changed");
    // Should have the new content
    let fh = fs.get_file(&test_uri1().file_name()).unwrap();
    assert_eq!(fh.content(), "const x = 2;");
}

// overlayfs_test.go:357 TestOverlayFSFileSystem
#[test]
fn overlay_fs_file_system() {
    let host =
        vfstest::from_map([("/virtual", "host file")], false /* useCaseSensitiveFileNames */);
    let to_path: ToPath = Arc::new(|file_name: &str| Path::from(file_name));
    let mut overlays: FxHashMap<Path, Arc<Overlay>> = FxHashMap::default();
    overlays.insert(
        Path::from("/virtual/nested/file.ts"),
        Arc::new(new_overlay(
            "/virtual/nested/file.ts".to_string(),
            "overlay".to_string(),
            1,
            ScriptKind::TS,
        )),
    );
    let file_system = new_overlay_fs(
        FsRef::Host(Arc::new(host)),
        Arc::new(overlays),
        lsproto::PositionEncodingKind::UTF16,
        to_path,
    );

    assert!(file_system.directory_exists("/virtual"));
    assert!(!file_system.file_exists("/virtual"));
    assert!(file_system.stat("/virtual").unwrap().is_dir());
    let content = file_system.read_file("/virtual/nested/file.ts").unwrap();
    assert_eq!(content, "overlay");

    let root_entries = file_system.get_accessible_entries("/");
    assert!(root_entries.directories.contains(&"virtual".to_string()));
    assert!(!root_entries.files.contains(&"virtual".to_string()));
}

// Ports of the rebase tests in tsc/internal/api/requestfilesystem: filechanges_test.go (the change summary of
// `Rebase`) and rebase_test.go, and requestfilesystem_test.go's test of `ExpandFileChanges` (filechanges.go).

use std::sync::Arc;

use tsrs_api::requestfs::{RequestFileSystem, RequestParams, new_for_update, rebase};
use tsrs_project::{FileChangeExpander, FileChangeSummary};
use tsrs_vfs::FS;
use tsrs_vfs::vfstest::{self, MapFile};

fn params(json: &str) -> RequestParams {
    RequestParams::parse(&tsrs_core::json::unmarshal(json).unwrap()).unwrap()
}

fn host(files: &[(&str, &str)], case_sensitive: bool) -> Arc<dyn FS> {
    Arc::new(vfstest::from_map(
        files.iter().map(|(name, text)| (name.to_string(), MapFile::from(*text))),
        case_sensitive,
    ))
}

// requestfilesystem_test.go newRequestFileSystem.
fn request_file_system(json: &str, base: &Arc<dyn FS>, cwd: &str) -> Arc<RequestFileSystem> {
    let mut changes = FileChangeSummary::default();
    Arc::new(new_for_update(&params(json), Arc::clone(base), None, cwd, &mut changes).unwrap())
}

fn sorted(set: &tsrs_core::collections::Set<tsrs_lsproto::DocumentUri>) -> Vec<String> {
    let mut uris: Vec<String> = set.keys().iter().map(|uri| uri.0.clone()).collect();
    uris.sort();
    uris
}

/// Every field of the summary these functions set, for Go's `assert.DeepEqual`.
fn summary(changes: &FileChangeSummary) -> (Vec<String>, Vec<String>, Vec<String>, bool, bool) {
    (
        sorted(&changes.changed),
        sorted(&changes.created),
        sorted(&changes.deleted),
        changes.includes_watch_change_outside_node_modules,
        changes.invalidate_all,
    )
}

// requestfilesystem_test.go TestRequestFileSystemExpandDiskChangedAliases
#[test]
fn request_file_system_expand_disk_changed_aliases() {
    let file_system = request_file_system(
        r#"{"kind":"full","files":{"/packages/pkg/package.json":"{\"name\":\"pkg\"}"},
            "symlinks":{"/project/node_modules/pkg":{"target":"../../../packages/pkg"}}}"#,
        &host(&[], true),
        "/",
    );

    let uri = |s: &str| tsrs_lsproto::DocumentUri(s.to_string());
    let mut change = FileChangeSummary::default();
    change.disk_changed.add(uri("file:///packages/pkg/package.json"));
    let expanded = file_system.expand_file_changes(change);

    assert!(expanded.disk_changed.has(&uri("file:///packages/pkg/package.json")));
    assert!(expanded.disk_changed.has(&uri("file:///project/node_modules/pkg/package.json")));
}

// filechanges_test.go TestRebaseFileChangesMatchLayerUpdate
#[test]
fn rebase_file_changes_match_layer_update() {
    let empty = host(&[], true);
    let base = request_file_system(
        r#"{"kind":"full","files":{
            "/removed/nested/file.ts":"removed",
            "/replaced.ts":"old",
            "/dir/old.ts":"old listing",
            "/target/old.ts":"old target"
        },"symlinks":{"/alias":{"target":"/removed"},"/link":{"target":"/target/old.ts"}}}"#,
        &empty,
        "/",
    );
    for (name, layer) in [
        (
            "files and tombstones",
            r#"{"kind":"layer","files":{"/replaced.ts":"new","/created.ts":"created"},
                "removedPaths":["/removed","/missing","/replaced.ts"]}"#,
        ),
        (
            "listings and symlinks",
            r#"{"kind":"layer","files":{},"directories":{"/dir":{}},
                "symlinks":{"/link":{"target":"/elsewhere"},"/new":{"target":"/host","host":true}}}"#,
        ),
    ] {
        let source = request_file_system(layer, &empty, "/");
        let mut expected = FileChangeSummary::default();
        new_for_update(&params(layer), Arc::clone(&empty), Some(&base), "/", &mut expected)
            .unwrap();
        let mut actual = FileChangeSummary::default();
        rebase(Some(&source), Some(&base), &empty, &*base, &mut actual);
        assert_eq!(summary(&actual), summary(&expected), "{name}");
    }
}

// filechanges_test.go TestRebaseFileChangesPreserveTombstoneCasing
#[test]
fn rebase_file_changes_preserve_tombstone_casing() {
    let host = host(&[("C:/Repo/Removed/index.ts", "old")], false);
    let source = request_file_system(
        r#"{"kind":"layer","files":{},"removedPaths":["C:/Repo/Removed"]}"#,
        &host,
        "C:/Repo",
    );
    let mut changes = FileChangeSummary::default();
    rebase(Some(&source), None, &host, &*host, &mut changes);
    assert_eq!(sorted(&changes.deleted), ["file:///c%3A/Repo/Removed"]);
}

// filechanges_test.go TestRebaseFileChangesUnderMatchingTombstones
#[test]
fn rebase_file_changes_under_matching_tombstones() {
    for preserved in 0..=2 {
        let host = host(&[], true);
        let base = request_file_system(
            r#"{"kind":"layer","files":{
                "/removed/keep.ts":"keep",
                "/removed/extra/file.ts":"extra"
            },"removedPaths":["/removed"],"symlinks":{"/alias":{"target":"/removed"}}}"#,
            &host,
            "/",
        );
        let files = match preserved {
            0 => "{}",
            1 => r#"{"/removed/keep.ts":"keep"}"#,
            _ => r#"{"/removed/keep.ts":"keep","/removed/extra/file.ts":"extra"}"#,
        };
        let source = request_file_system(
            &format!(r#"{{"kind":"layer","files":{files},"removedPaths":["/removed"]}}"#),
            &host,
            "/",
        );
        let mut changes = FileChangeSummary::default();
        rebase(Some(&source), Some(&base), &host, &*base, &mut changes);
        let deleted: Vec<String> = match preserved {
            0 => vec!["file:///alias".into(), "file:///removed".into()],
            1 => vec!["file:///alias/extra".into(), "file:///removed/extra".into()],
            _ => vec![],
        };
        assert_eq!(
            summary(&changes),
            (vec![], vec![], deleted, preserved != 2, false),
            "preserved {preserved}"
        );
    }
}

/// What a filesystem answers for the paths these tests touch, to show that rebasing left it unchanged.
fn observe(fs: &dyn FS) -> Vec<String> {
    let mut lines = Vec::new();
    for path in [
        "/host.ts",
        "/alias.ts",
        "/dir",
        "/dir/source.ts",
        "/dir/shared.ts",
        "/dir/target.ts",
        "/dir/removed",
        "/dir/removed/nested.ts",
    ] {
        let entries = fs.get_accessible_entries(path);
        let mut symlinks: Vec<String> = entries.symlinks.unwrap_or_default().into_iter().collect();
        symlinks.sort();
        lines.push(format!(
            "{path}: file={} dir={} read={:?} entries={:?} {:?} {symlinks:?}",
            fs.file_exists(path),
            fs.directory_exists(path),
            fs.read_file(path),
            entries.files,
            entries.directories,
        ));
    }
    lines
}

// rebase_test.go TestRebaseDoesNotMutateInputs
#[test]
fn rebase_does_not_mutate_inputs() {
    for source_kind in ["layer", "full"] {
        for target_kind in ["host", "layer", "full"] {
            let name = format!("{source_kind}/{target_kind}");
            let source_host = host(&[("/host.ts", "old host")], true);
            let target_host = host(&[("/host.ts", "new host")], true);
            let source_params = format!(
                r#"{{"kind":"{source_kind}","files":{{
                    "/dir/source.ts":"source",
                    "/dir/shared.ts":"source shared"
                }},"symlinks":{{"/alias.ts":{{"target":"/dir/shared.ts"}}}},"removedPaths":["/dir/removed"]}}"#
            );
            let source = request_file_system(&source_params, &source_host, "/");
            let expected_source = observe(&*request_file_system(&source_params, &source_host, "/"));
            let target_params = format!(
                r#"{{"kind":"{target_kind}","files":{{
                    "/dir/target.ts":"target",
                    "/dir/shared.ts":"target shared",
                    "/dir/removed/nested.ts":"removed"
                }},"directories":{{"/dir":{{"files":["target.ts","shared.ts"],"directories":["removed"]}}}}}}"#
            );
            let target = (target_kind != "host")
                .then(|| request_file_system(&target_params, &target_host, "/"));
            let expected_target = match &target {
                Some(_) => observe(&*request_file_system(&target_params, &target_host, "/")),
                None => observe(&*target_host),
            };
            let target_fs: &dyn FS = match &target {
                Some(target) => &**target,
                None => &*target_host,
            };
            let mut file_changes = FileChangeSummary::default();
            let rebased =
                rebase(Some(&source), target.as_ref(), &target_host, target_fs, &mut file_changes)
                    .unwrap();
            assert!(!Arc::ptr_eq(&rebased, &source), "{name}");
            assert!(target.as_ref().is_none_or(|target| !Arc::ptr_eq(&rebased, target)), "{name}");
            assert_eq!(rebased.read_file("/alias.ts").as_deref(), Some("source shared"), "{name}");
            assert_eq!(rebased.read_file("/dir/removed/nested.ts"), None, "{name}");
            assert!(rebased.file_exists("/dir/source.ts"), "{name}");
            assert_eq!(
                rebased.file_exists("/dir/target.ts"),
                source_kind == "layer" && target_kind != "host",
                "{name}"
            );
            let _ = rebased.get_accessible_entries("/dir");
            let second =
                rebase(Some(&source), Some(&source), &source_host, &*source, &mut file_changes)
                    .unwrap();
            assert!(!Arc::ptr_eq(&second, &source), "{name}");
            let _ = second.get_accessible_entries("/dir");
            assert_eq!(observe(&*source), expected_source, "{name}: source filesystem was mutated");
            assert_eq!(
                observe(target_fs),
                expected_target,
                "{name}: target filesystem was mutated"
            );
        }
    }
}

// tsrs-only: the single walk behind `RequestFileSystem::lookup_path`. `requestfs::for_each_ancestor`, its
// allocation-free walk, visits the same ancestors as `requestfs::ancestors` and stops when its visitor does; a path
// with no request symlink on it still resolves through a host symlink's target, as Go's `lookupPath` does.

use std::sync::Arc;

use tsrs_api::requestfs::{RequestParams, ancestors, for_each_ancestor, new_for_update};
use tsrs_project::FileChangeSummary;
use tsrs_vfs::FS;
use tsrs_vfs::vfstest::{self, MapFile};

#[test]
fn for_each_ancestor_matches_ancestors() {
    for path in [
        "",
        "/",
        "/a",
        "/a/b/c.ts",
        "/a/b/",
        "/a//b",
        "//a",
        "c://a",
        "//server//a",
        "c:/",
        "c:/a/b",
        "C:\\a\\b",
        "//server/share/a",
        "file:///a/b",
        "a/b",
        "^/untitled/ts-nul-authority/Untitled-1",
    ] {
        let mut visited = Vec::new();
        for_each_ancestor(path, |a| {
            visited.push(a.to_string());
            true
        });
        let expected: Vec<String> = ancestors(path).iter().map(ToString::to_string).collect();
        assert_eq!(visited, expected, "{path}");
    }
}

#[test]
fn for_each_ancestor_stops_when_visit_does() {
    let mut visited = Vec::new();
    for_each_ancestor("/a/b/c", |a| {
        visited.push(a.to_string());
        a != "/a"
    });
    assert_eq!(visited, ["/", "/a"]);
}

// requestfilesystem.go:411 `lookupPath`: in a full filesystem only host paths fall back to the base, and a path under
// a host symlink's target is one even when no request symlink lies on it.
#[test]
fn full_file_system_reads_a_host_symlink_target_directly() {
    let base: Arc<dyn FS> = Arc::new(vfstest::from_map(
        vec![
            ("/host/real/h.ts".to_string(), MapFile::from("host h")),
            ("/host/real/sub/s.ts".to_string(), MapFile::from("host s")),
            ("/host/other.ts".to_string(), MapFile::from("host other")),
        ],
        true,
    ));
    let params = tsrs_core::json::unmarshal(
        r#"{"kind":"full","files":{"/p/a.ts":"a"},"symlinks":{"/p/tohost":{"target":"/host/real","host":true}}}"#,
    )
    .and_then(|value| RequestParams::parse(&value))
    .unwrap();
    let fs = new_for_update(&params, base, None, "/", &mut FileChangeSummary::default()).unwrap();

    // Under the target, without the link on the path.
    assert!(fs.file_exists("/host/real/h.ts"));
    assert_eq!(fs.read_file("/host/real/h.ts").as_deref(), Some("host h"));
    assert!(fs.directory_exists("/host/real/sub"));
    assert_eq!(fs.get_accessible_entries("/host/real").files, ["h.ts"]);
    // Through the link.
    assert!(fs.file_exists("/p/tohost/sub/s.ts"));
    // Outside the target the full filesystem stays total.
    assert!(!fs.file_exists("/host/other.ts"));
    assert!(fs.file_exists("/p/a.ts"));
}

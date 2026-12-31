// A reference set read from a tsbuildinfo is kept as its sorted file ids (`RefSet::listed`). It has to be the same
// set as the hash set of paths it replaces: the snapshot compares it with the sets computed from the program.

use std::sync::Arc;

use tsrs_core::collections::Set;
use tsrs_core::tspath::Path;
use tsrs_incremental::referencemap::{PathTable, RefSet, ReferenceMap};

fn path(name: &str) -> Path {
    Path::new(name.to_string())
}

fn set(names: &[&str]) -> Set<Path> {
    let mut set = Set::default();
    for name in names {
        set.add(path(name));
    }
    set
}

fn sorted(refs: &RefSet) -> Vec<String> {
    let mut paths: Vec<String> = refs.iter().map(|p| p.as_str().to_string()).collect();
    paths.sort();
    paths
}

#[test]
fn listed_set_holds_the_paths_of_its_file_ids() {
    let table = PathTable::new(vec![path("/a.ts"), path("/b.ts"), path("/c.ts"), path("/d.ts")]);
    let refs = RefSet::listed(&[4, 1, 3], &table);
    assert_eq!(refs.len(), 3);
    assert!(!refs.is_empty());
    assert!(refs.has(&path("/a.ts")));
    assert!(refs.has(&path("/c.ts")));
    assert!(refs.has(&path("/d.ts")));
    assert!(!refs.has(&path("/b.ts")));
    assert!(!refs.has(&path("/not-in-the-build-info.ts")));
    assert_eq!(sorted(&refs), ["/a.ts", "/c.ts", "/d.ts"]);

    let empty = RefSet::listed(&[], &table);
    assert_eq!(empty.len(), 0);
    assert!(empty.is_empty());
    assert!(!empty.has(&path("/a.ts")));
    assert_eq!(empty.iter().count(), 0);
}

// Two file names of a tsbuildinfo can have one path (names that differ in case on a case-insensitive file system).
// The hash set held that path once, whichever id named it.
#[test]
fn listed_set_holds_a_path_once() {
    let table = PathTable::new(vec![path("/a.ts"), path("/b.ts"), path("/a.ts"), path("/c.ts")]);
    let both = RefSet::listed(&[1, 3, 4], &table);
    assert_eq!(both.len(), 2);
    assert_eq!(sorted(&both), ["/a.ts", "/c.ts"]);
    let second_only = RefSet::listed(&[3], &table);
    assert_eq!(second_only.len(), 1);
    assert!(second_only.has(&path("/a.ts")));
    assert!(both != second_only);
    assert!(RefSet::listed(&[1], &table) == second_only);
    assert!(RefSet::listed(&[1, 1, 3], &table) == second_only);
}

#[test]
fn listed_set_equals_the_computed_set_with_the_same_paths() {
    let table = PathTable::new(vec![path("/a.ts"), path("/b.ts"), path("/c.ts"), path("/d.ts")]);
    let listed = RefSet::listed(&[1, 2, 4], &table);

    let flat = RefSet::flat(set(&["/d.ts", "/a.ts", "/b.ts"]));
    assert!(listed == flat);
    assert!(flat == listed);

    // A set computed from the program: the file's own paths and the paths its checker's ambient modules share.
    let shared = Arc::new(set(&["/b.ts", "/d.ts"]));
    let split = RefSet::split(set(&["/a.ts"]), Arc::clone(&shared), None);
    assert!(listed == split);
    assert!(split == listed);

    // The file declaring an ambient module is left out of the shared part of its own set.
    let split_without_d = RefSet::split(set(&["/a.ts"]), shared, Some(path("/d.ts")));
    assert_eq!(split_without_d.len(), 2);
    assert!(listed != split_without_d);
    assert!(split_without_d != listed);
    assert!(RefSet::listed(&[1, 2], &table) == split_without_d);

    // Same size, another path; and a path the build info does not name.
    assert!(listed != RefSet::flat(set(&["/a.ts", "/b.ts", "/c.ts"])));
    assert!(RefSet::flat(set(&["/a.ts", "/b.ts", "/e.ts"])) != listed);
    assert!(listed != RefSet::flat(set(&["/a.ts", "/b.ts"])));
}

// The first queries test every set; later ones read an inverted map, which inverts a shared part once for all the sets
// that use it. Both have to find the same files.
#[test]
fn referenced_by_is_the_same_scanned_and_inverted() {
    let ambient1 = Arc::new(set(&["/x.d.ts", "/y.d.ts"]));
    let ambient2 = Arc::new(set(&["/y.d.ts", "/z.d.ts"]));
    let table = PathTable::new(vec![path("/a.ts"), path("/x.d.ts"), path("/z.d.ts")]);
    let listed = Arc::new(RefSet::listed(&[1, 2], &table));
    let sets = [
        ("/a.ts", Arc::new(RefSet::split(set(&[]), Arc::clone(&ambient1), None))),
        ("/b.ts", Arc::new(RefSet::split(set(&["/a.ts"]), Arc::clone(&ambient1), None))),
        ("/c.ts", Arc::new(RefSet::split(set(&["/a.ts", "/b.ts"]), Arc::clone(&ambient2), None))),
        // Files that declare an ambient module leave themselves out of the shared part.
        ("/x.d.ts", Arc::new(RefSet::split(set(&[]), ambient1, Some(path("/x.d.ts"))))),
        ("/z.d.ts", Arc::new(RefSet::split(set(&["/a.ts"]), ambient2, Some(path("/z.d.ts"))))),
        // Two files that share one set read from a tsbuildinfo.
        ("/d.ts", Arc::clone(&listed)),
        ("/e.ts", listed),
        ("/f.ts", Arc::new(RefSet::flat(set(&["/d.ts", "/y.d.ts"])))),
    ];
    let map = ReferenceMap::default();
    for (file, refs) in &sets {
        map.store_shared_references(path(file), Arc::clone(refs));
    }

    let referenced_by = |name: &str| {
        let mut files: Vec<String> =
            map.get_referenced_by(&path(name)).iter().map(|p| p.as_str().to_string()).collect();
        files.sort();
        files
    };
    // Far more queries than the sets have entries, so the last rounds read the inverted map.
    for _ in 0..10 {
        assert_eq!(referenced_by("/a.ts"), ["/b.ts", "/c.ts", "/d.ts", "/e.ts", "/z.d.ts"]);
        assert_eq!(referenced_by("/b.ts"), ["/c.ts"]);
        assert_eq!(referenced_by("/d.ts"), ["/f.ts"]);
        assert_eq!(referenced_by("/x.d.ts"), ["/a.ts", "/b.ts", "/d.ts", "/e.ts"]);
        assert_eq!(
            referenced_by("/y.d.ts"),
            ["/a.ts", "/b.ts", "/c.ts", "/f.ts", "/x.d.ts", "/z.d.ts"]
        );
        assert_eq!(referenced_by("/z.d.ts"), ["/c.ts"]);
        assert_eq!(referenced_by("/none.ts"), [] as [String; 0]);
    }
}

use std::sync::{Arc, Mutex};

use rustc_hash::FxHashMap;
use tsrs_module::packagejson::cache::*;
use tsrs_module::packagejson::packagejson::Fields;

// tsrs keys the cache by the package.json path (Go: by the package directory).
fn info_cache_path(name: &str) -> String {
    format!("/{name}/package.json")
}

fn new_info_cache_entry(name: &str, exists: bool) -> Arc<InfoCacheEntry> {
    Arc::new(InfoCacheEntry {
        package_directory: format!("/{name}"),
        directory_exists: exists,
        contents: exists.then(|| Arc::new(PackageJson::new(Fields::default(), true))),
    })
}

fn assert_cache_entries(cache: &InfoCache, entries: &[(&str, &Arc<InfoCacheEntry>)]) {
    let mut result = FxHashMap::default();
    cache.range(|key, value| {
        result.insert(key.to_string(), Arc::clone(value));
        true
    });
    assert_eq!(result.len(), entries.len());
    for (name, entry) in entries {
        assert!(Arc::ptr_eq(&result[&info_cache_path(name)], entry));
    }
}

// cache_test.go:35 TestInfoCacheCloneIsolation
#[test]
fn info_cache_clone_isolation() {
    let a = new_info_cache_entry("a", true);
    let missing = new_info_cache_entry("missing", false);
    let b = new_info_cache_entry("b", true);
    let c = new_info_cache_entry("c", true);

    let gen1 = new_info_cache("/", true);
    assert!(Arc::ptr_eq(&gen1.set(&info_cache_path("a"), Arc::clone(&a)), &a));
    assert!(Arc::ptr_eq(&gen1.set(&info_cache_path("missing"), Arc::clone(&missing)), &missing));

    let gen2 = gen1.clone_cache();
    assert!(Arc::ptr_eq(&gen2.set(&info_cache_path("b"), Arc::clone(&b)), &b));
    let gen3 = gen2.clone_cache();
    assert!(Arc::ptr_eq(&gen1.set(&info_cache_path("c"), Arc::clone(&c)), &c));

    assert_cache_entries(&gen1, &[("a", &a), ("missing", &missing), ("c", &c)]);
    assert_cache_entries(&gen2, &[("a", &a), ("missing", &missing), ("b", &b)]);
    assert_cache_entries(&gen3, &[("a", &a), ("missing", &missing), ("b", &b)]);

    assert!(gen2.get(&info_cache_path("c")).is_none());
    assert!(gen1.get(&info_cache_path("b")).is_none());

    // Negative entries are cached like any other entry.
    let got = gen3.get(&info_cache_path("missing"));
    assert!(Arc::ptr_eq(got.as_ref().unwrap(), &missing));
    assert!(!got.exists());
}

// cache_test.go:64 TestInfoCacheFirstWriterWins
#[test]
fn info_cache_first_writer_wins() {
    let first = new_info_cache_entry("a", true);
    let second = new_info_cache_entry("a", false);

    let cache = new_info_cache("/", true);
    assert!(Arc::ptr_eq(&cache.set(&info_cache_path("a"), Arc::clone(&first)), &first));
    assert!(
        Arc::ptr_eq(&cache.set(&info_cache_path("a"), Arc::clone(&second)), &first),
        "overlay entry must win"
    );

    let clone = cache.clone_cache();
    assert!(
        Arc::ptr_eq(&clone.set(&info_cache_path("a"), Arc::clone(&second)), &first),
        "base entry must win"
    );
    assert!(Arc::ptr_eq(&clone.get(&info_cache_path("a")).unwrap(), &first));
}

#[test]
fn retained_entry_outlives_the_cache_without_retaining_other_entries() {
    let cache = new_info_cache("/", true);
    let first = cache.set(&info_cache_path("a"), new_info_cache_entry("a", true));
    let contents = Arc::downgrade(first.contents.as_ref().unwrap());
    let other = cache.set(&info_cache_path("b"), new_info_cache_entry("b", true));
    let other_entry = Arc::downgrade(&other);
    drop(other);

    let snapshot = cache.clone_cache();
    drop(cache);
    assert!(other_entry.upgrade().is_some());
    drop(snapshot);
    assert!(other_entry.upgrade().is_none());
    assert_eq!(first.package_directory, "/a");
    assert!(first.get_contents().unwrap().parseable);
    drop(first);
    assert!(contents.upgrade().is_none());
}

// cache_test.go:80 TestInfoCacheRangeStopsEarly
#[test]
fn info_cache_range_stops_early() {
    let mut cache = new_info_cache("/", true);
    for name in ["a", "b"] {
        cache.set(&info_cache_path(name), new_info_cache_entry(name, true));
    }
    cache = cache.clone_cache();
    for name in ["c", "d"] {
        cache.set(&info_cache_path(name), new_info_cache_entry(name, true));
    }

    for stop_after in 1..=4 {
        let mut visited = 0;
        cache.range(|_, _| {
            visited += 1;
            visited < stop_after
        });
        assert_eq!(visited, stop_after);
    }
}

// cache_test.go:103 TestInfoCacheConcurrentUse
#[test]
fn info_cache_concurrent_use() {
    const WRITERS: usize = 8;
    const KEYS: usize = 200;

    let base = new_info_cache("/", true);
    for i in 0..KEYS / 2 {
        let name = format!("k{i}");
        base.set(&info_cache_path(&name), new_info_cache_entry(&name, true));
    }
    let cache = base.clone_cache();

    let clones: Mutex<Vec<InfoCache>> = Mutex::new(Vec::new());
    let winners: Vec<Vec<Arc<InfoCacheEntry>>> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..WRITERS)
            .map(|w| {
                let cache = &cache;
                let clones = &clones;
                s.spawn(move || {
                    let mut winners = Vec::with_capacity(KEYS);
                    for i in 0..KEYS {
                        let name = format!("k{i}");
                        let path = info_cache_path(&name);
                        let winner = cache.set(&path, new_info_cache_entry(&name, w % 2 == 0));
                        assert!(Arc::ptr_eq(&cache.get(&path).unwrap(), &winner));
                        winners.push(winner);
                        if i % 50 == 0 {
                            clones.lock().unwrap().push(cache.clone_cache());
                        }
                    }
                    winners
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    let final_ = cache.clone_cache();
    for i in 0..KEYS {
        let path = info_cache_path(&format!("k{i}"));
        let winner = final_.get(&path).expect("every key has a winner");
        for (w, writer_winners) in winners.iter().enumerate() {
            assert!(Arc::ptr_eq(&writer_winners[i], &winner), "key {i} writer {w}");
        }
        if i < KEYS / 2 {
            assert!(Arc::ptr_eq(&winner, &base.get(&path).unwrap()));
        }
    }
    // Every snapshot taken during the writes agrees with the final winners.
    for clone in clones.into_inner().unwrap() {
        clone.range(|key, entry| {
            assert!(Arc::ptr_eq(entry, &final_.get(key).unwrap()), "key {key}");
            true
        });
    }
}

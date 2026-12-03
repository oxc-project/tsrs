use std::sync::Mutex;

use rustc_hash::FxHashMap;
use tsrs_core::P;
use tsrs_module::packagejson::cache::*;
use tsrs_module::packagejson::packagejson::Fields;

// tsrs keys the cache by the package.json path (Go: by the package directory).
fn info_cache_path(name: &str) -> String {
    format!("/{name}/package.json")
}

fn new_info_cache_entry(name: &str, exists: bool) -> P<InfoCacheEntry> {
    P::new(InfoCacheEntry {
        package_directory: tsrs_core::alloc_str(&format!("/{name}")),
        directory_exists: exists,
        contents: exists.then(|| P::new(PackageJson::new(Fields::default(), true))),
    })
}

fn info_cache_keys(cache: &InfoCache) -> FxHashMap<String, P<InfoCacheEntry>> {
    let mut result = FxHashMap::default();
    cache.range(|key, value| {
        result.insert(key.to_string(), *value);
        true
    });
    result
}

fn keys_of(entries: &[(&str, P<InfoCacheEntry>)]) -> FxHashMap<String, P<InfoCacheEntry>> {
    entries.iter().map(|(name, entry)| (info_cache_path(name), *entry)).collect()
}

// cache_test.go:35 TestInfoCacheCloneIsolation
#[test]
fn info_cache_clone_isolation() {
    let a = new_info_cache_entry("a", true);
    let missing = new_info_cache_entry("missing", false);
    let b = new_info_cache_entry("b", true);
    let c = new_info_cache_entry("c", true);

    let gen1 = new_info_cache("/", true);
    assert_eq!(gen1.set(&info_cache_path("a"), a), a);
    assert_eq!(gen1.set(&info_cache_path("missing"), missing), missing);

    let gen2 = gen1.clone_cache();
    assert_eq!(gen2.set(&info_cache_path("b"), b), b);
    let gen3 = gen2.clone_cache();
    assert_eq!(gen1.set(&info_cache_path("c"), c), c);

    assert_eq!(info_cache_keys(&gen1), keys_of(&[("a", a), ("missing", missing), ("c", c)]));
    assert_eq!(info_cache_keys(&gen2), keys_of(&[("a", a), ("missing", missing), ("b", b)]));
    assert_eq!(info_cache_keys(&gen3), keys_of(&[("a", a), ("missing", missing), ("b", b)]));

    assert!(gen2.get(&info_cache_path("c")).is_none());
    assert!(gen1.get(&info_cache_path("b")).is_none());

    // Negative entries are cached like any other entry.
    let got = gen3.get(&info_cache_path("missing"));
    assert_eq!(got, Some(missing));
    assert!(!got.exists());
}

// cache_test.go:64 TestInfoCacheFirstWriterWins
#[test]
fn info_cache_first_writer_wins() {
    let first = new_info_cache_entry("a", true);
    let second = new_info_cache_entry("a", false);

    let cache = new_info_cache("/", true);
    assert_eq!(cache.set(&info_cache_path("a"), first), first);
    assert_eq!(cache.set(&info_cache_path("a"), second), first, "overlay entry must win");

    let clone = cache.clone_cache();
    assert_eq!(clone.set(&info_cache_path("a"), second), first, "base entry must win");
    assert_eq!(clone.get(&info_cache_path("a")), Some(first));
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
    let winners: Vec<Vec<P<InfoCacheEntry>>> = std::thread::scope(|s| {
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
                        assert_eq!(cache.get(&path), Some(winner));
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
            assert_eq!(writer_winners[i], winner, "key {i} writer {w}");
        }
        if i < KEYS / 2 {
            assert_eq!(Some(winner), base.get(&path));
        }
    }
    // Every snapshot taken during the writes agrees with the final winners.
    for clone in clones.into_inner().unwrap() {
        clone.range(|key, entry| {
            assert_eq!(Some(*entry), final_.get(key), "key {key}");
            true
        });
    }
}

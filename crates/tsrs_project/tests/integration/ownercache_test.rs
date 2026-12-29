// Port of tsc/internal/project/ownercache_test.go (microsoft/TypeScript#65302), plus tests that are not in Go: races
// on the methods microsoft/TypeScript#65304 added, a release race Go has too, `parse_and_acquire`'s branches, and the
// checks this port adds on what a load returns and which entries it joins.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use tsrs_project::ownercache::{LoadArgs, OwnerCache, new_owner_cache};

const TIMEOUT: Duration = Duration::from_secs(10);

struct NoArgs;

impl LoadArgs for NoArgs {
    type Args<'a> = ();
}

fn new_cache<'db>(
    parse: impl Fn() -> Arc<u32> + Send + Sync + 'static,
) -> OwnerCache<'db, u32, Arc<u32>, NoArgs> {
    new_owner_cache(move |_: &u32, (): &()| parse(), None, None)
}

// The load arguments of the tests that act while a parse runs: `during_parse` runs inside the parse, which returns
// `value`, and the stored value equal to `expired` (if any) counts as expired. An odd and an even value are not
// compatible.
struct Hooked;

struct HookArgs<'a> {
    value: u32,
    during_parse: &'a (dyn Fn() + Sync),
    expired: Option<u32>,
}

impl LoadArgs for Hooked {
    type Args<'a> = HookArgs<'a>;
}

fn new_hooked_cache<'db>() -> OwnerCache<'db, u32, Arc<u32>, Hooked> {
    new_owner_cache(
        |_: &u32, args: &HookArgs<'_>| {
            (args.during_parse)();
            Arc::new(args.value)
        },
        Some(Box::new(|_: &u32, value: &Arc<u32>, args: &HookArgs<'_>| {
            args.expired == Some(**value)
        })),
        Some(Box::new(|stored: &Arc<u32>, parsed: &Arc<u32>| **stored % 2 == **parsed % 2)),
    )
}

fn args(value: u32) -> HookArgs<'static> {
    HookArgs { value, during_parse: &|| {}, expired: None }
}

// ownercache_test.go:17
struct CycleArgs;

struct CycleLoad<'a> {
    owner: u64,
    stack: Vec<&'static str>,
    cache: &'a OwnerCache<'static, &'static str, &'static str, CycleArgs>,
}

impl LoadArgs for CycleArgs {
    type Args<'a> = CycleLoad<'a>;
}

#[test]
fn concurrently_load_keys_that_load_each_other() {
    let started = Barrier::new(2);
    let cache: Arc<OwnerCache<&'static str, &'static str, CycleArgs>> = Arc::new(new_owner_cache(
        move |key: &&'static str, args: &CycleLoad<'_>| {
            if args.stack.is_empty() {
                started.wait();
            }
            let extends = if *key == "a" { "b" } else { "a" };
            let mut stack = args.stack.clone();
            stack.push(key);
            if !stack.contains(&extends) {
                args.cache.load_and_acquire(
                    &extends,
                    args.owner,
                    &CycleLoad { owner: args.owner, stack, cache: args.cache },
                );
            }
            *key
        },
        None,
        None,
    ));

    // Not scoped: on a deadlock the loads never return, and the test must still fail.
    let (done, loads) = mpsc::channel();
    for (i, key) in ["a", "b"].into_iter().enumerate() {
        let done = done.clone();
        let cache = Arc::clone(&cache);
        std::thread::spawn(move || {
            let owner = i as u64 + 1;
            let value = cache.load_and_acquire(
                &key,
                owner,
                &CycleLoad { owner, stack: vec![], cache: &cache },
            );
            done.send((i, value)).unwrap();
        });
    }
    let mut values = [""; 2];
    for _ in 0..2 {
        let (i, value) =
            loads.recv_timeout(TIMEOUT).expect("loads of keys that load each other deadlocked");
        values[i] = value;
    }
    assert_eq!(values, ["a", "b"]);
    assert!(cache.entries.load(&"a").is_some());
    assert!(cache.entries.load(&"b").is_some());
}

// ownercache_test.go:57
#[test]
fn concurrent_loads_keep_first_stored_value() {
    struct ValueArgs;
    impl LoadArgs for ValueArgs {
        type Args<'a> = &'static str;
    }
    let (parsing_tx, parsing) = mpsc::channel::<()>();
    let (release, release_rx) = mpsc::channel::<()>();
    let release_rx = std::sync::Mutex::new(release_rx);
    let cache: Arc<OwnerCache<&'static str, &'static str, ValueArgs>> = Arc::new(new_owner_cache(
        move |_: &&'static str, value: &&'static str| {
            if *value == "slow" {
                parsing_tx.send(()).unwrap();
                release_rx.lock().unwrap().recv().unwrap();
            }
            *value
        },
        None,
        None,
    ));

    let (slow_tx, slow) = mpsc::channel();
    let slow_cache = Arc::clone(&cache);
    std::thread::spawn(move || {
        slow_tx.send(slow_cache.load_and_acquire(&"a", 1, &"slow")).unwrap();
    });
    parsing.recv_timeout(TIMEOUT).expect("the first load never started its parse");
    let (fast_tx, fast) = mpsc::channel();
    let fast_cache = Arc::clone(&cache);
    std::thread::spawn(move || {
        fast_tx.send(fast_cache.load_and_acquire(&"a", 2, &"fast")).unwrap();
    });
    assert_eq!(fast.recv_timeout(TIMEOUT).expect("a load waited for another load's parse"), "fast");
    release.send(()).unwrap();
    assert_eq!(
        slow.recv_timeout(TIMEOUT).expect("the first load never returned after its parse finished"),
        "fast"
    );
    assert_eq!(cache.load_and_acquire(&"a", 3, &"other"), "fast");
}

// One thread cycles an entry through owner 1 while another keeps adding owner 2 with `join` and releasing it. Owner 2
// must keep the entry it joined in the cache until it releases it: an owner added to an entry whose last owner just
// released it belongs to an entry already gone from the cache, and a snapshot holding such an owner panics with
// "OwnerCache.AddOwner: entry not found" when it is cloned. The cycling stops only after CYCLES cycles and JOINS
// joins, so the two loops overlap however the threads are scheduled. Returns the joins that found the entry gone.
fn joins_of_released_entries<'db>(
    join: impl Fn(&OwnerCache<'db, u32, Arc<u32>, NoArgs>) -> bool + Sync,
) -> usize {
    const CYCLES: usize = 100_000;
    const JOINS: usize = 1_000;
    let cache = new_cache(|| Arc::new(0));
    let joined = AtomicUsize::new(0);
    let joined_released_entry = AtomicUsize::new(0);
    let done = AtomicBool::new(false);
    let start = Instant::now();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut cycles = 0;
            while (cycles < CYCLES || joined.load(Ordering::Relaxed) < JOINS)
                && start.elapsed() < 6 * TIMEOUT
            {
                cache.load_and_acquire(&0, 1, &());
                cache.release(&0, 1);
                cycles += 1;
            }
            done.store(true, Ordering::Relaxed);
        });
        scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                if join(&cache) {
                    if cache.entries.load(&0).is_none() {
                        joined_released_entry.fetch_add(1, Ordering::Relaxed);
                    }
                    cache.release(&0, 2);
                    joined.fetch_add(1, Ordering::Relaxed);
                }
            }
        });
    });
    assert!(joined.load(Ordering::Relaxed) > 0, "the entry was never found alive");
    assert!(cache.entries.load(&0).is_none());
    joined_released_entry.load(Ordering::Relaxed)
}

#[test]
fn try_add_owner_to_all_never_joins_an_entry_its_last_owner_released() {
    assert_eq!(
        joins_of_released_entries(|cache| cache.try_add_owner_to_all(&[0], 2)),
        0,
        "try_add_owner_to_all joined an entry after its last owner released it"
    );
}

// The same for load_and_acquire's path that returns a live entry without parsing.
#[test]
fn load_and_acquire_never_joins_an_entry_its_last_owner_released() {
    assert_eq!(
        joins_of_released_entries(|cache| {
            cache.load_and_acquire(&0, 2, &());
            true
        }),
        0,
        "load_and_acquire joined an entry after its last owner released it"
    );
}

// A snapshot whose two configs extend the same config releases it twice, the second time as an owner no longer in the
// set. Such a release can load the entry while its last owner releases it, and lock it only after a new entry is
// stored under the key; it must not delete the new entry, or the snapshot that owns it would panic with
// "OwnerCache.AddOwner: entry not found" when it is cloned. Three threads repeat that release while the main loop
// replaces the entry.
#[test]
fn repeated_release_never_deletes_a_newer_entry() {
    const ROUNDS: usize = 20_000;
    let cache = new_cache(|| Arc::new(0));
    let done = AtomicBool::new(false);
    let deleted_live_entry = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    cache.release(&0, 9);
                }
            });
        }
        for _ in 0..ROUNDS {
            cache.load_and_acquire(&0, 1, &());
            cache.release(&0, 1);
            cache.load_and_acquire(&0, 2, &());
            // Gives a release that waited on the old entry's lock time to reach the key.
            for _ in 0..100 {
                std::hint::spin_loop();
            }
            if cache.entries.load(&0).is_none() {
                deleted_live_entry.fetch_add(1, Ordering::Relaxed);
            }
            cache.release(&0, 2);
        }
        done.store(true, Ordering::Relaxed);
    });
    assert_eq!(
        deleted_live_entry.load(Ordering::Relaxed),
        0,
        "a release of an owner not in the set deleted an entry owned by 2"
    );
    assert!(cache.entries.load(&0).is_none());
}

// Snapshots that hit the same stale entry at once each parse it again without the entry's lock; the first to store
// its result wins, and the others return that stored value instead of their own, with every snapshot an owner.
#[test]
fn concurrent_reparses_of_a_stale_entry_share_the_first_stored_value() {
    const SNAPSHOTS: u64 = 8;
    let cache = new_cache(|| {
        std::thread::yield_now();
        Arc::new(1)
    });
    let stale = cache.load_and_acquire(&0, 0, &());
    let barrier = Barrier::new(SNAPSHOTS as usize);
    let results: Vec<Arc<u32>> = std::thread::scope(|scope| {
        let threads: Vec<_> = (1..=SNAPSHOTS)
            .map(|owner| {
                let (cache, barrier, stale) = (&cache, &barrier, &stale);
                scope.spawn(move || {
                    barrier.wait();
                    cache.parse_and_acquire(&0, owner, &(), stale)
                })
            })
            .collect();
        threads.into_iter().map(|thread| thread.join().unwrap()).collect()
    });
    assert!(!Arc::ptr_eq(&results[0], &stale), "the stale value was kept");
    assert!(results.iter().all(|result| Arc::ptr_eq(result, &results[0])));
    for owner in 0..=SNAPSHOTS {
        assert!(cache.entries.load(&0).is_some(), "the entry lost an owner before {owner}");
        cache.release(&0, owner);
    }
    assert!(cache.entries.load(&0).is_none());
}

// The stale entry's last owner releases it while the reparse runs, so the reparse stores a new entry with its own
// value and only its own owner.
#[test]
fn reparse_stores_a_new_entry_when_the_stale_one_was_released() {
    let cache = new_hooked_cache();
    let stale = cache.load_and_acquire(&0, 0, &args(1));
    let reparsed = cache.parse_and_acquire(
        &0,
        1,
        &HookArgs { value: 2, during_parse: &|| cache.release(&0, 0), expired: None },
        &stale,
    );
    assert_eq!(*reparsed, 2);
    assert!(Arc::ptr_eq(&cache.load_and_acquire(&0, 2, &args(3)), &reparsed));
    cache.release(&0, 2);
    cache.release(&0, 1);
    assert!(cache.entries.load(&0).is_none(), "the new entry kept the released owner");
}

// Another load replaces the stale value while the reparse runs. The reparse keeps that value and returns it unless it
// has expired or is not compatible with the reparsed one; it returns its own value then, and stores it only if the
// stored one expired.
#[test]
fn reparse_keeps_a_newer_value_unless_it_expired_or_is_not_compatible() {
    for (expired, parsed, returned, kept) in [(false, 4, 2, 2), (true, 4, 4, 4), (false, 3, 3, 2)] {
        let cache = new_hooked_cache();
        let stale = cache.load_and_acquire(&0, 0, &args(1));
        let replace = || {
            cache.parse_and_acquire(&0, 2, &args(2), &stale);
        };
        let reparsed = cache.parse_and_acquire(
            &0,
            1,
            &HookArgs { value: parsed, during_parse: &replace, expired: expired.then_some(2) },
            &stale,
        );
        assert_eq!(*reparsed, returned, "expired: {expired}, parsed: {parsed}");
        let stored = cache.load_and_acquire(&0, 3, &args(5));
        assert_eq!(*stored, kept, "expired: {expired}, parsed: {parsed}");
        assert_eq!(Arc::ptr_eq(&stored, &reparsed), kept == returned);
        for owner in 0..=3 {
            assert!(cache.entries.load(&0).is_some(), "the entry lost an owner before {owner}");
            cache.release(&0, owner);
        }
        assert!(cache.entries.load(&0).is_none());
    }
}

// The same for `load_and_acquire`: another load stores a value while this one parses, and this one returns that value
// only if it is compatible with its own. The first value stored stays in the cache.
#[test]
fn load_returns_a_value_stored_while_it_parsed_only_if_compatible() {
    for (parsed, returned) in [(4, 2), (3, 3)] {
        let cache = new_hooked_cache();
        let store = || {
            cache.load_and_acquire(&0, 2, &args(2));
        };
        let loaded = cache.load_and_acquire(
            &0,
            1,
            &HookArgs { value: parsed, during_parse: &store, expired: None },
        );
        assert_eq!(*loaded, returned, "parsed: {parsed}");
        assert_eq!(*cache.load_and_acquire(&0, 3, &args(5)), 2, "parsed: {parsed}");
        for owner in 1..=3 {
            assert!(cache.entries.load(&0).is_some(), "the entry lost an owner before {owner}");
            cache.release(&0, owner);
        }
        assert!(cache.entries.load(&0).is_none());
    }
}

// A snapshot that finds one config of a cached chain with no live entry parses the chain again, and that parse can
// list other configs, so it must not have joined the live ones.
#[test]
fn try_add_owner_to_all_joins_none_unless_all_are_live() {
    let cache = Arc::new(new_cache(|| Arc::new(0)));
    cache.load_and_acquire(&1, 1, &());
    cache.load_and_acquire(&2, 1, &());
    cache.load_and_acquire(&3, 1, &());
    cache.release(&3, 1);
    assert!(!cache.try_add_owner_to_all(&[1, 2, 3], 2));
    // Two names of one config (a case-insensitive file system) give the same key twice. Not scoped: if the second
    // lock of the same entry waits on the first, the call never returns, and the test must still fail.
    let (done, joined) = mpsc::channel();
    let joining = Arc::clone(&cache);
    std::thread::spawn(move || done.send(joining.try_add_owner_to_all(&[2, 1, 2], 3)).unwrap());
    assert!(joined.recv_timeout(TIMEOUT).expect("joining a key listed twice deadlocked"));
    cache.release(&1, 1);
    cache.release(&2, 1);
    assert!(cache.entries.load(&1).is_some(), "entry 1 lost owner 3");
    assert!(cache.entries.load(&2).is_some(), "entry 2 lost owner 3");
    cache.release(&1, 3);
    cache.release(&2, 3);
    assert_eq!(cache.entries.size(), 0, "the call that returned false joined an entry");
}

// Two threads join the same two entries, listed in opposite orders, while a third keeps adding and dropping an owner
// of each so their locks are often held. Neither join may wait on a lock the other holds.
#[test]
fn try_add_owner_to_all_never_deadlocks() {
    const JOINS: u64 = 200_000;
    let cache = Arc::new(new_cache(|| Arc::new(0)));
    cache.load_and_acquire(&1, 0, &());
    cache.load_and_acquire(&2, 0, &());
    // Not scoped: on a deadlock the joins never return, and the test must still fail.
    let (done, joins) = mpsc::channel();
    for (thread, order) in [[1, 2], [2, 1], [1, 2]].into_iter().enumerate() {
        let done = done.clone();
        let cache = Arc::clone(&cache);
        std::thread::spawn(move || {
            let owner = thread as u64 + 1;
            for _ in 0..JOINS {
                if thread == 2 {
                    cache.load_and_acquire(&order[0], owner, &());
                    cache.release(&order[0], owner);
                } else {
                    assert!(cache.try_add_owner_to_all(&order, owner));
                }
            }
            done.send(()).unwrap();
        });
    }
    for _ in 0..3 {
        joins
            .recv_timeout(6 * TIMEOUT)
            .expect("joins of the same entries in opposite orders deadlocked");
    }
}

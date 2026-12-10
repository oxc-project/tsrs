// Not a Go test: races on the two OwnerCache methods microsoft/TypeScript#65304 added, which its review asked to test
// beyond the sequential regression cases.

use std::sync::{Arc, Barrier};

use tsrs_project::ownercache::{LoadArgs, OwnerCache, new_owner_cache};

struct NoArgs;

impl LoadArgs for NoArgs {
    type Args<'a> = ();
}

fn new_cache(
    parse: impl Fn() -> Arc<u32> + Send + Sync + 'static,
) -> OwnerCache<u32, Arc<u32>, NoArgs> {
    new_owner_cache(move |_: &u32, (): &()| parse(), None)
}

// A snapshot that joins a cached config's chain with try_add_owner keeps that config alive until it releases it. An
// owner added to an entry whose last owner is releasing it would belong to an entry already gone from the cache, and
// the snapshot's clone would then panic with "OwnerCache.AddOwner: entry not found".
#[test]
fn try_add_owner_never_joins_an_entry_its_last_owner_released() {
    let cache = new_cache(|| Arc::new(0));
    let barrier = Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            barrier.wait();
            for _ in 0..100_000 {
                cache.load_and_acquire(&0, 1, &());
                cache.release(&0, 1);
            }
        });
        scope.spawn(|| {
            barrier.wait();
            let mut joined = 0;
            for _ in 0..100_000 {
                if cache.try_add_owner(&0, 2) {
                    joined += 1;
                    assert!(
                        cache.entries.load(&0).is_some(),
                        "try_add_owner joined an entry after its last owner released it"
                    );
                    cache.release(&0, 2);
                }
            }
            assert!(joined > 0, "try_add_owner never found the entry alive");
        });
    });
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

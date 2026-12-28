use std::hash::Hash;
use std::sync::{Arc, Mutex};

use tsrs_core::collections::SyncMap;

struct RefCountCacheEntry<V, G> {
    mu: Mutex<RefCountCacheEntryState<V, G>>,
}

// Cloning a cache entry during a racing revival also retains its registration.
struct CachedParse<V, G> {
    value: V,
    registration: G,
    // Only populated if a racing revival replaces an already acquired parse.
    _replaced: Option<Box<CachedParse<V, G>>>,
}

struct RefCountCacheEntryState<V, G> {
    parsed: Option<CachedParse<V, G>>,
    ref_count: usize,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RefCountCacheOptions {
    // DisableDeletion prevents entries from being removed from the cache.
    // Used for testing.
    pub disable_deletion: bool,
}

pub struct RefCountCache<'db, K: Hash + Eq, V, AcquireArgs, G = ()> {
    options: RefCountCacheOptions,
    entries: SyncMap<K, Arc<RefCountCacheEntry<V, G>>>,

    parse: Box<dyn Fn(&K, AcquireArgs) -> (V, G) + Send + Sync + 'db>,
}

// refcountcache.go:28
pub(crate) fn new_ref_count_cache<'db, K: Hash + Eq, V, AcquireArgs, G>(
    options: RefCountCacheOptions,
    parse: impl Fn(&K, AcquireArgs) -> (V, G) + Send + Sync + 'db,
) -> RefCountCache<'db, K, V, AcquireArgs, G> {
    RefCountCache { options, entries: SyncMap::default(), parse: Box::new(parse) }
}

impl<K: Hash + Eq + Clone, V: Clone, AcquireArgs, G: Clone>
    RefCountCache<'_, K, V, AcquireArgs, G>
{
    // refcountcache.go:44
    // Acquire retrieves or creates a cache entry for the given identity and hash.
    // If an entry exists with matching identity and hash, its refcount is incremented
    // and the cached value is returned. Otherwise, parse() is called to create the
    // value, which is stored and returned with refcount 1.
    //
    // The caller is responsible for calling Deref when done with the value.
    pub(crate) fn acquire(&self, identity: &K, acquire_args: AcquireArgs) -> V {
        self.load_or_store_new_locked_entry(identity, |entry, loaded| {
            if !loaded {
                // New entry - parse the value
                let (value, registration) = (self.parse)(identity, acquire_args);
                entry.parsed =
                    Some(CachedParse { value: value.clone(), registration, _replaced: None });
                return value;
            }
            entry.parsed.as_ref().unwrap().value.clone()
        })
    }

    // refcountcache.go:55
    pub fn has(&self, identity: &K) -> bool {
        self.entries.load(identity).is_some()
    }

    // refcountcache.go:64
    // AcquireExisting retrieves an existing entry and increments its reference count.
    // It returns false without producing a value when no live entry exists.
    //
    // The caller is responsible for calling Deref when a value is returned.
    pub(crate) fn acquire_existing(&self, identity: &K) -> Option<V> {
        let entry = self.entries.load(identity)?;
        let mut st = entry.mu.lock().unwrap();
        if st.ref_count == 0 && !self.options.disable_deletion {
            return None;
        }
        let value = st.parsed.as_ref()?.value.clone();
        st.ref_count += 1;
        Some(value)
    }

    // refcountcache.go:86
    // AcquireOrError retrieves an existing entry (incrementing its refcount) or produces a new one via
    // produce. If produce returns an error, no entry is stored and the error is returned, so callers can
    // cache only successful results. produce runs while holding the new entry's lock, so concurrent
    // acquisitions of the same identity that miss serialize on it.
    //
    // The caller is responsible for calling Deref when a value is returned without error.
    pub(crate) fn acquire_or_error<E>(
        &self,
        identity: &K,
        produce: impl FnOnce() -> Result<(V, G), E>,
    ) -> Result<V, E> {
        self.load_or_store_new_locked_entry(identity, |entry, loaded| {
            if loaded {
                return Ok(entry.parsed.as_ref().unwrap().value.clone());
            }
            match produce() {
                Err(err) => {
                    // Undo the speculative entry so failures are not cached.
                    entry.ref_count = 0;
                    self.entries.delete(identity);
                    Err(err)
                }
                Ok((value, registration)) => {
                    entry.parsed =
                        Some(CachedParse { value: value.clone(), registration, _replaced: None });
                    Ok(value)
                }
            }
        })
    }

    // refcountcache.go:105
    // Ref increments the reference count for an existing entry.
    // Panics if the entry does not exist.
    pub(crate) fn ref_(&self, identity: &K) {
        let Some(entry) = self.entries.load(identity) else {
            panic!("cache entry not found");
        };
        let mut st = entry.mu.lock().unwrap();
        if st.ref_count == 0 && !self.options.disable_deletion {
            // As in Go, a racing Ref restores the version it read. A concurrent
            // acquisition may already use a replacement tree, so retain that
            // version through the final Deref of the shared key as well.
            let parsed = st.parsed.as_ref().expect("cannot revive a failed parse");
            self.load_or_store_new_locked_entry(identity, |new_entry, _| {
                new_entry.parsed = Some(CachedParse {
                    value: parsed.value.clone(),
                    registration: parsed.registration.clone(),
                    _replaced: new_entry.parsed.take().map(Box::new),
                });
            });
            return;
        }
        st.ref_count += 1;
    }

    // refcountcache.go:125
    // Deref decrements the reference count for an entry.
    // When the refcount reaches zero, the entry is removed from the cache
    // (unless DisableDeletion is set).
    pub(crate) fn deref(&self, identity: &K) {
        let Some(entry) = self.entries.load(identity) else {
            return;
        };
        let mut st = entry.mu.lock().unwrap();
        st.ref_count = st.ref_count.saturating_sub(1);
        if st.ref_count == 0 && !self.options.disable_deletion {
            self.entries.delete(identity);
        }
    }

    // refcountcache.go:141
    // loadOrStoreNewLockedEntry loads an existing entry or creates a new one.
    // The returned entry's mutex is locked and its refCount is incremented
    // (or initialized to 1 in the case of a new entry).
    //
    // Go returns the entry locked and the caller unlocks it with `defer`; here the caller's code runs as `f`
    // while the lock is held.
    fn load_or_store_new_locked_entry<R>(
        &self,
        key: &K,
        f: impl FnOnce(&mut RefCountCacheEntryState<V, G>, bool) -> R,
    ) -> R {
        loop {
            let entry = Arc::new(RefCountCacheEntry {
                mu: Mutex::new(RefCountCacheEntryState { parsed: None, ref_count: 1 }),
            });
            let mut guard = entry.mu.lock().unwrap();
            let (existing, loaded) = self.entries.load_or_store(key.clone(), Arc::clone(&entry));
            if loaded {
                drop(guard);
                let mut existing_guard = existing.mu.lock().unwrap();
                if existing_guard.parsed.is_none()
                    || (existing_guard.ref_count == 0 && !self.options.disable_deletion)
                {
                    // Existing entry was deleted while we were acquiring the lock
                    continue;
                }
                existing_guard.ref_count += 1;
                return f(&mut existing_guard, true);
            }
            // A panic during parsing must not leave a poisoned, empty cache
            // entry behind. Unlock before resuming so blocked readers can retry.
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&mut guard, false))) {
                Ok(result) => return result,
                Err(payload) => {
                    guard.ref_count = 0;
                    self.entries.delete(key);
                    drop(guard);
                    std::panic::resume_unwind(payload);
                }
            }
        }
    }

    #[expect(clippy::len_without_is_empty, reason = "Public for the integration tests.")]
    pub fn len(&self) -> usize {
        self.entries.size()
    }
}

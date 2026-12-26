use std::hash::Hash;
use std::sync::{Arc, Mutex};

use rustc_hash::FxHashSet;
use tsrs_core::collections::SyncMap;

pub struct OwnerCacheEntry<V> {
    mu: Mutex<OwnerCacheEntryState<V>>,
}

struct OwnerCacheEntryState<V> {
    value: Option<V>,
    owners: FxHashSet<u64>,
}

// OwnerCache is like RefCountCache, but each entry tracks the set of its
// owners instead of a count. We use this to associate extended config cache
// entries with each snapshot that contains them, since the same config can
// be Acquired multiple times during config parsing while only appearing once in
// the ParsedCommandLine's list of extended files. When updating this code, check
// if the same changes should be made to RefCountCache as well.
// The loader arguments as a family over the lifetime of what they borrow: the extended config loaders borrow the
// parse host and cache for one `load_and_acquire` call, so the cache stores `for<'a>` loaders instead of fixing one
// argument lifetime (issue #646).
pub trait LoadArgs {
    type Args<'a>;
}

pub struct OwnerCache<K: Hash + Eq, V, A: LoadArgs> {
    pub entries: SyncMap<K, Arc<OwnerCacheEntry<V>>>,

    is_expired: Option<Box<dyn for<'a> Fn(&K, &V, &A::Args<'a>) -> bool + Send + Sync>>,
    is_compatible: Option<Box<dyn Fn(&V, &V) -> bool + Send + Sync>>,
    parse: Box<dyn for<'a> Fn(&K, &A::Args<'a>) -> V + Send + Sync>,
}

// ownercache.go:28
// Not in Go: `is_compatible(stored, parsed)` says whether a load that parsed `parsed` may return `stored`, a live,
// unexpired value another load stored while it parsed. Without it, any such value is returned.
pub fn new_owner_cache<K: Hash + Eq, V, A: LoadArgs>(
    parse: impl for<'a> Fn(&K, &A::Args<'a>) -> V + Send + Sync + 'static,
    is_expired: Option<Box<dyn for<'a> Fn(&K, &V, &A::Args<'a>) -> bool + Send + Sync>>,
    is_compatible: Option<Box<dyn Fn(&V, &V) -> bool + Send + Sync>>,
) -> OwnerCache<K, V, A> {
    OwnerCache { entries: SyncMap::default(), is_expired, is_compatible, parse: Box::new(parse) }
}

impl<K: Hash + Eq + Clone, V: Clone, A: LoadArgs> OwnerCache<K, V, A> {
    // ownercache.go:38 (microsoft/TypeScript#65302)
    // A live, unexpired entry is returned under its lock. Otherwise the value is parsed with no lock held, since an
    // extended config's parse loads the configs it extends and two parses that enter a circular `extends` chain at
    // different configs would each hold one entry's lock and wait for the other's. Concurrent loads may then each
    // parse; the first value stored wins, and a load returns its own value instead when `is_compatible` rejects the
    // stored one.
    pub fn load_and_acquire(&self, identity: &K, owner: u64, load_args: &A::Args<'_>) -> V {
        if let Some(entry) = self.entries.load(identity) {
            let mut st = entry.mu.lock().unwrap();
            if !st.owners.is_empty()
                && !self.expired(identity, st.value.as_ref().unwrap(), load_args)
            {
                st.owners.insert(owner);
                return st.value.clone().unwrap();
            }
        }
        let value = (self.parse)(identity, load_args);
        self.load_or_store_locked_entry(identity, |entry, loaded| {
            entry.owners.insert(owner);
            if loaded && !self.expired(identity, entry.value.as_ref().unwrap(), load_args) {
                return self.stored_or_parsed(entry.value.as_ref().unwrap(), value);
            }
            entry.value = Some(value);
            entry.value.clone().unwrap()
        })
    }

    fn expired(&self, identity: &K, value: &V, load_args: &A::Args<'_>) -> bool {
        self.is_expired.as_ref().is_some_and(|is_expired| is_expired(identity, value, load_args))
    }

    fn stored_or_parsed(&self, stored: &V, parsed: V) -> V {
        if self.is_compatible.as_ref().is_none_or(|is_compatible| is_compatible(stored, &parsed)) {
            stored.clone()
        } else {
            parsed
        }
    }

    // ownercache.go:60
    // AddOwner adds an owner to an existing live entry. The entry must exist
    // and have at least one current owner; callers must ensure the entry is
    // kept alive (e.g. via snapshot ref counting).
    pub(crate) fn add_owner(&self, identity: &K, owner: u64) {
        let Some(entry) = self.entries.load(identity) else {
            panic!("OwnerCache.AddOwner: entry not found");
        };
        let mut st = entry.mu.lock().unwrap();
        assert!(!st.owners.is_empty(), "OwnerCache.AddOwner: entry has no owners");
        st.owners.insert(owner);
    }

    // ownercache.go:73 (microsoft/TypeScript#65304)
    // Go's TryAddOwner adds an owner to one live entry like AddOwner, but returns false instead of panicking when the
    // entry was never stored or its last owner released it. A caller that adds itself to a cached value's configs one
    // at a time and then reparses because one has no live entry stays an owner of those it already joined, even
    // when the reparse no longer lists them, and never releases them. This adds the owner to every entry or, when
    // one is not live, to none.
    pub fn try_add_owner_to_all(&self, identities: &[K], owner: u64) -> bool {
        let mut entries = Vec::with_capacity(identities.len());
        for identity in identities {
            let Some(entry) = self.entries.load(identity) else {
                return false;
            };
            entries.push(entry);
        }
        // Nothing else holds two entry locks at once; taking them in address order keeps two of these calls from
        // each holding a lock the other waits for.
        entries.sort_unstable_by_key(|entry| Arc::as_ptr(entry).addr());
        entries.dedup_by(|a, b| Arc::ptr_eq(a, b));
        let mut locked: Vec<_> = entries.iter().map(|entry| entry.mu.lock().unwrap()).collect();
        if locked.iter().any(|st| st.owners.is_empty()) {
            return false;
        }
        for st in &mut locked {
            st.owners.insert(owner);
        }
        true
    }

    // ownercache.go:78
    // Go deletes the key whenever the set is empty after the removal. A snapshot releases a config once for each of
    // its configs that extends it, so a repeated release can load an entry that still has another owner, wait on its
    // lock while that owner releases it and a new entry is stored under the key, and then delete the new entry. Only
    // the call that removes the last owner deletes the key, which then still holds this entry.
    pub fn release(&self, identity: &K, owner: u64) {
        let Some(entry) = self.entries.load(identity) else {
            return;
        };
        let mut st = entry.mu.lock().unwrap();
        if st.owners.remove(&owner) && st.owners.is_empty() {
            self.entries.delete(identity);
        }
    }

    // Not in Go, where building a snapshot does not unwind: releases every entry `owner` owns, for a snapshot whose
    // build unwound (`Snapshot::clone_snapshot`) after its config parses made it an owner, and that no snapshot will
    // release. Parses run with no entry lock held, and nothing that runs under one allocates in the arena, so running
    // out of the compressed-pointer range (`tsrs --api`) leaves the entries' values and locks intact.
    pub(crate) fn release_owner(&self, owner: u64) {
        for identity in self.entries.keys() {
            self.release(&identity, owner);
        }
    }

    // ownercache.go:91
    // Go returns the entry locked and the caller unlocks it with `defer`; here the caller's code runs as `f`
    // while the lock is held.
    fn load_or_store_locked_entry<R>(
        &self,
        key: &K,
        f: impl FnOnce(&mut OwnerCacheEntryState<V>, bool) -> R,
    ) -> R {
        loop {
            let entry = Arc::new(OwnerCacheEntry {
                mu: Mutex::new(OwnerCacheEntryState { value: None, owners: FxHashSet::default() }),
            });
            let mut guard = entry.mu.lock().unwrap();
            let (existing, loaded) = self.entries.load_or_store(key.clone(), Arc::clone(&entry));
            if loaded {
                drop(guard);
                let mut existing_guard = existing.mu.lock().unwrap();
                if existing_guard.owners.is_empty() {
                    continue;
                }
                return f(&mut existing_guard, true);
            }
            return f(&mut guard, false);
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.size()
    }
}

// Go needs `V comparable` for `ParseAndAcquire`'s `entry.value == stale`, a pointer comparison; the Rust cache stores
// `Arc`s, so the comparison is `Arc::ptr_eq`.
impl<K: Hash + Eq + Clone, T, A: LoadArgs> OwnerCache<K, Arc<T>, A> {
    // ownercache.go:87 (microsoft/TypeScript#65304)
    // ParseAndAcquire parses the entry again without holding its lock and
    // stores the result with `owner` as an owner, unless another load stored a
    // live, unexpired value other than `stale` while it parsed; it returns the
    // stored value. Not in Go: like `load_and_acquire`, it returns its own value
    // when `is_compatible` rejects the stored one.
    pub fn parse_and_acquire(
        &self,
        identity: &K,
        owner: u64,
        load_args: &A::Args<'_>,
        stale: &Arc<T>,
    ) -> Arc<T> {
        let value = (self.parse)(identity, load_args);
        self.load_or_store_locked_entry(identity, |entry, loaded| {
            entry.owners.insert(owner);
            if loaded {
                let stored = entry.value.as_ref().unwrap();
                if !Arc::ptr_eq(stored, stale) && !self.expired(identity, stored, load_args) {
                    return self.stored_or_parsed(stored, value);
                }
            }
            entry.value = Some(value);
            entry.value.clone().unwrap()
        })
    }
}

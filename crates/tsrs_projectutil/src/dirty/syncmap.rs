use std::cell::{Cell, RefCell};
use std::hash::Hash;
use std::num::NonZero;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};

use rustc_hash::{FxHashMap, FxHashSet};
use tsrs_core::collections::SyncMap as LockedMap;

use super::entry::EntryState;
use super::interfaces::{Cloneable, Shared, Value};
use super::map::SharedMap;

struct LockedEntry<'a, K: Hash + Eq, T> {
    e: &'a Arc<SyncMapEntry<K, T>>,
    st: RefCell<&'a mut SyncEntryState<K, T>>,
}

impl<K: Hash + Eq + Clone + Send + Sync, T: Cloneable + Clone> Value<T> for LockedEntry<'_, K, T> {
    // syncmap.go:14
    fn value(&self) -> Option<Shared<T>> {
        self.st.borrow().e.value()
    }

    // syncmap.go:18
    fn original(&self) -> Option<Shared<T>> {
        self.st.borrow().e.original()
    }

    // syncmap.go:22
    fn dirty(&self) -> bool {
        self.st.borrow().e.dirty
    }

    // syncmap.go:26
    fn change(&self, apply: &mut dyn FnMut(&mut T)) {
        self.e.change_locked(&mut self.st.borrow_mut(), apply);
    }

    // syncmap.go:30
    fn change_if(&self, cond: &mut dyn FnMut(&T) -> bool, apply: &mut dyn FnMut(&mut T)) -> bool {
        let value = self.st.borrow().e.value();
        if let Some(value) = value
            && cond(&value)
        {
            drop(value);
            self.e.change_locked(&mut self.st.borrow_mut(), apply);
            return true;
        }
        false
    }

    // syncmap.go:38
    fn delete(&self) {
        self.e.delete_locked(&mut self.st.borrow_mut());
    }

    // syncmap.go:42
    fn locked(&self, f: &mut dyn FnMut(&dyn Value<T>)) {
        f(self);
    }
}

pub struct SyncMapEntry<K: Hash + Eq, T> {
    m: Weak<SyncMapInner<K, T>>,
    key: K,
    mu: Mutex<SyncEntryState<K, T>>,
}

struct SyncEntryState<K: Hash + Eq, T> {
    e: EntryState<T>,
    // proxyFor is set when this entry loses a race to become the dirty entry
    // for a value. Since two goroutines hold a reference to two entries that
    // may try to mutate the same underlying value, all mutations are routed
    // through the one that actually exists in the dirty map.
    proxy_for: Option<Arc<SyncMapEntry<K, T>>>,
}

impl<K: Hash + Eq + Clone + Send + Sync, T: Cloneable + Clone> SyncMapEntry<K, T> {
    pub fn key(&self) -> K {
        self.key.clone()
    }

    pub fn proxy_for(&self) -> Option<Arc<SyncMapEntry<K, T>>> {
        self.mu.lock().unwrap().proxy_for.clone()
    }

    // syncmap.go:57
    pub fn value(self: &Arc<Self>) -> Option<Shared<T>> {
        let st = self.mu.lock().unwrap();
        if let Some(proxy_for) = &st.proxy_for {
            return proxy_for.value();
        }
        st.e.value()
    }

    fn original(&self) -> Option<Shared<T>> {
        self.mu.lock().unwrap().e.original()
    }

    // syncmap.go:74
    fn dirty(self: &Arc<Self>) -> bool {
        let st = self.mu.lock().unwrap();
        if let Some(proxy_for) = &st.proxy_for {
            return proxy_for.dirty();
        }
        st.e.dirty
    }

    // syncmap.go:83
    pub fn locked(self: &Arc<Self>, f: &mut dyn FnMut(&dyn Value<T>)) {
        let mut st = self.mu.lock().unwrap();
        if let Some(proxy_for) = st.proxy_for.clone() {
            proxy_for.locked(f);
            return;
        }
        f(&LockedEntry { e: self, st: RefCell::new(&mut st) });
    }

    // syncmap.go:93
    pub fn change(self: &Arc<Self>, apply: impl FnOnce(&mut T)) {
        let mut apply = Some(apply);
        self.change_dyn(&mut |v| (apply.take().unwrap())(v));
    }

    fn change_dyn(self: &Arc<Self>, apply: &mut dyn FnMut(&mut T)) {
        let mut st = self.mu.lock().unwrap();
        if let Some(proxy_for) = st.proxy_for.clone() {
            proxy_for.change_dyn(apply);
            return;
        }
        self.change_locked(&mut st, apply);
    }

    // syncmap.go:103
    fn change_locked(
        self: &Arc<Self>,
        st: &mut SyncEntryState<K, T>,
        apply: &mut dyn FnMut(&mut T),
    ) {
        if st.e.dirty {
            apply(Shared::make_mut(st.e.value.as_mut().unwrap()));
            return;
        }

        let m = self.m.upgrade().expect("dirty.SyncMap dropped while an entry is in use");
        let (entry, loaded) = m.dirty.load_or_store(self.key.clone(), Arc::clone(self));
        if loaded {
            let mut es = entry.mu.lock().unwrap();
            if !es.e.dirty {
                es.e.value = Some(es.e.value.as_ref().unwrap().clone_shared());
                es.e.dirty = true;
            }
            // Go also copies `entry.value` into this entry; every access is routed through proxyFor, so the copy
            // is not kept (it would only force copy-on-write on later changes).
            st.proxy_for = Some(Arc::clone(&entry));
            st.e.dirty = true;
            st.e.delete = es.e.delete;
            apply(Shared::make_mut(es.e.value.as_mut().unwrap()));
            return;
        }
        st.e.value = Some(st.e.value.as_ref().unwrap().clone_shared());
        st.e.dirty = true;
        apply(Shared::make_mut(st.e.value.as_mut().unwrap()));
    }

    // syncmap.go:127
    pub fn change_if(
        self: &Arc<Self>,
        cond: impl FnOnce(&T) -> bool,
        apply: impl FnOnce(&mut T),
    ) -> bool {
        let mut cond = Some(cond);
        let mut apply = Some(apply);
        self.change_if_dyn(&mut |v| (cond.take().unwrap())(v), &mut |v| {
            (apply.take().unwrap())(v);
        })
    }

    fn change_if_dyn(
        self: &Arc<Self>,
        cond: &mut dyn FnMut(&T) -> bool,
        apply: &mut dyn FnMut(&mut T),
    ) -> bool {
        let mut st = self.mu.lock().unwrap();
        if let Some(proxy_for) = st.proxy_for.clone() {
            return proxy_for.change_if_dyn(cond, apply);
        }

        let value = st.e.value.clone();
        if let Some(value) = value
            && cond(&value)
        {
            drop(value);
            self.change_locked(&mut st, apply);
            return true;
        }
        false
    }

    // syncmap.go:141
    pub fn delete(self: &Arc<Self>) {
        let mut st = self.mu.lock().unwrap();
        if let Some(proxy_for) = st.proxy_for.clone() {
            proxy_for.delete();
            return;
        }

        if st.e.dirty {
            st.e.delete = true;
            return;
        }
        let m = self.m.upgrade().expect("dirty.SyncMap dropped while an entry is in use");
        let (entry, loaded) = m.dirty.load_or_store(self.key.clone(), Arc::clone(self));
        if loaded {
            let _es = entry.mu.lock().unwrap();
            st.e.delete = true;
        } else {
            st.e.delete = true;
        }
    }

    // syncmap.go:163
    fn delete_locked(self: &Arc<Self>, st: &mut SyncEntryState<K, T>) {
        if st.e.dirty {
            st.e.delete = true;
            return;
        }
        let m = self.m.upgrade().expect("dirty.SyncMap dropped while an entry is in use");
        let (entry, loaded) = m.dirty.load_or_store(self.key.clone(), Arc::clone(self));
        if loaded {
            let mut es = entry.mu.lock().unwrap();
            st.proxy_for = Some(Arc::clone(&entry));
            st.e.value.clone_from(&es.e.value);
            st.e.delete = true;
            st.e.dirty = es.e.dirty;
            es.e.delete = true;
            return;
        }
        st.e.delete = true;
    }

    // syncmap.go:180
    pub fn delete_if(self: &Arc<Self>, cond: impl FnOnce(&T) -> bool) {
        let mut cond = Some(cond);
        self.delete_if_dyn(&mut |v| (cond.take().unwrap())(v));
    }

    fn delete_if_dyn(self: &Arc<Self>, cond: &mut dyn FnMut(&T) -> bool) {
        let mut st = self.mu.lock().unwrap();
        if let Some(proxy_for) = st.proxy_for.clone() {
            proxy_for.delete_if_dyn(cond);
            return;
        }
        let value = st.e.value.clone();
        if let Some(value) = value
            && cond(&value)
        {
            drop(value);
            self.delete_locked(&mut st);
        }
    }
}

// Go passes `*SyncMapEntry` where a `Value[V]` is expected.
impl<K: Hash + Eq + Clone + Send + Sync, T: Cloneable + Clone> Value<T>
    for Arc<SyncMapEntry<K, T>>
{
    fn value(&self) -> Option<Shared<T>> {
        SyncMapEntry::value(self)
    }

    fn original(&self) -> Option<Shared<T>> {
        SyncMapEntry::original(self)
    }

    fn dirty(&self) -> bool {
        SyncMapEntry::dirty(self)
    }

    fn change(&self, apply: &mut dyn FnMut(&mut T)) {
        self.change_dyn(apply);
    }

    fn change_if(&self, cond: &mut dyn FnMut(&T) -> bool, apply: &mut dyn FnMut(&mut T)) -> bool {
        self.change_if_dyn(cond, apply)
    }

    fn delete(&self) {
        SyncMapEntry::delete(self);
    }

    fn locked(&self, f: &mut dyn FnMut(&dyn Value<T>)) {
        SyncMapEntry::locked(self, f);
    }
}

pub struct SyncMap<K: Hash + Eq, T> {
    inner: Arc<SyncMapInner<K, T>>,
}

struct SyncMapInner<K: Hash + Eq, T> {
    // `None` for an empty base, which needs no lock to read and holds nothing to release.
    base: Option<ReleasableBase<K, T>>,
    dirty: LockedMap<K, Arc<SyncMapEntry<K, T>>>,
}

// The base map, which `SyncMap::release` drops while the map itself stays referenced: a snapshot's file-system
// builder outlives its build in the compiler hosts frozen with it, and would otherwise keep the previous snapshot's
// files. Every program-building thread reads the base on each lookup, so one lock around it would have them all
// write the same reader count; each thread slot holds its own `Arc` of the base behind its own lock instead.
struct ReleasableBase<K, T> {
    slots: Box<[BaseSlot<K, T>]>,
}

// 128 bytes: one cache line on Apple silicon, two on Graviton and x86.
#[repr(align(128))]
struct BaseSlot<K, T>(RwLock<Option<SharedMap<K, T>>>);

impl<K, T> ReleasableBase<K, T> {
    fn new(base: SharedMap<K, T>) -> ReleasableBase<K, T> {
        let mut slots: Vec<BaseSlot<K, T>> =
            std::iter::repeat_with(|| BaseSlot(RwLock::new(Some(Arc::clone(&base)))))
                .take(base_slot_count() - 1)
                .collect();
        slots.push(BaseSlot(RwLock::new(Some(base))));
        ReleasableBase { slots: slots.into_boxed_slice() }
    }

    // Runs `f` with this thread's slot read-locked; `None` once released.
    fn read<R>(&self, f: impl FnOnce(&SharedMap<K, T>) -> R) -> Option<R> {
        let slot = &self.slots[current_thread_slot() & (self.slots.len() - 1)];
        slot.0.read().unwrap().as_ref().map(f)
    }

    fn release(&self) {
        for slot in &self.slots {
            // Taken out first, so the map drops after the slot is unlocked.
            let base = slot.0.write().unwrap().take();
            drop(base);
        }
    }
}

// One slot per thread that can run at once, as a power of two (threads past that share slots), at most 64.
fn base_slot_count() -> usize {
    static COUNT: OnceLock<usize> = OnceLock::new();
    *COUNT.get_or_init(|| {
        std::thread::available_parallelism().map_or(1, NonZero::get).next_power_of_two().min(64)
    })
}

// A number for the current thread, assigned on its first read of a base.
fn current_thread_slot() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    thread_local! {
        static SLOT: Cell<usize> = const { Cell::new(usize::MAX) };
    }
    SLOT.with(|slot| {
        if slot.get() == usize::MAX {
            // Relaxed: only distinct numbers are needed; nothing is published with them.
            slot.set(NEXT.fetch_add(1, Ordering::Relaxed));
        }
        slot.get()
    })
}

// syncmap.go:197
pub fn new_sync_map<K: Hash + Eq, T>(base: SharedMap<K, T>) -> SyncMap<K, T> {
    let base = if base.is_empty() { None } else { Some(ReleasableBase::new(base)) };
    SyncMap { inner: Arc::new(SyncMapInner { base, dirty: LockedMap::default() }) }
}

pub struct FinalizationHooks<'a, K, T> {
    pub on_delete: Option<&'a mut dyn FnMut(&K, Option<&Shared<T>>)>,
    pub on_change: Option<&'a mut dyn FnMut(&K, Option<&Shared<T>>, Option<&Shared<T>>)>,
    pub on_add: Option<&'a mut dyn FnMut(&K, Option<&Shared<T>>)>,
}

impl<K, T> Default for FinalizationHooks<'_, K, T> {
    fn default() -> Self {
        FinalizationHooks { on_delete: None, on_change: None, on_add: None }
    }
}

impl<K: Hash + Eq + Clone + Send + Sync, T: Cloneable + Clone> SyncMap<K, T> {
    fn new_entry(
        &self,
        key: K,
        original: Option<Shared<T>>,
        value: Option<Shared<T>>,
        dirty: bool,
        delete: bool,
    ) -> Arc<SyncMapEntry<K, T>> {
        Arc::new(SyncMapEntry {
            m: Arc::downgrade(&self.inner),
            key,
            mu: Mutex::new(SyncEntryState {
                e: EntryState { original, value, dirty, delete },
                proxy_for: None,
            }),
        })
    }

    // The base value under `key`.
    fn base_get(&self, key: &K) -> Option<Shared<T>> {
        self.inner.base.as_ref()?.read(|base| base.get(key).cloned()).flatten()
    }

    // The whole base map, for walks that call back into the map.
    fn base_map(&self) -> SharedMap<K, T> {
        let base = self.inner.base.as_ref().and_then(|base| base.read(Arc::clone));
        base.unwrap_or_default()
    }

    // syncmap.go:204
    pub fn load(&self, key: &K) -> Option<Arc<SyncMapEntry<K, T>>> {
        if let Some(entry) = self.inner.dirty.load(key) {
            if entry.mu.lock().unwrap().e.delete {
                return None;
            }
            return Some(entry);
        }
        if let Some(val) = self.base_get(key) {
            return Some(self.new_entry(key.clone(), Some(val.clone()), Some(val), false, false));
        }
        None
    }

    // syncmap.go:229
    // LoadClean returns the base value for key without allocating an entry,
    // provided the key has not been touched in the dirty map. Callers must
    // fall back to Load when ok is false.
    pub fn load_clean(&self, key: &K) -> Option<Shared<T>> {
        self.load_clean_with(key, Shared::clone)
    }

    /// `load_clean` that passes the value to `f` instead of returning a copy of its pointer.
    pub fn load_clean_with<R>(&self, key: &K, f: impl FnOnce(&Shared<T>) -> R) -> Option<R> {
        if self.inner.dirty.load(key).is_some() {
            return None;
        }
        self.inner.base.as_ref()?.read(|base| base.get(key).map(f)).flatten()
    }

    // syncmap.go:237
    pub fn load_or_store(
        &self,
        key: K,
        value: Shared<T>,
    ) -> (Option<Arc<SyncMapEntry<K, T>>>, bool) {
        // Check for existence in the base map first so the sync map access is atomic.
        if let Some(base_value) = self.base_get(&key) {
            if let Some(dirty) = self.inner.dirty.load(&key) {
                if dirty.mu.lock().unwrap().e.delete {
                    return (None, false);
                }
                return (Some(dirty), true);
            }
            return (
                Some(self.new_entry(key, Some(base_value.clone()), Some(base_value), false, false)),
                true,
            );
        }
        let new_entry = self.new_entry(key.clone(), None, Some(value), true, false);
        let (entry, loaded) = self.inner.dirty.load_or_store(key, new_entry);
        if loaded && entry.mu.lock().unwrap().e.delete {
            return (None, false);
        }
        (Some(entry), loaded)
    }

    // syncmap.go:285
    pub fn range(&self, mut f: impl FnMut(&Arc<SyncMapEntry<K, T>>) -> bool) {
        let mut seen_in_dirty: FxHashSet<K> = FxHashSet::default();
        self.inner.dirty.range(|key, entry| {
            seen_in_dirty.insert(key.clone());
            let deleted = entry.mu.lock().unwrap().e.delete;
            !(!deleted && !f(entry))
        });
        // Go continues with the base map even when the callback stopped the dirty map's Range.
        #[expect(
            clippy::iter_over_hash_type,
            reason = "unspecified order, as in Go: Range ranges Go maps, so no caller can rely on an order"
        )]
        for (key, value) in self.base_map().iter() {
            if seen_in_dirty.contains(key) {
                continue; // already processed in dirty entries
            }
            if !f(&self.new_entry(
                key.clone(),
                Some(value.clone()),
                Some(value.clone()),
                false,
                false,
            )) {
                break;
            }
        }
    }

    // syncmap.go:319
    fn finalize_with_hooks(
        &self,
        mut hooks: FinalizationHooks<'_, K, T>,
    ) -> (SharedMap<K, T>, bool) {
        let mut changed = false;
        let mut result: Option<FxHashMap<K, Shared<T>>> = None;
        let base = &self.base_map();

        self.inner.dirty.range(|key, entry| {
            let st = entry.mu.lock().unwrap();
            if st.e.delete {
                let result = result.get_or_insert_with(|| (**base).clone());
                changed = true;
                if let Some(on_delete) = hooks.on_delete.as_mut() {
                    on_delete(key, st.e.value.as_ref());
                }
                result.remove(key);
            } else if st.e.dirty {
                let result = result.get_or_insert_with(|| (**base).clone());
                changed = true;
                if hooks.on_change.is_some() || hooks.on_add.is_some() {
                    if base.contains_key(key) {
                        if let Some(on_change) = hooks.on_change.as_mut() {
                            on_change(key, st.e.original.as_ref(), st.e.value.as_ref());
                        }
                    } else if let Some(on_add) = hooks.on_add.as_mut() {
                        on_add(key, st.e.value.as_ref());
                    }
                }
                result.insert(key.clone(), st.e.value.clone().unwrap());
            }
            true
        });
        match result {
            Some(result) => (Arc::new(result), changed),
            None => (Arc::clone(base), changed),
        }
    }

    // syncmap.go:360
    pub fn finalize(&self) -> (SharedMap<K, T>, bool) {
        self.finalize_with_hooks(FinalizationHooks::default())
    }

    // syncmap.go:364
    pub fn finalize_with(&self, hooks: FinalizationHooks<'_, K, T>) -> (SharedMap<K, T>, bool) {
        self.finalize_with_hooks(hooks)
    }

    /// Drops the base map and every change, leaving the map empty: what was finalized is all that is kept. Not in
    /// Go, where nothing refers to a builder once its snapshot is built.
    pub fn release(&self) {
        if let Some(base) = &self.inner.base {
            base.release();
        }
        self.inner.dirty.clear_and_shrink();
    }
}

//! Shared graph (`tsrs_core::sharedgraph`): a fork's interning map over the frozen seed's.
//!
//! A lookup tries the fork's own map, then the seed's (read only: the seed checker is frozen and never
//! written again); inserts go to the fork's own map; a removed key that the seed holds is remembered so
//! the seed's entry stays hidden. Without a base (the switch off, or the seed itself) it is the plain map
//! plus one `None` test per miss.

use std::hash::Hash;
use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::packedmap::{PackedKey, PackedMap};

pub struct Based<M, K = ()> {
    pub(crate) own: M,
    base: Option<Arc<M>>,
    /// Keys removed from the fork that the base may hold (only maps with `remove`).
    removed: FxHashSet<K>,
}

impl<M: Default, K> Default for Based<M, K> {
    fn default() -> Self {
        Based { own: M::default(), base: None, removed: FxHashSet::default() }
    }
}

impl<M: Default, K> Based<M, K> {
    #[inline]
    pub(crate) fn seed(&self) -> Option<&M> {
        self.base.as_deref().filter(|_| tsrs_core::sharedgraph::COMPILED_IN)
    }

    /// Move the seed's table into shared storage once. Each fork starts with
    /// an empty local map and reads through to that immutable table.
    pub(crate) fn fork(&mut self) -> Self {
        let base = self.base.get_or_insert_with(|| Arc::new(std::mem::take(&mut self.own)));
        Self { own: M::default(), base: Some(Arc::clone(base)), removed: FxHashSet::default() }
    }
}

impl<K: PackedKey, V: Copy> Based<PackedMap<K, V>> {
    #[inline]
    pub(crate) fn get(&self, key: &K) -> Option<V> {
        match self.own.get(key) {
            Some(v) => Some(v),
            None => self.base.as_ref().filter(|_| tsrs_core::sharedgraph::COMPILED_IN)?.get(key),
        }
    }

    #[inline]
    pub(crate) fn insert(&mut self, key: K, value: V) -> Option<V> {
        self.own.insert(key, value)
    }
}

#[expect(
    clippy::implicit_hasher,
    reason = "The API deliberately accepts only FxHashMap, as required by the workspace hashing policy."
)]
impl<K: Hash + Eq + Clone, V> Based<FxHashMap<K, V>, K> {
    #[inline]
    pub(crate) fn get(&self, key: &K) -> Option<&V> {
        match self.own.get(key) {
            Some(v) => Some(v),
            None => self.base_get(key),
        }
    }

    /// The base's entry for `key`, unless the fork removed it.
    #[inline]
    pub(crate) fn base_get(&self, key: &K) -> Option<&V> {
        let b = self.base.as_ref().filter(|_| tsrs_core::sharedgraph::COMPILED_IN)?;
        if !self.removed.is_empty() && self.removed.contains(key) {
            return None;
        }
        b.get(key)
    }

    #[inline]
    pub(crate) fn insert(&mut self, key: K, value: V) -> Option<V> {
        if !self.removed.is_empty() {
            self.removed.remove(&key);
        }
        self.own.insert(key, value)
    }

    pub(crate) fn remove(&mut self, key: &K) -> Option<V>
    where
        V: Clone,
    {
        let own = self.own.remove(key);
        if let Some(base) = self.base.as_ref()
            && let Some(inherited) = base.get(key)
            && self.removed.insert(key.clone())
        {
            return Some(own.unwrap_or_else(|| inherited.clone()));
        }
        own
    }
}

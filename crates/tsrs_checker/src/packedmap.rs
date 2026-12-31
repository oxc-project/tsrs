//! Hash maps of small `Copy` keys and values whose slots are packed to 4-byte alignment (notes/mem-checker-heap.md).
//!
//! Hash a `CacheHashKey` by its already mixed low word. Comparisons
//! still use both words. A general key with a type handle takes 24
//! bytes on a 64-bit host and 20 bytes on a 32-bit host. The common
//! cases with a shared high word use 16 or 12 bytes respectively.
//! No output depends on iteration order.

use crate::*;

/// A key `PackedMap` can hash.
pub trait PackedKey: Copy + Eq {
    fn packed_hash(&self) -> u64;
}

impl PackedKey for CacheHashKey {
    #[inline]
    fn packed_hash(&self) -> u64 {
        // The key is the output of xxh3-128: its low word is already uniformly distributed.
        self.lo
    }
}

impl PackedKey for CachedSignatureKey<'_, '_> {
    #[inline]
    fn packed_hash(&self) -> u64 {
        self.key.lo ^ (self.sig.key() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
    }
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct PackedSlot<K, V> {
    key: K,
    value: V,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<PackedSlot<CacheHashKey, P<Type>>>() == 24);
#[cfg(target_pointer_width = "32")]
const _: () = assert!(std::mem::size_of::<PackedSlot<CacheHashKey, P<Type>>>() == 20);

// Without an alias the two full type IDs determine the operation within
// each table. Keep their order. The hash only selects a bucket.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) struct AccessPair(pub(crate) [crate::TypeId; 2]);
impl PackedKey for AccessPair {
    #[inline]
    fn packed_hash(&self) -> u64 {
        let pair = u64::from(self.0[0].0) | (u64::from(self.0[1].0) << 32);
        let hash = pair.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        hash ^ (hash >> 32)
    }
}

impl AccessPair {
    #[inline]
    fn read(t: P<Type>) -> Self {
        let data = t.as_indexed_access_type();
        Self([data.object_type.unwrap().id, data.index_type().unwrap().id])
    }
}

#[derive(Default)]
pub(crate) struct AccessSet<'db, 'cx>(hashbrown::HashTable<P<'cx, Type<'db, 'cx>>>);
pub(crate) type AccessPairs<'db, 'cx> = [crate::basedmap::Based<AccessSet<'db, 'cx>>; 2];

impl<'db: 'cx, 'cx> crate::basedmap::Based<AccessSet<'db, 'cx>> {
    #[inline]
    pub(crate) fn get(&self, key: AccessPair) -> Option<P<'cx, Type<'db, 'cx>>> {
        let hash = key.packed_hash();
        let matches = |t: &P<Type>| AccessPair::read(*t) == key;
        self.own.0.find(hash, matches).or_else(|| self.seed()?.0.find(hash, matches)).copied()
    }
    #[inline]
    pub(crate) fn insert(&mut self, key: AccessPair, value: P<'cx, Type<'db, 'cx>>) {
        // Construction cannot reenter the checker. This is the exact type
        // that was missing, including its two immutable operands.
        debug_assert!(key == AccessPair::read(value));
        self.own.0.insert_unique(key.packed_hash(), value, |t| AccessPair::read(*t).packed_hash());
    }
}

pub struct PackedMap<K, V> {
    table: hashbrown::HashTable<PackedSlot<K, V>>,
}

impl<K: Copy, V: Copy> Clone for PackedMap<K, V> {
    fn clone(&self) -> Self {
        PackedMap { table: self.table.clone() }
    }
}

impl<K, V> Default for PackedMap<K, V> {
    fn default() -> Self {
        PackedMap { table: hashbrown::HashTable::new() }
    }
}

impl<K: PackedKey, V: Copy> PackedMap<K, V> {
    pub(crate) fn is_empty(&self) -> bool {
        self.table.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.table.clear();
    }

    /// A map holding one entry, with the capacity `FxHashMap::from_iter([(key, value)])` has.
    pub(crate) fn from_one(key: K, value: V) -> Self {
        let mut m = PackedMap { table: hashbrown::HashTable::with_capacity(1) };
        m.insert(key, value);
        m
    }

    #[inline]
    pub(crate) fn get(&self, key: &K) -> Option<V> {
        let key = *key;
        self.table.find(key.packed_hash(), |slot| ({ slot.key }) == key).map(|slot| slot.value)
    }

    /// Like `HashMap::insert`: returns the value the key had.
    #[inline]
    pub(crate) fn insert(&mut self, key: K, value: V) -> Option<V> {
        match self.table.entry(
            key.packed_hash(),
            |slot| ({ slot.key }) == key,
            |slot| ({ slot.key }).packed_hash(),
        ) {
            hashbrown::hash_table::Entry::Occupied(mut slot) => {
                let old = slot.get().value;
                slot.get_mut().value = value;
                Some(old)
            }
            hashbrown::hash_table::Entry::Vacant(slot) => {
                slot.insert(PackedSlot { key, value });
                None
            }
        }
    }
}

#[repr(C, packed(4))]
#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) struct CacheKey(CacheHashKey);
impl std::hash::Hash for CacheKey {
    #[inline]
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        h.write_u64(self.0.lo);
    }
}
pub(crate) type CacheTable<'db, 'cx> = rustc_hash::FxHashMap<CacheKey, P<'cx, Type<'db, 'cx>>>;
/// `GoMap` (a nil-able shared map in the arena) over a `PackedMap`, for the `CacheHashKey`-keyed instantiation maps
/// of arena objects (conditional roots, type aliases). Same `make` / `get` / `set` behavior as `GoMap`.
pub struct GoPackedMap<'db, 'cx>(
    tsrs_core::sharedgraph::OvExact<Option<P<'cx, tsrs_core::FrozenCell<CacheTable<'db, 'cx>>>>>,
);
impl Clone for GoPackedMap<'_, '_> {
    fn clone(&self) -> Self {
        Self(tsrs_core::sharedgraph::OvExact::new(self.0.get()))
    }
}
impl Default for GoPackedMap<'_, '_> {
    fn default() -> Self {
        GoPackedMap(tsrs_core::sharedgraph::OvExact::new(None))
    }
}
impl<'db: 'cx, 'cx> GoPackedMap<'db, 'cx> {
    /// Go `m = make(map[K]V)`.
    pub(crate) fn make(&self, db: crate::CheckerDb<'db, 'cx>) {
        self.0.set(Some(db.record(tsrs_core::FrozenCell::new(CacheTable::default()))));
    }

    /// Go `v, ok := m[k]` (reading a nil map is allowed).
    #[inline]
    pub(crate) fn get(&self, key: &CacheHashKey) -> Option<P<'cx, Type<'db, 'cx>>> {
        let m = self.0.get()?;
        tsrs_core::sharedgraph::with_ref(&m, |m| m.get(&CacheKey(*key)).copied())
    }

    /// Go `m[k] = v`. Creates the map if it is nil, as `GoMap::set` does.
    pub(crate) fn set(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        key: CacheHashKey,
        value: P<'cx, Type<'db, 'cx>>,
    ) {
        let m = match self.0.get() {
            Some(m) if tsrs_core::sharedgraph::frozen(m.get()) => {
                // Shared graph: this checker's copy of a frozen table.
                let copy = db.record(tsrs_core::FrozenCell::new(tsrs_core::sharedgraph::with_ref(
                    &m,
                    Clone::clone,
                )));
                self.0.set(Some(copy));
                copy
            }
            Some(m) => m,
            None => {
                self.make(db);
                self.0.get().unwrap()
            }
        };
        m.borrow_mut().insert(CacheKey(key), value);
    }
}

/// Go `c.stringLiteralTypes` (`map[string]*Type`): the literal types by their value.
///
/// The key was a heap `String` copy of the text the literal type already holds in the arena; the table now
/// stores only the type and compares its value (one 4-byte slot instead of a 32-byte `(String, P<Type>)` slot
/// plus the copied text).
#[derive(Default, Clone)]
pub struct StringLiteralTypes<'db, 'cx> {
    table: hashbrown::HashTable<P<'cx, Type<'db, 'cx>>>,
    /// Shared graph: the frozen seed's table, read through.
    base: Option<std::sync::Arc<hashbrown::HashTable<P<'cx, Type<'db, 'cx>>>>>,
}

impl<'db: 'cx, 'cx> StringLiteralTypes<'db, 'cx> {
    #[inline]
    fn hash(value: &str) -> u64 {
        use std::hash::BuildHasher;
        rustc_hash::FxBuildHasher.hash_one(value)
    }

    #[inline]
    fn value_of(t: P<'cx, Type<'db, 'cx>>) -> &'db str {
        match t.as_literal_type().value() {
            Some(LiteralValue::String(s)) => s,
            _ => unreachable!("string literal cache entry without a string value"),
        }
    }

    #[inline]
    pub(crate) fn get(&self, value: &str) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.lookup(value).0
    }

    /// Return the hash too, so a miss can insert with the same hash.
    #[inline]
    pub(crate) fn lookup(&self, value: &str) -> (Option<P<'cx, Type<'db, 'cx>>>, u64) {
        let h = Self::hash(value);
        let found = self.table.find(h, |&t| Self::value_of(t) == value).or_else(|| {
            self.base
                .as_ref()
                .filter(|_| tsrs_core::sharedgraph::COMPILED_IN)?
                .find(h, |&t| Self::value_of(t) == value)
        });
        (found.copied(), h)
    }

    /// Shared graph: an empty table that reads through to `self` (frozen).
    #[must_use]
    pub(crate) fn fork(&mut self) -> Self {
        let base =
            self.base.get_or_insert_with(|| std::sync::Arc::new(std::mem::take(&mut self.table)));
        Self { table: hashbrown::HashTable::new(), base: Some(std::sync::Arc::clone(base)) }
    }

    /// Adds a string literal type whose value is not in the table yet.
    pub(crate) fn insert_new(&mut self, hash: u64, t: P<'cx, Type<'db, 'cx>>) {
        debug_assert_eq!(self.lookup(Self::value_of(t)), (None, hash));
        self.table.insert_unique(hash, t, |&t| Self::hash(Self::value_of(t)));
    }
}

// Partition by operation. This leaves one full-width type ID beside
// each result and avoids hashing the same operation tag on every probe.
const CACHE_KINDS: usize = CachedTypeKind::SimplifiedConditionalTypeForWriting as usize + 1;

#[derive(Clone, Default)]
pub(crate) struct TypeCaches<'db, 'cx>(
    Box<[PackedMap<TypeId, P<'cx, Type<'db, 'cx>>>; CACHE_KINDS]>,
);

impl PackedKey for TypeId {
    #[inline]
    fn packed_hash(&self) -> u64 {
        u64::from(self.0).wrapping_mul(0x9e37_79b9_7f4a_7c15)
    }
}

impl<'db: 'cx, 'cx> TypeCaches<'db, 'cx> {
    #[inline]
    pub(crate) fn get(&self, key: CachedTypeKey) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.0[key.kind as usize].get(&key.type_id)
    }
    #[inline]
    pub(crate) fn insert(&mut self, key: CachedTypeKey, value: P<'cx, Type<'db, 'cx>>) {
        self.0[key.kind as usize].insert(key.type_id, value);
    }
    pub(crate) fn remove(&mut self, key: CachedTypeKey) {
        let table = &mut self.0[key.kind as usize].table;
        if let Ok(entry) =
            table.find_entry(key.type_id.packed_hash(), |slot| ({ slot.key }) == key.type_id)
        {
            entry.remove();
        }
    }
}

/// Two unaliased inputs produce a key with a constant high word. Use a
/// separate table for that word. Lookups still compare all 128 bits,
/// even if a general key happens to have the same high word.
#[derive(Default)]
pub struct TypeSetCache<'db, 'cx, const PAIR: u64> {
    pairs: crate::basedmap::Based<PairCache<'db, 'cx, PAIR>>,
    other: crate::basedmap::Based<PackedMap<CacheHashKey, P<'cx, Type<'db, 'cx>>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct LowWord(u64);
impl PackedKey for LowWord {
    #[inline]
    fn packed_hash(&self) -> u64 {
        self.0
    }
}
// A normal pair already owns the two immutable type IDs used to build
// the key. Reduction can produce an unrelated result, especially for
// intersections. Keep those mappings separately under their original key.
#[derive(Default)]
struct PairCache<'db, 'cx, const PAIR: u64> {
    direct: hashbrown::HashTable<P<'cx, Type<'db, 'cx>>>,
    reduced: PackedMap<LowWord, P<'cx, Type<'db, 'cx>>>,
}

impl<'db: 'cx, 'cx, const PAIR: u64> PairCache<'db, 'cx, PAIR> {
    #[inline]
    fn key(t: P<'cx, Type<'db, 'cx>>) -> Option<u64> {
        let types = match t.data() {
            TypeData::Union(u) => u.types(),
            TypeData::Intersection(i) => i.types(),
            _ => return None,
        };
        let [a, b] = types else { return None };
        Some(list_key_low(PAIR, u64::from(a.id.0), u64::from(b.id.0)))
    }

    #[inline]
    fn get(&self, lo: u64) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.direct
            .find(lo, |&t| Self::key(t) == Some(lo))
            .copied()
            .or_else(|| if self.reduced.is_empty() { None } else { self.reduced.get(&LowWord(lo)) })
    }

    #[inline]
    fn insert(&mut self, lo: u64, value: P<'cx, Type<'db, 'cx>>) {
        // Replacing a mapping can change which table can represent it.
        if Self::key(value) != Some(lo) {
            if let Ok(entry) = self.direct.find_entry(lo, |&t| Self::key(t) == Some(lo)) {
                entry.remove();
            }
            self.reduced.insert(LowWord(lo), value);
            return;
        }
        if !self.reduced.is_empty()
            && let Ok(entry) =
                self.reduced.table.find_entry(lo, |slot| ({ slot.key }) == LowWord(lo))
        {
            entry.remove();
        }
        match self.direct.entry(lo, |&t| Self::key(t) == Some(lo), |&t| Self::key(t).unwrap()) {
            hashbrown::hash_table::Entry::Occupied(mut slot) => *slot.get_mut() = value,
            hashbrown::hash_table::Entry::Vacant(slot) => {
                slot.insert(value);
            }
        }
    }
}

impl<'db: 'cx, 'cx, const PAIR: u64> TypeSetCache<'db, 'cx, PAIR> {
    #[must_use]
    pub fn fork(&mut self) -> Self {
        Self { pairs: self.pairs.fork(), other: self.other.fork() }
    }
    #[inline]
    pub fn get(&self, key: &CacheHashKey) -> Option<P<'cx, Type<'db, 'cx>>> {
        if key.hi == PAIR {
            self.pairs.own.get(key.lo).or_else(|| self.pairs.seed()?.get(key.lo))
        } else {
            self.other.get(key)
        }
    }
    /// Direct construction after a miss doesn't call back into the checker.
    /// Recursive reductions can install a result before returning and
    /// must still go through the replacing insertion below.
    #[inline]
    pub(crate) fn insert_constructed(&mut self, key: CacheHashKey, value: P<'cx, Type<'db, 'cx>>) {
        debug_assert!(self.get(&key).is_none());
        if key.hi == PAIR {
            let cache = &mut self.pairs.own;
            if PairCache::<'db, 'cx, PAIR>::key(value) == Some(key.lo) {
                cache.direct.insert_unique(key.lo, value, |&t| {
                    PairCache::<'db, 'cx, PAIR>::key(t).unwrap()
                });
            } else {
                cache.reduced.insert(LowWord(key.lo), value);
            }
        } else {
            self.other
                .own
                .table
                .insert_unique(key.lo, PackedSlot { key, value }, |slot| slot.key.lo);
        }
    }
    #[inline]
    pub fn insert(&mut self, key: CacheHashKey, value: P<'cx, Type<'db, 'cx>>) {
        if key.hi == PAIR {
            self.pairs.own.insert(key.lo, value);
        } else {
            self.other.insert(key, value);
        }
    }
}

// Instantiations of the same generic object usually have the same
// number of arguments and no alias. Their keys then share the high
// word. Widen the table on the first different high word, including
// the case where the low words are identical.
#[derive(Clone)]
pub enum ObjectInstantiations<V: Copy> {
    Uniform(u64, PackedMap<LowWord, V>),
    Mixed(PackedMap<CacheHashKey, V>),
}
impl<V: Copy> Default for ObjectInstantiations<V> {
    fn default() -> Self {
        Self::Uniform(0, PackedMap::default())
    }
}
impl<V: Copy> ObjectInstantiations<V> {
    pub fn from_one(key: CacheHashKey, value: V) -> Self {
        Self::Uniform(key.hi, PackedMap::from_one(LowWord(key.lo), value))
    }
    #[inline]
    pub fn get(&self, key: &CacheHashKey) -> Option<V> {
        match self {
            Self::Uniform(hi, table) => {
                if *hi == key.hi {
                    table.get(&LowWord(key.lo))
                } else {
                    None
                }
            }
            Self::Mixed(table) => table.get(key),
        }
    }
    #[inline]
    pub fn insert(&mut self, key: CacheHashKey, value: V) {
        match self {
            Self::Uniform(hi, table) => {
                if table.is_empty() {
                    *hi = key.hi;
                }
                if *hi == key.hi {
                    table.insert(LowWord(key.lo), value);
                } else {
                    let mut all = Self::widen(*hi, table);
                    all.insert(key, value);
                    *self = Self::Mixed(all);
                }
            }
            Self::Mixed(table) => {
                table.insert(key, value);
            }
        }
    }
    #[cold]
    fn widen(hi: u64, table: &PackedMap<LowWord, V>) -> PackedMap<CacheHashKey, V> {
        let mut all =
            PackedMap { table: hashbrown::HashTable::with_capacity(table.table.len() + 1) };
        for slot in &table.table {
            let lo = slot.key.0;
            all.table.insert_unique(
                lo,
                PackedSlot { key: CacheHashKey { hi, lo }, value: slot.value },
                |s| s.key.lo,
            );
        }
        all
    }
}

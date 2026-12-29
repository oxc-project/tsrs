#![forbid(unsafe_code)]

use crate::*;
use tsrs_core::PKey;

/// Append-only pages bound the unused capacity of large stores. The first page grows
/// on demand because most link kinds have few entries. Later pages never need to move
/// earlier records, and only the final page can be partially filled.
#[derive(Clone)]
struct Records<V> {
    pages: Vec<Vec<V>>,
}

// The low ten bits of a key address the page. Stop two entries short of
// the boundary so an allocator with an eight-byte trailer can fit a page of
// four-, eight- or sixteen-byte records in its 4, 8 or 16 KiB size class.
// Keys are opaque, so skipping the last offsets keeps indexing a shift and
// mask without storing or initializing any padding.
const PAGE_STRIDE: usize = 1024;
const RECORDS_PER_PAGE: usize = PAGE_STRIDE - 2;

impl<V> Default for Records<V> {
    fn default() -> Self {
        Self { pages: Vec::new() }
    }
}

impl<V> Records<V> {
    #[inline]
    fn push(&mut self, value: V) -> u32 {
        let base = self.pages.len().saturating_sub(1) * PAGE_STRIDE;
        if let Some(page) = self.pages.last_mut()
            && page.len() < RECORDS_PER_PAGE
            && page.len() < page.capacity()
        {
            let index = base + page.len();
            page.push(value);
            return index as u32;
        }
        self.grow_and_push(value)
    }

    #[cold]
    fn grow_and_push(&mut self, value: V) -> u32 {
        if self.pages.last().is_none_or(|page| page.len() == RECORDS_PER_PAGE) {
            // Every index in the new page must fit in a link id.
            assert!(self.pages.len() <= u32::MAX as usize / PAGE_STRIDE, "link index overflow");
            let capacity = if self.pages.is_empty() { 4 } else { RECORDS_PER_PAGE };
            self.pages.push(Vec::with_capacity(capacity));
        } else {
            // A fork clones only initialized values, so this capacity need not be a power of two.
            let page = self.pages.last_mut().unwrap();
            page.reserve_exact(page.len().min(RECORDS_PER_PAGE - page.len()));
        }
        let start = (self.pages.len() - 1) * PAGE_STRIDE;
        let page = self.pages.last_mut().unwrap();
        let index = start + page.len();
        page.push(value);
        index as u32
    }

    fn storage_bytes(&self) -> usize {
        let directory = self.pages.capacity() * size_of::<Vec<V>>();
        let Some(last) = self.pages.last() else {
            return directory;
        };
        let full_pages = (self.pages.len() - 1) * RECORDS_PER_PAGE * size_of::<V>();
        directory + full_pages + last.capacity() * size_of::<V>()
    }
}

impl<V> std::ops::Index<usize> for Records<V> {
    type Output = V;

    #[inline]
    fn index(&self, index: usize) -> &V {
        &self.pages[index / PAGE_STRIDE][index % PAGE_STRIDE]
    }
}

impl<V> std::ops::IndexMut<usize> for Records<V> {
    #[inline]
    fn index_mut(&mut self, index: usize) -> &mut V {
        &mut self.pages[index / PAGE_STRIDE][index % PAGE_STRIDE]
    }
}

/// Go `core.LinkStore` keyed by node or symbol identity.
///
/// Values live in checker-owned pages, indexed in first-access order. Growth can move them,
/// so recursive checks save the key and borrow again to publish their result. No record can
/// outlive its store. A fork takes an independent clone, including any mutable side objects.
pub struct LinkStore<'db, K: 'db, V> {
    slots: hashbrown::HashTable<LinkSlot>,
    records: Records<V>,
    key: std::marker::PhantomData<fn(P<'db, K>)>,
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct LinkSlot {
    key: PKey,
    index: u32,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<LinkSlot>() == if tsrs_core::COMPRESSED_PTRS { 8 } else { 12 });
#[cfg(target_pointer_width = "32")]
const _: () = assert!(size_of::<LinkSlot>() == 8);

impl<K, V> Default for LinkStore<'_, K, V> {
    fn default() -> Self {
        Self {
            slots: hashbrown::HashTable::new(),
            records: Records::default(),
            key: std::marker::PhantomData,
        }
    }
}

impl<'db, K, V> LinkStore<'db, K, V> {
    #[inline]
    fn hash(key: PKey) -> u64 {
        use std::hash::BuildHasher;
        rustc_hash::FxBuildHasher.hash_one(key)
    }

    #[inline]
    fn index(&self, key: PKey) -> Option<u32> {
        self.slots.find(Self::hash(key), |slot| ({ slot.key }) == key).map(|slot| slot.index)
    }

    #[inline]
    pub(crate) fn try_get(&self, key: P<'db, K>) -> Option<&V> {
        Some(&self.records[self.index(key.key())? as usize])
    }

    #[inline]
    pub(crate) fn has(&self, key: P<'db, K>) -> bool {
        self.index(key.key()).is_some()
    }

    #[must_use]
    pub fn fork(&self) -> Self
    where
        V: Clone,
    {
        Self {
            slots: self.slots.clone(),
            records: self.records.clone(),
            key: std::marker::PhantomData,
        }
    }
}

impl<'db, K, V: Default> LinkStore<'db, K, V> {
    /// Returns the links for `key`, creating them on first use.
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub fn get(&mut self, key: impl Into<Option<P<'db, K>>>) -> &mut V {
        let id = self.ensure(key);
        &mut self[id]
    }

    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub(crate) fn ensure(&mut self, key: impl Into<Option<P<'db, K>>>) -> LinkId<V> {
        // Go pointer keys may be nil. Zero is never an arena handle or address.
        let key = key.into().map_or(0, P::key);
        let index = self.index(key).unwrap_or_else(|| self.create(key, V::default()));
        LinkId::new(index, false)
    }

    /// The caller is publishing a newly created symbol for the first time.
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub(crate) fn insert_new(&mut self, key: P<'db, K>, value: V) {
        debug_assert!(self.index(key.key()).is_none());
        self.create(key.key(), value);
    }

    #[cfg_attr(feature = "site-counts", track_caller)]
    #[inline(never)]
    fn create(&mut self, key: PKey, value: V) -> u32 {
        crate::sitecount::hit("links", std::any::type_name::<V>());
        let index = self.records.push(value);
        self.slots
            .insert_unique(Self::hash(key), LinkSlot { key, index }, |slot| Self::hash(slot.key));
        index
    }
}

/// Go `symbolReferenceLinks` (`core.LinkStore[*ast.Symbol, SymbolReferenceLinks]`).
///
/// The record has one field, `referenceKinds`, a 4-byte `SymbolFlags`, kept in the slot next to the key (8
/// bytes with compressed pointers, the size of `LinkStore`'s key-and-index slot) instead of in an 8-byte
/// arena slot of its own: -6.5 MB on vscode at one checker (notes/mem-dense-link-tables.md).
///
/// No stable address: the flags move when the table grows, so the store hands out no reference. Go's callers
/// never keep the record: `symbolReferenced` ORs meanings into it and the unused-locals checks read it, each
/// on the spot.
#[derive(Default)]
pub struct SymbolReferenceLinkStore {
    pub slots: hashbrown::HashTable<ReferenceKindsSlot>,
    last_key: PKey,
    last_kinds: SymbolFlags,
}

impl SymbolReferenceLinkStore {
    /// Shared graph: a copy (the slots are heap data of the frozen seed checker).
    #[must_use]
    pub(crate) fn fork(&self) -> Self {
        SymbolReferenceLinkStore {
            slots: self.slots.clone(),
            last_key: 0,
            last_kinds: SymbolFlags::None,
        }
    }
}

#[derive(Clone, Copy)]
pub struct ReferenceKindsSlot {
    key: PKey,
    kinds: SymbolFlags,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(
    std::mem::size_of::<ReferenceKindsSlot>() == if tsrs_core::COMPRESSED_PTRS { 8 } else { 16 }
);
#[cfg(target_pointer_width = "32")]
const _: () = assert!(std::mem::size_of::<ReferenceKindsSlot>() == 8);

impl SymbolReferenceLinkStore {
    #[inline]
    fn hash(key: PKey) -> u64 {
        use std::hash::BuildHasher;
        rustc_hash::FxBuildHasher.hash_one(key)
    }

    /// Go `c.symbolReferenceLinks.Get(symbol).referenceKinds |= meaning`: creates the record on first use.
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub fn add_reference_kinds<'db>(&mut self, symbol: P<'db, Symbol<'db>>, meaning: SymbolFlags) {
        let key = symbol.key();
        if key == self.last_key && self.last_kinds.contains(meaning) {
            return;
        }
        let hash = Self::hash(key);
        if let Some(slot) = self.slots.find_mut(hash, |s| s.key == key) {
            let kinds = slot.kinds | meaning;
            if kinds != slot.kinds {
                slot.kinds = kinds;
            }
            self.last_key = key;
            self.last_kinds = kinds;
            return;
        }
        self.insert_reference_kinds(key, hash, meaning);
    }

    #[cold]
    #[inline(never)]
    #[cfg_attr(feature = "site-counts", track_caller)]
    fn insert_reference_kinds(&mut self, key: PKey, hash: u64, meaning: SymbolFlags) {
        crate::sitecount::hit("links", "SymbolReferenceLinks");
        self.slots
            .insert_unique(hash, ReferenceKindsSlot { key, kinds: meaning }, |s| Self::hash(s.key));
        self.last_key = key;
        self.last_kinds = meaning;
    }

    /// Go `c.symbolReferenceLinks.Get(symbol).referenceKinds`, without creating a record for a symbol never
    /// referenced (`SymbolFlags::None` either way).
    #[inline]
    pub fn reference_kinds<'db>(&self, symbol: P<'db, Symbol<'db>>) -> SymbolFlags {
        let key = symbol.key();
        self.slots.find(Self::hash(key), |s| s.key == key).map_or(SymbolFlags::None, |s| s.kinds)
    }
}

/// Links keyed by a 31-bit node or symbol ID.
///
/// The low seven bits index a table of up to 128 initialized values. Late
/// insertions allocate in the same group however many other IDs intervened.
pub struct IdLinkStore<V> {
    /// The first slot represents `first_group`, not necessarily group zero.
    pub index: Vec<Option<Box<IdGroup<V>>>>,
    first_group: usize,
    group_bytes: usize,
}

#[derive(Clone)]
pub struct IdGroup<V> {
    slots: [u8; ID_GROUP],
    values: Vec<V>,
}

impl<V: Clone> Clone for IdLinkStore<V> {
    fn clone(&self) -> Self {
        let index = self.index.clone();
        let group_bytes = index
            .iter()
            .flatten()
            .map(|g| size_of::<IdGroup<V>>() + g.values.capacity() * size_of::<V>())
            .sum();
        Self { index, group_bytes, first_group: self.first_group }
    }
}

/// Preserves the configuration entry point used by embedders.
pub fn set_multiple_checkers(_multiple: bool) {}

/// See `set_multiple_checkers`.
pub fn set_sparse_id_pages(_on: bool) {}

const ID_GROUP_SHIFT: u32 = 7;
const ID_GROUP: usize = 1 << ID_GROUP_SHIFT;
const ID_MASK: u32 = ID_GROUP as u32 - 1;
const MISSING: u8 = u8::MAX;
const _: () = assert!(ID_GROUP <= MISSING as usize);

impl<V> Default for IdLinkStore<V> {
    fn default() -> Self {
        Self { index: Vec::new(), group_bytes: 0, first_group: 0 }
    }
}

impl<V> IdLinkStore<V> {
    /// Range covered by the dense directory, in groups of 128 IDs.
    pub fn indexed_groups(&self) -> std::ops::Range<usize> {
        self.first_group..self.first_group + self.index.len()
    }
    #[inline]
    fn group(&self, id: u32) -> Option<&IdGroup<V>> {
        let at = (id >> ID_GROUP_SHIFT) as usize;
        self.index.get(at.wrapping_sub(self.first_group))?.as_deref()
    }

    #[inline]
    pub fn try_get(&self, id: u32) -> Option<&V> {
        let group = self.group(id)?;
        group.values.get(usize::from(group.slots[(id & ID_MASK) as usize]))
    }

    #[inline]
    fn value(&self, index: u32) -> &V {
        &self.index[((index >> ID_GROUP_SHIFT) as usize).wrapping_sub(self.first_group)]
            .as_ref()
            .unwrap()
            .values[(index & ID_MASK) as usize]
    }

    #[inline(never)]
    #[cfg_attr(feature = "site-counts", track_caller)]
    fn create(&mut self, id: u32, value: V) -> u32 {
        crate::sitecount::hit("links", std::any::type_name::<V>());
        let at = (id >> ID_GROUP_SHIFT) as usize;
        let at = grow_index(&mut self.index, &mut self.first_group, at);
        let group = self.index[at].get_or_insert_with(|| {
            self.group_bytes += size_of::<IdGroup<V>>();
            Box::new(IdGroup { slots: [MISSING; ID_GROUP], values: Vec::new() })
        });
        let i = (id & ID_MASK) as usize;
        let n = group.values.len();
        assert_eq!(group.slots[i], MISSING);
        if n == group.values.capacity() {
            // The ninth insertion landing at offset eight predicts a dense
            // block of IDs. Reserve the rest once. Earlier IDs can still be
            // missing, so only a push assigns a slot.
            let extra = if n == 8 && i == n {
                ID_GROUP - n
            } else if n < 16 {
                n.max(4)
            } else {
                16
            };
            group.values.reserve_exact(extra.min(ID_GROUP - n));
            self.group_bytes += (group.values.capacity() - n) * size_of::<V>();
        }
        group.values.push(value);
        group.slots[i] = n as u8;
        (id & !ID_MASK) | n as u32
    }
}

impl<V: Default> IdLinkStore<V> {
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    fn ensure(&mut self, id: u32) -> u32 {
        if let Some(group) = self.group(id) {
            let slot = group.slots[(id & ID_MASK) as usize];
            if slot != MISSING {
                return (id & !ID_MASK) | u32::from(slot);
            }
        }
        self.create(id, V::default())
    }

    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub fn get(&mut self, id: u32) -> &V {
        let index = self.ensure(id);
        self.value(index)
    }
}

/// IDs grow across all the programs of a server. A fresh checker needs
/// the span it touches, even if the first ID is already in the millions.
/// Keep global IDs in links. Moving the directory never moves the groups
/// or changes the meaning of a previously issued link.
fn grow_index<T>(index: &mut Vec<Option<T>>, first: &mut usize, key: usize) -> usize {
    if index.is_empty() {
        *first = key & !15;
    } else if key < *first {
        // Older files may be checked later. Leave room on the left for
        // more of them so descending insertions also grow geometrically.
        let extra = (*first - key).max(index.len() / 4).min(*first);
        index.resize_with(index.len() + extra, || None);
        index.rotate_right(extra);
        *first -= extra;
    }
    let at = key - *first;
    if at >= index.len() {
        let need = at + 1;
        if need > index.capacity() {
            index.reserve_exact((need - index.len()).max(index.len() / 4));
        }
        index.resize_with(need, || None);
    }
    at
}

/// Small records that treat a missing id as unset. Each 1024-id block stores up to 32 groups,
/// allocating a group only on its first write.
#[derive(Clone)]
pub struct InlineIdStore<V> {
    blocks: Vec<Option<Box<InlineBlock<V>>>>,
    first_block: usize,
    block_bytes: usize,
}

const INLINE_GROUP_SHIFT: u32 = 5;
const INLINE_GROUP: usize = 1 << INLINE_GROUP_SHIFT;
const INLINE_BLOCK_SHIFT: u32 = 10;
const INLINE_BLOCK_GROUPS: usize = 1 << (INLINE_BLOCK_SHIFT - INLINE_GROUP_SHIFT);

type InlineGroup<V> = [V; INLINE_GROUP];
type InlineBlock<V> = [Option<Box<InlineGroup<V>>>; INLINE_BLOCK_GROUPS];

impl<V> Default for InlineIdStore<V> {
    fn default() -> Self {
        Self { blocks: Vec::new(), first_block: 0, block_bytes: 0 }
    }
}

impl<V> InlineIdStore<V> {
    #[inline]
    pub fn try_get(&self, id: u32) -> Option<&V> {
        let n = (id >> INLINE_BLOCK_SHIFT) as usize;
        let block = self.blocks.get(n.wrapping_sub(self.first_block))?.as_ref()?;
        let group =
            block[(id >> INLINE_GROUP_SHIFT) as usize & (INLINE_BLOCK_GROUPS - 1)].as_ref()?;
        Some(&group[id as usize & (INLINE_GROUP - 1)])
    }
}

impl<V: Default> InlineIdStore<V> {
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub fn get(&mut self, id: u32) -> &V {
        let b = (id >> INLINE_BLOCK_SHIFT) as usize;
        let g = (id >> INLINE_GROUP_SHIFT) as usize & (INLINE_BLOCK_GROUPS - 1);
        if self
            .blocks
            .get(b.wrapping_sub(self.first_block))
            .and_then(Option::as_ref)
            .is_none_or(|block| block[g].is_none())
        {
            return self.create(id);
        }
        self.try_get(id).unwrap()
    }

    #[inline(never)]
    #[cfg_attr(feature = "site-counts", track_caller)]
    fn create(&mut self, id: u32) -> &V {
        crate::sitecount::hit("links", std::any::type_name::<V>());
        let b = (id >> INLINE_BLOCK_SHIFT) as usize;
        let b = grow_index(&mut self.blocks, &mut self.first_block, b);
        let block = self.blocks[b].get_or_insert_with(|| {
            self.block_bytes += size_of::<InlineBlock<V>>();
            Box::new(std::array::from_fn(|_| None))
        });
        let group = block[(id >> INLINE_GROUP_SHIFT) as usize & (INLINE_BLOCK_GROUPS - 1)]
            .get_or_insert_with(|| {
                self.block_bytes += size_of::<InlineGroup<V>>();
                Box::new(std::array::from_fn(|_| V::default()))
            });
        &group[id as usize & (INLINE_GROUP - 1)]
    }
}

/// A stored id word (`ast::get_assigned_raw_node_id`) in its two parts: whether the id is reserved (it came from a
/// generator's block), and its offset in the reserved range if so, the ordinary id if not. Either is below 2^31.
#[inline]
fn split_raw_id(raw: u32) -> (bool, u32) {
    (raw & ast::BLOCK_ID_TAG != 0, raw & !ast::BLOCK_ID_TAG)
}

/// A link-store key that carries an id word: a node or a symbol.
pub trait IdKey<'db>: Sized + 'db {
    /// Go's checker-local 256-id generator for the key.
    type Generator: Default;
    /// The key's id word; a key without an id gets a reserved one from `generator`.
    fn raw_id(generator: &Self::Generator, key: P<'db, Self>) -> u32;
    /// The key's id word, 0 if it has no id.
    fn assigned_raw_id(key: P<'db, Self>) -> u32;
}

impl<'db> IdKey<'db> for Node<'db> {
    type Generator = ast::NodeIdGenerator;
    #[inline]
    fn raw_id(generator: &Self::Generator, key: P<'db, Self>) -> u32 {
        generator.get_raw_node_id(key)
    }
    #[inline]
    fn assigned_raw_id(key: P<'db, Self>) -> u32 {
        ast::get_assigned_raw_node_id(key)
    }
}

impl<'db> IdKey<'db> for Symbol<'db> {
    type Generator = ast::SymbolIdGenerator;
    #[inline]
    fn raw_id(generator: &Self::Generator, key: P<'db, Self>) -> u32 {
        generator.get_raw_symbol_id(key)
    }
    #[inline]
    fn assigned_raw_id(key: P<'db, Self>) -> u32 {
        ast::get_assigned_raw_symbol_id(key)
    }
}

/// Go `nodeLinkStore` and `symbolLinkStore`: links found by the key's id.
///
/// A key without an id gets one from a checker-local 256-id block of a reserved high range, on `get` and `try_get`
/// alike, as in Go. A symbol's reserved id is observable: unique-symbol internal names embed it, and the node builder
/// counts their length toward truncation. The AST stores such an id as a tagged 32-bit word (`split_raw_id`); its
/// offset in the reserved range indexes `block_store`, and an ordinary id assigned elsewhere indexes
/// `ordinary_store`, so the two ranges cannot alias.
///
/// The id store `S` decides where the values live: see the three aliases below.
pub struct SplitIdStore<'db, K: IdKey<'db>, S> {
    generator: K::Generator,
    pub block_store: S, // public for the integration tests
    ordinary_store: S,
}

/// Values in the table itself (`InlineIdStore`). Its one user, `symbol_node_links`, holds a 4-byte symbol handle per
/// node.
pub type NodeLinkStore<'db, V> = SplitIdStore<'db, Node<'db>, InlineIdStore<V>>;
/// As `NodeLinkStore`, for symbols. Its one user, `merged_symbols`, holds a 4-byte symbol handle per symbol.
pub type SymbolLinkStore<'db, V> = SplitIdStore<'db, Symbol<'db>, InlineIdStore<V>>;
/// Symbol values indexed by id in first-access order.
pub type SymbolArenaLinkStore<'db, V> = SplitIdStore<'db, Symbol<'db>, IdLinkStore<V>>;

impl<'db, K: IdKey<'db>, S: Default> Default for SplitIdStore<'db, K, S> {
    fn default() -> Self {
        SplitIdStore {
            generator: K::Generator::default(),
            block_store: S::default(),
            ordinary_store: S::default(),
        }
    }
}

impl<'db, K: IdKey<'db>, S> SplitIdStore<'db, K, S> {
    /// The store and the id in it for a non-zero id word.
    #[inline]
    fn store(&self, raw: u32) -> (&S, u32) {
        let (block, id) = split_raw_id(raw);
        (if block { &self.block_store } else { &self.ordinary_store }, id)
    }

    #[inline]
    fn store_mut(&mut self, raw: u32) -> (&mut S, u32) {
        let (block, id) = split_raw_id(raw);
        (if block { &mut self.block_store } else { &mut self.ordinary_store }, id)
    }
}

impl<'db, K: IdKey<'db>, V> SplitIdStore<'db, K, InlineIdStore<V>> {
    /// Slots in allocated groups, including defaults for the unused IDs.
    pub(crate) fn slots(&self) -> impl Iterator<Item = &V> {
        [&self.block_store, &self.ordinary_store]
            .into_iter()
            .flat_map(|store| store.blocks.iter().flatten())
            .flat_map(|block| block.iter().flatten())
            .flat_map(|group| group.iter())
    }

    #[must_use]
    pub fn fork(&self) -> Self
    where
        V: Clone,
    {
        SplitIdStore {
            generator: K::Generator::default(),
            block_store: self.block_store.clone(),
            ordinary_store: self.ordinary_store.clone(),
        }
    }

    /// `None` if no id of the key's group of 32 has links yet; otherwise the key's value, unset if the key itself
    /// never had links (`InlineIdStore`).
    #[inline]
    pub fn try_get(&self, key: P<'db, K>) -> Option<&V> {
        self.try_get_raw(K::raw_id(&self.generator, key))
    }

    /// `try_get` for a non-zero id word already loaded from the key.
    #[inline]
    pub(crate) fn try_get_raw(&self, raw: u32) -> Option<&V> {
        let (store, id) = self.store(raw);
        store.try_get(id)
    }

    /// `try_get` that returns `None` for a key without an id instead of assigning one (no side effect).
    #[inline]
    pub fn try_get_if_id_assigned(&self, key: P<'db, K>) -> Option<&V> {
        match K::assigned_raw_id(key) {
            0 => None,
            raw => self.try_get_raw(raw),
        }
    }
}

impl<'db, K: IdKey<'db>, V: Default> SplitIdStore<'db, K, InlineIdStore<V>> {
    /// The key's links, created on first use.
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub fn get(&mut self, key: P<'db, K>) -> &V {
        let (store, id) = self.store_mut(K::raw_id(&self.generator, key));
        store.get(id)
    }
}

impl<'db, K: IdKey<'db>, V> SplitIdStore<'db, K, IdLinkStore<V>> {
    #[must_use]
    pub(crate) fn fork(&self) -> Self
    where
        V: Clone,
    {
        SplitIdStore {
            generator: K::Generator::default(),
            block_store: self.block_store.clone(),
            ordinary_store: self.ordinary_store.clone(),
        }
    }

    #[inline]
    pub(crate) fn try_get(&self, key: P<'db, K>) -> Option<&V> {
        let (store, id) = self.store(K::raw_id(&self.generator, key));
        store.try_get(id)
    }

    /// `try_get` that returns `None` for a key without an id instead of assigning one (no side effect, no call:
    /// for fast paths whose fallback does the `get`).
    #[inline]
    pub fn try_get_if_id_assigned(&self, key: P<'db, K>) -> Option<&V> {
        let raw = K::assigned_raw_id(key);
        if raw == 0 {
            return None;
        }
        let (store, id) = self.store(raw);
        store.try_get(id)
    }
}

impl<'db, K: IdKey<'db>, V: Default> SplitIdStore<'db, K, IdLinkStore<V>> {
    /// Publish the complete record for a fresh key before passing it to another checker operation.
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub(crate) fn insert_new(&mut self, key: P<'db, K>, value: V) {
        let (store, id) = self.store_mut(K::raw_id(&self.generator, key));
        store.create(id, value);
    }

    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub fn get(&mut self, key: P<'db, K>) -> &V {
        let (store, id) = self.store_mut(K::raw_id(&self.generator, key));
        store.get(id)
    }
}

/// Go `nodeLinkStore` with per-id presence. Reserved ids are compact and indexed. Nodes with
/// ordinary ids assigned before this checker sees them use a sparse map and separate pages.
pub struct NodeValueLinkStore<V> {
    generator: ast::NodeIdGenerator,
    reserved: IdLinkStore<V>,
    ordinary: FxHashMap<u32, u32>,
    values: Records<V>,
}

impl<V> Default for NodeValueLinkStore<V> {
    fn default() -> Self {
        Self {
            generator: ast::NodeIdGenerator::default(),
            reserved: IdLinkStore::default(),
            ordinary: FxHashMap::default(),
            values: Records::default(),
        }
    }
}

impl<V> NodeValueLinkStore<V> {
    #[inline]
    fn try_get_id(&self, raw: u32) -> Option<&V> {
        if let (true, key) = split_raw_id(raw) {
            self.reserved.try_get(key)
        } else {
            Some(&self.values[*self.ordinary.get(&raw)? as usize])
        }
    }

    #[inline]
    pub fn try_get<'db>(&self, node: P<'db, Node<'db>>) -> Option<&V> {
        self.try_get_id(self.generator.get_raw_node_id(node))
    }

    #[inline]
    pub fn try_get_if_id_assigned<'db>(&self, node: P<'db, Node<'db>>) -> Option<&V> {
        let raw = ast::get_assigned_raw_node_id(node);
        if raw == 0 {
            return None;
        }
        self.try_get_id(raw)
    }

    #[inline]
    pub fn has<'db>(&self, node: P<'db, Node<'db>>) -> bool {
        self.try_get(node).is_some()
    }

    #[must_use]
    pub fn fork(&self) -> Self
    where
        V: Clone,
    {
        Self {
            generator: ast::NodeIdGenerator::default(),
            reserved: self.reserved.clone(),
            ordinary: self.ordinary.clone(),
            values: self.values.clone(),
        }
    }
}

impl<V: Default> NodeValueLinkStore<V> {
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub fn get<'db>(&mut self, node: P<'db, Node<'db>>) -> &V {
        let id = self.ensure(node);
        &self[id]
    }
}

/// An append-only record number. Keep the number through recursive calls and borrow the
/// record only for the immediate read or write. The key type prevents mixing up record kinds.
pub(crate) struct LinkId<V> {
    index: u32,
    ordinary: bool,
    marker: std::marker::PhantomData<fn() -> V>,
}

impl<V> LinkId<V> {
    #[inline]
    fn new(index: u32, ordinary: bool) -> Self {
        Self { index, ordinary, marker: std::marker::PhantomData }
    }
}

impl<V> Copy for LinkId<V> {}
impl<V> Clone for LinkId<V> {
    fn clone(&self) -> Self {
        *self
    }
}

/// A value-symbol link id stored on the resolution stack. Keep the full slot
/// number and store selector without the three padding bytes in a normal id.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(C, packed)]
pub(crate) struct ResolutionLink {
    index: u32,
    ordinary: bool,
}

impl<'db: 'cx, 'cx> From<LinkId<ValueSymbolLinks<'db, 'cx>>> for ResolutionLink {
    #[inline]
    fn from(id: LinkId<ValueSymbolLinks<'db, 'cx>>) -> Self {
        Self { index: id.index, ordinary: id.ordinary }
    }
}

impl ResolutionLink {
    #[inline]
    pub(crate) fn id<'db: 'cx, 'cx>(self) -> LinkId<ValueSymbolLinks<'db, 'cx>> {
        LinkId::new(self.index, self.ordinary)
    }
}

impl<'db, K: 'db, V> std::ops::Index<LinkId<V>> for LinkStore<'db, K, V> {
    type Output = V;
    #[inline]
    fn index(&self, id: LinkId<V>) -> &V {
        &self.records[id.index as usize]
    }
}

impl<'db, K: 'db, V> std::ops::IndexMut<LinkId<V>> for LinkStore<'db, K, V> {
    #[inline]
    fn index_mut(&mut self, id: LinkId<V>) -> &mut V {
        &mut self.records[id.index as usize]
    }
}

impl<'db, K: IdKey<'db>, V> std::ops::Index<LinkId<V>> for SplitIdStore<'db, K, IdLinkStore<V>> {
    type Output = V;
    #[inline]
    fn index(&self, id: LinkId<V>) -> &V {
        let store = if id.ordinary { &self.ordinary_store } else { &self.block_store };
        store.value(id.index)
    }
}

impl<'db, K: IdKey<'db>, V: Default> SplitIdStore<'db, K, IdLinkStore<V>> {
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub(crate) fn ensure(&mut self, key: P<'db, K>) -> LinkId<V> {
        let raw = K::raw_id(&self.generator, key);
        let (store, id) = self.store_mut(raw);
        let index = store.ensure(id);
        LinkId::new(index, raw & ast::BLOCK_ID_TAG == 0)
    }
}

impl<V> std::ops::Index<LinkId<V>> for NodeValueLinkStore<V> {
    type Output = V;
    #[inline]
    fn index(&self, id: LinkId<V>) -> &V {
        if id.ordinary { &self.values[id.index as usize] } else { self.reserved.value(id.index) }
    }
}

impl<V: Default> NodeValueLinkStore<V> {
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub(crate) fn ensure<'db>(&mut self, node: P<'db, Node<'db>>) -> LinkId<V> {
        let raw = self.generator.get_raw_node_id(node);
        if let (true, key) = split_raw_id(raw) {
            let index = self.reserved.ensure(key);
            LinkId::new(index, false)
        } else {
            let index = *self.ordinary.entry(raw).or_insert_with(|| {
                crate::sitecount::hit("links", std::any::type_name::<V>());
                self.values.push(V::default())
            });
            LinkId::new(index, true)
        }
    }
}

impl<'db, K: IdKey<'db>, V> std::ops::Index<LinkId<V>> for SplitIdStore<'db, K, InlineIdStore<V>> {
    type Output = V;
    #[inline]
    fn index(&self, id: LinkId<V>) -> &V {
        let store = if id.ordinary { &self.ordinary_store } else { &self.block_store };
        store.try_get(id.index).expect("allocated link")
    }
}

impl<'db, K: IdKey<'db>, V: Default> SplitIdStore<'db, K, InlineIdStore<V>> {
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub(crate) fn ensure(&mut self, key: P<'db, K>) -> LinkId<V> {
        let raw = K::raw_id(&self.generator, key);
        let (store, id) = self.store_mut(raw);
        store.get(id);
        LinkId::new(id, raw & ast::BLOCK_ID_TAG == 0)
    }
}

// Constant-time estimates for checker retirement. Include the capacity of the index, record
// pages and sparse tables. Nested payloads such as the file worklists are excluded.
trait StorageBytes {
    fn storage_bytes(&self) -> usize;
}

impl<K, V> StorageBytes for LinkStore<'_, K, V> {
    fn storage_bytes(&self) -> usize {
        self.slots.capacity() * size_of::<LinkSlot>() + self.records.storage_bytes()
    }
}

impl<V> StorageBytes for IdLinkStore<V> {
    fn storage_bytes(&self) -> usize {
        self.group_bytes + self.index.capacity() * size_of::<Option<Box<IdGroup<V>>>>()
    }
}

impl<V> StorageBytes for InlineIdStore<V> {
    fn storage_bytes(&self) -> usize {
        self.block_bytes + self.blocks.capacity() * size_of::<Option<Box<InlineBlock<V>>>>()
    }
}

impl<'db, K: IdKey<'db>, S: StorageBytes> StorageBytes for SplitIdStore<'db, K, S> {
    fn storage_bytes(&self) -> usize {
        self.block_store.storage_bytes() + self.ordinary_store.storage_bytes()
    }
}

impl<V> StorageBytes for NodeValueLinkStore<V> {
    fn storage_bytes(&self) -> usize {
        self.reserved.storage_bytes()
            + self.values.storage_bytes()
            + self.ordinary.capacity() * size_of::<(u32, u32)>()
    }
}

impl Checker<'_, '_> {
    /// Estimated heap capacity of this checker's link tables. Excludes allocations owned
    /// by individual records, the graph arena, and allocator overhead.
    pub fn link_storage_bytes(&self) -> usize {
        self.merged_symbols.storage_bytes()
            + self.node_links.storage_bytes()
            + self.signature_links.storage_bytes()
            + self.symbol_node_links.storage_bytes()
            + self.type_node_links.storage_bytes()
            + self.enum_member_links.storage_bytes()
            + self.assertion_links.storage_bytes()
            + self.array_literal_links.storage_bytes()
            + self.switch_statement_links.storage_bytes()
            + self.jsx_element_links.storage_bytes()
            + self.computed_name_links.storage_bytes()
            + self.symbol_reference_links.slots.capacity() * size_of::<ReferenceKindsSlot>()
            + self.value_symbol_links.storage_bytes()
            + self.mapped_symbol_links.storage_bytes()
            + self.deferred_symbol_links.storage_bytes()
            + self.alias_symbol_links.storage_bytes()
            + self.module_symbol_links.storage_bytes()
            + self.late_bound_links.storage_bytes()
            + self.export_type_links.storage_bytes()
            + self.members_and_exports_links.storage_bytes()
            + self.type_alias_links.storage_bytes()
            + self.declared_type_links.storage_bytes()
            + self.spread_links.storage_bytes()
            + self.variance_links.storage_bytes()
            + self.reverse_mapped_symbol_links.storage_bytes()
            + self.marked_assignment_symbol_links.storage_bytes()
            + self.symbol_container_links.storage_bytes()
            + self.source_file_links.storage_bytes()
    }
}

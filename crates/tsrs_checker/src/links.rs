use crate::*;
use std::sync::atomic::{AtomicU32, Ordering};
use tsrs_core::{PKey, PSlot};

/// Go `core.LinkStore` keyed by node or symbol identity.
///
/// Most of the checker's link stores use this type; `SymbolReferenceLinkStore`, `NodeLinkStore`,
/// `NodeValueLinkStore` (both Go `nodeLinkStore`), `SymbolArenaLinkStore` and `SymbolLinkStore` (both Go
/// `symbolLinkStore`) below cover the rest. (The node builder's link stores use `tsrs_core::LinkStore`.) Values live
/// in the arena, so `get` hands out a `Copy` pointer whose `Cell` fields are mutated in place.
///
/// Keyed by the key's identity like Go's `map[K]*V`. A slot is the key (`P::key`: its handle with compressed
/// pointers, else its address) and the value's index (8 or 12 bytes, 4-aligned) instead of two pointers, and
/// the values live in fixed-size arena chunks in first-access order (stable addresses, as before). 5.1M links
/// in 26 stores on the private monorepo single.
///
/// Stable addresses: a chunk is never reallocated, freed or recycled, so a `P<V>` handed out stays valid for
/// the store's lifetime. Callers rely on it: they keep links across accesses that create others, and
/// `run_without_resolved_signature_caching` keeps them in a vector across a nested check.
pub struct LinkStore<K: 'static, V: 'static> {
    slots: hashbrown::HashTable<LinkSlot>,
    chunks: Vec<P<PSlot<V>>>, // first slot of each chunk
    len: u32,
    key: std::marker::PhantomData<P<K>>,
    /// Shared graph: the frozen seed's store, read through; a record is copied on first `get`.
    parent: Option<&'static LinkStore<K, V>>,
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct LinkSlot {
    key: PKey,
    index: u32, // the value's position in `chunks`
}

#[cfg(target_pointer_width = "64")]
const _: () =
    assert!(std::mem::size_of::<LinkSlot>() == if tsrs_core::COMPRESSED_PTRS { 8 } else { 12 });
#[cfg(target_pointer_width = "32")]
const _: () = assert!(std::mem::size_of::<LinkSlot>() == 8);

// Bound unused tails in short stores while keeping every allocated value at a stable address.
// Measurements: notes/data-structure-redesigns.md.
const LINK_CHUNK_SHIFT: u32 = 6;
const LINK_CHUNK: usize = 1 << LINK_CHUNK_SHIFT;

impl<K: 'static, V: 'static> Default for LinkStore<K, V> {
    fn default() -> Self {
        LinkStore {
            slots: hashbrown::HashTable::new(),
            chunks: Vec::new(),
            len: 0,
            key: std::marker::PhantomData,
            parent: None,
        }
    }
}

impl<K: 'static, V: 'static> LinkStore<K, V> {
    #[inline]
    fn hash(key: PKey) -> u64 {
        use std::hash::BuildHasher;
        rustc_hash::FxBuildHasher.hash_one(key)
    }

    #[inline]
    fn address(key: P<K>) -> PKey {
        key.key()
    }

    #[inline]
    fn at(&self, index: u32) -> P<V> {
        debug_assert!(index < self.len);
        #[expect(
            clippy::disallowed_methods,
            reason = "bounds checks on the three link-store lookups: +0.6% instructions, four checkers (notes/lint-paydown-compiler.md)"
        )]
        // SAFETY: every stored index is below `len`, and `chunks` holds `LINK_CHUNK` values per started chunk.
        let chunk = unsafe { *self.chunks.get_unchecked((index >> LINK_CHUNK_SHIFT) as usize) };
        // SAFETY: `chunk` is the first slot of a `LINK_CHUNK`-slot array, and the offset is below `LINK_CHUNK`.
        unsafe { PSlot::nth(chunk, index as usize & (LINK_CHUNK - 1)) }
    }

    #[inline]
    fn index(&self, key: P<K>) -> Option<u32> {
        self.index_by_pkey(Self::address(key))
    }

    #[inline]
    fn index_by_pkey(&self, key: PKey) -> Option<u32> {
        self.slots.find(Self::hash(key), |slot| ({ slot.key }) == key).map(|slot| slot.index)
    }

    #[inline]
    pub(crate) fn try_get(&self, key: P<K>) -> Option<P<V>> {
        match self.index(key) {
            Some(index) => Some(self.at(index)),
            None => self.parent.filter(|_| tsrs_core::sharedgraph::COMPILED_IN)?.try_get(key),
        }
    }

    #[inline]
    pub(crate) fn has(&self, key: P<K>) -> bool {
        self.index(key).is_some()
            || self
                .parent
                .filter(|_| tsrs_core::sharedgraph::COMPILED_IN)
                .is_some_and(|p| p.has(key))
    }

    /// Shared graph: an empty store that reads through to `self` (frozen).
    #[must_use]
    pub(crate) fn fork(&'static self) -> Self {
        LinkStore {
            slots: hashbrown::HashTable::new(),
            chunks: Vec::new(),
            len: 0,
            key: std::marker::PhantomData,
            parent: Some(self),
        }
    }
}

impl<K: 'static, V: Default + LinkCopy + 'static> LinkStore<K, V> {
    /// Returns the links for `key`, creating them on first use. A hit is a probe and no call (so no saved
    /// registers where this is inlined); the first access probes again in `create`.
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub fn get(&mut self, key: impl Into<Option<P<K>>>) -> P<V> {
        // Go pointer keys may be nil; zero is never an arena handle or address.
        let key = key.into().map_or(0, Self::address);
        match self.index_by_pkey(key) {
            Some(index) => self.at(index),
            None => self.create(key),
        }
    }

    /// `get` of a key without links.
    #[cfg_attr(feature = "site-counts", track_caller)]
    #[inline(never)]
    fn create(&mut self, key: PKey) -> P<V> {
        crate::sitecount::hit("links", std::any::type_name::<V>());
        let index = self.len;
        self.slots
            .insert_unique(Self::hash(key), LinkSlot { key, index }, |slot| Self::hash(slot.key));
        if (index as usize).is_multiple_of(LINK_CHUNK) {
            self.chunks.push(PSlot::first(alloc_vec(
                std::iter::repeat_with(|| PSlot(V::default())).take(LINK_CHUNK).collect(),
            )));
        }
        self.len += 1;
        if let Some(frozen) = self
            .parent
            .filter(|_| tsrs_core::sharedgraph::COMPILED_IN)
            .and_then(|p| p.index_by_pkey(key).map(|i| p.at(i)))
        {
            self.at(index).copy_link_from(&frozen);
        }
        self.at(index)
    }
}

/// Shared graph: how a fork copies a link record of the frozen seed into its own store on first access.
///
/// Records made only of `Cell`s copy bitwise (`bitwise_link_copy!`); records that own or point to mutable
/// side objects copy those too.
pub trait LinkCopy {
    fn copy_link_from(&self, frozen: &Self);
}

/// Bitwise copy of a record of `Cell`s.
///
/// # Safety
/// `V` holds only `Cell`s of `Copy` values with no pointer to a mutable side object of its own.
pub unsafe fn copy_cells_bitwise<V>(dst: &V, src: &V) {
    const { assert!(!std::mem::needs_drop::<V>()) };
    // SAFETY: the caller's contract: every byte of `V` is inside a `Cell`, so writing through `dst` is a `Cell` write;
    // `src` and `dst` are distinct records (the frozen seed's and this checker's).
    unsafe {
        std::ptr::copy_nonoverlapping(
            std::ptr::from_ref(src).cast::<u8>(),
            std::ptr::from_ref(dst).cast::<u8>().cast_mut(),
            std::mem::size_of::<V>(),
        );
    };
}

#[macro_export]
macro_rules! bitwise_link_copy {
    ($($t:ty),* $(,)?) => {
        $(impl $crate::links::LinkCopy for $t {
            #[inline]
            fn copy_link_from(&self, frozen: &Self) {
                // SAFETY: a record of `Cell`s of `Copy` values (listed by hand in links.rs).
                unsafe { $crate::links::copy_cells_bitwise(self, frozen) }
            }
        })*
    };
}

bitwise_link_copy!(Cell<u64>, Cell<u32>, Cell<Option<P<Symbol>>>);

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
    pub(crate) fn fork(&'static self) -> Self {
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
    pub fn add_reference_kinds(&mut self, symbol: P<Symbol>, meaning: SymbolFlags) {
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
    pub fn reference_kinds(&self, symbol: P<Symbol>) -> SymbolFlags {
        let key = symbol.key();
        self.slots.find(Self::hash(key), |s| s.key == key).map_or(SymbolFlags::None, |s| s.kinds)
    }
}

/// Links keyed by a node/symbol id (Go `PagedLinkStore`-backed stores).
///
/// Like Go, the id is looked up by indexing, not hashing: a group of `ID_GROUP` consecutive ids holds 2 bytes
/// per id (the slot's offset from the group's first slot, 0 = no links), found through a vector indexed by
/// group number (one `Option<P<IdGroup>>` per group of the id space below the highest id seen). The groups
/// and the values live in the arena (the values in fixed-size chunks, in first-access order). Stable
/// addresses: chunks are never reallocated, freed or recycled, so a `P<V>` stays valid for the store's
/// lifetime (`value_symbol_links` callers keep links across other accesses).
///
/// Node and symbol ids come from process-wide counters in per-thread blocks of 1,024, so with several
/// checkers one checker's links are dense in its own blocks and spread thinly over the other checkers' (every
/// checker touches most lib symbols, whichever checker numbered them). Groups are small (128 ids, 264 bytes)
/// so that a thinly used block costs little: the 1,024-id pages they replace were 14% full on vscode at 64
/// checkers, and the ids-to-slots tables took 3.3 MB per checker (notes/mem-64.md). A group whose offsets
/// outgrow 16 bits (a link made more than 65,535 links after the group's first) gets a 4-byte-per-id dense
/// form, as the narrow pages did.
///
/// An id is the 31 bits `split_raw_id` leaves of a stored id word, so every id takes the indexed path. (Go
/// stops at 16M ids and hashes the ones above; a program past 16M paid for that hash on every lookup,
/// notes/perf-dense-link-id-cap.md.) The index grows to the highest id its checker has seen: 4 bytes per 128
/// ids, 64 MiB at the top of the range, which only 2^31 symbols reach.
pub struct IdLinkStore<V: 'static> {
    pub index: Vec<Option<P<IdGroup>>>,
    chunks: Vec<P<PSlot<V>>>, // first slot of each chunk
    len: u32,
    /// Shared graph: as `LinkStore::parent`.
    parent: Option<&'static IdLinkStore<V>>,
}

/// Slots as `slot - before` (0 = no links); `before` is one less than the first slot the group got (wrapping; slots
/// only grow). When an offset does not fit, `dense` points at the 4-byte form (`slot + 1`, 0 = no links), which takes
/// every later link; the offsets already in `slots` stay as they are and still name their slots.
#[repr(C)]
#[expect(
    clippy::too_long_first_doc_paragraph,
    reason = "Public for the integration tests; the comment keeps its upstream wording."
)]
pub struct IdGroup {
    before: u32,
    pub dense: Cell<Option<P<[Cell<u32>; ID_GROUP]>>>,
    slots: [Cell<u16>; ID_GROUP],
}

#[cfg(target_pointer_width = "64")]
const _: () =
    assert!(std::mem::size_of::<IdGroup>() == if tsrs_core::COMPRESSED_PTRS { 264 } else { 272 });
#[cfg(target_pointer_width = "32")]
const _: () = assert!(std::mem::size_of::<IdGroup>() == 264);

/// Preserves the configuration entry point used by embedders.
///
/// Kept for embedders (tsrslint) and the pool, which chose sparse id pages for multi-checker runs: the groups
/// above made the sparse form unnecessary, so these are inert and `TSRS_SPARSE_ID_PAGES` is ignored.
pub fn set_multiple_checkers(_multiple: bool) {}

/// See `set_multiple_checkers`.
pub fn set_sparse_id_pages(_on: bool) {}

const ID_LINK_CHUNK_SHIFT: u32 = 12;
const ID_LINK_CHUNK: usize = 1 << ID_LINK_CHUNK_SHIFT;
const ID_GROUP_SHIFT: u32 = 7;
const ID_GROUP: usize = 1 << ID_GROUP_SHIFT;

impl<V: 'static> Default for IdLinkStore<V> {
    fn default() -> Self {
        IdLinkStore { index: Vec::new(), chunks: Vec::new(), len: 0, parent: None }
    }
}

impl<V: 'static> IdLinkStore<V> {
    #[inline]
    fn at(&self, slot: u32) -> P<V> {
        debug_assert!(slot < self.len);
        #[expect(
            clippy::disallowed_methods,
            reason = "measured with the other link-store lookups (see LinkStore::at)"
        )]
        // SAFETY: every stored slot is below `len`; chunks hold `ID_LINK_CHUNK` values per started chunk.
        unsafe {
            PSlot::nth(
                *self.chunks.get_unchecked((slot >> ID_LINK_CHUNK_SHIFT) as usize),
                slot as usize & (ID_LINK_CHUNK - 1),
            )
        }
    }

    #[inline]
    fn slot(&self, id: u32) -> Option<u32> {
        let group = (*self.index.get((id >> ID_GROUP_SHIFT) as usize)?)?;
        let i = id as usize & (ID_GROUP - 1);
        // A nonzero offset stays right after the group turns dense (`IdGroup`), so only a zero needs the dense form.
        match group.slots[i].get() {
            0 => Self::dense_slot(group.dense.get()?, i),
            offset => Some(group.before.wrapping_add(offset as u32)),
        }
    }

    /// Inline: a call here would make every caller that inlines `slot` save registers on its hit path
    /// (`get_type_of_symbol`'s cached-type return).
    #[inline]
    fn dense_slot(dense: P<[Cell<u32>; ID_GROUP]>, i: usize) -> Option<u32> {
        dense[i].get().checked_sub(1)
    }

    #[inline]
    pub fn try_get(&self, id: u32) -> Option<P<V>> {
        match self.slot(id) {
            Some(slot) => Some(self.at(slot)),
            None => self.parent.filter(|_| tsrs_core::sharedgraph::COMPILED_IN)?.try_get(id),
        }
    }

    /// Shared graph: an empty store that reads through to `self` (frozen).
    #[must_use]
    fn fork(&'static self) -> Self {
        IdLinkStore { parent: Some(self), ..Self::default() }
    }
}

impl<V: Default + LinkCopy + 'static> IdLinkStore<V> {
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub fn get(&mut self, id: u32) -> P<V> {
        if let Some(slot) = self.slot(id) {
            return self.at(slot);
        }
        self.create(id)
    }

    #[inline(never)]
    #[cfg_attr(feature = "site-counts", track_caller)]
    fn create(&mut self, id: u32) -> P<V> {
        crate::sitecount::hit("links", std::any::type_name::<V>());
        let slot = self.len;
        if (slot as usize).is_multiple_of(ID_LINK_CHUNK) {
            self.chunks.push(PSlot::first(alloc_vec(
                std::iter::repeat_with(|| PSlot(V::default())).take(ID_LINK_CHUNK).collect(),
            )));
        }
        self.len += 1;
        let group_index = (id >> ID_GROUP_SHIFT) as usize;
        grow_index(&mut self.index, group_index);
        let i = id as usize & (ID_GROUP - 1);
        let group = *self.index[group_index].get_or_insert_with(|| {
            P::new(IdGroup {
                before: slot.wrapping_sub(1),
                dense: Cell::new(None),
                slots: [const { Cell::new(0) }; ID_GROUP],
            })
        });
        if let Some(dense) = group.dense.get() {
            dense[i].set(slot + 1);
        } else {
            match u16::try_from(slot.wrapping_sub(group.before)) {
                Ok(offset) if offset != 0 => group.slots[i].set(offset),
                _ => {
                    let dense: [Cell<u32>; ID_GROUP] = std::array::from_fn(|j| {
                        Cell::new(match group.slots[j].get() {
                            0 => 0,
                            offset => group.before.wrapping_add(offset as u32) + 1,
                        })
                    });
                    dense[i].set(slot + 1);
                    group.dense.set(Some(P::new(dense)));
                }
            }
        }
        if let Some(frozen) =
            self.parent.filter(|_| tsrs_core::sharedgraph::COMPILED_IN).and_then(|p| p.try_get(id))
        {
            self.at(slot).copy_link_from(&frozen);
        }
        self.at(slot)
    }
}

/// Makes `index[at]` exist. Grows by a quarter, not double: ids keep arriving in every checker's blocks for the
/// whole run, so an id store's index ends near the top of the id space in every checker.
fn grow_index<T>(index: &mut Vec<Option<T>>, at: usize) {
    if at >= index.len() {
        let need = at + 1;
        if need > index.capacity() {
            index.reserve_exact((need - index.len()).max(index.len() / 4));
        }
        index.resize_with(need, || None);
    }
}

/// Links keyed by a node or symbol id whose value is small (a 4-byte handle), stored in the table itself: no
/// slot, no offset, no separate value chunk.
///
/// Ids map through two levels that follow the per-thread id blocks of 1,024 (`ast::use_id_blocks`):
/// `blocks[id >> 10]` points at an arena table of 32 group pointers, and a group is an arena array of 32
/// values (`[V; 32]`, 128 bytes for a 4-byte `V`), allocated on the first access to one of its ids and
/// default (unset) until written. A checker's own id blocks fill their groups; the blocks other checkers
/// numbered get a 128-byte table and only the groups they touch (notes/mem-dense-link-tables.md: 0.98 / 0.67
/// of a group's ids have links at 1 / 32 checkers on vscode, against 0.98 / 0.41 for 128-id groups).
///
/// Stable addresses: groups and tables are arena objects that are never freed, moved or recycled (like
/// `IdLinkStore`'s groups and chunks), so a value handed out stays where it is for the store's lifetime.
/// Callers keep the reference across later accesses that create other links (`get_resolved_symbol` holds it
/// across `resolve_name`). Values are handed out as `&'static V`, not `P<V>`: a cell of a 4-byte value is
/// 4-aligned, and a `P` handle names 8-byte units.
///
/// Unlike `IdLinkStore`, the store cannot tell an id whose links were never created from one whose links are
/// unset: both read as `V::default()`. That is the same answer for every reader of a value whose fields are
/// all unset by default (`SymbolNodeLinks`).
///
/// Ids are 31 bits, as `IdLinkStore`'s; the block index takes 4 bytes per 1,024 ids, 8 MiB at the top of the range.
pub struct InlineIdStore<V: 'static> {
    blocks: Vec<Option<P<InlineBlock<V>>>>,
    /// Shared graph: the frozen seed's store; a new group starts as a copy of the parent's group.
    parent: Option<&'static InlineIdStore<V>>,
}

const INLINE_GROUP_SHIFT: u32 = 5;
const INLINE_GROUP: usize = 1 << INLINE_GROUP_SHIFT;
/// One second-level table per id block (`ast::use_id_blocks` takes 1,024 ids at a time).
const INLINE_BLOCK_SHIFT: u32 = 10;
const INLINE_BLOCK_GROUPS: usize = 1 << (INLINE_BLOCK_SHIFT - INLINE_GROUP_SHIFT);

type InlineGroup<V> = [V; INLINE_GROUP];
type InlineBlock<V> = [Cell<Option<P<InlineGroup<V>>>>; INLINE_BLOCK_GROUPS];

impl<V: 'static> Default for InlineIdStore<V> {
    fn default() -> Self {
        InlineIdStore { blocks: Vec::new(), parent: None }
    }
}

impl<V: 'static> InlineIdStore<V> {
    /// The id's value in this store's own groups, without the parent's.
    #[inline]
    fn own(&self, id: u32) -> Option<&'static V> {
        let block = (*self.blocks.get((id >> INLINE_BLOCK_SHIFT) as usize)?)?;
        let group =
            block.get()[(id >> INLINE_GROUP_SHIFT) as usize & (INLINE_BLOCK_GROUPS - 1)].get()?;
        Some(&group.get()[id as usize & (INLINE_GROUP - 1)])
    }

    #[inline]
    pub fn try_get(&self, id: u32) -> Option<&'static V> {
        match self.own(id) {
            Some(v) => Some(v),
            None => self.parent.filter(|_| tsrs_core::sharedgraph::COMPILED_IN)?.try_get(id),
        }
    }

    /// Shared graph: an empty store that reads through to `self` (frozen).
    #[must_use]
    fn fork(&'static self) -> Self {
        InlineIdStore { blocks: Vec::new(), parent: Some(self) }
    }
}

impl<V: Default + LinkCopy + 'static> InlineIdStore<V> {
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub fn get(&mut self, id: u32) -> &'static V {
        if let Some(value) = self.own(id) {
            return value;
        }
        self.create(id)
    }

    /// The value of an id whose group does not exist yet: allocates the block table and the group.
    #[inline(never)]
    #[cfg_attr(feature = "site-counts", track_caller)]
    fn create(&mut self, id: u32) -> &'static V {
        crate::sitecount::hit("links", std::any::type_name::<V>());
        let b = (id >> INLINE_BLOCK_SHIFT) as usize;
        grow_index(&mut self.blocks, b);
        let block =
            *self.blocks[b].get_or_insert_with(|| P::new(std::array::from_fn(|_| Cell::new(None))));
        let cell = &block.get()[(id >> INLINE_GROUP_SHIFT) as usize & (INLINE_BLOCK_GROUPS - 1)];
        let group: P<InlineGroup<V>> = P::new(std::array::from_fn(|_| V::default()));
        if let Some(p) = self.parent.filter(|_| tsrs_core::sharedgraph::COMPILED_IN) {
            let first = id & !(INLINE_GROUP as u32 - 1);
            if let Some(frozen) = p.own(first) {
                let frozen_group: &'static [V] = std::slice::from_ref(frozen);
                // SAFETY: `frozen` is the first value of the parent's group array of INLINE_GROUP values.
                let frozen_group =
                    unsafe { std::slice::from_raw_parts(frozen_group.as_ptr(), INLINE_GROUP) };
                for (dst, src) in group.get().iter().zip(frozen_group) {
                    dst.copy_link_from(src);
                }
            }
        }
        cell.set(Some(group));
        &group.get()[id as usize & (INLINE_GROUP - 1)]
    }
}

/// A stored id word (`ast::get_assigned_raw_node_id`) in its two parts: whether the id is reserved (it came from a
/// generator's block), and its offset in the reserved range if so, the ordinary id if not. Either is below 2^31.
#[inline]
fn split_raw_id(raw: u32) -> (bool, u32) {
    (raw & ast::BLOCK_ID_TAG != 0, raw & !ast::BLOCK_ID_TAG)
}

/// A link-store key that carries an id word: a node or a symbol.
pub trait IdKey: Sized + 'static {
    /// Go's checker-local 256-id generator for the key.
    type Generator: Default;
    /// The key's id word; a key without an id gets a reserved one from `generator`.
    fn raw_id(generator: &Self::Generator, key: P<Self>) -> u32;
    /// The key's id word, 0 if it has no id.
    fn assigned_raw_id(key: P<Self>) -> u32;
}

impl IdKey for Node {
    type Generator = ast::NodeIdGenerator;
    #[inline]
    fn raw_id(generator: &Self::Generator, key: P<Self>) -> u32 {
        generator.get_raw_node_id(key)
    }
    #[inline]
    fn assigned_raw_id(key: P<Self>) -> u32 {
        ast::get_assigned_raw_node_id(key)
    }
}

impl IdKey for Symbol {
    type Generator = ast::SymbolIdGenerator;
    #[inline]
    fn raw_id(generator: &Self::Generator, key: P<Self>) -> u32 {
        generator.get_raw_symbol_id(key)
    }
    #[inline]
    fn assigned_raw_id(key: P<Self>) -> u32 {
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
pub struct SplitIdStore<K: IdKey, S> {
    generator: K::Generator,
    pub block_store: S, // public for the integration tests
    ordinary_store: S,
}

/// Values in the table itself (`InlineIdStore`). Its one user, `symbol_node_links`, holds a 4-byte symbol handle per
/// node.
pub type NodeLinkStore<V> = SplitIdStore<Node, InlineIdStore<V>>;
/// As `NodeLinkStore`, for symbols. Its one user, `merged_symbols`, holds a 4-byte symbol handle per symbol.
pub type SymbolLinkStore<V> = SplitIdStore<Symbol, InlineIdStore<V>>;
/// Values in arena chunks, handed out as `P<V>` (`IdLinkStore`).
pub type SymbolArenaLinkStore<V> = SplitIdStore<Symbol, IdLinkStore<V>>;

impl<K: IdKey, S: Default> Default for SplitIdStore<K, S> {
    fn default() -> Self {
        SplitIdStore {
            generator: K::Generator::default(),
            block_store: S::default(),
            ordinary_store: S::default(),
        }
    }
}

impl<K: IdKey, S> SplitIdStore<K, S> {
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

impl<K: IdKey, V: 'static> SplitIdStore<K, InlineIdStore<V>> {
    /// Shared graph: see `InlineIdStore::fork`.
    #[must_use]
    pub fn fork(&'static self) -> Self {
        SplitIdStore {
            generator: K::Generator::default(),
            block_store: self.block_store.fork(),
            ordinary_store: self.ordinary_store.fork(),
        }
    }

    /// `None` if no id of the key's group of 32 has links yet; otherwise the key's value, unset if the key itself
    /// never had links (`InlineIdStore`).
    #[inline]
    pub fn try_get(&self, key: P<K>) -> Option<&'static V> {
        self.try_get_raw(K::raw_id(&self.generator, key))
    }

    /// `try_get` for a non-zero id word already loaded from the key.
    #[inline]
    pub(crate) fn try_get_raw(&self, raw: u32) -> Option<&'static V> {
        let (store, id) = self.store(raw);
        store.try_get(id)
    }

    /// `try_get` that returns `None` for a key without an id instead of assigning one (no side effect).
    #[inline]
    pub fn try_get_if_id_assigned(&self, key: P<K>) -> Option<&'static V> {
        match K::assigned_raw_id(key) {
            0 => None,
            raw => self.try_get_raw(raw),
        }
    }
}

impl<K: IdKey, V: Default + LinkCopy + 'static> SplitIdStore<K, InlineIdStore<V>> {
    /// The key's links, created on first use. The reference stays valid for the store's lifetime (`InlineIdStore`).
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub fn get(&mut self, key: P<K>) -> &'static V {
        let (store, id) = self.store_mut(K::raw_id(&self.generator, key));
        store.get(id)
    }
}

impl<K: IdKey, V: 'static> SplitIdStore<K, IdLinkStore<V>> {
    /// Shared graph: see `IdLinkStore::fork`.
    #[must_use]
    pub(crate) fn fork(&'static self) -> Self {
        SplitIdStore {
            generator: K::Generator::default(),
            block_store: self.block_store.fork(),
            ordinary_store: self.ordinary_store.fork(),
        }
    }

    #[inline]
    pub(crate) fn try_get(&self, key: P<K>) -> Option<P<V>> {
        let (store, id) = self.store(K::raw_id(&self.generator, key));
        store.try_get(id)
    }

    /// `try_get` that returns `None` for a key without an id instead of assigning one (no side effect, no call:
    /// for fast paths whose fallback does the `get`).
    #[inline]
    pub fn try_get_if_id_assigned(&self, key: P<K>) -> Option<P<V>> {
        let raw = K::assigned_raw_id(key);
        if raw == 0 {
            return None;
        }
        let (store, id) = self.store(raw);
        store.try_get(id)
    }
}

impl<K: IdKey, V: Default + LinkCopy + 'static> SplitIdStore<K, IdLinkStore<V>> {
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub fn get(&mut self, key: P<K>) -> P<V> {
        let (store, id) = self.store_mut(K::raw_id(&self.generator, key));
        store.get(id)
    }
}

/// Go's `valueSymbolLinks`.
///
/// A symbol that this checker has made has its links in front of it, so that a read of its type is a test and a load.
/// Other symbols have them in a table by id (notes/perf-links-beside-symbols.md).
///
/// A symbol gets its id when its links are first asked for, as in Go, where the id is their key.
pub struct ValueLinkStore {
    /// This checker's number, which the links in front of its symbols hold (`next_owner`).
    owner: u32,
    others: SymbolArenaLinkStore<ValueSymbolLinks>,
    /// Go's `mappedSymbolLinks`, of symbols that don't have them in front (`mapped`).
    other_mapped: LinkStore<Symbol, MappedSymbolLinks>,
}

impl Default for ValueLinkStore {
    fn default() -> Self {
        ValueLinkStore {
            owner: next_owner(),
            others: SymbolArenaLinkStore::default(),
            other_mapped: LinkStore::default(),
        }
    }
}

/// The number of the newest checker.
pub static NEWEST_OWNER: AtomicU32 = AtomicU32::new(0);

/// A number for a new checker. None is given twice: a language server can make checkers for days and still look at a symbol of
/// an early one. When they have run out, a checker gets one that no symbol can hold, and has all links in the table.
fn next_owner() -> u32 {
    // Relaxed: only the numbers count.
    NEWEST_OWNER
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| (n < LAST_OWNER).then_some(n + 1))
        .map_or(u32::MAX, |n| n + 1)
}

/// Links that can lie in front of a symbol that a checker has made.
trait InFront: 'static {
    /// Where the room for them is, in bytes from the symbol.
    fn offset(symbol: &Symbol) -> Option<isize>;
}

impl InFront for ValueSymbolLinks {
    #[inline]
    fn offset(symbol: &Symbol) -> Option<isize> {
        symbol.links_offset()
    }
}

impl InFront for MappedSymbolLinks {
    #[inline]
    fn offset(symbol: &Symbol) -> Option<isize> {
        symbol.mapped_links_offset()
    }
}

#[inline]
fn in_front<L: InFront>(symbol: P<Symbol>) -> Option<&'static L> {
    let offset = L::offset(symbol.get())?;
    // SAFETY: the room for these links is there, in the symbol's allocation. It has their layout (checked in types.rs), only
    // this function reads it, and the zeros it begins with are links without values. Any state is a valid one.
    Some(unsafe { tsrs_core::ptr::arena_neighbor(symbol.get(), offset) })
}

impl ValueLinkStore {
    /// Shared graph: see `IdLinkStore::fork`.
    #[must_use]
    pub(crate) fn fork(&'static self) -> Self {
        ValueLinkStore {
            owner: next_owner(),
            others: self.others.fork(),
            other_mapped: self.other_mapped.fork(),
        }
    }

    /// The state that the links in front of a new symbol of this checker begin with (`Symbol::new_behind_links`).
    #[inline]
    pub fn state_of_new(&self) -> u32 {
        ValueSymbolLinks::state_of_new(self.owner)
    }

    #[inline]
    fn own(&self, symbol: P<Symbol>) -> Option<&'static ValueSymbolLinks> {
        in_front::<ValueSymbolLinks>(symbol).filter(|links| links.owner() == self.owner)
    }

    /// Go's `mappedSymbolLinks`. The members of mapped types that this checker has made have them from the start.
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub fn mapped(&mut self, symbol: P<Symbol>) -> &'static MappedSymbolLinks {
        match self.own_mapped(symbol) {
            Some(links) => links,
            None => self.other_mapped.get(symbol).get(),
        }
    }

    #[inline]
    pub fn try_mapped(&self, symbol: P<Symbol>) -> Option<&'static MappedSymbolLinks> {
        self.own_mapped(symbol).or_else(|| self.other_mapped.try_get(symbol).map(P::get))
    }

    #[inline]
    fn own_mapped(&self, symbol: P<Symbol>) -> Option<&'static MappedSymbolLinks> {
        self.own(symbol)?; // the owner is in the links behind them
        in_front(symbol)
    }

    /// The links, created on first use.
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub fn get(&mut self, symbol: P<Symbol>) -> &'static ValueSymbolLinks {
        match self.own(symbol) {
            Some(links) if links.made() => links,
            own => self.get_new_or_other(symbol, own),
        }
    }

    #[inline(never)]
    #[cfg_attr(feature = "site-counts", track_caller)]
    fn get_new_or_other(
        &mut self,
        symbol: P<Symbol>,
        own: Option<&'static ValueSymbolLinks>,
    ) -> &'static ValueSymbolLinks {
        let Some(links) = own else {
            return self.others.get(symbol).get();
        };
        self.others.generator.get_raw_symbol_id(symbol);
        links.set_made();
        links
    }

    #[inline]
    pub fn try_get(&self, symbol: P<Symbol>) -> Option<&'static ValueSymbolLinks> {
        let Some(links) = self.own(symbol) else {
            return self.others.try_get(symbol).map(P::get);
        };
        self.others.generator.get_raw_symbol_id(symbol);
        links.made().then_some(links)
    }

    #[inline]
    pub fn has(&self, symbol: P<Symbol>) -> bool {
        self.try_get(symbol).is_some()
    }

    /// The resolved type in the links, if there is one. Assigns no id and creates no links.
    #[inline]
    pub fn resolved_type(&self, symbol: P<Symbol>) -> Option<P<Type>> {
        match self.own(symbol) {
            Some(links) => links.resolved_type.get(),
            None => self.others.try_get_if_id_assigned(symbol)?.resolved_type.get(),
        }
    }
}

/// Go `nodeLinkStore` with per-id presence in each page.
///
/// Values are separate arena objects, so their addresses stay stable as pages grow. The ordinary-id
/// map covers nodes assigned an id before this checker first sees them. Rust uses 32-id groups
/// behind a second-level index: Go's 256-id pages increased multi-checker RSS on the public
/// VS Code case because each checker sparsely touches blocks assigned by other checkers.
pub struct NodeValueLinkStore<V: 'static> {
    generator: ast::NodeIdGenerator,
    blocks: Vec<Option<P<NodeValueBlock<V>>>>,
    ordinary: FxHashMap<u64, P<V>>,
    parent: Option<&'static NodeValueLinkStore<V>>,
}

type NodeValueGroup<V> = [Cell<Option<P<V>>>; INLINE_GROUP];
type NodeValueBlock<V> = [Cell<Option<P<NodeValueGroup<V>>>>; INLINE_BLOCK_GROUPS];

impl<V: 'static> Default for NodeValueLinkStore<V> {
    fn default() -> Self {
        Self {
            generator: ast::NodeIdGenerator::default(),
            blocks: Vec::new(),
            ordinary: FxHashMap::default(),
            parent: None,
        }
    }
}

impl<V: 'static> NodeValueLinkStore<V> {
    #[inline]
    fn local(&self, raw: u32) -> Option<P<V>> {
        if let (true, key) = split_raw_id(raw) {
            let block = (*self.blocks.get((key >> INLINE_BLOCK_SHIFT) as usize)?)?;
            let group =
                block[(key >> INLINE_GROUP_SHIFT) as usize & (INLINE_BLOCK_GROUPS - 1)].get()?;
            group[(key as usize) & (INLINE_GROUP - 1)].get()
        } else {
            self.ordinary.get(&u64::from(raw)).copied()
        }
    }

    #[inline]
    fn try_get_id(&self, raw: u32) -> Option<P<V>> {
        self.local(raw).or_else(|| {
            self.parent.filter(|_| tsrs_core::sharedgraph::COMPILED_IN)?.try_get_id(raw)
        })
    }

    #[inline]
    pub fn try_get(&self, node: P<Node>) -> Option<P<V>> {
        self.try_get_id(self.generator.get_raw_node_id(node))
    }

    #[inline]
    pub fn try_get_if_id_assigned(&self, node: P<Node>) -> Option<P<V>> {
        let raw = ast::get_assigned_raw_node_id(node);
        if raw == 0 {
            return None;
        }
        self.try_get_id(raw)
    }

    #[inline]
    pub fn has(&self, node: P<Node>) -> bool {
        self.try_get(node).is_some()
    }

    /// Shared graph: the fork reads the frozen store and copies a link on first mutation.
    #[must_use]
    pub fn fork(&'static self) -> Self {
        Self { parent: Some(self), ..Self::default() }
    }
}

impl<V: Default + LinkCopy + 'static> NodeValueLinkStore<V> {
    #[inline]
    #[cfg_attr(feature = "site-counts", track_caller)]
    pub fn get(&mut self, node: P<Node>) -> P<V> {
        let raw = self.generator.get_raw_node_id(node);
        self.local(raw).unwrap_or_else(|| self.create(raw))
    }

    #[inline(never)]
    #[cfg_attr(feature = "site-counts", track_caller)]
    fn create(&mut self, raw: u32) -> P<V> {
        crate::sitecount::hit("links", std::any::type_name::<V>());
        let value = P::new(V::default());
        if let Some(frozen) = self
            .parent
            .filter(|_| tsrs_core::sharedgraph::COMPILED_IN)
            .and_then(|p| p.try_get_id(raw))
        {
            value.copy_link_from(&frozen);
        }
        if let (true, key) = split_raw_id(raw) {
            let block_index = (key >> INLINE_BLOCK_SHIFT) as usize;
            if block_index >= self.blocks.len() {
                self.blocks.resize(block_index + 1, None);
            }
            let block = *self.blocks[block_index]
                .get_or_insert_with(|| P::new(std::array::from_fn(|_| Cell::new(None))));
            let cell = &block[(key >> INLINE_GROUP_SHIFT) as usize & (INLINE_BLOCK_GROUPS - 1)];
            let group = if let Some(group) = cell.get() {
                group
            } else {
                let group = P::new(std::array::from_fn(|_| Cell::new(None)));
                cell.set(Some(group));
                group
            };
            group[(key as usize) & (INLINE_GROUP - 1)].set(Some(value));
        } else {
            self.ordinary.insert(u64::from(raw), value);
        }
        value
    }
}

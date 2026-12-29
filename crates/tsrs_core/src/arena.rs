//! A record borrows its allocation owner. Graph workers allocate into
//! private chunks. Shared regions serialize cursor access and keep every
//! allocation address stable after the allocator guard is gone.
//!
//! Both owners track destructors for initialized records and slices.
//! Entering a region temporarily selects it for scratch operations.
//!
//! Reuse bins hold copyable tokens grouped by type and class in the allocator
//! that received them. Returning a token leaves the object initialized and
//! its destructor registered. Allocations stay in place until the entire
//! region is released. Parser speculation restores logical state only.
//!
//! With `TSRS_ARENA_POISON=1` the allocator bypasses reuse bins, fills
//! released region storage with `POISON`, and leaves it allocated.

mod audit;
mod graph;
pub use audit::FileRecords;
#[cfg(any(debug_assertions, feature = "checked-cells", feature = "shared-graph"))]
pub(crate) mod ranges;
#[cfg(any(debug_assertions, feature = "checked-cells"))]
pub(crate) use audit::contains as in_bound_file;
#[cfg(not(compressed_ptrs))]
pub(crate) mod origins;
#[cfg(not(compressed_ptrs))]
mod plain;
#[cfg(compressed_ptrs)]
use crate::reserve::{Chunk, alloc_chunk};
#[cfg(not(compressed_ptrs))]
use plain::{Chunk, alloc_chunk};
pub type Db<'db> = &'db GraphArena;

pub use graph::{GraphArena, GraphBuffer};

/// Select a storage strategy consistently across crates under feature unification.
#[macro_export]
#[cfg(feature = "shared-graph")]
macro_rules! shared_graph {
    (items $($item:item)*) => {$($item)*};
    (storage $t:ty) => {$t};
    ($on:expr,$plain:expr) => {$on};
}
#[macro_export]
#[cfg(not(feature = "shared-graph"))]
macro_rules! shared_graph {
    (items $($item:item)*) => {};
    (storage $t:ty) => {
        ()
    };
    ($on:expr,$plain:expr) => {
        $plain
    };
}

use std::alloc::Layout;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock, Weak};

const FIRST_CHUNK: usize = 1 << 20;
const CHUNK_ALIGN: usize = 16;
const PAGE: usize = 4096;
/// Linux with compressed pointers: thread-arena chunks of at least this size (all but a thread's first chunk) are
/// whole 2 MiB blocks backed by transparent huge pages (`reserve::alloc_chunk`), and their sizes are rounded to it,
/// since an unused tail would be resident with the huge page it shares. A thread that allocates less than its first
/// chunk keeps 4 KiB pages. `None` elsewhere.
#[cfg(all(compressed_ptrs, target_os = "linux"))]
const HUGE_THREAD_CHUNK: Option<usize> = Some(crate::reserve::HUGE_CHUNK);
#[cfg(not(all(compressed_ptrs, target_os = "linux")))]
const HUGE_THREAD_CHUNK: Option<usize> = None;
/// Largest chunk a thread arena grows to in compressed mode (larger single allocations still get their own size).
#[cfg(compressed_ptrs)]
const MAX_CHUNK: usize = 64 << 20;
/// 32-bit targets (wasm32) cap the doubling too: a doubled 1 GiB chunk would waste half of a 4 GiB address space.
#[cfg(all(not(compressed_ptrs), target_pointer_width = "32"))]
const MAX_CHUNK: usize = 64 << 20;

/// Fill byte for freed and rewound memory in poison mode (and in debug builds).
const POISON: u8 = 0xA5;

/// The layout `P::new` allocates for a `T`. Compressed handles count 8-byte units, so every `P` target is 8-aligned
/// and padded to a whole number of units.
#[inline]
const fn p_layout<T>() -> std::alloc::Layout {
    let l = std::alloc::Layout::new::<T>();
    if cfg!(compressed_ptrs) {
        match l.align_to(8) {
            Ok(l) => l.pad_to_align(),
            Err(_) => panic!("layout"),
        }
    } else {
        l
    }
}

/// An aligned arena allocation or a view starting at the same address.
pub(crate) struct Allocation<'a, T>(&'a T);

impl<'a, T> Allocation<'a, T> {
    /// Only arena allocations can expose a Record. The view has the same
    /// address and borrows its own source for the full handle lifetime.
    #[inline]
    pub(crate) fn of_record<S: crate::ptr::record::Family, H, L>(
        record: &'a crate::ptr::record::Record<S, H, L>,
        project: fn(&crate::ptr::record::Record<S, H, L>) -> &T,
    ) -> Self {
        let view = project(record);
        assert!(std::ptr::addr_eq(record, view));
        Self(view)
    }
    #[inline]
    pub(crate) fn get(self) -> &'a T {
        self.0
    }
}

// A worker owns the allocation cursor. A shared region additionally locks
// its state on access. AtomicPtr permits a handoff without converting
// pointers to integers or overriding their thread-safety traits.
struct Cursor(std::sync::atomic::AtomicPtr<u8>);

impl Cursor {
    fn empty() -> Self {
        Self(std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()))
    }
    #[inline]
    fn get(&self) -> *mut u8 {
        // Relaxed: only the owning worker or the region lock holder reads the cursor.
        self.0.load(Ordering::Relaxed)
    }
    #[inline]
    fn set(&self, ptr: *mut u8) {
        // Relaxed: publication is through the owner, never through this pointer.
        self.0.store(ptr, Ordering::Relaxed);
    }
}

pub struct Arena {
    #[cfg(any(debug_assertions, feature = "checked-cells"))]
    audit: OnceCell<Arc<ranges::Owner>>,
    #[cfg(feature = "shared-graph")]
    seed: OnceCell<Arc<crate::sharedgraph::ranges::Owner>>,
    /// First unused byte in the current chunk. Every arena grows towards `end`.
    ptr: Cursor,
    /// Region chunks come from slabs.
    is_region: bool,
    /// Only storage guaranteed to survive until process exit can skip this list.
    track_drops: bool,
    start: Cursor,
    end: Cursor,
    /// Older chunks: (start, end, finger when the chunk was retired).
    retired: RefCell<Vec<(usize, usize, usize)>>,
    /// The last retired chunk that contained a reused record. Only the
    /// current chunk can be trimmed, so these bounds stay valid.
    retired_hit: Cell<(usize, usize)>,
    capacity: Cell<usize>,
    reusable: ReuseSlot,
    /// Backlink for the chunk registry. Scratch and thread arenas never register chunks.
    region: Option<Weak<RegionInner>>,
    /// Regions only: values that need drop, dropped when the region is freed.
    drops: RefCell<DropList>,
    graph: Option<crate::memsplit::GraphWorker>,
    /// Regions only: the slab each chunk was carved from, in chunk order (retired chunks, then the current one).
    slabs: RefCell<Vec<Arc<Slab>>>,
    /// Regions only: the chunks are in the registry (`Region::containing`); scratch regions are not.
    registered: bool,
    slab_mode: SlabMode,
}

// One allocation per token type. The next slot and the typed storage share
// that allocation. Each slot is initialized once, under the arena's owner.
type ReuseSlot = OnceCell<Box<ReuseBin<dyn std::any::Any + Send>>>;

struct ReuseBin<T: ?Sized> {
    next: ReuseSlot,
    tokens: T,
}

struct Tokens<T> {
    // Recursive instantiations can return several mappers of one class
    // together. Keep the newest two at the front of each short stack.
    // A pair of compressed handles fits in one 64-bit word.
    heads: [Cell<[Option<T>; 2]>; 4],
    overflow: OnceCell<Box<RefCell<Vec<Vec<T>>>>>,
}

/// A typed view of the current arena's reusable tokens. Look up the bin
/// under the same guard as the cursor. No reference to a bin survives
/// the handoff of a thread arena to its next worker.
pub struct ReuseCache<T: 'static>(PhantomData<Cell<T>>);

impl<T: 'static> Default for ReuseCache<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: 'static> ReuseCache<T> {
    pub const fn new() -> Self {
        Self(PhantomData)
    }
}

impl<T: Copy + Send + 'static> Tokens<T> {
    #[cold]
    fn init_bin(slot: &ReuseSlot) -> Option<&ReuseBin<dyn std::any::Any + Send>> {
        // The mode is fixed for the process. A populated slot therefore
        // proves reuse is enabled, including after an arena handoff.
        // In the shared-object audit, the next bind freezes earlier
        // allocations, including idle records in a handed-off thread arena.
        if poison_mode() || crate::ptr::shared_check::enabled() {
            return None;
        }
        Some(slot.get_or_init(|| {
            Box::new(ReuseBin {
                next: OnceCell::new(),
                tokens: Self {
                    heads: [const { Cell::new([None; 2]) }; 4],
                    overflow: OnceCell::new(),
                },
            })
        }))
    }

    #[inline]
    fn push(&self, class: usize, value: T) {
        let spill = if let Some(head) = self.heads.get(class) {
            let [first, second] = head.get();
            head.set([Some(value), first]);
            let Some(previous) = second else { return };
            previous
        } else {
            value
        };
        self.push_extra(class, spill);
    }

    #[inline(never)]
    fn push_extra(&self, class: usize, value: T) {
        let mut extra = self.overflow.get_or_init(Box::default).borrow_mut();
        if extra.len() <= class {
            extra.resize_with(class + 1, Vec::new);
        }
        extra[class].push(value);
    }

    #[inline]
    fn pop(&self, class: usize) -> Option<T> {
        if let Some(head) = self.heads.get(class)
            && let [Some(value), second] = head.get()
        {
            head.set([second, None]);
            return Some(value);
        }
        Self::pop_extra(self.overflow.get()?.as_ref(), class)
    }

    #[inline(never)]
    fn pop_extra(extra: &RefCell<Vec<Vec<T>>>, class: usize) -> Option<T> {
        extra.borrow_mut().get_mut(class)?.pop()
    }
}

pub(crate) struct Residency {
    pub(crate) capacity: usize,
    pub(crate) used: usize,
    pub(crate) current_unused: Option<(usize, usize)>,
    pub(crate) retired_unused: Vec<(usize, usize)>,
    pub(crate) current_huge: bool,
}

// Every entry owns one initialized record. A boxed slice carries its
// length in the record, and Rust drops its elements and buffer together.
struct DropEntry {
    ptr: std::sync::atomic::AtomicPtr<u8>,
    drop: unsafe fn(*mut u8),
}

#[derive(Default)]
struct DropList {
    values: Vec<DropEntry>,
    // Preserve the original destruction order. Multi-element batches
    // follow all single values, including single-element batches.
    batches: Vec<DropEntry>,
}

impl DropList {
    fn push<T>(&mut self, ptr: *mut T, batch: bool) {
        let entries = if batch { &mut self.batches } else { &mut self.values };
        entries.push(DropEntry {
            ptr: std::sync::atomic::AtomicPtr::new(ptr.cast()),
            drop: drop_record::<T>,
        });
    }

    fn entries(&self) -> usize {
        self.values.len() + self.batches.len()
    }

    fn heap_bytes(&self) -> usize {
        (self.values.capacity() + self.batches.capacity()) * std::mem::size_of::<DropEntry>()
    }
}

/// # Safety
/// The arena has exclusive access to one initialized T and will never use it again.
unsafe fn drop_record<T>(ptr: *mut u8) {
    // SAFETY: the caller owns the unique entry for this T.
    unsafe { std::ptr::drop_in_place(ptr.cast::<T>()) };
}

impl Arena {
    pub(crate) fn new() -> Arena {
        Arena::with_first_chunk(FIRST_CHUNK, None, false, SlabMode::Small)
    }

    fn with_first_chunk(
        first_chunk: usize,
        region: Option<Weak<RegionInner>>,
        is_region: bool,
        slab_mode: SlabMode,
    ) -> Arena {
        let a = Arena {
            #[cfg(any(debug_assertions, feature = "checked-cells"))]
            audit: OnceCell::new(),
            #[cfg(feature = "shared-graph")]
            seed: OnceCell::new(),
            ptr: Cursor::empty(),
            is_region,
            track_drops: is_region,
            start: Cursor::empty(),
            end: Cursor::empty(),
            retired: RefCell::new(Vec::new()),
            retired_hit: Cell::new((0, 0)),
            capacity: Cell::new(0),
            reusable: OnceCell::new(),
            registered: region.is_some(),
            region,
            drops: RefCell::new(DropList::default()),
            slabs: RefCell::new(Vec::new()),
            graph: None,
            slab_mode,
        };
        if first_chunk != 0 {
            a.new_chunk(first_chunk.max(PAGE));
        }
        a
    }

    #[inline]
    pub(crate) fn is_region(&self) -> bool {
        self.is_region
    }

    /// Register an initialized record, except in process-lifetime storage.
    #[inline]
    fn track_drop<T: Send>(&self, ptr: *mut T, batch: bool) {
        if std::mem::needs_drop::<T>() && self.track_drops {
            self.drops.borrow_mut().push(ptr, batch);
        }
    }

    #[inline]
    fn alloc_layout(&self, layout: Layout) -> *mut u8 {
        let ptr = self.bump(layout);
        #[cfg(any(debug_assertions, feature = "checked-cells"))]
        if self.is_region && crate::ptr::shared_check::enabled() {
            audit::observe(&self.audit, ptr.addr(), layout.size());
        }
        #[cfg(feature = "shared-graph")]
        if self.is_region && crate::sharedgraph::on_seed_thread() {
            crate::sharedgraph::ranges::observe(
                self.seed.get_or_init(crate::sharedgraph::ranges::owner),
                ptr.addr(),
                ptr.addr() + layout.size(),
            );
        }
        ptr
    }

    #[inline]
    fn bump(&self, layout: Layout) -> *mut u8 {
        let ptr = self.ptr.get();
        let mask = layout.align() - 1;
        let aligned = ptr.addr().wrapping_add(mask) & !mask;
        let next = aligned.wrapping_add(layout.size());
        // Layout rounds size up to alignment within isize::MAX. Hence
        // size + mask fits in isize::MAX. Compressed chunks reside entirely
        // in the low half of the address space (checked when installed).
        // A plain-pointer cursor can be higher and must also check wrap.
        if next <= self.end.get().addr() && (cfg!(compressed_ptrs) || next >= ptr.addr()) {
            self.ptr.set(ptr.with_addr(next));
            return ptr.with_addr(aligned);
        }
        self.alloc_layout_slow(layout)
    }

    #[cold]
    #[inline(never)]
    fn alloc_layout_slow(&self, layout: Layout) -> *mut u8 {
        let prev = self.end.get().addr() - self.start.get().addr();
        let need =
            layout.size().checked_add(layout.align()).expect("arena allocation size overflow");
        // A region grows by a quarter of what it has (at least 4 KiB): many regions are small (one per parsed file),
        // and the unused tail of a doubled chunk would dominate their footprint.
        // Compressed pointers: thread-arena chunks stop doubling at `MAX_CHUNK`, since every chunk takes its size out
        // of the fixed reservation, touched or not.
        let next = if self.slab_mode == SlabMode::Independent {
            // A dedicated chunk needs an OS allocation. Amortize those
            // requests while keeping a small first chunk for each worker.
            (self.capacity.get() / 2).clamp(64 * 1024, 2 * SLAB_SIZE)
        } else if self.is_region() {
            (self.capacity.get() / 4).max(PAGE)
        } else {
            #[cfg(any(compressed_ptrs, target_pointer_width = "32"))]
            {
                (prev * 2).min(MAX_CHUNK)
            }
            #[cfg(not(any(compressed_ptrs, target_pointer_width = "32")))]
            {
                prev * 2
            }
        };
        self.new_chunk(next.max(need));
        self.bump(layout)
    }

    fn new_chunk(&self, size: usize) {
        if self.is_region {
            let size =
                size.checked_next_multiple_of(CHUNK_ALIGN).expect("arena chunk size overflow");
            let (base, slab) = match self.slab_mode {
                SlabMode::Independent => {
                    let slab = new_slab(size);
                    (slab.base(), slab)
                }
                mode => slab_carve(size, mode == SlabMode::Large),
            };
            self.slabs.borrow_mut().push(slab);
            self.new_chunk_at(base, size);
        } else {
            let huge = HUGE_THREAD_CHUNK.filter(|&h| size >= h);
            let size = size
                .checked_next_multiple_of(huge.unwrap_or(PAGE))
                .expect("arena chunk size overflow");
            self.new_chunk_at(alloc_chunk(size, huge.is_some()).into_permanent(), size);
        }
    }

    fn new_chunk_at(&self, base: *mut u8, size: usize) {
        if !self.start.get().is_null() {
            self.retired.borrow_mut().push((
                self.start.get().addr(),
                self.end.get().addr(),
                self.ptr.get().addr(),
            ));
        }
        if let Some(graph) = &self.graph {
            graph.add_chunk(base.addr(), size);
        }
        self.start.set(base);
        let end = base.wrapping_add(size);
        #[cfg(compressed_ptrs)]
        assert!(isize::try_from(end.addr()).is_ok());
        self.end.set(end);
        self.ptr.set(base);
        self.capacity.set(self.capacity.get() + size);
        if let (Some(region), true) = (&self.region, self.registered) {
            REGISTRY
                .write()
                .unwrap()
                .insert(reg_key(base.addr()), (reg_key(base.addr() + size), Weak::clone(region)));
        }
    }

    /// Region only: gives the unused end of the current chunk back to the slab it was carved from, if it was the
    /// last carve on this thread (a file region right after parse and bind).
    fn trim(&self) {
        let (start, end, ptr) = (self.start.get(), self.end.get(), self.ptr.get());
        let new_end = ptr.addr().next_multiple_of(CHUNK_ALIGN).max(start.addr() + CHUNK_ALIGN);
        let slabs = self.slabs.borrow();
        let Some(slab) = slabs.last() else {
            return;
        };
        if new_end >= end.addr()
            || self.slab_mode == SlabMode::Independent
            || !slab_trim(slab, end.addr(), new_end, self.slab_mode == SlabMode::Large)
        {
            return;
        }
        self.end.set(end.with_addr(new_end));
        self.capacity.set(self.capacity.get() - (end.addr() - new_end));
        if let (Some(region), true) = (&self.region, self.registered) {
            REGISTRY
                .write()
                .unwrap()
                .insert(reg_key(start.addr()), (reg_key(new_end), Weak::clone(region)));
        }
    }

    /// Every chunk, (start, size).
    fn chunks(&self) -> Vec<(usize, usize)> {
        if self.start.get().is_null() {
            return Vec::new();
        }
        let mut out =
            vec![(self.start.get().addr(), self.end.get().addr() - self.start.get().addr())];
        out.extend(self.retired.borrow().iter().map(|&(start, end, _)| (start, end - start)));
        out
    }

    /// Containment identifies the allocator of an already live value.
    #[inline]
    pub(crate) fn owns(&self, addr: usize) -> bool {
        if self.start.get().addr() <= addr && addr < self.end.get().addr() {
            return true;
        }
        let (start, end) = self.retired_hit.get();
        (start <= addr && addr < end) || self.find_retired(addr)
    }

    #[inline(never)]
    fn find_retired(&self, addr: usize) -> bool {
        for &(start, end, _) in self.retired.borrow().iter().rev() {
            if start <= addr && addr < end {
                self.retired_hit.set((start, end));
                return true;
            }
        }
        false
    }

    #[inline]
    fn tokens<T: Copy + Send + 'static, const CREATE: bool>(&self) -> Option<&Tokens<T>> {
        let mut slot = &self.reusable;
        loop {
            let bin = if let Some(bin) = slot.get() {
                bin.as_ref()
            } else if CREATE {
                Tokens::<T>::init_bin(slot)?
            } else {
                return None;
            };
            if let Some(tokens) = bin.tokens.downcast_ref::<Tokens<T>>() {
                return Some(tokens);
            }
            slot = &bin.next;
        }
    }

    /// Keep initialized values grouped by concrete type and shape. Only
    /// copyable tokens are stored so the bins cannot run user destructors.
    #[inline]
    pub(crate) fn keep<T: Copy + Send + 'static>(&self, class: u8, value: T) {
        let tokens = self.tokens::<T, true>();
        let Some(tokens) = tokens else { return };
        tokens.push(usize::from(class), value);
    }

    #[inline]
    pub(crate) fn reuse<T: Copy + Send + 'static>(&self, class: u8) -> Option<T> {
        let tokens = self.tokens::<T, false>()?;
        tokens.pop(usize::from(class))
    }

    /// Every handle needs a distinct address inside a chunk. A zero-byte
    /// allocation can otherwise point one past the compressed reservation.
    #[inline]
    fn alloc_value<T>(&self, layout: Layout) -> *mut T {
        let layout = if std::mem::size_of::<T>() == 0 {
            Layout::from_size_align(1, layout.align()).expect("valid alignment").pad_to_align()
        } else {
            layout
        };
        self.alloc_layout(layout).cast()
    }
}

// A borrow of either owner keeps all previously allocated chunks alive.
// The guard protects only the cursor, never the lifetime of an allocation.
// Neither variant replaces its arena while an allocation can still be read.
#[derive(Clone, Copy)]
enum Storage<'owner> {
    Private(&'owner Arena),
    Shared(&'owner SharedArena),
}

impl<'owner> Storage<'owner> {
    #[inline]
    fn access<R>(self, f: impl FnOnce(&Arena) -> R) -> R {
        match self {
            Self::Private(arena) => f(arena),
            Self::Shared(shared) => shared.read(|arena| {
                // An empty region can be used just for scope and cleanup.
                // Install the first chunk under the cursor lock, before even
                // a zero-sized slice can ask for a non-null pointer.
                if arena.start.get().is_null() {
                    arena.new_chunk(PAGE);
                }
                f(arena)
            }),
        }
    }

    /// Initialize a shared value and register its original allocation pointer.
    /// Derive the published borrow and the drop entry from that same pointer.
    /// Reborrowing an intermediate mutable reference separately for each can
    /// invalidate the drop entry when an interior field is written.
    #[inline]
    fn allocate<T: Send + 'static>(self, value: T) -> Allocation<'owner, T> {
        self.write_record(value)
    }

    /// Only a typed owner can register a non-static destructor. Keep the
    /// shared region and thread allocation interfaces restricted to static T.
    #[inline]
    fn write_record<T: Send>(self, value: T) -> Allocation<'owner, T> {
        self.write_value(value, |arena, ptr| arena.track_drop(ptr, false))
    }

    /// A record without drop glue can contain shorter borrows. It has no destructor
    /// that could use them after the caller stops borrowing the region.
    #[inline]
    fn allocate_dropless<T>(self, value: T) -> Allocation<'owner, T> {
        const { assert!(!std::mem::needs_drop::<T>(), "this record needs a typed owner") };
        self.write_value(value, |_, _| {})
    }

    // A handle needs pointer alignment and a distinct address even for a
    // zero-sized value. Slice elements use their ordinary array layout.
    #[inline]
    fn initialize<T: 'owner, R>(
        self,
        count: Option<usize>,
        fill: impl FnOnce(&'owner mut [MaybeUninit<T>]) -> R,
        register: impl FnOnce(&Arena, *mut T),
    ) -> R {
        self.access(|arena| {
            let (layout, len) = match count {
                None => (p_layout::<T>(), 1),
                Some(len) => (Layout::array::<T>(len).expect("arena slice layout"), len),
            };
            let p = arena.alloc_value::<T>(layout);
            // SAFETY: the selected layout covers len aligned elements of T
            // in a fresh allocation. Only this writer has access until it
            // finishes. The owner keeps the storage live after publication.
            let slots = unsafe { std::slice::from_raw_parts_mut(p.cast(), len) };
            let value = fill(slots);
            // Keep the original pointer for destruction. Reborrowing it
            // separately from slots can invalidate it on interior writes.
            register(arena, p);
            value
        })
    }

    #[inline]
    fn write_value<T>(
        self,
        value: T,
        register: impl FnOnce(&Arena, *mut T),
    ) -> Allocation<'owner, T> {
        self.initialize(None, |slots| Allocation(slots[0].write(value)), register)
    }

    #[inline]
    fn alloc_slice_copy<T: Copy>(self, src: &[T]) -> &'owner [T] {
        self.initialize(Some(src.len()), |slots| slots.write_copy_of_slice(src), |_, _| {})
    }

    #[inline]
    fn alloc_vec<T: Send + 'static>(self, items: Vec<T>) -> &'owner [T] {
        self.write_records(items)
    }

    #[inline]
    fn write_records<T: Send>(self, items: Vec<T>) -> &'owner [T] {
        let batch = items.len() > 1;
        self.write_value(items.into_boxed_slice(), |arena, ptr| arena.track_drop(ptr, batch)).get()
    }

    #[inline]
    #[expect(
        clippy::disallowed_methods,
        reason = "alloc_slice_copy preserves every byte of the validated str, avoiding a second scan"
    )]
    fn alloc_str(self, s: &str) -> &'owner str {
        let bytes = self.alloc_slice_copy(s.as_bytes());
        // SAFETY: copied from a `str`.
        unsafe { std::str::from_utf8_unchecked(bytes) }
    }
}

impl Arena {
    /// Total size of the chunks (like bumpalo's `allocated_bytes`).
    fn capacity(&self) -> usize {
        self.capacity.get()
    }

    /// A thread arena's chunks for `TSRS_MEM_SPLIT` (`memsplit`): capacity, used bytes, the unused range of the
    /// current chunk and of each retired chunk (start, len), and whether the current chunk is a huge-page chunk.
    pub(crate) fn residency(&self) -> Residency {
        debug_assert!(!self.is_region);
        let (start, end, ptr) =
            (self.start.get().addr(), self.end.get().addr(), self.ptr.get().addr());
        let retired = self.retired.borrow();
        Residency {
            capacity: self.capacity.get(),
            used: (ptr - start) + retired.iter().map(|&(s, _, f)| f - s).sum::<usize>(),
            current_unused: (ptr < end).then_some((ptr, end - ptr)),
            retired_unused: retired
                .iter()
                .filter(|&&(_, e, f)| f < e)
                .map(|&(_, e, f)| (f, e - f))
                .collect(),
            current_huge: HUGE_THREAD_CHUNK.is_some_and(|h| end - start >= h),
        }
    }

    /// Used (start, len) in allocation order, matching the slab owners.
    pub(crate) fn used_ranges(&self) -> Vec<(usize, usize)> {
        if self.start.get().is_null() {
            return Vec::new();
        }
        let retired = self.retired.borrow();
        let mut out = Vec::with_capacity(retired.len() + 1);
        out.extend(retired.iter().map(|&(start, _, finger)| (start, finger - start)));
        let start = self.start.get().addr();
        out.push((start, self.ptr.get().addr() - start));
        out
    }
}

/// Region chunks are carved from per-thread slabs, packed back to back: one region per parsed file means tens of
/// thousands of small regions, and a separate allocation per chunk costs a partly used page at each end (the
/// allocator writes the first word of the next block). A file region's chunk is trimmed to what parse and bind used
/// (`Region::trim`). A slab is released when every chunk carved from it is freed and it is no longer the thread's
/// current slab; large chunks get a slab of their own.
struct Slab {
    // The last reference either returns the chunk to the cache, retires
    // its address or drops it. All three operations consume the owner.
    chunk: Option<Chunk>,
    size: usize,
    /// A chunk of a retired region (`Region::retire_on_free`) was carved from it: once every chunk is released, its
    /// pages go back to the system but its range is never handed out again.
    retired: AtomicBool,
}

impl Slab {
    fn base(&self) -> *mut u8 {
        self.chunk.as_ref().unwrap().as_ptr()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SlabMode {
    Small,
    Large,
    Independent,
}

const SLAB_SIZE: usize = 1 << 20;

/// Slab size of the regions of `Region::new_scratch_in_large_slabs` (the CLI's file regions, most of which are
/// retired once checked). A retired region's pages go back in one system call per run of neighbouring retired pages,
/// and each call flushes the TLB of every core running a thread of the process (`retired`); one thread's file regions
/// in 1 MiB slabs scattered among the other threads' chunks made about 850 calls for vscode's 409 MB of leaves.
/// Untouched pages of a slab cost address space only.
const LARGE_SLAB_SIZE: usize = 16 << 20;

thread_local! {
    /// The thread's current slab and its bump position (upwards).
    static SLAB: Cell<Option<CurrentSlab>> = const { Cell::new(None) };
    /// The same for large slabs (`LARGE_SLAB_SIZE`).
    static LARGE_SLAB: Cell<Option<CurrentSlab>> = const { Cell::new(None) };
}

/// The thread drops its reference on replacement or exit. Each carved chunk
/// keeps a separate reference, even when its region moves to another thread.
struct CurrentSlab {
    slab: Arc<Slab>,
    offset: usize,
}

fn slab_slot(large: bool) -> &'static std::thread::LocalKey<Cell<Option<CurrentSlab>>> {
    if large { &LARGE_SLAB } else { &SLAB }
}

/// Released standard-size slabs kept for reuse instead of going back to the system (compressed pointers: a
/// decommit and, at the next slab, a commit and fresh page faults). Short-lived regions (one per file during emit)
/// release and take slabs at a high rate. Keep at most `SLAB_CACHE_MAX` chunks.
static SLAB_CACHE: Mutex<Vec<Chunk>> = Mutex::new(Vec::new());
#[cfg(compressed_ptrs)]
const SLAB_CACHE_MAX: usize = 64;
// A plain slab holds a heap allocation. Keep a small working set for
// repeated parses without tying up a large part of a 32-bit address space.
#[cfg(not(compressed_ptrs))]
const SLAB_CACHE_MAX: usize = 8;

fn slab_chunk(size: usize) -> Chunk {
    if size == SLAB_SIZE
        && let Some(chunk) = SLAB_CACHE.lock().unwrap().pop()
    {
        return chunk;
    }
    alloc_chunk(size, false)
}

fn new_slab(size: usize) -> Arc<Slab> {
    let size = size.checked_next_multiple_of(PAGE).expect("arena slab size overflow");
    // Dedicated chunks grow with each parse. Let neighbouring sizes
    // reuse the same storage instead of fragmenting the heap. Keep small
    // requests from TLS destructors and poisoned allocations at their size.
    #[cfg(not(compressed_ptrs))]
    let size =
        if size > SLAB_SIZE / 4 && size < SLAB_SIZE && !poison_mode() { SLAB_SIZE } else { size };
    let chunk = slab_chunk(size);
    #[cfg(not(compressed_ptrs))]
    origins::register(chunk.as_ptr(), size);
    Arc::new(Slab { chunk: Some(chunk), size, retired: AtomicBool::new(false) })
}

fn slab_carve(size: usize, large: bool) -> (*mut u8, Arc<Slab>) {
    let slab_size = if large { LARGE_SLAB_SIZE } else { SLAB_SIZE };
    if size <= slab_size / 4
        && let Ok(chunk) = slab_slot(large).try_with(|slot| {
            // Check the remaining length before advancing. An absolute address
            // plus a candidate size could wrap near the end of address space.
            let mut cur = slot
                .take()
                .map(|mut cur| {
                    // Only the thread's cursor remains. No live region can
                    // access the old contents and no retired address may be reused.
                    if let Some(slab) = Arc::get_mut(&mut cur.slab)
                        && !*slab.retired.get_mut()
                    {
                        cur.offset = 0;
                    }
                    cur
                })
                .filter(|cur| size <= cur.slab.size - cur.offset)
                .unwrap_or_else(|| CurrentSlab { slab: new_slab(slab_size), offset: 0 });
            let base = cur.slab.base().wrapping_add(cur.offset);
            let slab = Arc::clone(&cur.slab);
            cur.offset += size;
            slot.set(Some(cur));
            (base, slab)
        })
    {
        return chunk;
    }
    // Large requests and allocations from a late TLS destructor own a whole slab.
    let slab = new_slab(size);
    (slab.base(), slab)
}

/// Moves the thread's slab position back from `end` to `new_end` if the chunk ending at `end` was its last carve.
fn slab_trim(slab: &Arc<Slab>, end: usize, new_end: usize, large: bool) -> bool {
    slab_slot(large)
        .try_with(|slot| {
            let Some(mut cur) = slot.take() else {
                return false;
            };
            let last = Arc::ptr_eq(&cur.slab, slab) && slab.base().addr() + cur.offset == end;
            if last {
                cur.offset -= end - new_end;
            }
            slot.set(Some(cur));
            last
        })
        .unwrap_or(false)
}

impl Drop for Slab {
    fn drop(&mut self) {
        let chunk = self.chunk.take().unwrap();
        #[cfg(not(compressed_ptrs))]
        origins::remove(chunk.as_ptr());
        if *self.retired.get_mut() {
            // Retired addresses must never be reused. Plain pointers keep
            // the allocation. Compressed pointers can discard its pages.
            #[cfg(compressed_ptrs)]
            {
                let size = chunk.size();
                retired::retire(chunk.into_permanent().addr(), size);
            }
            #[cfg(not(compressed_ptrs))]
            chunk.into_permanent();
            return;
        }
        if self.size == SLAB_SIZE {
            let mut cache = SLAB_CACHE.lock().unwrap();
            if cache.len() < SLAB_CACHE_MAX {
                cache.push(chunk);
            }
        }
    }
}

/// 0 unknown, 1 normal, 2 poison (`TSRS_ARENA_POISON=1`).
static MODE: AtomicU8 = AtomicU8::new(0);

#[inline]
fn poison_mode() -> bool {
    match MODE.load(Ordering::Relaxed) {
        0 => {
            let on = std::env::var_os("TSRS_ARENA_POISON").is_some_and(|v| v == "1");
            MODE.store(if on { 2 } else { 1 }, Ordering::Relaxed);
            on
        }
        m => m == 2,
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Regions and the allocation target
// ---------------------------------------------------------------------------------------------------------------

/// Adding one preserves the order of aligned chunk boundaries. A lookup
/// of `usize::MAX` maps to zero, below every possible start.
#[inline]
fn reg_key(addr: usize) -> usize {
    addr.wrapping_add(1)
}

/// Only live, registered chunks may claim a range. Their disjoint half-open
/// intervals let `Region::containing` check just the nearest preceding start.
static REGISTRY: RwLock<BTreeMap<usize, (usize, Weak<RegionInner>)>> = RwLock::new(BTreeMap::new());
/// Set once the first region exists; until then (the CLI) owner lookups return immediately.
static ANY_REGION: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// The arena allocations go to: null until the thread first allocates (then its own arena), or a region.
    static CURRENT: Cell<*const SharedArena> = const { Cell::new(std::ptr::null()) };
    /// The stacks own the targets. The cached addresses are only compared
    /// for identity. Resolving a target always goes through its owner.
    static SCOPES: RefCell<ScopeStack> = const { RefCell::new(ScopeStack {
        next: 0, targets: Vec::new(), scratch: Vec::new(), routes: Vec::new(),
    }) };
    static SCRATCH: Cell<*const SharedArena> = const { Cell::new(std::ptr::null()) };
    static ROUTE_FROM: Cell<*const SharedArena> = const { Cell::new(std::ptr::null()) };
}

/// Each active region owns one level of its reentrant lock. An escape can
/// outlive both the enclosing guard and the scratch guard that captured it.
struct EnteredRegion {
    region: Region,
    _thread: std::marker::PhantomData<*const ()>,
}

impl EnteredRegion {
    fn new(region: &Region) -> Self {
        region.0.lock.lock();
        Self { region: region.clone(), _thread: std::marker::PhantomData }
    }
}

impl Clone for EnteredRegion {
    fn clone(&self) -> Self {
        Self::new(&self.region)
    }
}

impl Drop for EnteredRegion {
    fn drop(&mut self) {
        self.region.0.lock.unlock();
    }
}

#[derive(Clone)]
enum Target {
    Thread(&'static ThreadArena),
    Region(EnteredRegion),
}

impl Target {
    fn arena(&self) -> &SharedArena {
        match self {
            Self::Thread(arena) => arena.inner(),
            Self::Region(entered) => &entered.region.0.arena,
        }
    }
}

struct ScopeStack {
    next: u64,
    targets: Vec<(u64, Target)>,
    scratch: Vec<ScratchFrame>,
    routes: Vec<DiagnosticFrame>,
}

/// A guard can only close its own entry on the thread that opened it.
struct ScopeToken {
    id: u64,
    _thread: std::marker::PhantomData<*const ()>,
}

impl ScopeStack {
    fn token(&mut self) -> ScopeToken {
        self.next = self.next.checked_add(1).expect("arena scope token exhausted");
        ScopeToken { id: self.next, _thread: std::marker::PhantomData }
    }

    fn push(&mut self, target: Target) -> ScopeToken {
        let token = self.token();
        let ptr = std::ptr::from_ref(target.arena());
        self.targets.push((token.id, target));
        CURRENT.set(ptr);
        token
    }

    fn pop(&mut self, token: &ScopeToken) -> Target {
        let i = self.targets.iter().rposition(|(id, _)| *id == token.id).unwrap();
        let (_, removed) = self.targets.remove(i);
        CURRENT.set(
            self.targets.last().map_or(std::ptr::null(), |(_, t)| std::ptr::from_ref(t.arena())),
        );
        removed
    }
}

impl Drop for ScopeStack {
    fn drop(&mut self) {
        // A forgotten guard, or a guard in another thread local, can outlive
        // this stack. Invalidate all caches before freeing any owner. Region
        // destructors may allocate in the thread arena during cleanup.
        CURRENT.set(std::ptr::null());
        SCRATCH.set(std::ptr::null());
        ROUTE_FROM.set(std::ptr::null());
        self.routes.clear();
        self.scratch.clear();
        self.targets.clear();
        crate::ptr::release_at_exit();
    }
}

/// Register the scope stack's destructor on first use of the thread arena.
/// A late allocation from another TLS destructor may run after it has gone.
pub(crate) fn register_thread_arena() {
    let _ = SCOPES.try_with(|_| ());
}

/// A lock that the thread holding it may take again (a region entered while it is already entered).
struct OwnerLock {
    /// (owner, depth, threads waiting).
    state: Mutex<(Option<std::thread::ThreadId>, u32, u32)>,
    released: Condvar,
}

impl OwnerLock {
    fn lock(&self) {
        let me = std::thread::current().id();
        let mut st = self.state.lock().unwrap();
        loop {
            match st.0 {
                None => {
                    st.0 = Some(me);
                    st.1 = 1;
                    return;
                }
                Some(owner) if owner == me => {
                    st.1 = st.1.checked_add(1).expect("arena lock depth exhausted");
                    return;
                }
                Some(_) => {
                    st.2 += 1;
                    st = self.released.wait(st).unwrap();
                    st.2 -= 1;
                }
            }
        }
    }

    fn unlock(&self) {
        let mut st = self.state.lock().unwrap();
        st.1 -= 1;
        if st.1 == 0 {
            st.0 = None;
            // A notification is a system call even when nobody waits (std's futex condvar); a file region is entered
            // and left about four times by one thread (parse, bind, two trims) and nearly never waited for.
            let waiting = st.2 != 0;
            drop(st);
            if waiting {
                self.released.notify_one();
            }
        }
    }
}

// A scope can be reentered on the same thread. The separate state lock is
// held only during an individual operation, never across user code.
struct SharedArena(Mutex<Arena>);

impl SharedArena {
    #[inline]
    fn read<R>(&self, f: impl FnOnce(&Arena) -> R) -> R {
        let state = self.0.lock().unwrap();
        f(&state)
    }
    fn owns(&self, addr: usize) -> bool {
        self.read(|arena| arena.owns(addr))
    }
}

pub(crate) struct RegionInner {
    arena: SharedArena,
    /// Held by the thread that has the region entered: a region's arena is used by one thread at a time.
    lock: OwnerLock,
    /// Run when the region is freed, before anything else (`on_free`).
    on_free: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
    /// `retire_on_free`.
    retire: AtomicBool,
    /// `note_escape`.
    escaped: AtomicBool,
}

impl RegionInner {
    fn new(first_chunk: usize, region: Option<Weak<Self>>, large_slabs: bool) -> Self {
        let mode = if large_slabs { SlabMode::Large } else { SlabMode::Small };
        Self::from_arena(Arena::with_first_chunk(first_chunk, region, true, mode))
    }

    fn from_arena(arena: Arena) -> Self {
        Self {
            arena: SharedArena(Mutex::new(arena)),
            lock: OwnerLock { state: Mutex::new((None, 0, 0)), released: Condvar::new() },
            on_free: Mutex::new(Vec::new()),
            retire: AtomicBool::new(false),
            escaped: AtomicBool::new(false),
        }
    }
}

/// Single-owner storage for a graph of records of type `T` and their copied
/// data.
///
/// A record may own buffers and borrow other records, including cycles.
/// A destructor that reads a borrow requires its source to outlive this owner.
///
/// The private, unregistered storage is dropped here and can never be cloned,
/// looked up by address or entered as a thread allocation target. Its drop
/// glue and the owning marker make Rust check the drop requirements of `T`.
/// The cell makes the owner invariant in `T` and prevents concurrent allocation.
/// Handles to Sync records can still be sent to scoped worker threads.
pub struct RecordArena<T = ()> {
    storage: PrivateStorage,
    records: PhantomData<Cell<T>>,
}

struct PrivateStorage {
    arena: Box<Arena>,
}

impl Drop for PrivateStorage {
    fn drop(&mut self) {
        self.arena.dispose(|| {}, false);
    }
}

impl<T> RecordArena<T> {
    pub fn new(first_chunk: usize) -> Self {
        Self::with_mode(first_chunk, SlabMode::Small)
    }
    fn with_mode(first_chunk: usize, mode: SlabMode) -> Self {
        Self {
            storage: PrivateStorage {
                arena: Box::new(Arena::with_first_chunk(first_chunk.max(PAGE), None, true, mode)),
            },
            records: PhantomData,
        }
    }

    /// Allocated bytes in the current and completed chunks, including padding.
    pub fn used_bytes(&self) -> usize {
        self.storage.arena.used_ranges().into_iter().map(|(_, len)| len).sum()
    }

    /// Bytes reserved by this worker, including the unused ends of its chunks.
    /// Reading the bump allocator's counter is constant time even for large graphs.
    pub fn allocated_bytes(&self) -> usize {
        self.storage.arena.capacity()
    }

    /// Heap capacity of the destructor lists, separate from the record chunks.
    pub fn destructor_bytes(&self) -> usize {
        self.storage.arena.drops.borrow().heap_bytes()
    }

    /// Whether this worker's occupied storage includes the given address.
    /// This is an accounting query. It cannot turn an address into a handle.
    pub fn contains(&self, address: usize) -> bool {
        self.storage
            .arena
            .used_ranges()
            .into_iter()
            .any(|(start, len)| address.wrapping_sub(start) < len)
    }

    /// Borrow the allocator while keeping destruction tied to this owner.
    #[inline]
    pub fn writer(&self) -> RecordWriter<'_, T> {
        RecordWriter { arena: &self.storage.arena, records: PhantomData }
    }

    /// Store a record and run its destructor when this arena is dropped.
    #[inline]
    pub fn alloc(&self, value: T) -> crate::ArenaPtr<'_, T>
    where
        T: Send,
    {
        self.writer().alloc(value)
    }

    /// Own the batch as a boxed slice until this arena drops.
    #[inline]
    pub fn alloc_vec(&self, items: Vec<T>) -> &[T]
    where
        T: Send,
    {
        self.writer().alloc_vec(items)
    }

    /// Store a value that owns its data alongside the graph's borrowed records.
    /// A destructor can run on another thread after all graph borrows end.
    #[inline]
    pub fn alloc_owned<U: Send + 'static>(&self, value: U) -> crate::ArenaPtr<'_, U> {
        crate::ArenaPtr::from_allocation(Storage::Private(&self.storage.arena).allocate(value))
    }

    /// Keep a source buffer without copying its bytes. The arena drops the
    /// string when all readers are done, including readers on scoped threads.
    #[inline]
    pub fn alloc_string(&self, text: String) -> &str {
        if text.is_empty() {
            return "";
        }
        Storage::Private(&self.storage.arena).allocate(text).get().as_str()
    }

    /// Copy the elements into the arena. For non-Copy records, use a typed
    /// writer so the arena can own and eventually drop the batch.
    #[inline]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the vector entry point consumes the temporary buffer, matching alloc_vec"
    )]
    pub fn alloc_vec_dropless<U: Copy>(&self, items: Vec<U>) -> &[U] {
        self.alloc_slice(&items)
    }

    #[inline]
    pub fn alloc_ref_dropless<U>(&self, value: U) -> &U {
        Storage::Private(&self.storage.arena).allocate_dropless(value).get()
    }
    /// The record can borrow other values, but cannot run code during teardown.
    /// This includes records containing cells that do not implement Copy.
    #[inline]
    pub fn alloc_dropless<U>(&self, value: U) -> crate::ArenaPtr<'_, U> {
        crate::ArenaPtr::from_allocation(
            Storage::Private(&self.storage.arena).allocate_dropless(value),
        )
    }

    /// A copied value never runs a destructor, so it can have a different type.
    #[inline]
    pub fn alloc_copy<U: Copy>(&self, value: U) -> crate::ArenaPtr<'_, U> {
        self.alloc_dropless(value)
    }

    #[inline]
    pub fn alloc_slice<U: Copy>(&self, items: &[U]) -> &[U] {
        if items.is_empty() {
            &[]
        } else {
            Storage::Private(&self.storage.arena).alloc_slice_copy(items)
        }
    }

    #[inline]
    pub fn alloc_str(&self, text: &str) -> &str {
        if text.is_empty() { "" } else { Storage::Private(&self.storage.arena).alloc_str(text) }
    }
}

/// A non-owning allocator for a record type tracked by a `RecordArena`.
///
/// The writer stays on the allocating thread. Invariance prevents shortening
/// a field lifetime and inserting a value whose destructor would outlive it.
pub struct RecordWriter<'arena, T> {
    arena: &'arena Arena,
    records: PhantomData<&'arena Cell<T>>,
}

impl<'arena, T: Send> RecordWriter<'arena, T> {
    #[inline]
    pub fn alloc_ref(&self, value: T) -> &'arena T {
        Storage::Private(self.arena).write_record(value).get()
    }

    #[inline]
    pub fn alloc(&self, value: T) -> crate::ArenaPtr<'arena, T> {
        crate::ArenaPtr::from_allocation(Storage::Private(self.arena).write_record(value))
    }

    /// Clone records into the graph itself. Shared checker overlays
    /// identify slots by their address in the seed graph.
    #[inline]
    pub fn alloc_slice_clone(&self, items: &[T]) -> &'arena [T]
    where
        T: Clone,
    {
        if items.is_empty() {
            return &[];
        }
        Storage::Private(self.arena).initialize(
            Some(items.len()),
            |slots| slots.write_clone_of_slice(items),
            |arena, first| {
                // Overlay cells can own change lists in a shared graph.
                // Derive each drop entry from the original allocation.
                if std::mem::needs_drop::<T>() && arena.track_drops {
                    let mut drops = arena.drops.borrow_mut();
                    for i in 0..items.len() {
                        drops.push(first.wrapping_add(i), items.len() > 1);
                    }
                }
            },
        )
    }

    /// Own a vector as a boxed slice. Its elements retain heap addresses
    /// outside the arena, so use `alloc_slice_clone` for overlay slots.
    #[inline]
    pub fn alloc_vec(&self, items: Vec<T>) -> &'arena [T] {
        if items.is_empty() { &[] } else { Storage::Private(self.arena).write_records(items) }
    }
}

impl<'arena, A, B> RecordWriter<'arena, (A, B)> {
    /// Both fields participate in the owner's drop check. The two writers
    /// use one storage area and register only the concrete values they write.
    /// Nested pairs allow several record types to share a graph.
    pub fn split(&self) -> (RecordWriter<'arena, A>, RecordWriter<'arena, B>) {
        (
            RecordWriter { arena: self.arena, records: PhantomData },
            RecordWriter { arena: self.arena, records: PhantomData },
        )
    }
}

/// A freeable arena (see the module docs). Cloning shares it; it is freed when the last handle is dropped.
#[derive(Clone)]
pub struct Region(Arc<RegionInner>);

/// Direct allocation into a borrowed region. Holding the guard serializes
/// allocation and leaves the thread's other allocation targets unchanged.
pub struct RegionAllocator<'owner> {
    arena: Storage<'owner>,
    _entered: EnteredRegion,
}

impl<'owner> RegionAllocator<'owner> {
    /// Store a value and register its destructor for the end of the region.
    #[inline]
    pub fn alloc<T: Send + 'static>(&self, value: T) -> crate::ArenaPtr<'owner, T> {
        crate::ArenaPtr::from_allocation(self.arena.allocate(value))
    }

    /// Store a record whose fields may borrow other values for this lifetime.
    #[inline]
    pub fn alloc_copy<T: Copy + 'owner>(&self, value: T) -> crate::ArenaPtr<'owner, T> {
        crate::ArenaPtr::from_allocation(self.arena.allocate_dropless(value))
    }

    /// Copy the elements. Only the region and references in the elements
    /// need to outlive the result.
    #[inline]
    pub fn alloc_slice<T: Copy + 'owner>(&self, items: &[T]) -> &'owner [T] {
        if items.is_empty() { &[] } else { self.arena.alloc_slice_copy(items) }
    }

    /// Transfer ownership of the boxed slice to the region's drop list.
    #[inline]
    pub fn alloc_vec<T: Send + 'static>(&self, items: Vec<T>) -> &'owner [T] {
        if items.is_empty() { &[] } else { self.arena.alloc_vec(items) }
    }

    /// Copy text into the region.
    #[inline]
    pub fn alloc_str(&self, text: &str) -> &'owner str {
        if text.is_empty() { "" } else { self.arena.alloc_str(text) }
    }
}

/// A cache can remember a region without keeping its allocations alive.
/// Upgrading checks the original owner even if its storage has been reused.
#[derive(Clone)]
pub struct WeakRegion(Weak<RegionInner>);

impl WeakRegion {
    pub fn upgrade(&self) -> Option<Region> {
        Region::upgrade(&self.0)
    }
}

pub(crate) fn scratch_batch_size(first_chunk: usize) -> usize {
    if cfg!(compressed_ptrs) && !poison_mode() { first_chunk.max(SLAB_SIZE) } else { first_chunk }
}
impl Region {
    /// Borrow this region for allocation. Handles remain usable after the
    /// guard is dropped, for as long as the region stays borrowed.
    pub fn allocator(&self) -> RegionAllocator<'_> {
        let entered = EnteredRegion::new(self);
        RegionAllocator { arena: Storage::Shared(&self.0.arena), _entered: entered }
    }

    pub fn weak(&self) -> WeakRegion {
        WeakRegion(self.downgrade())
    }

    /// Create a region with an initial chunk of at least `first_chunk` bytes.
    /// Pass zero to reserve no storage until the first allocation.
    pub fn new(first_chunk: usize) -> Region {
        ANY_REGION.store(true, Ordering::Relaxed);
        Region::new_in(first_chunk, true, false)
    }

    /// An unregistered region: like `new`, but its chunks are not in the
    /// registry, so `containing` never returns it and creating or freeing it takes no global lock. Lazily filled data
    /// of an object inside it (`enter_owner`) goes to the current target, the region itself while it is entered. A
    /// process with only scratch regions (the CLI) keeps `enter_owner` / `enter_table_owner` free.
    /// Use `enter_scratch` for temporary data whose escaping caches must survive the region. A request that owns
    /// all cached data may use `enter` directly, retaining every participating region until all consumers are gone.
    pub fn new_scratch(first_chunk: usize) -> Region {
        Region::new_in(first_chunk, false, false)
    }

    /// For short batches of temporary allocations. A whole cached slab
    /// returns to the pool as soon as the batch ends. Carving small chunks
    /// from a shared slab would retain their pages with longer lived regions.
    /// Plain pointers and poison mode use the requested size without pooling.
    pub fn new_scratch_batch(first_chunk: usize) -> Region {
        Self::new_scratch(scratch_batch_size(first_chunk))
    }

    /// `new_scratch` for one of many regions that are mostly retired (`retire_on_free`) in an order unrelated to
    /// their creation (the CLI's file regions): its chunks are carved from the thread's large slabs
    /// (`LARGE_SLAB_SIZE`), so the regions one thread made lie together and retired neighbours give their pages back
    /// in long runs, one system call (and one TLB flush on every core of the process) each.
    pub fn new_scratch_in_large_slabs(first_chunk: usize) -> Region {
        Region::new_in(first_chunk, false, true)
    }

    /// `new`, with its chunks carved from the thread's large slabs (`LARGE_SLAB_SIZE`) rather than the standard slabs
    /// its other regions share: for a region that outlives the regions made around it on the same thread (a file a
    /// whole build shares), so that it does not keep their standard slabs from going back once they are freed.
    pub fn new_in_large_slabs(first_chunk: usize) -> Region {
        ANY_REGION.store(true, Ordering::Relaxed);
        Region::new_in(first_chunk, true, true)
    }

    /// Like `new_in_large_slabs`, for a region that usually stays much smaller than a large slab. On Windows a whole
    /// slab is committed up front, so it uses standard slabs instead.
    pub fn new_small_long_lived(first_chunk: usize) -> Region {
        if cfg!(windows) {
            Region::new(first_chunk)
        } else {
            Region::new_in_large_slabs(first_chunk)
        }
    }

    fn new_in(first_chunk: usize, registered: bool, large_slabs: bool) -> Region {
        Region(Arc::new_cyclic(|weak| {
            RegionInner::new(first_chunk, registered.then(|| Weak::clone(weak)), large_slabs)
        }))
    }

    /// When the region is freed, its pages go back to the system and its address range is never handed out again
    /// (`reserve::discard`), instead of its slabs being reused: for a region freed while tables keyed by the address
    /// of an object in it may keep stale entries (a checked file's tree, `tsrs_compiler` fileregions.rs). The pages a
    /// chunk shares with a neighbouring chunk of the slab stay until the whole slab is released.
    pub fn retire_on_free(&self) {
        // Relaxed: read by `Drop`, after the last handle's release, which the `Arc` orders after this store.
        self.0.retire.store(true, Ordering::Relaxed);
    }

    /// Makes this region the current thread's allocation target until the scope is dropped. Waits while another
    /// thread has it entered.
    pub fn enter(&self) -> RegionScope {
        RegionScope::push(Target::Region(EnteredRegion::new(self)))
    }

    /// The region one of whose chunks contains `addr`.
    pub fn containing(addr: usize) -> Option<Region> {
        if !ANY_REGION.load(Ordering::Relaxed) {
            return None;
        }
        let reg = REGISTRY.read().unwrap();
        let (_, (end, region)) = reg.range(..=reg_key(addr)).next_back()?;
        if reg_key(addr) >= *end {
            return None;
        }
        region.upgrade().map(Region)
    }

    /// `containing` for many addresses under one registry lock.
    pub fn containing_all(addrs: impl Iterator<Item = usize>) -> Vec<Option<Region>> {
        if !ANY_REGION.load(Ordering::Relaxed) {
            return addrs.map(|_| None).collect();
        }
        let reg = REGISTRY.read().unwrap();
        addrs
            .map(|addr| {
                let (_, (end, region)) = reg.range(..=reg_key(addr)).next_back()?;
                if reg_key(addr) >= *end {
                    return None;
                }
                region.upgrade().map(Region)
            })
            .collect()
    }

    /// Runs `f` when the region is freed (also in poison mode, which keeps the memory): for tables
    /// outside the region that must forget pointers into it.
    pub fn on_free(&self, f: Box<dyn FnOnce() + Send>) {
        self.0.on_free.lock().unwrap().push(f);
    }

    /// Total size of the region's chunks.
    pub fn allocated_bytes(&self) -> usize {
        let _entered = EnteredRegion::new(self);
        self.0.arena.read(Arena::capacity)
    }

    /// Gives the unused end of the region's current chunk back (call on the thread that last allocated in it, right
    /// after a phase that will not allocate much more, such as parsing and binding a file).
    pub fn trim(&self) {
        let _scope = self.enter();
        self.0.arena.read(Arena::trim);
    }

    /// The region's chunks, (start, size) (the shared graph freezes the seed's).
    pub fn chunks(&self) -> Vec<(usize, usize)> {
        let _entered = EnteredRegion::new(self);
        self.0.arena.read(Arena::chunks)
    }

    /// Bytes in use in the region's chunks.
    pub fn used_bytes(&self) -> usize {
        let _entered = EnteredRegion::new(self);
        self.0.arena.read(Arena::used_ranges).iter().map(|&(_, len)| len).sum()
    }

    /// Forgets the values waiting to be dropped (and frees the list): for a region that will never be freed, whose
    /// values then live for the rest of the process like those of a thread arena. Values allocated afterwards are
    /// tracked again.
    pub fn forget_drops(&self) {
        let _scope = self.enter();
        self.0.arena.read(|a| *a.drops.borrow_mut() = DropList::default());
    }

    pub fn ptr_eq(&self, other: &Region) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// No live scope, owner, or weak reference may reopen the seed for allocation.
    pub(crate) fn is_unique_scratch(&mut self) -> bool {
        Arc::get_mut(&mut self.0).is_some_and(|inner| !inner.arena.0.get_mut().unwrap().registered)
    }

    /// Whether an object in the region was stored in a structure that may outlive it (`note_escape`).
    pub fn escaped(&self) -> bool {
        self.0.escaped.load(Ordering::Acquire)
    }

    /// `note_escape` for the whole region.
    pub fn mark_escaped(&self) {
        self.0.escaped.store(true, Ordering::Release);
    }

    pub(crate) fn downgrade(&self) -> Weak<RegionInner> {
        Arc::downgrade(&self.0)
    }

    pub(crate) fn upgrade(weak: &Weak<RegionInner>) -> Option<Region> {
        weak.upgrade().map(Region)
    }

    /// `TSRS_MEM_SPLIT`: how the region's memory is used.
    pub fn split_stats(&self) -> RegionSplit {
        let _entered = EnteredRegion::new(self);
        self.0.arena.read(|a| {
            let used = a.used_ranges();
            let drops = a.drops.borrow();
            RegionSplit {
                chunks: a.chunks().len(),
                capacity: a.capacity(),
                used: used.iter().map(|&(_, l)| l).sum(),
                used_resident: used.iter().map(|&(s, l)| crate::memsplit::resident(s, l)).sum(),
                drops: drops.entries(),
                drops_capacity: drops.heap_bytes(),
            }
        })
    }
}

/// `Region::split_stats`.
pub struct RegionSplit {
    pub chunks: usize,
    pub capacity: usize,
    pub used: usize,
    pub used_resident: usize,
    /// Entries on the drop list, and the bytes the list's heap buffer holds.
    pub drops: usize,
    pub drops_capacity: usize,
}

impl std::fmt::Debug for Region {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Region({:p})", Arc::as_ptr(&self.0))
    }
}

/// While alive, allocations on this thread go to the scope's arena (a region, or the thread's own arena for
/// `enter_thread_arena`). Scopes nest; dropping one restores the target that was current before it.
pub struct RegionScope {
    token: ScopeToken,
}

impl RegionScope {
    fn push(target: Target) -> Self {
        Self { token: SCOPES.with_borrow_mut(|s| s.push(target)) }
    }
}

impl Drop for RegionScope {
    fn drop(&mut self) {
        // Drop the owner after releasing the TLS borrow. A cleanup callback
        // can enter another scope, and a guard can outlive the TLS stack.
        let _removed = SCOPES.try_with(|s| s.borrow_mut().pop(&self.token));
    }
}

/// Process-lifetime records still have an owner. A worker leases the
/// allocation cursor until its last scope closes. Reports take the same
/// region lock as writers, including while a lease changes hands.
pub(crate) struct ThreadArena(Region);

impl ThreadArena {
    pub(crate) fn new() -> &'static Self {
        static ROOTS: GraphArena<ThreadArena> = GraphArena::new(PAGE);
        let region = Region(Arc::new(RegionInner::from_arena(Arena::new())));
        ROOTS.writer().alloc_ref(Self(region))
    }

    fn inner(&self) -> &SharedArena {
        &self.0.0.arena
    }

    pub(crate) fn inspect<R>(&self, read: impl FnOnce(&Arena) -> R) -> R {
        let guard = self.0.allocator();
        guard.arena.access(read)
    }

    pub(crate) fn alloc<T: Send + 'static>(&'static self, value: T) -> crate::ArenaPtr<'static, T> {
        self.0.allocator().alloc(value)
    }
}

static SPARE_ARENAS: Mutex<Vec<&'static ThreadArena>> = Mutex::new(Vec::new());

pub(crate) fn take_spare_arena() -> Option<&'static ThreadArena> {
    SPARE_ARENAS.lock().unwrap().pop()
}

/// An open scope or diagnostic route keeps the thread arena from being handed to another worker.
pub(crate) fn no_scope_open() -> bool {
    SCOPES
        .try_with(|s| {
            let stack = s.borrow();
            stack.targets.is_empty() && stack.routes.is_empty()
        })
        .unwrap_or(false)
}

pub(crate) fn give_spare_arena(arena: &'static ThreadArena) {
    CURRENT.with(|c| c.set(std::ptr::null()));
    SPARE_ARENAS.lock().unwrap().push(arena);
}

/// Reclaims unused resident pages at a thread arena's allocation tail.
///
/// Gives back the resident part of the calling thread's own arena that was never handed out: on Linux, when
/// the current chunk is a huge-page chunk, the rest of the 2 MiB block the finger is in (the block was
/// faulted in as one transparent huge page; one `madvise`, which splits that page's mapping).
///
/// For a thread that is done allocating at the moment memory peaks (a checker whose type-check queue ran dry
/// while others still check). A later allocation past the finger faults in fresh zero pages. Elsewhere, and
/// for a 4 KiB-page chunk, the unused part is not resident and this does nothing.
pub fn trim_own_arena_tail() {
    #[cfg(all(compressed_ptrs, target_os = "linux"))]
    {
        crate::ptr::own_arena().inspect(|a| {
            let (start, end, ptr) = (a.start.get().addr(), a.end.get().addr(), a.ptr.get().addr());
            let Some(huge) = HUGE_THREAD_CHUNK.filter(|&h| end - start >= h) else {
                return;
            };
            let hi = ptr.next_multiple_of(huge).min(end);
            if ptr.next_multiple_of(PAGE) < hi {
                // SAFETY: the unused suffix from `ptr` to `hi` is entirely within this chunk.
                unsafe { crate::reserve::discard(a.ptr.get(), hi - ptr) };
            }
        });
    }
}

/// Resolve the active scope through its owner. The cached pointer is
/// only an identity and is never dereferenced.
pub(crate) fn with_current<R>(f: impl FnOnce(&Arena) -> R) -> R {
    if CURRENT.get().is_null() {
        return crate::ptr::own_arena().inspect(f);
    }
    SCOPES.with_borrow(|stack| match &stack.targets.last().expect("active arena scope").1 {
        Target::Thread(thread) => thread.inspect(f),
        Target::Region(entered) => entered.region.0.arena.read(f),
    })
}

fn with_current_region<T>(f: impl FnOnce(&EnteredRegion) -> T) -> Option<T> {
    SCOPES
        .try_with(|s| match s.borrow().targets.last() {
            Some((_, Target::Region(entered))) => Some(f(entered)),
            _ => None,
        })
        .unwrap_or_default()
}

/// The region that is the current thread's allocation target, if any.
pub fn current_region() -> Option<Region> {
    with_current_region(|entered| entered.region.clone())
}

/// Retain the current allocation targets without keeping their allocation
/// locks or changing the thread's active scopes.
///
/// A nested scratch scope can escape to its immediate parent or to the
/// root. Each destination can activate the current diagnostic route.
/// Thread arenas already live forever.
pub fn allocation_regions() -> Vec<Region> {
    SCOPES
        .try_with(|scopes| {
            let scopes = scopes.borrow();
            let mut regions = Vec::new();
            let mut retain = |region: &Region| {
                if !regions.iter().any(|r| region.ptr_eq(r)) {
                    regions.push(region.clone());
                }
            };
            if let Some((_, Target::Region(current))) = scopes.targets.last() {
                retain(&current.region);
            }
            let scratch = scopes.scratch.last();
            if let Some(frame) = scratch {
                if let Some((_, Target::Region(scratch))) =
                    scopes.targets.iter().rev().find(|(token, _)| *token == frame.token)
                {
                    retain(&scratch.region);
                }
                for target in [&frame.outer, &frame.root] {
                    if let Target::Region(owner) = target {
                        retain(&owner.region);
                    }
                }
            }
            if let Some(route) = scopes.routes.last() {
                let source = route.source();
                if source == current_target()
                    || scratch.is_some_and(|frame| {
                        source == frame.scratch
                            || std::ptr::eq(source, frame.outer.arena())
                            || std::ptr::eq(source, frame.root.arena())
                    })
                {
                    retain(&route.to);
                }
            }
            regions
        })
        .unwrap_or_default()
}

/// Keeps a region alive when its objects escape to longer-lived storage.
///
/// Records that the object at `addr` was stored in a structure that may outlive the owner of its region (a
/// program-lifetime cache filled while a checker is held, whose region is the allocation target): the owner
/// must then keep the region until that structure goes (`Region::escaped`; `tsrs_project` checkerpool.rs).
///
/// No-op for an object outside every region, and while no region exists (the CLI).
pub fn note_escape(addr: usize) {
    if let Some(region) = Region::containing(addr) {
        region.mark_escaped();
    }
}

/// Routes lazily filled data by its owner before any registered region exists.
///
/// Makes `enter_owner` and `enter_table_owner` look up the owner's region from now on, as they do once a registered
/// region exists (`Region::new`), for a process that frees unregistered regions (a program's file loader regions,
/// `tsrs_compiler` programregions.rs). Until then they leave lazily filled data of an object outside every region in
/// the current target, which is right only while nothing is freed: a project reference's command line, parsed before
/// any region, got its output maps in the loader region of the first program that read them (an incremental `tsc -b`
/// whose upstream projects were up to date), and kept them after that region was freed.
pub fn route_by_owner() {
    ANY_REGION.store(true, Ordering::Relaxed);
}

/// Makes the current thread's own (never freed) arena the allocation target until the scope is dropped: for data
/// that outlives any region, such as process-wide lazily initialized statics.
pub fn enter_thread_arena() -> RegionScope {
    RegionScope::push(Target::Thread(crate::ptr::own_arena()))
}

/// Keeps lazily allocated data in its owning object's region.
///
/// Routes allocations to the region that owns the object at `addr` (lazily initialized data of a shared
/// object, such as a source file's `JSDoc` cache, must live and die with that object, not with the checker
/// that happens to fill it).
///
/// An object outside every region gets the thread's own arena. No scope (and no cost beyond one load) while
/// no region exists, as in the CLI.
#[inline]
pub fn enter_owner(addr: usize) -> Option<RegionScope> {
    if !ANY_REGION.load(Ordering::Relaxed) {
        // Scratch regions are not registered: data of an object outside the scratch region must not land in it.
        return escape_scratch_unless_inside(addr);
    }
    Some(match Region::containing(addr) {
        Some(region) => region.enter(),
        // Scratch regions are not registered: an object of the one entered on this thread (a checker's, a file's
        // emit) keeps its data there, as when no region is registered, instead of leaking it into the thread arena.
        None if current_region_contains(addr) => return None,
        None if scratch_contains(addr) => return enter_scratch_owner(),
        None => enter_thread_arena(),
    })
}

// Program loader regions are deliberately unregistered. They use enter(),
// so the scratch cache cannot identify them. Their lock is already held.
// Check the current chunk first, then earlier chunks of this same region.
fn current_region_contains(addr: usize) -> bool {
    with_current_region(|entered| entered.region.0.arena.owns(addr)).unwrap_or(false)
}

// The active region does not contain the owner. Only reenter regions
// already locked by this thread. In particular, an outer loader or
// scratch region can be absent from the address registry.
#[cold]
pub(crate) fn enter_outer_owner(addr: usize) -> RegionScope {
    let target = SCOPES.with_borrow(|stack| {
        stack.targets.iter().rev().skip(1).find_map(|(_, target)| match target {
            Target::Region(entered) if entered.region.0.arena.owns(addr) => Some(target.clone()),
            _ => None,
        })
    });
    target.map_or_else(enter_thread_arena, RegionScope::push)
}

/// Keeps shared-table allocations alive across program versions.
///
/// Routes allocations for a value stored in a shared table that may outlive the current allocation target (a
/// cache that later program versions copy, filled by whichever thread happens to look something up): they
/// stay in the current target only if the table at `addr` lives in it, and go to the thread's own (never
/// freed) arena otherwise.
///
/// Unlike `enter_owner`, never waits for a region another thread has entered. No scope (and no cost beyond
/// one load) while no region exists, as in the CLI.
#[inline]
pub fn enter_table_owner(addr: usize) -> Option<RegionScope> {
    if !ANY_REGION.load(Ordering::Relaxed) {
        return escape_scratch_unless_inside(addr);
    }
    let current = CURRENT.with(std::cell::Cell::get);
    match Region::containing(addr) {
        Some(region) if std::ptr::eq(&raw const region.0.arena, current) => None,
        // The current target may be an unregistered scratch or program loader region.
        None if current_region_contains(addr) => None,
        _ => Some(enter_thread_arena()),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Scratch regions (per-file emit, notes/mem-emit-regions.md)
// ---------------------------------------------------------------------------------------------------------------

/// Reclaims temporary allocations together when a scratch scope ends.
///
/// While alive, the region it was made from is the thread's allocation target as with `Region::enter`, and
/// also the thread's **scratch region**: code that knows its allocations die with the scratch region
/// allocates there even while escaped (`P::new_scratch`, `alloc_str_scratch`, ...), and code whose
/// allocations must outlive it escapes to the target that was current before it (`escape_scratch`).
///
/// Emit uses one per file: the transformers, the printer and the node builder's per-call state allocate in
/// it, the checker escapes (its types, symbols and caches outlive the file).
pub struct ScratchScope {
    token: ScopeToken,
}

struct ScratchFrame {
    token: u64,
    // The matching target in ScopeStack::targets owns this pointer.
    scratch: *const SharedArena,
    outer: Target,
    root: Target,
}

impl Region {
    /// Like entering a region, also making it the scratch region for this thread.
    /// The innermost open scratch scope receives scratch allocations.
    pub fn enter_scratch(&self) -> ScratchScope {
        self.enter_scratch_impl::<false>()
    }

    /// Start an independent allocation scope inside another scratch scope.
    /// Both forms of scratch escape stop here, so a cached parse can keep
    /// its source text and diagnostics with its own tree.
    pub fn enter_scratch_root(&self) -> ScratchScope {
        self.enter_scratch_impl::<true>()
    }

    fn enter_scratch_impl<const ROOT: bool>(&self) -> ScratchScope {
        let target = Target::Region(EnteredRegion::new(self));
        let scratch = std::ptr::from_ref(target.arena());
        let token = SCOPES.with_borrow_mut(|s| {
            let (outer, root) = if ROOT {
                (target.clone(), target.clone())
            } else {
                let outer = s.targets.last().map_or_else(
                    || Target::Thread(crate::ptr::own_arena()),
                    |(_, target)| target.clone(),
                );
                let root = s.scratch.last().map_or(&outer, |frame| &frame.root).clone();
                (outer, root)
            };
            let token = s.push(target);
            s.scratch.push(ScratchFrame { token: token.id, scratch, outer, root });
            SCRATCH.set(scratch);
            token
        });
        ScratchScope { token }
    }
}

impl Drop for ScratchScope {
    fn drop(&mut self) {
        let _removed = SCOPES.try_with(|s| {
            let mut s = s.borrow_mut();
            let i = s.scratch.iter().rposition(|frame| frame.token == self.token.id).unwrap();
            let frame = s.scratch.remove(i);
            SCRATCH.set(s.scratch.last().map_or(std::ptr::null(), |f| f.scratch));
            (s.pop(&self.token), frame)
        });
    }
}

#[inline]
fn escape_to(select: impl FnOnce(&ScratchFrame) -> &Target) -> Option<RegionScope> {
    if !scratch_active() {
        return None;
    }
    SCOPES.with_borrow_mut(|s| {
        let target = select(s.scratch.last()?);
        if std::ptr::eq(CURRENT.get(), target.arena()) {
            return None;
        }
        let target = target.clone();
        Some(RegionScope { token: s.push(target) })
    })
}

/// Moves escaping allocations outside all enclosing scratch regions.
///
/// Inside scratch regions, makes the allocation target that was current when the outermost of them was
/// entered (the thread's own arena, or an enclosing region that is not a scratch region) the target until the
/// scope is dropped: for code whose allocations may outlive every scratch region (program caches,
/// diagnostics, the lazily filled data of shared objects).
///
/// Scratch regions nest when a checker that runs in a region of its own (checkerpool.rs `SlotChecker`) emits
/// a file (`program_emit.rs`): what escapes the file's region must outlive the checker too, as an incremental
/// snapshot keeps the diagnostics after their program's checkers are freed (watch mode). `None` (no cost
/// beyond a thread-local read) outside scratch regions. Also returns `None` if already escaped.
#[inline]
pub fn escape_scratch() -> Option<RegionScope> {
    escape_to(|frame| &frame.root)
}

/// Keeps allocations alive beyond the innermost scratch region.
///
/// `escape_scratch` to the target that was current when the innermost scratch region was entered: for the
/// checker called from emit, whose types, symbols and caches outlive one file's emit region and belong to the
/// checker's own region when it has one.
#[inline]
pub fn escape_scratch_one_level() -> Option<RegionScope> {
    escape_to(|frame| &frame.outer)
}

/// A route set by `Region::route_diagnostics`, until dropped.
pub struct DiagnosticRoute {
    token: ScopeToken,
}

struct DiagnosticFrame {
    token: u64,
    // Keep the source alive to prevent a different region reusing its address.
    from: Option<Region>,
    to: Region,
}

impl DiagnosticFrame {
    fn source(&self) -> *const SharedArena {
        self.from.as_ref().map_or_else(
            || std::ptr::from_ref(crate::ptr::own_arena().inner()),
            |region| &raw const region.0.arena,
        )
    }
}

impl Region {
    /// Redirect diagnostics made in the current allocation target to this
    /// region. Work done for another owner keeps that owner's routing.
    pub fn route_diagnostics(&self) -> DiagnosticRoute {
        let from = current_region();
        let token = SCOPES.with_borrow_mut(|s| {
            let token = s.token();
            let route = DiagnosticFrame { token: token.id, from, to: self.clone() };
            let source = route.source();
            s.routes.push(route);
            ROUTE_FROM.set(source);
            token
        });
        DiagnosticRoute { token }
    }
}

impl Drop for DiagnosticRoute {
    fn drop(&mut self) {
        let _removed = SCOPES.try_with(|s| {
            let mut s = s.borrow_mut();
            let i = s.routes.iter().rposition(|r| r.token == self.token.id).unwrap();
            let frame = s.routes.remove(i);
            ROUTE_FROM.set(s.routes.last().map_or(std::ptr::null(), DiagnosticFrame::source));
            frame
        });
    }
}

/// Use the current diagnostic route when its source is active, otherwise
/// escape the scratch regions.
///
/// Each diagnostic scope owns its destination
/// and takes the same allocation lock as any other region entry.
#[inline]
pub fn escape_for_diagnostic() -> Option<RegionScope> {
    let from = ROUTE_FROM.get();
    if !from.is_null() && current_target() == from {
        let target = SCOPES.with_borrow(|s| EnteredRegion::new(&s.routes.last().unwrap().to));
        return Some(RegionScope::push(Target::Region(target)));
    }
    escape_scratch()
}

/// The allocation target: the current region's arena, or the thread's own.
fn current_target() -> *const SharedArena {
    let cur = CURRENT.with(std::cell::Cell::get);
    if cur.is_null() { std::ptr::from_ref(crate::ptr::own_arena().inner()) } else { cur }
}

/// `escape_scratch` unless the object at `addr` lives in the scratch region (`enter_owner` without registered regions).
#[inline]
fn escape_scratch_unless_inside(addr: usize) -> Option<RegionScope> {
    if scratch_arena().is_null() {
        return None;
    }
    if scratch_contains(addr) {
        return enter_scratch_owner();
    }
    escape_scratch()
}

// A different, shorter-lived allocation target may be active while a scratch
// scope is open. Keep a scratch owner's cache in the owner's region.
fn enter_scratch_owner() -> Option<RegionScope> {
    if CURRENT.get() == scratch_arena() {
        return None;
    }
    SCOPES.with_borrow_mut(|s| {
        let token = s.scratch.last().expect("active scratch scope").token;
        let (_, target) = s.targets.iter().rev().find(|(id, _)| *id == token).unwrap();
        let owner = target.clone();
        Some(RegionScope { token: s.push(owner) })
    })
}

/// Whether a scratch region is entered on this thread.
#[inline]
pub fn scratch_active() -> bool {
    !scratch_arena().is_null()
}

/// Whether `addr` lies in the thread's scratch region (for caches outside it that must forget keys in it).
pub fn scratch_contains(addr: usize) -> bool {
    let s = scratch_arena();
    if s.is_null() {
        return false;
    }
    SCOPES.with_borrow(|stack| {
        let token = stack.scratch.last().expect("active scratch region").token;
        let (_, target) =
            stack.targets.iter().rev().find(|(id, _)| *id == token).expect("scratch target");
        target.arena().owns(addr)
    })
}

/// The thread's scratch region's arena, if one is entered.
#[inline]
fn scratch_arena() -> *const SharedArena {
    SCRATCH.get()
}

impl Drop for RegionInner {
    fn drop(&mut self) {
        let retire = *self.retire.get_mut();
        let callbacks = self.on_free.get_mut().unwrap();
        self.arena.0.get_mut().unwrap().dispose(
            || {
                for callback in callbacks.drain(..) {
                    callback();
                }
            },
            retire,
        );
    }
}

impl Arena {
    fn dispose(&mut self, on_free: impl FnOnce(), retire: bool) {
        // Forget the published ranges before another arena can use these addresses.
        drop(self.graph.take());
        #[cfg(any(debug_assertions, feature = "checked-cells"))]
        drop(self.audit.take());
        #[cfg(feature = "shared-graph")]
        drop(self.seed.take());
        // Keep the backing storage if a cleanup callback unwinds before it
        // removes external references, or if poison mode forbids all reuse.
        let slabs = std::mem::ManuallyDrop::new(std::mem::take(self.slabs.get_mut()));
        on_free();
        let arena = self;
        let chunks = arena.chunks();
        if arena.registered && !chunks.is_empty() {
            let mut reg = REGISTRY.write().unwrap();
            for &(start, _) in &chunks {
                reg.remove(&reg_key(start));
            }
        }
        let drops = arena.drops.take();
        let mut disposal = Disposal {
            arena,
            slabs: std::mem::ManuallyDrop::into_inner(slabs),
            #[cfg(all(compressed_ptrs, unix))]
            chunks,
            retire,
            values: drops.values.into_iter(),
            batches: drops.batches.into_iter(),
        };
        // Run outside Drop so a panic starts unwinding with the rest of
        // the queue and its backing storage still owned by the guard.
        disposal.drop_records();
    }
}

/// The callbacks have released their references and the registry entries
/// are gone. This guard owns the storage until all destructors finish.
struct Disposal<'a> {
    arena: &'a Arena,
    slabs: Vec<Arc<Slab>>,
    #[cfg(all(compressed_ptrs, unix))]
    chunks: Vec<(usize, usize)>,
    retire: bool,
    values: std::vec::IntoIter<DropEntry>,
    batches: std::vec::IntoIter<DropEntry>,
}

impl Disposal<'_> {
    fn drop_records(&mut self) {
        for entry in self.values.by_ref().chain(self.batches.by_ref()) {
            // SAFETY: this entry owns the original pointer to its record.
            // Advance before calling the destructor. If it unwinds, Rust
            // finishes the current batch and the guard resumes at the next.
            unsafe { (entry.drop)(entry.ptr.into_inner()) };
        }
    }
}

impl Drop for Disposal<'_> {
    fn drop(&mut self) {
        // Normally both iterators are exhausted. During unwinding, resume
        // at the first entry that has not started its destructor.
        self.drop_records();
        if poison_mode() {
            // Keep the backing storage mapped even if poisoning unwinds.
            let retained = std::mem::ManuallyDrop::new(std::mem::take(&mut self.slabs));
            let ranges = self.arena.used_ranges();
            assert_eq!(ranges.len(), retained.len());
            for ((start, len), slab) in ranges.into_iter().zip(retained.iter()) {
                // Recover the writable pointer from the allocation owner.
                let base = slab.base();
                let offset = start.wrapping_sub(base.addr());
                assert!(offset <= slab.size && len <= slab.size - offset);
                // SAFETY: the used part of a chunk of this region; nothing may use it any more.
                unsafe {
                    std::ptr::write_bytes(base.wrapping_add(offset), POISON, len);
                };
            }
        } else if self.retire {
            // Relaxed: Arc orders each store before the final slab destructor.
            for slab in &self.slabs {
                slab.retired.store(true, Ordering::Relaxed);
            }
            #[cfg(all(compressed_ptrs, unix))]
            for &(start, size) in &self.chunks {
                retired::retire(start, size);
            }
        }
    }
}

/// Gives back the pages of retired regions (`Region::retire_on_free`) that nothing uses any more, without
/// ever giving their ranges back (`reserve::discard`).
///
/// Retired ranges (the chunks of retired regions, and retired slabs once their last chunk goes) are kept as
/// coalesced spans, so the page that two neighbouring chunks share goes once both are retired: file regions
/// are carved back to back, leaves are often neighbours (vscode: 4,691 leaf chunks form 924 runs), and with
/// 16 KiB pages the shared pages are a tenth of what the leaves hold. They are given back in batches of
/// `BATCH` bytes (`flush_retired` gives back the rest): each `madvise` / `mmap` call flushes the TLB of every
/// core running a thread of the process, and one call per chunk cost the check pass 2-3% at 32 checkers on
/// Linux, against one per run of neighbouring pages in a batch.
#[cfg(all(compressed_ptrs, unix))]
pub mod retired {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    /// Bytes retired before a batch is given back. They are still resident, and a check pass reaches its peak with a
    /// batch almost full, so 16 MiB batches cost about 10 MiB of peak memory. Below 4 MiB nothing more is gained.
    const BATCH: usize = 4 << 20;

    pub struct State {
        /// Retired spans, start -> end, coalesced (touching or overlapping ranges merge).
        pub spans: BTreeMap<usize, usize>,
        /// Retired since the last batch, not given back yet.
        pub pending: Vec<(usize, usize)>,
        pub pending_bytes: usize,
    }

    static STATE: Mutex<State> =
        Mutex::new(State { spans: BTreeMap::new(), pending: Vec::new(), pending_bytes: 0 });

    /// Retires `start .. start + len` (nothing uses it any more, and it is never handed out again).
    pub(super) fn retire(start: usize, len: usize) {
        let calls = {
            let mut s = STATE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.pending.push((start, start + len));
            s.pending_bytes += len;
            if s.pending_bytes < BATCH {
                return;
            }
            let pages = take_pages(&mut s);
            spans_of(&s, &pages)
        };
        give_back(&calls);
    }

    pub(super) fn flush() {
        let calls = {
            let mut s = STATE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let pages = take_pages(&mut s);
            spans_of(&s, &pages)
        };
        give_back(&calls);
    }

    /// The whole pages of each span that `pages` (from `take_pages`) lie in: a span's pages are all retired, and the
    /// ones it absorbed were given back before (they hold no memory, and giving them back again costs nothing), so
    /// one call per span gives back what `pages` lists. Freed with many checkers, a batch's ranges sit between ranges
    /// retired earlier, and their pages would take a call for each piece; each call flushes the TLB of every core
    /// running a thread of the process.
    #[expect(
        clippy::too_long_first_doc_paragraph,
        reason = "The integration tests reach this helper; its comment stays one paragraph."
    )]
    pub fn spans_of(s: &State, pages: &[(usize, usize)]) -> Vec<(usize, usize)> {
        let page = crate::reserve::page_size();
        let mut out: Vec<(usize, usize)> = Vec::with_capacity(pages.len());
        for &(first, _) in pages {
            let Some((&lo, &hi)) = s.spans.range(..=first).next_back() else {
                continue;
            };
            let whole = (lo.next_multiple_of(page), hi & !(page - 1));
            if out.last() != Some(&whole) {
                out.push(whole);
            }
        }
        out
    }

    /// Merges the pending ranges into the spans and returns the pages that became wholly retired: for each pending
    /// range, the whole pages of its coalesced span minus those of the spans it absorbed (given back already, or
    /// earlier in this batch), merged where they touch.
    #[expect(
        clippy::too_long_first_doc_paragraph,
        reason = "The integration tests reach this helper; its comment stays one paragraph."
    )]
    pub fn take_pages(s: &mut State) -> Vec<(usize, usize)> {
        let page = crate::reserve::page_size();
        let interior = |lo: usize, hi: usize| (lo.next_multiple_of(page), hi & !(page - 1));
        let mut pages = Vec::new();
        for (start, end) in std::mem::take(&mut s.pending) {
            let (mut lo, mut hi) = (start, end);
            let mut absorbed: Vec<(usize, usize)> = Vec::new();
            if let Some((&ps, &pe)) = s.spans.range(..=start).next_back()
                && pe >= start
            {
                absorbed.push((ps, pe));
                lo = ps;
                hi = hi.max(pe);
                s.spans.remove(&ps);
            }
            while let Some((&ns, &ne)) = s.spans.range(lo..).next() {
                if ns > hi {
                    break;
                }
                absorbed.push((ns, ne));
                hi = hi.max(ne);
                s.spans.remove(&ns);
            }
            s.spans.insert(lo, hi);
            // The span's whole pages, minus the absorbed spans' (sorted, disjoint, inside it).
            let (mut next, last) = interior(lo, hi);
            for (a, b) in absorbed {
                let (done_first, done_last) = interior(a, b);
                if done_last <= done_first {
                    continue;
                }
                if done_first > next {
                    pages.push((next, done_first.min(last)));
                }
                next = next.max(done_last);
            }
            if last > next {
                pages.push((next, last));
            }
        }
        pages.retain(|&(first, last)| last > first);
        s.pending_bytes = 0;
        pages.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::with_capacity(pages.len());
        for (first, last) in pages {
            match merged.last_mut() {
                Some(prev) if prev.1 >= first => prev.1 = prev.1.max(last),
                _ => merged.push((first, last)),
            }
        }
        merged
    }

    /// Gives back `calls` (whole pages of retired spans, `spans_of`).
    fn give_back(calls: &[(usize, usize)]) {
        for &(first, last) in calls {
            // SAFETY: whole pages inside retired spans: chunks and slabs nothing uses any more, never handed out
            // again; `first` is page aligned (and so is `last - first`).
            unsafe {
                crate::reserve::discard(crate::reserve::base().with_addr(first), last - first);
            };
        }
    }
}

/// Gives back the pages of the regions retired since the last batch (`Region::retire_on_free`), for a caller that has
/// freed the last of them (the end of the type-check pass).
pub fn flush_retired() {
    #[cfg(all(compressed_ptrs, unix))]
    retired::flush();
}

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
//! With `TSRS_ARENA_POISON=1` the allocator bypasses reuse bins and
//! holds released region addresses out of circulation.
#![forbid(unsafe_code)]
mod slabs;
use slabs::SLAB_SIZE;
use static_alloc::unsync::BumpSlice;
mod audit;
mod graph;
mod records;
pub use audit::FileRecords;
pub use records::RecordBatch;
pub use records::Records;
#[cfg(any(debug_assertions, feature = "checked-cells", feature = "shared-graph"))]
pub(crate) mod ranges;
#[cfg(any(debug_assertions, feature = "checked-cells"))]
pub(crate) use audit::contains as in_bound_file;
pub type Db<'db> = &'db GraphArena;

pub use graph::{Graph, GraphArena, GraphBuffer, GraphCapacity};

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
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock, Weak};

const FIRST_CHUNK: usize = 1 << 20;
const CHUNK_ALIGN: usize = 16;
const PAGE: usize = 4096;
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

// Count live chunk capacity across owners. This excludes retained address
// ranges, the allocator's own metadata and boxed values outside the bumps.
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

/// Live and peak chunk capacity in bytes. Concurrent observations are
/// approximate. Only growth, trimming and owner teardown change the totals.
pub fn chunk_stats() -> (usize, usize) {
    // Relaxed: diagnostic counters publish no references.
    let live = LIVE.load(Ordering::Relaxed);
    // Relaxed: a new high-water mark can still be in flight.
    (live, PEAK.load(Ordering::Relaxed).max(live))
}

#[derive(Default)]
struct Chunks(Cell<usize>);

impl Chunks {
    fn grow(&self, bytes: usize) {
        self.0.set(self.0.get() + bytes);
        // Relaxed: these counters describe usage only.
        let live = LIVE.fetch_add(bytes, Ordering::Relaxed) + bytes;
        // Relaxed: the maximum is independent of allocation order.
        PEAK.fetch_max(live, Ordering::Relaxed);
    }
    fn release(&self, bytes: usize) {
        self.0.set(self.0.get() - bytes);
        // Relaxed: ownership of a range is checked separately.
        LIVE.fetch_sub(bytes, Ordering::Relaxed);
    }
}

impl Drop for Chunks {
    fn drop(&mut self) {
        self.release(self.0.get());
    }
}

pub struct Arena {
    chunks: Chunks,
    #[cfg(any(debug_assertions, feature = "checked-cells"))]
    audit: OnceCell<Arc<ranges::Owner>>,
    #[cfg(feature = "shared-graph")]
    seed: OnceCell<Arc<crate::sharedgraph::ranges::Owner>>,
    first_chunk: usize,
    is_region: bool,
    track_drops: bool,
    // Addresses are for accounting and membership only. All references
    // come from the typed owner that allocated their slots.
    start: Cell<usize>,
    ptr: Cell<usize>,
    end: Cell<usize>,
    sealed: Cell<bool>,
    retired: RefCell<Vec<(usize, usize, usize)>>,
    retired_hit: Cell<(usize, usize)>,
    capacity: Cell<usize>,
    reusable: ReuseSlot,
    region: Option<Weak<RegionInner>>,
    drop_count: Cell<usize>,
    bump: bumpalo::Bump,
    owned: records::OwnedValues,
    graph: Option<crate::memsplit::GraphWorker>,
    measured: Option<GraphCapacity>,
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

impl Arena {
    pub(crate) fn new() -> Self {
        Self::with_first_chunk(FIRST_CHUNK, None, false, SlabMode::Small)
    }

    fn with_first_chunk(
        first_chunk: usize,
        region: Option<Weak<RegionInner>>,
        is_region: bool,
        slab_mode: SlabMode,
    ) -> Self {
        Self {
            #[cfg(any(debug_assertions, feature = "checked-cells"))]
            audit: OnceCell::new(),
            #[cfg(feature = "shared-graph")]
            seed: OnceCell::new(),
            chunks: Chunks::default(),
            first_chunk,
            is_region,
            track_drops: is_region,
            start: Cell::new(0),
            ptr: Cell::new(0),
            end: Cell::new(0),
            sealed: Cell::new(false),
            retired: RefCell::new(Vec::new()),
            retired_hit: Cell::new((0, 0)),
            capacity: Cell::new(0),
            reusable: OnceCell::new(),
            region,
            drop_count: Cell::new(0),
            bump: bumpalo::Bump::new(),
            owned: records::OwnedValues::default(),
            graph: None,
            measured: None,
            slab_mode,
        }
    }

    #[cold]
    fn growth(&self, layout: Layout) -> usize {
        let need =
            layout.size().checked_add(layout.align()).expect("arena allocation size overflow");
        let next = if self.slab_mode == SlabMode::Independent {
            (self.capacity.get() / 2).clamp(64 * 1024, 2 * SLAB_SIZE)
        } else if self.is_region {
            (self.capacity.get() / 4).max(PAGE)
        } else {
            ((self.end.get() - self.start.get()) * 2).clamp(PAGE, 64 << 20)
        };
        next.max(need)
    }

    #[inline]
    fn observe(&self, base: usize, size: usize) {
        let _ = (base, size);
        #[cfg(any(debug_assertions, feature = "checked-cells"))]
        if self.is_region && crate::ptr::shared_check::enabled() {
            audit::observe(&self.audit, base, size);
        }
        #[cfg(feature = "shared-graph")]
        if self.is_region && crate::sharedgraph::on_seed_thread() {
            crate::sharedgraph::ranges::observe(
                self.seed.get_or_init(crate::sharedgraph::ranges::owner),
                base,
                base + size,
            );
        }
    }

    fn publish(&self, base: usize, size: usize) {
        if let Some(graph) = &self.graph {
            graph.add_chunk(base, size);
        }
        if let Some(measured) = &self.measured {
            measured.add(size);
        }
        self.capacity.set(self.capacity.get() + size);
        self.register(base, base + size);
    }

    fn register(&self, start: usize, end: usize) {
        if let Some(region) = &self.region {
            REGISTRY.write().unwrap().insert(reg_key(start), (reg_key(end), Weak::clone(region)));
        }
    }

    // Drop-bearing records have stable typed owners outside the bumps.
    // Include their occupied ranges in region, audit and overlay lookups.
    fn track<T>(&self, values: &[T], entries: usize) {
        if self.track_drops {
            self.drop_count.set(self.drop_count.get() + entries);
        }
        if values.is_empty() {
            return;
        }
        let base = values.as_ptr().addr();
        let size = std::mem::size_of_val(values).max(1);
        let cursor = if self.downward() { base } else { base + size };
        self.retired.borrow_mut().push((base, base + size, cursor));
        self.publish(base, size);
        self.observe(base, size);
    }

    // Limit the bump to its current chunk while using the fast path. Raising
    // the limit on a miss also bounds geometric growth for large file graphs.
    #[inline]
    fn private_alloc<'a, T: ?Sized>(
        &'a self,
        layout: Layout,
        reserve: impl Fn(&'a bumpalo::Bump) -> Result<&'a mut T, bumpalo::AllocErr>,
    ) -> &'a mut T {
        let value = match reserve(&self.bump) {
            Ok(value) => value,
            Err(_) => self.refill(layout, reserve),
        };
        // A nonempty slice of zero-sized values can have a dangling,
        // aligned address. It consumes no space in the current chunk.
        if layout.size() == 0 {
            return value;
        }
        let address = std::ptr::from_mut(value).addr();
        debug_assert_eq!(self.bump.allocated_bytes(), self.chunks.0.get());
        debug_assert!(address >= self.start.get() && address + layout.size() <= self.end.get());
        self.observe(address, layout.size());
        value
    }

    #[cold]
    fn refill<'a, T: ?Sized>(
        &'a self,
        layout: Layout,
        reserve: impl Fn(&'a bumpalo::Bump) -> Result<&'a mut T, bumpalo::AllocErr>,
    ) -> &'a mut T {
        // The bump already tracks the cursor for each allocation. Snapshot
        // it just before a refill while the old chunk is still current.
        let previous = self.current();
        let available = (self.chunks.0.get() / 3).clamp(64 * 1024, 2 * SLAB_SIZE);
        let limit =
            available.max(layout.size().saturating_add(layout.align()).saturating_add(PAGE));
        self.bump.set_allocation_limit(self.chunks.0.get().checked_add(limit));
        let value = reserve(&self.bump).unwrap_or_else(|_| {
            // A single request can require a larger chunk, including allocator padding.
            self.bump.set_allocation_limit(None);
            reserve(&self.bump).expect("arena allocation failed")
        });
        self.retired.borrow_mut().push(previous);
        self.private_chunk(std::ptr::from_mut(value).addr());
        value
    }

    #[cold]
    fn private_chunk(&self, cursor: usize) {
        // The remaining capacity is below the most recent allocation.
        // These bounds are only for usage counters and ownership queries.
        let start = cursor - self.bump.chunk_capacity();
        let size = self.bump.allocated_bytes() - self.chunks.0.get();
        self.chunks.grow(size);
        self.bump.set_allocation_limit(Some(self.chunks.0.get()));
        self.start.set(start);
        self.end.set(start + size);
        self.publish(start, size);
    }

    // Private workers allocate downward. A shared region's slab grows
    // upward. Keep the whole chunk for ownership and slack accounting.
    fn downward(&self) -> bool {
        self.bump.allocated_bytes() != 0
    }
    fn current(&self) -> (usize, usize, usize) {
        let start = self.start.get();
        let cursor =
            if self.downward() { start + self.bump.chunk_capacity() } else { self.ptr.get() };
        (start, self.end.get(), cursor)
    }
    fn used(&self, (start, end, cursor): (usize, usize, usize)) -> (usize, usize) {
        if self.downward() { (cursor, end - cursor) } else { (start, cursor - start) }
    }
    fn unused(&self, (start, end, cursor): (usize, usize, usize)) -> Option<(usize, usize)> {
        let (addr, len) =
            if self.downward() { (start, cursor - start) } else { (cursor, end - cursor) };
        (len != 0).then_some((addr, len))
    }

    fn new_chunk_at(&self, base: usize, size: usize) {
        if self.start.get() != 0 {
            self.retired.borrow_mut().push((self.start.get(), self.end.get(), self.ptr.get()));
        }
        self.chunks.grow(size);
        self.start.set(base);
        self.ptr.set(base);
        self.end.set(base + size);
        self.sealed.set(false);
        self.publish(base, size);
    }

    fn trim(&self, pool: &slabs::Pool) {
        let (start, end) = (self.start.get(), self.end.get());
        if start == 0 || self.sealed.get() {
            return;
        }
        let new_end =
            start + (self.ptr.get() - start).next_multiple_of(CHUNK_ALIGN).max(CHUNK_ALIGN);
        if new_end < end
            && let Some(lease) = pool.leases.get(pool.leases.len() - 1)
            && lease.trim(new_end, end)
        {
            self.sealed.set(true);
            self.end.set(new_end);
            self.chunks.release(end - new_end);
            self.capacity.set(self.capacity.get() - (end - new_end));
            self.register(start, new_end);
        }
    }
    /// Every chunk, (start, size).
    fn chunks(&self) -> Vec<(usize, usize)> {
        if self.start.get() == 0 {
            return Vec::new();
        }
        let mut out = vec![(self.start.get(), self.end.get() - self.start.get())];
        out.extend(self.retired.borrow().iter().map(|&(start, end, _)| (start, end - start)));
        out
    }

    /// Containment identifies the allocator of an already live value.
    #[inline]
    pub(crate) fn owns(&self, addr: usize) -> bool {
        if self.start.get() <= addr && addr < self.end.get() {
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
}

// A borrow of either owner keeps every previously allocated block alive.
// The region lock serializes metadata changes and never supplies a borrow
// of the actual storage. Each lease issues mutable slots on its own worker.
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
            Self::Shared(shared) => shared.read(f),
        }
    }

    #[inline]
    fn alloc_str(self, s: &str) -> &'owner str {
        if let Self::Private(local) = self {
            return local.private_alloc(Layout::for_value(s), |b| b.try_alloc_str(s));
        }
        let bytes = self.alloc_slice_copy(s.as_bytes());
        crate::utf8::basic::from_utf8(bytes).expect("copied a UTF-8 string")
    }
}
impl Arena {
    /// Total size of the chunks (like bumpalo's `allocated_bytes`).
    fn capacity(&self) -> usize {
        self.capacity.get()
    }

    /// Sum the current and retired cursors without allocating a range list.
    pub(crate) fn used_bytes(&self) -> usize {
        let current = self.used(self.current()).1;
        current + self.retired.borrow().iter().map(|&range| self.used(range).1).sum::<usize>()
    }

    /// A thread arena's chunks for `TSRS_MEM_SPLIT` (`memsplit`): capacity, used bytes, the unused range of the
    /// current chunk and of each retired chunk (start, len), and whether the current chunk is a huge-page chunk.
    pub(crate) fn residency(&self) -> Residency {
        debug_assert!(!self.is_region);
        let retired = self.retired.borrow();
        Residency {
            capacity: self.capacity.get(),
            used: self.used_bytes(),
            current_unused: self.unused(self.current()),
            retired_unused: retired.iter().filter_map(|&range| self.unused(range)).collect(),
            current_huge: false,
        }
    }

    /// Used (start, len) in allocation order, matching the slab owners.
    pub(crate) fn used_ranges(&self) -> Vec<(usize, usize)> {
        if self.start.get() == 0 {
            return Vec::new();
        }
        let retired = self.retired.borrow();
        let mut out = Vec::with_capacity(retired.len() + 1);
        out.extend(retired.iter().map(|&range| self.used(range)));
        out.push(self.used(self.current()));
        out
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SlabMode {
    Small,
    Large,
    Independent,
}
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
    /// The scope stack owns the destinations and their allocation locks.
    static SCOPES: RefCell<ScopeStack> = const { RefCell::new(ScopeStack {
        next: 0, targets: Vec::new(), scratch: Vec::new(), routes: Vec::new(),
    }) };
    /// A single load on the parser's fast path outside scratch scopes.
    static SCRATCH_ACTIVE: Cell<bool> = const { Cell::new(false) };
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
    // A thread-bound scope prevents handoff. Resolving its destination
    // doesn't need to acquire an arena until one is actually used.
    Thread,
    Region(EnteredRegion),
}

impl Target {
    fn region(&self) -> Option<&Region> {
        match self {
            Self::Thread => None,
            Self::Region(entered) => Some(&entered.region),
        }
    }

    fn matches(&self, region: Option<&Region>) -> bool {
        match (self.region(), region) {
            (Some(a), Some(b)) => a.ptr_eq(b),
            (None, None) => true,
            _ => false,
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

    fn current(&self) -> &Target {
        self.targets.last().map_or(&Target::Thread, |(_, target)| target)
    }

    fn scratch_target(&self, frame: &ScratchFrame) -> &Target {
        let (_, target) = self
            .targets
            .iter()
            .rev()
            .find(|(id, _)| *id == frame.token)
            .expect("active scratch target");
        target
    }

    fn push(&mut self, target: Target) -> ScopeToken {
        let token = self.token();
        self.targets.push((token.id, target));
        token
    }

    fn pop(&mut self, token: &ScopeToken) -> Target {
        let i = self.targets.iter().rposition(|(id, _)| *id == token.id).unwrap();
        self.targets.remove(i).1
    }
}

impl Drop for ScopeStack {
    fn drop(&mut self) {
        // A forgotten guard, or a guard in another thread local, can outlive
        // this stack. Region destructors may allocate in the thread arena.
        SCRATCH_ACTIVE.set(false);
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
struct SharedArena(Mutex<Arena>, slabs::Pool);

impl SharedArena {
    #[inline]
    fn start(&self) {
        self.read(|arena| {
            if arena.first_chunk != 0 {
                self.grow(arena, arena.first_chunk.max(PAGE));
            }
        });
    }

    #[cold]
    fn grow(&self, arena: &Arena, size: usize) -> &BumpSlice {
        let size = size.checked_next_multiple_of(CHUNK_ALIGN).expect("arena chunk size overflow");
        let lease = slabs::Lease::new(size, arena.slab_mode);
        let block = self.1.leases.push_get(Box::new(lease)).block().unwrap();
        arena.new_chunk_at(slabs::position(block), size);
        block
    }

    #[inline]
    fn with_bump<'owner, R>(
        &'owner self,
        layout: Layout,
        fill: impl Fn(&'owner BumpSlice) -> Option<R>,
    ) -> R {
        self.read(|arena| {
            let current = {
                // A lease can cover only part of a block. Respect its
                // limit and reject a cursor advanced by a sibling.
                let ptr = arena.ptr.get();
                let padding = ptr.wrapping_neg() & (layout.align() - 1);
                if !arena.sealed.get() && padding + layout.size() <= arena.end.get() - ptr {
                    self.1
                        .leases
                        .get(self.1.leases.len() - 1)
                        .and_then(slabs::Lease::block)
                        .filter(|b| slabs::position(b) == ptr)
                } else {
                    None
                }
            };
            // Reserve before initializing. A Clone can allocate again or unwind.
            let (block, result) = if let Some(block) = current
                && let Some(result) = fill(block)
            {
                (block, result)
            } else {
                let block = self.grow(arena, arena.growth(layout));
                (block, fill(block).expect("new chunk fits reserved slots"))
            };
            let position = slabs::position(block);
            arena.ptr.set(position);
            debug_assert!(position <= arena.end.get());
            arena.observe(position - layout.size(), layout.size());
            result
        })
    }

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
        let arena = SharedArena(Mutex::new(arena), slabs::Pool::default());
        arena.start();
        Self {
            arena,
            lock: OwnerLock { state: Mutex::new((None, 0, 0)), released: Condvar::new() },
            on_free: Mutex::new(Vec::new()),
            retire: AtomicBool::new(false),
            escaped: AtomicBool::new(false),
        }
    }
}

pub type RecordArena<T = ()> = RecordOwner<Records<T>>;
pub type RecordWriter<'a, T> = Writer<'a, Records<T>>;

/// Single-owner storage for a tree of record types and their copied data.
///
/// A record may own buffers and borrow other records, including cycles.
/// A destructor that reads a borrow requires its source to outlive this owner.
///
/// The private, unregistered storage is dropped here and can never be cloned,
/// looked up by address or entered as a thread allocation target. The typed tree
/// enforces the drop requirements of every record. The cell makes the
/// owner invariant in `T` and prevents concurrent allocation.
/// Handles to Sync records can still be sent to scoped worker threads.
pub struct RecordOwner<T> {
    storage: PrivateStorage,
    records: OnceCell<Box<T>>,
}

struct PrivateStorage {
    arena: Box<Arena>,
}

impl Drop for PrivateStorage {
    fn drop(&mut self) {
        self.arena.dispose(|| {});
    }
}

impl<T> RecordOwner<T> {
    pub fn new(first_chunk: usize) -> Self {
        Self::with_mode(first_chunk, SlabMode::Small)
    }
    fn with_mode(first_chunk: usize, mode: SlabMode) -> Self {
        // Leave room for the allocator header and bump footer so the
        // initial allocation fits the requested size class. Account for
        // the actual capacity returned by the allocator below.
        const METADATA_BUDGET: usize = 128;
        let mut arena = Box::new(Arena::with_first_chunk(first_chunk.max(PAGE), None, true, mode));
        arena.bump = bumpalo::Bump::with_capacity(first_chunk.max(PAGE) - METADATA_BUDGET);
        // A zero-sized request may have no address in the new chunk.
        // Briefly reserve its last byte to locate the top, then return it.
        let cursor = std::ptr::from_mut(arena.bump.alloc(0_u8)).addr() + 1;
        arena.bump.reset();
        arena.private_chunk(cursor);
        Self { storage: PrivateStorage { arena }, records: OnceCell::new() }
    }

    /// Allocated bytes in the current and completed chunks, including padding.
    pub fn used_bytes(&self) -> usize {
        self.storage.arena.used_bytes()
    }

    /// Bytes reserved by this worker, including the unused ends of its chunks.
    /// Reading the bump allocator's counter is constant time even for large graphs.
    pub fn allocated_bytes(&self) -> usize {
        self.storage.arena.capacity()
    }

    /// Estimated bookkeeping bytes for records that require destruction.
    pub fn destructor_bytes(&self) -> usize {
        self.storage.arena.drop_count.get() * size_of::<usize>()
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
    pub fn writer(&self) -> Writer<'_, T>
    where
        T: Default,
    {
        Writer { arena: &self.storage.arena, records: self.records.get_or_init(Default::default) }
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
    pub(crate) fn initialize_dropless<'a, U: 'a, R>(
        &'a self,
        value: U,
        init: impl FnOnce(&'a mut U) -> R,
    ) -> R {
        Storage::Private(&self.storage.arena).initialize_dropless(value, init)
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

impl<T> RecordArena<T> {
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
}

/// A non-owning allocator for a record type tracked by a `RecordArena`.
///
/// The writer stays on the allocating thread. Invariance prevents shortening
/// a field lifetime and inserting a value whose destructor would outlive it.
pub struct Writer<'arena, T> {
    arena: &'arena Arena,
    records: &'arena T,
}

impl<'arena, T: Send> RecordWriter<'arena, T> {
    #[inline]
    pub fn alloc_ref(&self, value: T) -> &'arena T {
        self.write(value).get()
    }

    #[inline]
    pub fn alloc(&self, value: T) -> crate::ArenaPtr<'arena, T> {
        crate::ArenaPtr::from_allocation(self.write(value))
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
        self.clone_slice(items)
    }

    /// Own a vector as a boxed slice. Its elements retain heap addresses
    /// outside the arena, so use `alloc_slice_clone` for overlay slots.
    #[inline]
    pub fn alloc_vec(&self, items: Vec<T>) -> &'arena [T] {
        self.batch(items)
    }
}

impl<'arena, A, B> Writer<'arena, (A, B)> {
    #[inline]
    pub fn split(&self) -> (Writer<'arena, A>, Writer<'arena, B>) {
        (
            Writer { arena: self.arena, records: &self.records.0 },
            Writer { arena: self.arena, records: &self.records.1 },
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
    first_chunk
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

    /// Scratch storage for a batch of temporary allocations.
    pub fn new_scratch_batch(first_chunk: usize) -> Region {
        Self::new_scratch(scratch_batch_size(first_chunk))
    }

    /// Put long-lived scratch regions in a separate set of worker slabs.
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

    /// Reserve this region's addresses permanently when the last owner drops.
    /// This keeps stale address keys from matching a later allocation.
    /// All slabs containing these addresses stay allocated until exit.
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
        self.0.arena.read(|arena| arena.trim(&self.0.arena.1));
    }

    /// The region's chunks, (start, size) (the shared graph freezes the seed's).
    pub fn chunks(&self) -> Vec<(usize, usize)> {
        let _entered = EnteredRegion::new(self);
        self.0.arena.read(Arena::chunks)
    }

    /// Bytes in use in the region's chunks.
    pub fn used_bytes(&self) -> usize {
        let _entered = EnteredRegion::new(self);
        self.0.arena.read(Arena::used_bytes)
    }

    /// Forgets the values waiting to be dropped (and frees the list): for a region that will never be freed, whose
    /// values then live for the rest of the process like those of a thread arena. Values allocated afterwards are
    /// tracked again.
    pub fn forget_drops(&self) {
        let _scope = self.enter();
        self.0.arena.1.owned.retain_prefix();
        self.0.arena.read(|a| a.drop_count.set(0));
    }

    pub fn ptr_eq(&self, other: &Region) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// No live scope, owner, or weak reference may reopen the seed for allocation.
    pub(crate) fn is_unique_scratch(&mut self) -> bool {
        Arc::get_mut(&mut self.0)
            .is_some_and(|inner| inner.arena.0.get_mut().unwrap().region.is_none())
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
            let drops = a.drop_count.get();
            RegionSplit {
                chunks: a.chunks().len(),
                capacity: a.capacity(),
                used: used.iter().map(|&(_, l)| l).sum(),
                used_resident: used.iter().map(|&(s, l)| crate::memsplit::resident(s, l)).sum(),
                drops,
                drops_capacity: drops * size_of::<usize>(),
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
    SPARE_ARENAS.lock().unwrap().push(arena);
}

/// Resolve the active scope through its owner. During thread teardown
/// the stack may already be gone, leaving the thread arena as fallback.
pub(crate) fn with_current<R>(f: impl Fn(&Arena) -> R) -> R {
    with_current_region(|region| region.0.arena.read(&f))
        .unwrap_or_else(|| crate::ptr::own_arena().inspect(f))
}

fn with_current_region<T>(f: impl FnOnce(&Region) -> T) -> Option<T> {
    SCOPES.try_with(|s| s.borrow().current().region().map(f)).unwrap_or_default()
}

/// The region that is the current thread's allocation target, if any.
pub fn current_region() -> Option<Region> {
    with_current_region(Clone::clone)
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
            let route = scopes.routes.last();
            let mut destination = None;
            let mut visit = |target: &Target| {
                if let Some(region) = target.region() {
                    retain(region);
                }
                if let Some(route) = route
                    && target.matches(route.from.as_ref())
                {
                    destination = Some(&route.to);
                }
            };
            visit(scopes.current());
            if let Some(frame) = scopes.scratch.last() {
                visit(scopes.scratch_target(frame));
                visit(&frame.outer);
                visit(&frame.root);
            }
            if let Some(region) = destination {
                retain(region);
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
    RegionScope::push(Target::Thread)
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
    with_current_region(|region| region.0.arena.owns(addr)).unwrap_or(false)
}

pub(crate) fn enter_cache_owner(addr: usize) -> Option<RegionScope> {
    if with_current_region(|region| region.0.arena.owns(addr)).unwrap_or(true) {
        return None;
    }
    Some(enter_outer_owner(addr))
}

// The active region does not contain the owner. Only reenter regions
// already locked by this thread. In particular, an outer loader or
// scratch region can be absent from the address registry.
#[cold]
fn enter_outer_owner(addr: usize) -> RegionScope {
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
    match Region::containing(addr) {
        Some(region) if with_current_region(|owner| owner.ptr_eq(&region)) == Some(true) => None,
        // The current target may be an unregistered scratch or program loader region.
        None if current_region_contains(addr) => None,
        _ => Some(enter_thread_arena()),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Scratch regions (per-file emit, notes/mem-emit-regions.md)
// ---------------------------------------------------------------------------------------------------------------

/// Selects a scratch region and remembers the destinations for escaping allocations.
///
/// `escape_scratch` restores the outermost destination temporarily. Explicit
/// allocations through `Region::allocator` still borrow their region, even
/// while escaped. Dropping this guard removes its scope. Allocations remain
/// live until the last owner drops the region.
pub struct ScratchScope {
    token: ScopeToken,
}

struct ScratchFrame {
    token: u64,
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
        let token = SCOPES.with_borrow_mut(|s| {
            let (outer, root) = if ROOT {
                (target.clone(), target.clone())
            } else {
                let outer = s.current().clone();
                let root = s.scratch.last().map_or(&outer, |frame| &frame.root).clone();
                (outer, root)
            };
            let token = s.push(target);
            s.scratch.push(ScratchFrame { token: token.id, outer, root });
            SCRATCH_ACTIVE.set(true);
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
            SCRATCH_ACTIVE.set(!s.scratch.is_empty());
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
        if target.matches(s.current().region()) {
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

impl Region {
    /// Redirect diagnostics made in the current allocation target to this
    /// region. Work done for another owner keeps that owner's routing.
    pub fn route_diagnostics(&self) -> DiagnosticRoute {
        let from = current_region();
        let token = SCOPES.with_borrow_mut(|s| {
            let token = s.token();
            s.routes.push(DiagnosticFrame { token: token.id, from, to: self.clone() });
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
            s.routes.remove(i)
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
    let target = SCOPES
        .try_with(|s| {
            let stack = s.borrow();
            let route = stack.routes.last()?;
            stack.current().matches(route.from.as_ref()).then(|| EnteredRegion::new(&route.to))
        })
        .ok()
        .flatten();
    match target {
        Some(target) => Some(RegionScope::push(Target::Region(target))),
        None => escape_scratch(),
    }
}

/// `escape_scratch` unless the object at `addr` lives in the scratch region (`enter_owner` without registered regions).
#[inline]
fn escape_scratch_unless_inside(addr: usize) -> Option<RegionScope> {
    if !scratch_active() {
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
    SCOPES.with_borrow_mut(|s| {
        let target = s.scratch_target(s.scratch.last()?);
        if target.matches(s.current().region()) {
            return None;
        }
        let owner = target.clone();
        Some(RegionScope { token: s.push(owner) })
    })
}

/// Whether a scratch region is entered on this thread.
#[inline]
pub fn scratch_active() -> bool {
    SCRATCH_ACTIVE.get()
}

/// Whether `addr` lies in the thread's scratch region (for caches outside it that must forget keys in it).
pub fn scratch_contains(addr: usize) -> bool {
    if !scratch_active() {
        return false;
    }
    SCOPES.with_borrow(|stack| {
        let frame = stack.scratch.last().expect("active scratch region");
        let region = stack.scratch_target(frame).region().expect("scratch region");
        region.0.arena.owns(addr)
    })
}

impl Drop for RegionInner {
    fn drop(&mut self) {
        // Preserve address storage during cleanup, even if a callback panics.
        let pool = std::mem::take(&mut self.arena.1);
        let mut guard = OnRelease { pool, retire: true };
        let callbacks = self.on_free.get_mut().unwrap();
        self.arena.0.get_mut().unwrap().dispose(|| {
            for callback in callbacks.drain(..) {
                callback();
            }
        });
        guard.retire = *self.retire.get_mut() || poison_mode();
    }
}

struct OnRelease {
    pool: slabs::Pool,
    retire: bool,
}

impl Drop for OnRelease {
    fn drop(&mut self) {
        self.pool.dispose(self.retire);
    }
}

impl Arena {
    fn dispose(&mut self, on_free: impl FnOnce()) {
        drop(self.graph.take());
        #[cfg(any(debug_assertions, feature = "checked-cells"))]
        drop(self.audit.take());
        #[cfg(feature = "shared-graph")]
        drop(self.seed.take());
        on_free();
        if self.region.is_some() {
            let mut registry = REGISTRY.write().unwrap();
            for (start, _) in self.chunks() {
                registry.remove(&reg_key(start));
            }
        }
    }
}

/// Retired native blocks retain their addresses for the life of the process.
/// There are no deferred page releases.
pub fn flush_retired() {}

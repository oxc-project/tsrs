//! tsrs-only: a frozen seed graph shared by every checker thread (`--features tsrs_core/shared-graph`, on with
//! `TSRS_SHARED_GRAPH=1`; `tsrs_compiler` `sharedgraph` drives it, notes/spike-shared-graph.md).
//!
//! The seed checker publishes its region and an index of its exact address
//! ranges together. Writes to overlay cells go to the current checker. Direct
//! writes through shared cells and table borrow guards reject frozen records.
//! Pages stay writable because atomic acquire loads and borrow counters require
//! writable memory, even when the stored value itself is immutable.
//!
//! Without the feature, seed checks fold away and overlay cells use the same
//! synchronization as ordinary shared cells.

#![forbid(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

/// Whether the shared graph is compiled in (`--features tsrs_core/shared-graph`). Without it every frozen-object test below is a
/// constant false, so the switch-off build runs main's code paths.
pub const COMPILED_IN: bool = cfg!(feature = "shared-graph");

/// The address index, dirty bits and allocation owner are published together.
/// The compiler builds exactly one seed for the forks in this process.
static SEED: OnceLock<FrozenSeed> = OnceLock::new();

struct FrozenSeed {
    _region: crate::arena::Region,
    start: usize,
    span: usize,
    chunks: Box<[FrozenChunk]>,
    // One bit per 64-byte line. Each fork still consults only its own overlay.
    dirty: Box<[AtomicU64]>,
}

struct FrozenChunk {
    start: usize,
    end: usize,
    #[cfg(not(compressed_ptrs))]
    first_line: usize,
}

impl FrozenSeed {
    fn new(region: crate::arena::Region) -> Self {
        let mut ranges = region.chunks();
        ranges.sort_unstable();
        let start = ranges[0].0;
        let &(last, len) = ranges.last().expect("a region always owns its first chunk");
        let span = last + len - start;
        #[cfg(compressed_ptrs)]
        let lines = span.div_ceil(64);
        // Plain pointers can be arbitrarily far apart. Give only the chunks
        // themselves line numbers, avoiding a bitmap over the gaps.
        #[cfg(not(compressed_ptrs))]
        let mut lines = 0;
        let chunks = ranges
            .into_iter()
            .map(|(start, len)| {
                #[cfg(not(compressed_ptrs))]
                let first_line = {
                    let first = lines;
                    lines += len.div_ceil(64);
                    first
                };
                FrozenChunk {
                    start,
                    end: start + len,
                    #[cfg(not(compressed_ptrs))]
                    first_line,
                }
            })
            .collect();
        let dirty = std::iter::repeat_with(|| AtomicU64::new(0)).take(lines.div_ceil(64)).collect();
        Self { _region: region, start, span, chunks, dirty }
    }

    #[inline]
    fn chunk(&self, addr: usize) -> Option<&FrozenChunk> {
        if addr.wrapping_sub(self.start) >= self.span {
            return None;
        }
        // A system page (and even a cache line) can straddle adjacent
        // scratch regions. Only redirect writes inside the exact chunk.
        let i = self.chunks.partition_point(|chunk| chunk.start <= addr);
        let chunk = &self.chunks[i - 1];
        (addr < chunk.end).then_some(chunk)
    }

    #[inline]
    fn line(&self, addr: usize) -> Option<usize> {
        #[cfg(compressed_ptrs)]
        {
            // The reservation bounds the span. A dirty line shared by two
            // chunks can only trigger an extra lookup, keyed by exact address.
            let offset = addr.wrapping_sub(self.start);
            (offset < self.span).then_some(offset >> 6)
        }
        #[cfg(not(compressed_ptrs))]
        {
            let chunk = self.chunk(addr)?;
            Some(chunk.first_line + ((addr - chunk.start) >> 6))
        }
    }

    #[inline]
    fn dirty_word(&self, addr: usize) -> Option<(&AtomicU64, u64)> {
        let line = self.line(addr)?;
        Some((self.dirty.get(line >> 6)?, 1 << (line & 63)))
    }
}

/// Clean lines can be read without consulting the current checker.
#[inline(always)]
#[expect(
    clippy::inline_always,
    reason = "on every read of a lazy field; without the feature it must fold to `false`"
)]
pub fn dirty(addr: usize) -> bool {
    if ranges::contains(addr) {
        return true;
    }
    COMPILED_IN
        && SEED.get().and_then(|seed| seed.dirty_word(addr)).is_some_and(|(word, mask)| {
            // Relaxed: moving a checker between threads synchronizes the handoff.
            // Missing another checker's write cannot hide a value in our overlay.
            word.load(Ordering::Relaxed) & mask != 0
        })
}

#[inline]
fn mark_dirty(addr: usize) {
    if ranges::contains(addr) {
        return;
    }
    let (word, mask) =
        SEED.get().and_then(|seed| seed.dirty_word(addr)).expect("missing seed page");
    // Relaxed: these bits only skip lookups and never publish an overlay value.
    if word.load(Ordering::Relaxed) & mask == 0 {
        word.fetch_or(mask, Ordering::Relaxed);
    }
}

#[inline]
pub fn any_frozen() -> bool {
    COMPILED_IN && (SEED.get().is_some() || ranges::active())
}

#[inline]
pub fn is_frozen_addr(addr: usize) -> bool {
    COMPILED_IN
        && (ranges::contains(addr) || SEED.get().and_then(|seed| seed.chunk(addr)).is_some())
}

/// Consume the exclusive scratch region and publish the compiler's only seed.
///
/// Duplicate or nonexclusive attempts fail and run normal region cleanup.
pub fn freeze(mut region: crate::arena::Region) {
    assert!(
        COMPILED_IN && region.is_unique_scratch(),
        "shared graph: freezing requires shared-graph support and an exclusive scratch region"
    );
    assert!(SEED.set(FrozenSeed::new(region)).is_ok(), "shared graph: seed already frozen");
}

/// A checker owns the only persistent strong reference to its overlay.
/// Checkers that never work on a frozen graph need no allocation.
#[derive(Default)]
pub struct Overlay(OnceLock<Arc<Mutex<OverlayData>>>);

#[derive(Default)]
pub(crate) struct OverlayData {
    id_words: Vec<Option<Box<[u64; ID_PAGE]>>>,
}

struct ActiveOverlays {
    next_id: u64,
    scopes: Vec<(u64, Weak<Mutex<OverlayData>>)>,
}

thread_local! {
    // A forgotten scope cannot keep a checker or its arena handles alive.
    static CURRENT: RefCell<ActiveOverlays> = const {
        RefCell::new(ActiveOverlays { next_id: 0, scopes: Vec::new() })
    };
}

/// Makes this thread use a checker's overlay until the scope closes.
pub fn enter_overlay(overlay: &Overlay) -> OverlayScope {
    let owner = overlay.0.get_or_init(Arc::default);
    let id = CURRENT.with_borrow_mut(|stack| {
        while stack.scopes.last().is_some_and(|(_, weak)| weak.strong_count() == 0) {
            stack.scopes.pop();
        }
        let id = stack.next_id;
        stack.next_id = id.checked_add(1).expect("shared graph: overlay scope overflow");
        stack.scopes.push((id, Arc::downgrade(owner)));
        id
    });
    OverlayScope { id, thread: std::marker::PhantomData }
}

/// Closing a scope normally restores the previous checker on this thread.
#[must_use]
pub struct OverlayScope {
    id: u64,
    thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl Drop for OverlayScope {
    fn drop(&mut self) {
        // A guard can be dropped out of order, or after leave_overlay and
        // another entry. Never remove a different scope that reused its slot.
        let _ = CURRENT.try_with(|current| {
            let mut stack = current.borrow_mut();
            if let Some(i) = stack.scopes.iter().rposition(|&(id, _)| id == self.id) {
                stack.scopes.remove(i);
            }
        });
    }
}

/// Ends the current activation explicitly, leaving its guard inert.
pub fn leave_overlay() {
    CURRENT.with_borrow_mut(|stack| {
        stack.scopes.pop();
    });
}

// Only dirty reads and frozen writes acquire the overlay. Keep the strong
// reference private and local to the operation so it cannot escape a checker.
#[inline]
fn try_current_overlay() -> Option<Arc<Mutex<OverlayData>>> {
    CURRENT.with_borrow(|stack| stack.scopes.last()?.1.upgrade())
}

fn current_overlay() -> Arc<Mutex<OverlayData>> {
    try_current_overlay().expect("shared graph: missing checker overlay for a frozen write")
}

/// A `Cell` for a lazily filled field of an arena object that may be frozen (see the module docs).
#[repr(transparent)]
pub struct OvCell<T: crate::frozen::SharedValue>(OvExact<T>);

impl<T: crate::frozen::SharedValue + Default + PartialEq> Default for OvCell<T> {
    fn default() -> Self {
        OvCell(OvExact::new(T::default()))
    }
}

impl<T: crate::frozen::SharedValue + std::fmt::Debug> std::fmt::Debug for OvCell<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.get().fmt(f)
    }
}

impl<T: crate::frozen::SharedValue + Default + PartialEq> OvCell<T> {
    #[inline]
    fn new(v: T) -> Self {
        OvCell(OvExact::new(v))
    }

    /// A set value is returned as is (the seed's value wins over a fork's later write of another one); an unset one is looked up in the overlay only if its line is dirty.
    #[inline]
    pub fn get(&self) -> T {
        let value = self.0.0.get();
        #[cfg(feature = "shared-graph")]
        if value == T::default() {
            return self.0.view(value);
        }
        value
    }

    #[inline]
    pub fn set(&self, v: T)
    where
        T: Send,
    {
        self.0.set(v);
    }
}

impl<T: crate::frozen::SharedValue + Default + PartialEq> Clone for OvCell<T> {
    fn clone(&self) -> Self {
        OvCell(OvExact::new(self.get()))
    }
}

/// Borrow a table, including one in the frozen seed.
#[inline]
pub fn with_ref<T, R>(c: &crate::FrozenCell<T>, f: impl FnOnce(&T) -> R) -> R {
    f(&c.borrow())
}

/// Whether the object at `addr` is frozen (one load while nothing is).
#[inline]
pub fn frozen<T: ?Sized>(r: &T) -> bool {
    any_frozen() && is_frozen_addr(std::ptr::from_ref(r).cast::<u8>().addr())
}

/// `OptionThinSliceCell` whose writes to a frozen address go to the overlay.
pub struct OvOptionThinSliceCell<'db, T: 'db>(OvCell<Option<crate::ThinSlice<'db, T>>>);

impl<'db, T> OvOptionThinSliceCell<'db, T> {
    #[inline]
    pub fn new(db: &'db crate::arena::GraphArena<impl Sized>, s: Option<&'db [T]>) -> Self {
        OvOptionThinSliceCell(OvCell::new(s.map(|s| crate::ThinSlice::new(db, s))))
    }
    #[inline]
    pub fn get(&self) -> Option<&'db [T]> {
        self.0.get().map(crate::ThinSlice::get)
    }
    #[inline]
    pub fn set(&self, db: &'db crate::arena::GraphArena<impl Sized>, s: Option<&'db [T]>)
    where
        T: Sync,
    {
        self.0.set(s.map(|s| crate::ThinSlice::new(db, s)));
    }
}

impl<T> Default for OvOptionThinSliceCell<'_, T> {
    fn default() -> Self {
        OvOptionThinSliceCell(OvCell::new(None))
    }
}

const ID_PAGE: usize = 256;

impl Overlay {
    /// The checker's word for this object, if the checker has written one.
    pub fn id_word(&self, id: u32) -> Option<u64> {
        self.0.get()?.lock().unwrap().id_word(id)
    }
}

impl OverlayData {
    fn id_word(&self, id: u32) -> Option<u64> {
        let page = self.id_words.get(id as usize / ID_PAGE)?.as_ref()?;
        let w = page[id as usize % ID_PAGE];
        (w >> 63 != 0).then_some(w & !(1 << 63))
    }

    fn set_id_word(&mut self, id: u32, value: u64) {
        let pages = &mut self.id_words;
        let p = id as usize / ID_PAGE;
        if pages.len() <= p {
            pages.resize_with(p + 1, || None);
        }
        pages[p].get_or_insert_with(|| Box::new([0; ID_PAGE]))[id as usize % ID_PAGE] =
            value | (1 << 63);
    }
}

/// The current checker's object flags. No active checker means use the seed.
pub fn current_id_word(id: u32) -> Option<u64> {
    try_current_overlay()?.lock().unwrap().id_word(id)
}

/// Store a frozen type's object flags by type id in this fork's overlay.
pub fn set_id_word_frozen(cell_addr: usize, id: u32, value: u64) {
    assert!(is_frozen_addr(cell_addr), "shared graph: object flags outside the frozen seed");
    current_overlay().lock().unwrap().set_id_word(id, value);
    mark_dirty(cell_addr);
}

impl<T: crate::frozen::SharedValue + Default> Default for OvExact<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

/// `OvCell` for a word whose unwritten value is not its default (a tag bit set at creation): a frozen cell always
/// checks the overlay when its line is dirty.
#[cfg_attr(not(feature = "shared-graph"), repr(transparent))]
pub struct OvExact<T: crate::frozen::SharedValue>(
    crate::SharedCell<T>,
    #[cfg(feature = "shared-graph")] OnceLock<Box<Mutex<Vec<Change<T>>>>>,
);
#[cfg(feature = "shared-graph")]
struct Change<T> {
    overlay: Weak<Mutex<OverlayData>>,
    value: T,
}
impl<T: crate::frozen::SharedValue> OvExact<T> {
    #[inline]
    pub fn new(v: T) -> Self {
        Self(
            crate::SharedCell::new(v),
            #[cfg(feature = "shared-graph")]
            OnceLock::new(),
        )
    }
    #[inline]
    pub fn get(&self) -> T {
        let v = self.0.get();
        #[cfg(feature = "shared-graph")]
        let v = self.view(v);
        v
    }
    #[cfg(feature = "shared-graph")]
    #[inline]
    fn view(&self, v: T) -> T {
        if let Some(changes) = self.1.get()
            && let Some(owner) = try_current_overlay()
        {
            let key = Arc::downgrade(&owner);
            if let Some(entry) =
                changes.lock().unwrap().iter().find(|entry| entry.overlay.ptr_eq(&key))
            {
                return entry.value;
            }
        }
        v
    }
    #[inline]
    pub fn set(&self, v: T) {
        #[cfg(feature = "shared-graph")]
        if frozen(self) {
            self.write_overlay(v);
            return;
        }
        self.0.set(v);
    }
    #[cfg(feature = "shared-graph")]
    #[cold]
    fn write_overlay(&self, v: T) {
        let overlay = Arc::downgrade(&current_overlay());
        let mut changes = self.1.get_or_init(Default::default).lock().unwrap();
        if let Some(change) = changes.iter_mut().find(|c| c.overlay.ptr_eq(&overlay)) {
            change.value = v;
        } else {
            changes.retain(|c| c.overlay.strong_count() != 0);
            changes.push(Change { overlay, value: v });
        }
    }
}

// Only the seed thread records these ranges. A worker may have already allocated
// other records in the same chunk, and may reuse its tail after publication.
#[cfg(feature = "shared-graph")]
pub(crate) mod ranges {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, RwLock, Weak};

    struct Span {
        start: usize,
        end: usize,
        owner: Weak<Owner>,
    }

    #[derive(Default)]
    pub struct Owner;
    static FROZEN: RwLock<BTreeMap<usize, Span>> = RwLock::new(BTreeMap::new());
    static PRESENT: AtomicBool = AtomicBool::new(false);
    thread_local! {
        static PENDING:RefCell<Vec<Span>>=const {RefCell::new(Vec::new())};
    }
    pub fn reset() {
        PENDING.with_borrow_mut(Vec::clear);
    }
    pub fn observe(owner: &Arc<Owner>, start: usize, end: usize) {
        if start == end {
            return;
        }
        PENDING.with_borrow_mut(|pending| {
            if let Some(previous) = pending.last_mut()
                && previous.end == start
                && previous.owner.as_ptr() == Arc::as_ptr(owner)
            {
                previous.end = end;
            } else {
                pending.push(Span { start, end, owner: Arc::downgrade(owner) });
            }
        });
    }
    pub fn publish() {
        let mut ranges = PENDING.take();
        ranges.sort_unstable_by_key(|span| span.start);
        let mut frozen = FROZEN.write().unwrap();
        for span in ranges {
            if span.owner.strong_count() == 0 {
                continue;
            }
            if let Some((_, prior)) = frozen.range_mut(..span.start).next_back()
                && prior.end == span.start
                && prior.owner.ptr_eq(&span.owner)
            {
                prior.end = span.end;
            } else {
                frozen.insert(span.start, span);
            }
        }
        // Release: publish the updated range map before the fast check in active().
        PRESENT.store(!frozen.is_empty(), Ordering::Release);
    }
    impl Drop for Owner {
        fn drop(&mut self) {
            let mut ranges = FROZEN.write().unwrap();
            ranges.retain(|_, span| !std::ptr::eq(span.owner.as_ptr(), self));
            // Release: publish the updated range map before the fast check in active().
            PRESENT.store(!ranges.is_empty(), Ordering::Release);
        }
    }
    #[inline]
    pub fn active() -> bool {
        // Acquire: observe publication of the first frozen range before reading the map.
        PRESENT.load(Ordering::Acquire)
    }
    #[inline]
    pub fn contains(addr: usize) -> bool {
        if !active() {
            return false;
        }
        FROZEN.read().unwrap().range(..=addr).next_back().is_some_and(|(_, span)| addr < span.end)
    }
}
#[cfg(not(feature = "shared-graph"))]
mod ranges {
    pub fn contains(_addr: usize) -> bool {
        false
    }
    pub fn active() -> bool {
        false
    }
}

/// The record owners stay with the program. Publishing retains no address
/// after its individual owner has been dropped.
pub fn publish_seed() {
    set_seed_thread(false);
    #[cfg(feature = "shared-graph")]
    ranges::publish();
}

thread_local! {
    static SEED_THREAD: Cell<bool> = const { Cell::new(false) };
}

/// Marks the calling thread as the seed checker's: objects it creates get their ids at once (a fork must never
/// write an id into a frozen object).
pub fn set_seed_thread(on: bool) {
    #[cfg(feature = "shared-graph")]
    if on && !on_seed_thread() {
        ranges::reset();
    }
    SEED_THREAD.with(|s| s.set(on));
}

#[inline]
pub fn on_seed_thread() -> bool {
    COMPILED_IN && SEED_THREAD.with(Cell::get)
}

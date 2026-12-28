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

use std::any::{Any, TypeId};
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use rustc_hash::FxHashMap;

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
    COMPILED_IN
        && SEED.get().and_then(|seed| seed.dirty_word(addr)).is_some_and(|(word, mask)| {
            // Relaxed: moving a checker between threads synchronizes the handoff.
            // Missing another checker's write cannot hide a value in our overlay.
            word.load(Ordering::Relaxed) & mask != 0
        })
}

#[inline]
fn mark_dirty(addr: usize) {
    let (word, mask) =
        SEED.get().and_then(|seed| seed.dirty_word(addr)).expect("missing seed page");
    // Relaxed: these bits only skip lookups and never publish an overlay value.
    if word.load(Ordering::Relaxed) & mask == 0 {
        word.fetch_or(mask, Ordering::Relaxed);
    }
}

#[inline]
pub fn any_frozen() -> bool {
    COMPILED_IN && SEED.get().is_some()
}

#[inline]
fn is_frozen_addr_slow(addr: usize) -> bool {
    COMPILED_IN && SEED.get().and_then(|seed| seed.chunk(addr)).is_some()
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
struct OverlayData {
    // Each table stores one concrete T. Values keep their native representation,
    // including pointer provenance. No code reads their padding as data.
    cells: FxHashMap<TypeId, Box<dyn Any + Send>>,
    // Per-checker dirty lines skip both hash lookups when another checker
    // wrote to this part of the frozen graph.
    lines: Vec<u64>,
    id_words: Vec<Option<Box<[u64; ID_PAGE]>>>,
}

impl OverlayData {
    #[inline]
    fn line(addr: usize) -> usize {
        SEED.get().and_then(|seed| seed.line(addr)).expect("missing seed line")
    }

    fn get_cell<T: Copy + 'static>(&self, addr: usize) -> Option<T> {
        let line = Self::line(addr);
        if self.lines.get(line >> 6)? & (1 << (line & 63)) == 0 {
            return None;
        }
        let values = self.cells.get(&TypeId::of::<T>())?.downcast_ref::<FxHashMap<usize, T>>()?;
        values.get(&addr).copied()
    }

    fn set_cell<T: Copy + Send + 'static>(&mut self, addr: usize, v: T) {
        let line = Self::line(addr);
        if self.lines.is_empty() {
            self.lines.resize(SEED.get().expect("missing seed").dirty.len(), 0);
        }
        self.cells
            .entry(TypeId::of::<T>())
            .or_insert_with(|| Box::<FxHashMap<usize, T>>::default())
            .downcast_mut::<FxHashMap<usize, T>>()
            .expect("shared graph: wrong overlay type")
            .insert(addr, v);
        self.lines[line >> 6] |= 1 << (line & 63);
        mark_dirty(addr);
    }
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
pub struct OvCell<T: crate::frozen::SharedValue>(crate::SharedCell<T>);

impl<T: crate::frozen::SharedValue + Default + PartialEq> Default for OvCell<T> {
    fn default() -> Self {
        OvCell(crate::SharedCell::new(T::default()))
    }
}

impl<T: crate::frozen::SharedValue + std::fmt::Debug> std::fmt::Debug for OvCell<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.get().fmt(f)
    }
}

impl<T: crate::frozen::SharedValue + Default + PartialEq + 'static> OvCell<T> {
    #[inline]
    fn new(v: T) -> Self {
        OvCell(crate::SharedCell::new(v))
    }

    /// A set value is returned as is (the seed's value wins over a fork's later write of another one); an unset one is looked up in the overlay only if its line is dirty.
    #[inline]
    pub fn get(&self) -> T {
        let v = self.0.get();
        if v != T::default() || !dirty(std::ptr::from_ref(self).addr()) {
            return v;
        }
        overlay_get_frozen(std::ptr::from_ref(self).addr(), v)
    }

    #[inline]
    pub fn set(&self, v: T)
    where
        T: Send,
    {
        if any_frozen() && set_if_frozen(self, v) {
            return;
        }
        self.0.set(v);
    }
}

impl<T: crate::frozen::SharedValue + Default + PartialEq + 'static> Clone for OvCell<T> {
    fn clone(&self) -> Self {
        OvCell(crate::SharedCell::new(self.get()))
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
    any_frozen() && is_frozen_addr_slow(std::ptr::from_ref(r).cast::<u8>().addr())
}

/// `OptionThinSliceCell` whose writes to a frozen address go to the overlay.
pub struct OvOptionThinSliceCell<T: 'static>(OvCell<Option<crate::ThinSlice<T>>>);

impl<T> OvOptionThinSliceCell<T> {
    #[inline]
    pub fn new(s: Option<&'static [T]>) -> Self {
        OvOptionThinSliceCell(OvCell::new(s.map(crate::ThinSlice::new)))
    }
    #[inline]
    pub fn get(&self) -> Option<&'static [T]> {
        self.0.get().map(crate::ThinSlice::get)
    }
    #[inline]
    pub fn set(&self, s: Option<&'static [T]>)
    where
        T: Sync,
    {
        self.0.set(s.map(crate::ThinSlice::new));
    }
}

impl<T> Default for OvOptionThinSliceCell<T> {
    fn default() -> Self {
        OvOptionThinSliceCell::new(None)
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
    assert!(is_frozen_addr_slow(cell_addr), "shared graph: object flags outside the frozen seed");
    current_overlay().lock().unwrap().set_id_word(id, value);
    mark_dirty(cell_addr);
}

impl<T: crate::frozen::SharedValue + Default> Default for OvExact<T> {
    fn default() -> Self {
        OvExact(crate::SharedCell::new(T::default()))
    }
}

/// `OvCell` for a word whose unwritten value is not its default (a tag bit set at creation): a frozen cell always
/// checks the overlay when its line is dirty.
#[repr(transparent)]
pub struct OvExact<T: crate::frozen::SharedValue>(crate::SharedCell<T>);

impl<T: crate::frozen::SharedValue + 'static> OvExact<T> {
    #[inline]
    pub fn new(v: T) -> Self {
        OvExact(crate::SharedCell::new(v))
    }
    #[inline]
    pub fn get(&self) -> T {
        let v = self.0.get();
        if !dirty(std::ptr::from_ref(self).addr()) {
            return v;
        }
        overlay_get_frozen(std::ptr::from_ref(self).addr(), v)
    }
    #[inline]
    pub fn set(&self, v: T)
    where
        T: Send,
    {
        if any_frozen() && set_if_frozen(self, v) {
            return;
        }
        self.0.set(v);
    }
}

#[cold]
#[inline(never)]
pub(crate) fn overlay_get_frozen<T: Copy + 'static>(addr: usize, v: T) -> T {
    try_current_overlay().and_then(|o| o.lock().unwrap().get_cell(addr)).unwrap_or(v)
}

/// Redirect a frozen write to the current checker.
#[cold]
#[inline(never)]
pub(crate) fn set_if_frozen<C, T: Copy + Send + 'static>(cell: &C, v: T) -> bool {
    let addr = std::ptr::from_ref(cell).addr();
    if !is_frozen_addr_slow(addr) {
        return false;
    }
    current_overlay().lock().unwrap().set_cell(addr, v);
    true
}

thread_local! {
    static SEED_THREAD: Cell<bool> = const { Cell::new(false) };
}

/// Marks the calling thread as the seed checker's: objects it creates get their ids at once (a fork must never
/// write an id into a frozen object).
pub fn set_seed_thread(on: bool) {
    SEED_THREAD.with(|s| s.set(on));
}

#[inline]
pub fn on_seed_thread() -> bool {
    COMPILED_IN && SEED_THREAD.with(Cell::get)
}

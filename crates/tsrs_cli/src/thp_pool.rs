//! Packed shared transparent-huge-page pool for `>= 4 KiB` allocations under one-shot `--fast` on 64-bit Linux (glibc).
//!
//! mimalloc v3 maps 1 GiB (or 64 MiB) arenas and gives each thread its own 64 KiB small and 512 KiB medium pages per
//! size class. Advising mimalloc's heap with `MADV_HUGEPAGE` turns every partly touched 2 MiB block into a resident
//! huge page, adding 12-20 MiB per checker (+13-19% peak RSS on large projects, +51-60% on small ones).
//!
//! Routing allocations of at least 4 KiB (`Vec` buffers, `hashbrown::RawTable`s, source strings) into one shared
//! 4 KiB-granularity coalescing pool packed into 2 MiB `MADV_HUGEPAGE` chunks eliminates per-thread medium/large page
//! fragmentation: at most one partly filled 2 MiB tail exists across the whole process, and the first 2 MiB chunk
//! stays on 4 KiB pages so tiny programs allocate zero huge pages. mimalloc's own heap (the `< 4 KiB` blocks) keeps its
//! 4 KiB pages: its huge-page option can only change while no other thread may read it, which a running check never
//! guarantees.
//!
//! The pool's free lists sit behind one lock. Each thread also keeps up to `CACHE_BUDGET` pages of freed blocks of at
//! most `CACHE_PAGES` pages in a cache shard of its own, so most small allocations and frees take no shared lock.

#![cfg(all(
    target_os = "linux",
    target_env = "gnu",
    target_pointer_width = "64",
    not(any(feature = "system-alloc", miri))
))]

use std::alloc::{GlobalAlloc, Layout};
use std::cell::{Cell, UnsafeCell};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const PAGE: usize = 4096;
const HUGE_PAGES: usize = 512; // 2 MiB in 4 KiB pages
const HUGE_BYTES: usize = HUGE_PAGES * PAGE;
const POOL_PAGES: usize = 2 * 1024 * 1024; // 8 GiB virtual reservation
const POOL_BYTES: usize = POOL_PAGES * PAGE;
const POOL_MIN: usize = PAGE;
const FIRST_THP_CHUNK_PAGES: usize = HUGE_PAGES; // keep the first 2 MiB on 4 KiB pages
const FREE_BIT: u32 = 1 << 31;
const NONE: u32 = u32::MAX;
const NUM_BUCKETS: usize = 64;

/// Blocks of up to this many pages are cached per thread.
const CACHE_PAGES: usize = 8;
/// Cached blocks per page count and shard.
const CACHE_DEPTH: usize = 4;
/// Pages a shard caches at most, so threads hold little memory the others cannot use.
const CACHE_BUDGET: usize = 16;
/// Cache shards; threads take them in turn.
const CACHE_SHARDS: usize = 64;

#[repr(C)]
struct FreeNode {
    prev: u32,
    next: u32,
}

/// The free lists and boundary tags. Every page below `bumped` belongs to one block, allocated or free, whose first and
/// last pages carry its page count in `meta` (with `FREE_BIT` when free). A block in a thread's cache counts as
/// allocated.
struct Heap {
    base: usize,
    meta: *mut u32,
    bumped: usize,      // pages handed out so far: every block lies below it
    advised_end: usize, // highest MADV_HUGEPAGE-checked 4 KiB page index (multiple of HUGE_PAGES)
    buckets: [u32; NUM_BUCKETS],
    bitmap: u64,
    init_failed: bool,
}

// SAFETY: `meta` points into the pool's own mapping, which lives for the process; `Pool` reaches a `Heap` only under
// its mutex.
unsafe impl Send for Heap {}

#[inline]
fn bucket_of(pages: usize) -> usize {
    if pages <= 16 {
        return pages - 1;
    }
    let msb = (usize::BITS - 1 - pages.leading_zeros()) as usize;
    let sub = (pages >> (msb - 2)) & 3;
    (16 + (msb - 4) * 4 + sub).min(NUM_BUCKETS - 1)
}

impl Heap {
    const fn new() -> Heap {
        Heap {
            base: 0,
            meta: std::ptr::null_mut(),
            bumped: 0,
            advised_end: 0,
            buckets: [NONE; NUM_BUCKETS],
            bitmap: 0,
            init_failed: false,
        }
    }

    #[inline]
    fn node(&self, idx: u32) -> *mut FreeNode {
        std::ptr::with_exposed_provenance_mut::<FreeNode>(self.base + ((idx as usize) << 12))
    }

    #[inline]
    fn tag(&self, idx: usize) -> u32 {
        debug_assert!(idx < POOL_PAGES);
        // SAFETY: `meta` holds `POOL_PAGES` tags once initialized, and every caller passes a page below `bumped`.
        unsafe { *self.meta.add(idx) }
    }

    #[inline]
    fn set_tags(&mut self, idx: usize, pages: usize, tag: u32) {
        debug_assert!(idx + pages <= POOL_PAGES);
        // SAFETY: `idx` and `idx + pages - 1` are below `POOL_PAGES`, the length of `meta`.
        unsafe {
            *self.meta.add(idx) = tag;
            *self.meta.add(idx + pages - 1) = tag;
        }
    }

    /// Links the free block `[idx, idx + pages)`, which no other block or list holds.
    fn link_free(&mut self, idx: u32, pages: u32) {
        let b = bucket_of(pages as usize);
        let head = self.buckets[b];
        // SAFETY: `[idx, idx + pages)` is a free 4 KiB-aligned block of the pool, mapped and large enough for a
        // `FreeNode`; a raw write, since its bytes are whatever the last owner left.
        unsafe { self.node(idx).write(FreeNode { prev: NONE, next: head }) };
        if head != NONE {
            // SAFETY: `head` starts a free block linked in `buckets[b]`, so it holds a `FreeNode`.
            unsafe { (*self.node(head)).prev = idx };
        }
        self.buckets[b] = idx;
        self.bitmap |= 1u64 << b;
        self.set_tags(idx as usize, pages as usize, pages | FREE_BIT);
    }

    /// Unlinks the free block `(idx, pages)` from `buckets[bucket_of(pages)]`.
    fn unlink_free(&mut self, idx: u32, pages: u32) {
        let b = bucket_of(pages as usize);
        // SAFETY: `idx` starts a free block linked in `buckets[b]`, so it holds a `FreeNode`.
        let FreeNode { prev, next } = unsafe { self.node(idx).read() };
        if prev == NONE {
            self.buckets[b] = next;
            if next == NONE {
                self.bitmap &= !(1u64 << b);
            }
        } else {
            // SAFETY: `prev` starts the free block linked before `idx`.
            unsafe { (*self.node(prev)).next = next };
        }
        if next != NONE {
            // SAFETY: `next` starts the free block linked after `idx`.
            unsafe { (*self.node(next)).prev = prev };
        }
    }

    /// Advises the pool up to `end_pages` (rounded up to a huge page) for huge pages, past the first 2 MiB.
    fn advise_range(&mut self, end_pages: usize) {
        let need_end = end_pages.next_multiple_of(HUGE_PAGES).min(POOL_PAGES);
        if need_end <= self.advised_end {
            return;
        }
        let adv_start = self.advised_end.max(FIRST_THP_CHUNK_PAGES);
        if need_end > adv_start {
            let ptr = std::ptr::with_exposed_provenance_mut::<libc::c_void>(
                self.base + (adv_start << 12),
            );
            let len = (need_end - adv_start) << 12;
            // SAFETY: `[ptr, ptr + len)` lies inside the pool's mmap reservation; `MADV_HUGEPAGE` is advisory only.
            unsafe { libc::madvise(ptr, len, libc::MADV_HUGEPAGE) };
        }
        self.advised_end = need_end;
    }

    /// Maps the pool on first use. Returns its base, or `None` if the mapping failed (then the pool stays unused).
    fn ensure_init(&mut self) -> Option<usize> {
        const PR_SET_VMA: libc::c_int = 0x5356_4d41;
        const PR_SET_VMA_ANON_NAME: libc::c_ulong = 0;
        if self.base != 0 {
            return Some(self.base);
        }
        if self.init_failed {
            return None;
        }
        // SAFETY: fresh anonymous no-reserve mapping; no existing references.
        let raw = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                POOL_BYTES + HUGE_BYTES,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_NORESERVE,
                -1,
                0,
            )
        };
        if raw == libc::MAP_FAILED {
            self.init_failed = true;
            return None;
        }
        let raw_addr = raw.expose_provenance();
        let aligned = (raw_addr + HUGE_BYTES - 1) & !(HUGE_BYTES - 1);
        if aligned > raw_addr {
            // SAFETY: unaligned prefix of the mapping just created, unused.
            unsafe { libc::munmap(raw, aligned - raw_addr) };
        }
        let tail_start = aligned + POOL_BYTES;
        let raw_end = raw_addr + POOL_BYTES + HUGE_BYTES;
        if raw_end > tail_start {
            // SAFETY: unaligned suffix of the mapping just created, unused.
            unsafe {
                libc::munmap(
                    std::ptr::with_exposed_provenance_mut(tail_start),
                    raw_end - tail_start,
                );
            }
        }
        // SAFETY: fresh anonymous no-reserve mapping for per-page boundary tags.
        let meta = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                POOL_PAGES * std::mem::size_of::<u32>(),
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_NORESERVE,
                -1,
                0,
            )
        };
        if meta == libc::MAP_FAILED {
            // SAFETY: the pool mapping just created, unused.
            unsafe { libc::munmap(std::ptr::with_exposed_provenance_mut(aligned), POOL_BYTES) };
            self.init_failed = true;
            return None;
        }
        let name = c"tsrs-thp-pool";
        // SAFETY: names the anonymous VMA just mapped; ignored on kernels before 5.17.
        unsafe {
            libc::prctl(
                PR_SET_VMA,
                PR_SET_VMA_ANON_NAME,
                aligned as libc::c_ulong,
                POOL_BYTES as libc::c_ulong,
                name.as_ptr() as libc::c_ulong,
            );
        }
        self.base = aligned;
        self.meta = meta.cast::<u32>();
        Some(aligned)
    }

    /// A block of `pages` pages: its first page, and whether it may hold old bytes (fresh pages read as zero).
    fn alloc(&mut self, pages: usize) -> Option<(usize, bool)> {
        let b = bucket_of(pages);
        let mut found: Option<(u32, u32)> = None;
        if (self.bitmap & (1u64 << b)) != 0 {
            let mut cur = self.buckets[b];
            for _ in 0..8 {
                if cur == NONE {
                    break;
                }
                let blk_pages = self.tag(cur as usize) & !FREE_BIT;
                if blk_pages as usize >= pages {
                    found = Some((cur, blk_pages));
                    break;
                }
                // SAFETY: `cur` starts a free block linked in `buckets[b]`.
                cur = unsafe { (*self.node(cur)).next };
            }
        }
        if found.is_none() && b + 1 < NUM_BUCKETS {
            let mask = self.bitmap & (!0u64 << (b + 1));
            if mask != 0 {
                let cur = self.buckets[mask.trailing_zeros() as usize];
                found = Some((cur, self.tag(cur as usize) & !FREE_BIT));
            }
        }
        if let Some((idx, blk_pages)) = found {
            self.unlink_free(idx, blk_pages);
            let rem = blk_pages - pages as u32;
            if rem > 0 {
                self.link_free(idx + pages as u32, rem);
            }
            self.set_tags(idx as usize, pages, pages as u32);
            return Some((idx as usize, true));
        }
        // Bump. A free block at the top joins the new block: it may be larger than `pages` (the list scan above stops
        // after 8 blocks), and then its remainder stays free.
        let mut start = self.bumped;
        let mut dirty = false;
        if self.bumped > 0 {
            let top = self.tag(self.bumped - 1);
            if (top & FREE_BIT) != 0 {
                let top_pages = (top & !FREE_BIT) as usize;
                let top_idx = self.bumped - top_pages;
                if top_idx + pages <= POOL_PAGES {
                    self.unlink_free(top_idx as u32, top_pages as u32);
                    if top_pages > pages {
                        self.link_free((top_idx + pages) as u32, (top_pages - pages) as u32);
                    }
                    start = top_idx;
                    dirty = true;
                }
            }
        }
        if start + pages > POOL_PAGES {
            return None;
        }
        let new_end = start + pages;
        if new_end > self.bumped {
            self.bumped = new_end;
            self.advise_range(new_end);
        }
        self.set_tags(start, pages, pages as u32);
        Some((start, dirty))
    }

    /// Frees the allocated block `(idx, pages)`, merging it with free neighbors.
    fn free(&mut self, idx: usize, pages: usize) {
        debug_assert_eq!(self.tag(idx), pages as u32);
        debug_assert_eq!(self.tag(idx + pages - 1), pages as u32);
        let mut idx = idx as u32;
        let mut blk_pages = pages as u32;
        if idx > 0 {
            let m = self.tag(idx as usize - 1);
            if (m & FREE_BIT) != 0 {
                let lp = m & !FREE_BIT;
                let li = idx - lp;
                self.unlink_free(li, lp);
                idx = li;
                blk_pages += lp;
            }
        }
        let end = (idx + blk_pages) as usize;
        if end < self.bumped {
            let m = self.tag(end);
            if (m & FREE_BIT) != 0 {
                let rp = m & !FREE_BIT;
                self.unlink_free(end as u32, rp);
                blk_pages += rp;
            }
        }
        self.link_free(idx, blk_pages);
    }

    /// Resizes the allocated block `(idx, old_pages)` to `new_pages` where it is, if the pages after it allow.
    fn resize_in_place(&mut self, idx: usize, old_pages: usize, new_pages: usize) -> bool {
        debug_assert_eq!(self.tag(idx), old_pages as u32);
        debug_assert_eq!(self.tag(idx + old_pages - 1), old_pages as u32);
        if new_pages < old_pages {
            let free_idx = idx + new_pages;
            let mut free_pages = (old_pages - new_pages) as u32;
            let end = free_idx + free_pages as usize;
            if end < self.bumped {
                let m = self.tag(end);
                if (m & FREE_BIT) != 0 {
                    let rp = m & !FREE_BIT;
                    self.unlink_free(end as u32, rp);
                    free_pages += rp;
                }
            }
            self.set_tags(idx, new_pages, new_pages as u32);
            self.link_free(free_idx as u32, free_pages);
            return true;
        }
        let need = new_pages - old_pages;
        let end = idx + old_pages;
        if idx + new_pages > POOL_PAGES {
            return false;
        }
        if end == self.bumped {
            self.bumped = idx + new_pages;
            self.advise_range(self.bumped);
        } else {
            let m = self.tag(end);
            if (m & FREE_BIT) == 0 {
                return false;
            }
            let rp = (m & !FREE_BIT) as usize;
            if rp >= need {
                self.unlink_free(end as u32, rp as u32);
                if rp > need {
                    self.link_free((idx + new_pages) as u32, (rp - need) as u32);
                }
            } else if end + rp == self.bumped {
                self.unlink_free(end as u32, rp as u32);
                self.bumped = idx + new_pages;
                self.advise_range(self.bumped);
            } else {
                return false;
            }
        }
        self.set_tags(idx, new_pages, new_pages as u32);
        true
    }
}

/// Freed blocks of 1 to `CACHE_PAGES` pages that one thread keeps for its next allocations.
struct CacheShard {
    busy: AtomicBool,
    cache: UnsafeCell<Cache>,
}

struct Cache {
    pages: usize,
    len: [u8; CACHE_PAGES],
    blocks: [[u32; CACHE_DEPTH]; CACHE_PAGES],
}

// SAFETY: `cache` is read and written only by the thread that set `busy` from false to true, until it clears it.
unsafe impl Sync for CacheShard {}

/// Padded to its own cache lines, so that threads on neighboring shards do not share one.
#[repr(align(128))]
struct PaddedShard(CacheShard);

impl CacheShard {
    const fn new() -> CacheShard {
        CacheShard {
            busy: AtomicBool::new(false),
            cache: UnsafeCell::new(Cache {
                pages: 0,
                len: [0; CACHE_PAGES],
                blocks: [[0; CACHE_DEPTH]; CACHE_PAGES],
            }),
        }
    }

    /// Runs `f` on the cache unless another thread is using the shard (then `None`).
    #[inline]
    fn with<R>(&self, f: impl FnOnce(&mut Cache) -> R) -> Option<R> {
        // Acquire pairs with the Release below, so this thread sees the last user's writes to `cache`.
        if self.busy.swap(true, Ordering::Acquire) {
            return None;
        }
        // SAFETY: `busy` was false and is now true: no other thread touches `cache` until the store below.
        let r = f(unsafe { &mut *self.cache.get() });
        self.busy.store(false, Ordering::Release);
        Some(r)
    }
}

impl Cache {
    #[inline]
    fn pop(&mut self, pages: usize) -> Option<u32> {
        let len = &mut self.len[pages - 1];
        if *len == 0 {
            return None;
        }
        *len -= 1;
        self.pages -= pages;
        Some(self.blocks[pages - 1][*len as usize])
    }

    #[inline]
    fn push(&mut self, pages: usize, idx: u32) -> bool {
        let len = &mut self.len[pages - 1];
        if *len as usize == CACHE_DEPTH || self.pages + pages > CACHE_BUDGET {
            return false;
        }
        self.blocks[pages - 1][*len as usize] = idx;
        *len += 1;
        self.pages += pages;
        true
    }
}

static NEXT_SHARD: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    // No destructor and a constant initializer: readable on every thread at any time, also while it exits.
    static SHARD: Cell<usize> = const { Cell::new(usize::MAX) };
}

/// This thread's cache shard index, taken in turn on first use.
#[inline]
fn shard_index() -> usize {
    SHARD.with(|s| {
        let i = s.get();
        if i != usize::MAX {
            return i;
        }
        // Relaxed: only spreads threads over shards; the shards' own flags order their contents.
        let i = NEXT_SHARD.fetch_add(1, Ordering::Relaxed) % CACHE_SHARDS;
        s.set(i);
        i
    })
}

/// A pool: one 8 GiB reservation, its free lists, and the threads' cache shards.
pub(crate) struct Pool {
    enabled: AtomicBool,
    /// The pool's base once mapped (0 before): blocks in `[base, base + POOL_BYTES)` are the pool's.
    base: AtomicUsize,
    heap: Mutex<Heap>,
    shards: [PaddedShard; CACHE_SHARDS],
}

impl Pool {
    pub(crate) const fn new() -> Pool {
        Pool {
            enabled: AtomicBool::new(false),
            base: AtomicUsize::new(0),
            heap: Mutex::new(Heap::new()),
            shards: [const { PaddedShard(CacheShard::new()) }; CACHE_SHARDS],
        }
    }

    /// Routes `>= 4 KiB` allocations of up to 4 KiB alignment here from now on.
    pub(crate) fn enable(&self) {
        // Relaxed: allocations made before or after it are both valid; `base` decides where a block is freed.
        self.enabled.store(true, Ordering::Relaxed);
    }

    #[inline]
    fn heap(&self) -> std::sync::MutexGuard<'_, Heap> {
        // Nothing panics while holding it; a poisoned lock still guards consistent lists.
        self.heap.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether `ptr` is a block of this pool.
    #[inline]
    pub(crate) fn contains(&self, ptr: *mut u8) -> bool {
        // Acquire pairs with the Release in `alloc`, so a thread that sees the base also sees the heap behind it.
        let base = self.base.load(Ordering::Acquire);
        base != 0 && ptr.addr().wrapping_sub(base) < POOL_BYTES
    }

    /// `size` bytes from the pool, zeroed if asked, or `None` when the pool cannot serve them.
    pub(crate) fn alloc(&self, size: usize, zeroed: bool) -> Option<*mut u8> {
        let pages = size.checked_add(PAGE - 1)? / PAGE;
        if pages == 0 || pages > POOL_PAGES {
            return None;
        }
        // Relaxed: set before the cached block was freed, which happened before this thread took it (`with`).
        let base = self.base.load(Ordering::Relaxed);
        if pages <= CACHE_PAGES && base != 0 {
            let shard = &self.shards[shard_index()].0;
            if let Some(Some(idx)) = shard.with(|c| c.pop(pages)) {
                let p = std::ptr::with_exposed_provenance_mut::<u8>(base + ((idx as usize) << 12));
                if zeroed {
                    // SAFETY: `p` starts a block of `pages * PAGE >= size` bytes that this call now owns.
                    unsafe { std::ptr::write_bytes(p, 0, size) };
                }
                return Some(p);
            }
        }
        let (base, idx, dirty) = {
            let mut heap = self.heap();
            let base = heap.ensure_init()?;
            let (idx, dirty) = heap.alloc(pages)?;
            (base, idx, dirty)
        };
        // Release publishes the mapped heap to `contains`; a repeated store of the same base is harmless.
        self.base.store(base, Ordering::Release);
        let p = std::ptr::with_exposed_provenance_mut::<u8>(base + (idx << 12));
        if zeroed && dirty {
            // SAFETY: `p` starts a block of `pages * PAGE >= size` bytes that this call now owns.
            unsafe { std::ptr::write_bytes(p, 0, size) };
        }
        Some(p)
    }

    /// Frees the block of `size` bytes at `ptr`, which `contains`.
    pub(crate) fn dealloc(&self, ptr: *mut u8, size: usize) {
        let pages = size.div_ceil(PAGE);
        // Relaxed: `contains` already read it with Acquire on this thread.
        let base = self.base.load(Ordering::Relaxed);
        let idx = (ptr.addr() - base) >> 12;
        if pages <= CACHE_PAGES
            && self.shards[shard_index()].0.with(|c| c.push(pages, idx as u32)) == Some(true)
        {
            return;
        }
        self.heap().free(idx, pages);
    }

    /// Resizes the block of `old_size` bytes at `ptr` (which `contains`) to `new_size` where it is, if it can.
    pub(crate) fn try_realloc_in_place(
        &self,
        ptr: *mut u8,
        old_size: usize,
        new_size: usize,
    ) -> bool {
        let old_pages = old_size.div_ceil(PAGE);
        let Some(new_pages) = new_size.checked_add(PAGE - 1).map(|n| n / PAGE) else {
            return false;
        };
        if new_pages == old_pages {
            return true;
        }
        // Relaxed: `contains` already read it with Acquire on this thread.
        let idx = (ptr.addr() - self.base.load(Ordering::Relaxed)) >> 12;
        self.heap().resize_in_place(idx, old_pages, new_pages)
    }

    /// `GlobalAlloc::alloc` and `alloc_zeroed` for a layout of at least `POOL_MIN` bytes.
    ///
    /// # Safety
    /// `layout` has a non-zero size.
    pub(crate) unsafe fn alloc_large(&self, layout: Layout, zeroed: bool) -> *mut u8 {
        // Relaxed: see `enable`.
        if self.enabled.load(Ordering::Relaxed)
            && layout.align() <= PAGE
            && let Some(p) = self.alloc(layout.size(), zeroed)
        {
            return p;
        }
        if zeroed {
            // SAFETY: delegated to `MiMalloc` with the caller's non-zero layout.
            unsafe { mimalloc_safe::MiMalloc.alloc_zeroed(layout) }
        } else {
            // SAFETY: delegated to `MiMalloc` with the caller's non-zero layout.
            unsafe { mimalloc_safe::MiMalloc.alloc(layout) }
        }
    }

    /// `GlobalAlloc::dealloc` for a layout of at least `POOL_MIN` bytes.
    ///
    /// # Safety
    /// `ptr` came from this pool's `alloc_large` or `realloc_large` with `layout`.
    pub(crate) unsafe fn dealloc_large(&self, ptr: *mut u8, layout: Layout) {
        if self.contains(ptr) {
            self.dealloc(ptr, layout.size());
            return;
        }
        // SAFETY: `ptr` does not lie in the pool, so it came from `MiMalloc` with `layout`.
        unsafe { mimalloc_safe::MiMalloc.dealloc(ptr, layout) }
    }

    /// `GlobalAlloc::realloc` when the old or the new size is at least `POOL_MIN` bytes.
    ///
    /// # Safety
    /// `ptr` came from this pool's `alloc_large`, `realloc_large` or (below `POOL_MIN`) `MiMalloc` with `layout`, and
    /// `new_size` is non-zero and does not overflow `isize` when rounded up to `layout.align()`.
    pub(crate) unsafe fn realloc_large(
        &self,
        ptr: *mut u8,
        layout: Layout,
        new_size: usize,
    ) -> *mut u8 {
        let in_pool = self.contains(ptr);
        // Relaxed: see `enable`.
        if !in_pool && (new_size < POOL_MIN || !self.enabled.load(Ordering::Relaxed)) {
            // SAFETY: `ptr` came from `MiMalloc` and stays in `MiMalloc`.
            return unsafe { mimalloc_safe::MiMalloc.realloc(ptr, layout, new_size) };
        }
        if in_pool
            && new_size >= POOL_MIN
            && layout.align() <= PAGE
            && self.try_realloc_in_place(ptr, layout.size(), new_size)
        {
            return ptr;
        }
        let Ok(new_layout) = Layout::from_size_align(new_size, layout.align()) else {
            return std::ptr::null_mut();
        };
        // SAFETY: `new_layout` has the caller's non-zero `new_size` and valid alignment.
        let new_ptr = unsafe {
            if new_size >= POOL_MIN {
                self.alloc_large(new_layout, false)
            } else {
                mimalloc_safe::MiMalloc.alloc(new_layout)
            }
        };
        if !new_ptr.is_null() {
            // SAFETY: `ptr` and `new_ptr` are distinct live blocks valid for `min(old, new)` bytes; `ptr` is then
            // freed where it came from.
            unsafe {
                std::ptr::copy_nonoverlapping(ptr, new_ptr, layout.size().min(new_size));
                if layout.size() >= POOL_MIN {
                    self.dealloc_large(ptr, layout);
                } else {
                    mimalloc_safe::MiMalloc.dealloc(ptr, layout);
                }
            }
        }
        new_ptr
    }
}

static POOL: Pool = Pool::new();

/// Global allocator wrapper that routes `>= 4 KiB` allocations to the shared huge-page pool once `enable` ran.
pub struct FastThpAlloc;

// SAFETY: Every allocation returned is suitably aligned for `layout` (the pool serves alignments up to 4 KiB with
// 4 KiB-aligned blocks), disjoint from live blocks, and freed by the matching `dealloc` (identified by the range check
// against the pool's reservation). Layouts below `POOL_MIN` and blocks outside the pool go to `MiMalloc`.
unsafe impl GlobalAlloc for FastThpAlloc {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.size() >= POOL_MIN {
            // SAFETY: caller upholds `GlobalAlloc::alloc` contract.
            return unsafe { POOL.alloc_large(layout, false) };
        }
        // SAFETY: caller upholds `GlobalAlloc::alloc` contract.
        unsafe { mimalloc_safe::MiMalloc.alloc(layout) }
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if layout.size() >= POOL_MIN {
            // SAFETY: caller upholds `GlobalAlloc::alloc_zeroed` contract.
            return unsafe { POOL.alloc_large(layout, true) };
        }
        // SAFETY: caller upholds `GlobalAlloc::alloc_zeroed` contract.
        unsafe { mimalloc_safe::MiMalloc.alloc_zeroed(layout) }
    }

    #[inline]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if layout.size() >= POOL_MIN {
            // SAFETY: caller upholds `GlobalAlloc::dealloc` contract.
            unsafe { POOL.dealloc_large(ptr, layout) };
            return;
        }
        // SAFETY: `layout.size() < POOL_MIN`, so `ptr` was allocated by `MiMalloc`.
        unsafe { mimalloc_safe::MiMalloc.dealloc(ptr, layout) }
    }

    #[inline]
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if (layout.size() | new_size) >= POOL_MIN {
            // SAFETY: caller upholds `GlobalAlloc::realloc` contract.
            return unsafe { POOL.realloc_large(ptr, layout, new_size) };
        }
        // SAFETY: both old and new sizes are `< POOL_MIN`, so `ptr` belongs to `MiMalloc`.
        unsafe { mimalloc_safe::MiMalloc.realloc(ptr, layout, new_size) }
    }
}

/// Enables the shared huge-page pool for `>= 4 KiB` allocations for the rest of this one-shot process. Called once the
/// command line has been parsed (response files included) and turned out to be a one-shot `--fast` compilation;
/// `TSRS_FAST_HEAP_HUGE_PAGES=0` keeps it off.
pub fn enable() {
    if std::env::var_os("TSRS_FAST_HEAP_HUGE_PAGES").is_some_and(|v| v == "0") {
        return;
    }
    POOL.enable();
    if tsrs_core::memsplit::enabled() {
        eprintln!("tsrs mem split: huge-page pool on");
    }
}

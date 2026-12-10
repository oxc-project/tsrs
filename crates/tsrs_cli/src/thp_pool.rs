//! Packed shared transparent-huge-page pool for `>= 4 KiB` allocations under `--fast` on Linux (glibc).
//!
//! mimalloc v3 maps 1 GiB (or 64 MiB) arenas and gives each thread its own 64 KiB small and 512 KiB medium pages per
//! size class. Advising mimalloc's heap with `MADV_HUGEPAGE` turns every partly touched 2 MiB block into a resident
//! huge page, adding 12-20 MiB per checker (+13-19% peak RSS on large projects, +51-60% on small ones).
//!
//! Routing allocations of at least 4 KiB (`Vec` buffers, `hashbrown::RawTable`s, source strings) into one shared
//! 4 KiB-granularity coalescing pool packed into 2 MiB `MADV_HUGEPAGE` chunks eliminates per-thread medium/large page
//! fragmentation: at most one partly filled 2 MiB tail exists across the whole process, and the first 2 MiB chunk
//! stays on 4 KiB pages so tiny programs allocate zero huge pages. With `>= 4 KiB` allocations removed from mimalloc,
//! small projects fit their entire `< 4 KiB` heap inside mimalloc's initial 64 MiB 4 KiB-page arena. Larger programs
//! spill into later arenas, which get huge pages once the pool reaches a size set at parse end
//! (`mimalloc_huge_pages_at`): with many checkers, a small program's per-thread pages would otherwise make its later
//! arenas resident in whole 2 MiB blocks.

#![cfg(all(target_os = "linux", target_env = "gnu", not(any(feature = "system-alloc", miri))))]

use std::alloc::{GlobalAlloc, Layout};
use std::cell::UnsafeCell;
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

#[repr(C)]
struct FreeNode {
    prev: u32,
    next: u32,
}

static POOL_ENABLED: AtomicBool = AtomicBool::new(false);
static POOL_BASE: AtomicUsize = AtomicUsize::new(0);
static LOCK: AtomicBool = AtomicBool::new(false);

struct PoolCell(UnsafeCell<PoolState>);

// SAFETY: Every access to `PoolCell` is serialized by `LOCK`.
unsafe impl Sync for PoolCell {}

struct PoolState {
    base: usize,
    meta: *mut u32,
    bumped: usize,      // highest allocated 4 KiB page index
    advised_end: usize, // highest MADV_HUGEPAGE-checked 4 KiB page index (multiple of HUGE_PAGES)
    buckets: [u32; NUM_BUCKETS],
    bitmap: u64,
    init_failed: bool,
    /// `bumped` from which mimalloc's heap gets huge pages too (`mimalloc_huge_pages_at`); `usize::MAX`: never, or done.
    mimalloc_thp_at: usize,
}

static STATE: PoolCell = PoolCell(UnsafeCell::new(PoolState {
    base: 0,
    meta: std::ptr::null_mut(),
    bumped: 0,
    advised_end: 0,
    buckets: [NONE; NUM_BUCKETS],
    bitmap: 0,
    init_failed: false,
    mimalloc_thp_at: usize::MAX,
}));

#[inline]
fn lock() {
    // Acquire pairs with unlock's Release; Relaxed on failure avoids cache-line ping-pong while spinning.
    while LOCK.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        // Relaxed: spin read until the holder releases `LOCK`.
        while LOCK.load(Ordering::Relaxed) {
            std::hint::spin_loop();
        }
    }
}

#[inline]
fn unlock() {
    // Release publishes every mutation to `STATE` before the next thread acquires `LOCK`.
    LOCK.store(false, Ordering::Release);
}

#[inline]
fn bucket_of(pages: usize) -> usize {
    if pages <= 16 {
        return pages - 1;
    }
    let msb = (usize::BITS - 1 - pages.leading_zeros()) as usize;
    let sub = (pages >> (msb - 2)) & 3;
    (16 + (msb - 4) * 4 + sub).min(NUM_BUCKETS - 1)
}

/// # Safety
/// `base` is the 2 MiB-aligned pool base and `idx < POOL_PAGES` is the start of a free block.
#[inline]
unsafe fn node_ptr(base: usize, idx: u32) -> *mut FreeNode {
    std::ptr::with_exposed_provenance_mut::<FreeNode>(base + ((idx as usize) << 12))
}

/// # Safety
/// Caller holds `LOCK`; `st` is initialized; `[idx, idx + pages)` is a disjoint free range within `st.bumped`.
unsafe fn link_free(st: &mut PoolState, idx: u32, pages: u32) {
    let b = bucket_of(pages as usize);
    let head = st.buckets[b];
    // SAFETY: `[idx, idx + pages)` is a free 4 KiB-aligned block owned by the pool and large enough for `FreeNode`.
    let n = unsafe { &mut *node_ptr(st.base, idx) };
    n.prev = NONE;
    n.next = head;
    if head != NONE {
        // SAFETY: `head` is a valid free block currently at the head of `st.buckets[b]`.
        unsafe { (*node_ptr(st.base, head)).prev = idx };
    }
    st.buckets[b] = idx;
    st.bitmap |= 1u64 << b;
    let tag = pages | FREE_BIT;
    // SAFETY: `idx` and `idx + pages - 1` are strictly less than `POOL_PAGES`, the length of `st.meta`.
    unsafe {
        *st.meta.add(idx as usize) = tag;
        *st.meta.add((idx + pages - 1) as usize) = tag;
    }
}

/// # Safety
/// Caller holds `LOCK`; `st` is initialized; `(idx, pages)` is currently linked in `st.buckets[bucket_of(pages)]`.
unsafe fn unlink_free(st: &mut PoolState, idx: u32, pages: u32) {
    let b = bucket_of(pages as usize);
    // SAFETY: `idx` is a valid free block owned by the pool.
    let n = unsafe { &*node_ptr(st.base, idx) };
    let prev = n.prev;
    let next = n.next;
    if prev == NONE {
        st.buckets[b] = next;
        if next == NONE {
            st.bitmap &= !(1u64 << b);
        }
    } else {
        // SAFETY: `prev` is a valid free block linked before `idx`.
        unsafe { (*node_ptr(st.base, prev)).next = next };
    }
    if next != NONE {
        // SAFETY: `next` is a valid free block linked after `idx`.
        unsafe { (*node_ptr(st.base, next)).prev = prev };
    }
}

/// # Safety
/// Caller holds `LOCK`; `st` is initialized; `end_pages <= POOL_PAGES`.
unsafe fn advise_range(st: &mut PoolState, end_pages: usize) {
    if end_pages >= st.mimalloc_thp_at {
        st.mimalloc_thp_at = usize::MAX;
        mimalloc_huge_pages_now();
    }
    let need_end = end_pages.next_multiple_of(HUGE_PAGES).min(POOL_PAGES);
    if need_end <= st.advised_end {
        return;
    }
    let adv_start = st.advised_end.max(FIRST_THP_CHUNK_PAGES);
    if need_end > adv_start {
        let ptr =
            std::ptr::with_exposed_provenance_mut::<libc::c_void>(st.base + (adv_start << 12));
        let len = (need_end - adv_start) << 12;
        // SAFETY: `[ptr, ptr + len)` lies inside the pool's mmap reservation; `MADV_HUGEPAGE` is advisory only.
        unsafe { libc::madvise(ptr, len, libc::MADV_HUGEPAGE) };
    }
    st.advised_end = need_end;
}

/// # Safety
/// Caller holds `LOCK`.
unsafe fn ensure_init(st: &mut PoolState) -> bool {
    const PR_SET_VMA: libc::c_int = 0x5356_4d41;
    const PR_SET_VMA_ANON_NAME: libc::c_ulong = 0;
    if st.base != 0 {
        return true;
    }
    if st.init_failed {
        return false;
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
        st.init_failed = true;
        return false;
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
            libc::munmap(std::ptr::with_exposed_provenance_mut(tail_start), raw_end - tail_start);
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
        st.init_failed = true;
        return false;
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
    st.base = aligned;
    st.meta = meta.cast::<u32>();
    // Release publishes `st.base` and `st.meta` to Acquire loads in `pool_dealloc_cold` and `pool_realloc_cold`.
    POOL_BASE.store(aligned, Ordering::Release);
    true
}

#[cold]
#[inline(never)]
fn pool_alloc(size: usize, zeroed: bool) -> Option<*mut u8> {
    let pages = size.checked_add(PAGE - 1)? / PAGE;
    if pages == 0 || pages > POOL_PAGES {
        return None;
    }
    lock();
    // SAFETY: `LOCK` serializes exclusive access to `STATE` and all pool metadata/free lists.
    let res = unsafe {
        let st = &mut *STATE.0.get();
        if ensure_init(st) {
            let b = bucket_of(pages);
            let mut found: Option<(u32, u32)> = None;
            if (st.bitmap & (1u64 << b)) != 0 {
                let mut cur = st.buckets[b];
                for _ in 0..8 {
                    if cur == NONE {
                        break;
                    }
                    let blk_pages = *st.meta.add(cur as usize) & !FREE_BIT;
                    if blk_pages as usize >= pages {
                        found = Some((cur, blk_pages));
                        break;
                    }
                    cur = (*node_ptr(st.base, cur)).next;
                }
            }
            if found.is_none() && b + 1 < NUM_BUCKETS {
                let mask = st.bitmap & (!0u64 << (b + 1));
                if mask != 0 {
                    let b2 = mask.trailing_zeros() as usize;
                    let cur = st.buckets[b2];
                    let blk_pages = *st.meta.add(cur as usize) & !FREE_BIT;
                    found = Some((cur, blk_pages));
                }
            }
            if let Some((idx, blk_pages)) = found {
                unlink_free(st, idx, blk_pages);
                let rem = blk_pages - pages as u32;
                if rem > 0 {
                    link_free(st, idx + pages as u32, rem);
                }
                *st.meta.add(idx as usize) = pages as u32;
                *st.meta.add(idx as usize + pages - 1) = pages as u32;
                let p =
                    std::ptr::with_exposed_provenance_mut::<u8>(st.base + ((idx as usize) << 12));
                Some((p, true))
            } else {
                let mut start = st.bumped;
                let mut reused_prefix = false;
                if st.bumped > 0 {
                    let m = *st.meta.add(st.bumped - 1);
                    if (m & FREE_BIT) != 0 {
                        let top_pages = (m & !FREE_BIT) as usize;
                        let top_idx = (st.bumped - top_pages) as u32;
                        if top_idx as usize + pages <= POOL_PAGES {
                            unlink_free(st, top_idx, top_pages as u32);
                            start = top_idx as usize;
                            reused_prefix = true;
                        }
                    }
                }
                if start + pages > POOL_PAGES {
                    None
                } else {
                    let new_end = start + pages;
                    if new_end > st.bumped {
                        st.bumped = new_end;
                        advise_range(st, new_end);
                    }
                    *st.meta.add(start) = pages as u32;
                    *st.meta.add(start + pages - 1) = pages as u32;
                    let p = std::ptr::with_exposed_provenance_mut::<u8>(st.base + (start << 12));
                    Some((p, reused_prefix))
                }
            }
        } else {
            None
        }
    };
    unlock();
    match res {
        Some((p, needs_zero)) => {
            if zeroed && needs_zero {
                // SAFETY: `p` points to `pages * PAGE >= size` exclusively owned bytes just allocated.
                unsafe { std::ptr::write_bytes(p, 0, size) };
            }
            Some(p)
        }
        None => None,
    }
}

#[cold]
#[inline(never)]
fn pool_dealloc(ptr: *mut u8, size: usize) {
    let pages = size.div_ceil(PAGE);
    lock();
    // SAFETY: `LOCK` serializes exclusive access to `STATE`; `ptr` is a live `pages`-page block in `[st.base, st.base + POOL_BYTES)`.
    unsafe {
        let st = &mut *STATE.0.get();
        let mut idx = ((ptr.addr() - st.base) >> 12) as u32;
        let mut blk_pages = pages as u32;
        debug_assert_eq!(*st.meta.add(idx as usize), blk_pages);
        debug_assert_eq!(*st.meta.add(idx as usize + pages - 1), blk_pages);
        if idx > 0 {
            let m = *st.meta.add((idx - 1) as usize);
            if (m & FREE_BIT) != 0 {
                let lp = m & !FREE_BIT;
                let li = idx - lp;
                unlink_free(st, li, lp);
                idx = li;
                blk_pages += lp;
            }
        }
        let end = (idx + blk_pages) as usize;
        if end < st.bumped {
            let m = *st.meta.add(end);
            if (m & FREE_BIT) != 0 {
                let rp = m & !FREE_BIT;
                unlink_free(st, end as u32, rp);
                blk_pages += rp;
            }
        }
        link_free(st, idx, blk_pages);
    }
    unlock();
}

#[cold]
#[inline(never)]
fn pool_try_realloc_in_place(ptr: *mut u8, old_size: usize, new_size: usize) -> bool {
    let old_pages = old_size.div_ceil(PAGE);
    let Some(new_pages) = new_size.checked_add(PAGE - 1).map(|n| n / PAGE) else {
        return false;
    };
    if new_pages == old_pages {
        return true;
    }
    lock();
    // SAFETY: `LOCK` serializes exclusive access to `STATE`; `ptr` is a live `old_pages`-page block inside the pool.
    let ok = unsafe {
        let st = &mut *STATE.0.get();
        let idx = ((ptr.addr() - st.base) >> 12) as u32;
        debug_assert_eq!(*st.meta.add(idx as usize), old_pages as u32);
        debug_assert_eq!(*st.meta.add(idx as usize + old_pages - 1), old_pages as u32);
        if new_pages < old_pages {
            let rem = (old_pages - new_pages) as u32;
            let free_idx = idx + new_pages as u32;
            let mut free_pages = rem;
            let end = (free_idx + free_pages) as usize;
            if end < st.bumped {
                let m = *st.meta.add(end);
                if (m & FREE_BIT) != 0 {
                    let rp = m & !FREE_BIT;
                    unlink_free(st, end as u32, rp);
                    free_pages += rp;
                }
            }
            *st.meta.add(idx as usize) = new_pages as u32;
            *st.meta.add(idx as usize + new_pages - 1) = new_pages as u32;
            link_free(st, free_idx, free_pages);
            true
        } else {
            let need = new_pages - old_pages;
            let end = idx as usize + old_pages;
            if end == st.bumped && idx as usize + new_pages <= POOL_PAGES {
                st.bumped = idx as usize + new_pages;
                advise_range(st, st.bumped);
                *st.meta.add(idx as usize) = new_pages as u32;
                *st.meta.add(idx as usize + new_pages - 1) = new_pages as u32;
                true
            } else if end < st.bumped {
                let m = *st.meta.add(end);
                if (m & FREE_BIT) != 0 {
                    let rp = (m & !FREE_BIT) as usize;
                    if rp >= need {
                        unlink_free(st, end as u32, rp as u32);
                        let rem = rp - need;
                        if rem > 0 {
                            link_free(st, (idx as usize + new_pages) as u32, rem as u32);
                        }
                        *st.meta.add(idx as usize) = new_pages as u32;
                        *st.meta.add(idx as usize + new_pages - 1) = new_pages as u32;
                        true
                    } else if end + rp == st.bumped && idx as usize + new_pages <= POOL_PAGES {
                        unlink_free(st, end as u32, rp as u32);
                        st.bumped = idx as usize + new_pages;
                        advise_range(st, st.bumped);
                        *st.meta.add(idx as usize) = new_pages as u32;
                        *st.meta.add(idx as usize + new_pages - 1) = new_pages as u32;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            }
        }
    };
    unlock();
    ok
}

/// # Safety
/// Matches `GlobalAlloc::alloc` / `alloc_zeroed` requirements for `layout`.
#[cold]
#[inline(never)]
unsafe fn pool_alloc_cold(layout: Layout, zeroed: bool) -> *mut u8 {
    // Relaxed: `enable` runs on the main thread before worker threads spawn.
    if POOL_ENABLED.load(Ordering::Relaxed)
        && layout.align() <= PAGE
        && let Some(p) = pool_alloc(layout.size(), zeroed)
    {
        return p;
    }
    if zeroed {
        // SAFETY: delegated to `MiMalloc` with the caller's validated layout.
        unsafe { mimalloc_safe::MiMalloc.alloc_zeroed(layout) }
    } else {
        // SAFETY: delegated to `MiMalloc` with the caller's validated layout.
        unsafe { mimalloc_safe::MiMalloc.alloc(layout) }
    }
}

/// # Safety
/// Matches `GlobalAlloc::dealloc` requirements for `(ptr, layout)`.
#[cold]
#[inline(never)]
unsafe fn pool_dealloc_cold(ptr: *mut u8, layout: Layout) {
    // Acquire synchronizes with `ensure_init`'s Release store of `POOL_BASE`.
    let base = POOL_BASE.load(Ordering::Acquire);
    if base != 0 && ptr.addr().wrapping_sub(base) < POOL_BYTES {
        pool_dealloc(ptr, layout.size());
        return;
    }
    // SAFETY: `ptr` does not lie in the pool, so it came from `MiMalloc` with `layout`.
    unsafe { mimalloc_safe::MiMalloc.dealloc(ptr, layout) }
}

/// # Safety
/// Matches `GlobalAlloc::realloc` requirements for `(ptr, layout, new_size)`.
#[cold]
#[inline(never)]
unsafe fn pool_realloc_cold(ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
    // Relaxed: `enable` runs on the main thread before worker threads spawn; when disabled `POOL_BASE` is 0.
    if !POOL_ENABLED.load(Ordering::Relaxed) {
        // SAFETY: pool is disabled, so `ptr` came from `MiMalloc` and stays in `MiMalloc`.
        return unsafe { mimalloc_safe::MiMalloc.realloc(ptr, layout, new_size) };
    }
    // Acquire synchronizes with `ensure_init`'s Release store of `POOL_BASE`.
    let base = POOL_BASE.load(Ordering::Acquire);
    let in_pool = base != 0 && ptr.addr().wrapping_sub(base) < POOL_BYTES;
    if !in_pool && new_size < POOL_MIN {
        // SAFETY: `ptr` came from `MiMalloc` and stays in `MiMalloc`.
        return unsafe { mimalloc_safe::MiMalloc.realloc(ptr, layout, new_size) };
    }
    if in_pool
        && new_size >= POOL_MIN
        && layout.align() <= PAGE
        && pool_try_realloc_in_place(ptr, layout.size(), new_size)
    {
        return ptr;
    }
    let Ok(new_layout) = Layout::from_size_align(new_size, layout.align()) else {
        return std::ptr::null_mut();
    };
    // SAFETY: `new_layout` has non-zero `new_size` and valid `layout.align()` per `GlobalAlloc::realloc`.
    let new_ptr = unsafe { FastThpAlloc.alloc(new_layout) };
    if !new_ptr.is_null() {
        // SAFETY: `ptr` and `new_ptr` are non-overlapping and valid for `min(old, new)` bytes; `ptr` is then freed.
        unsafe {
            std::ptr::copy_nonoverlapping(ptr, new_ptr, layout.size().min(new_size));
            FastThpAlloc.dealloc(ptr, layout);
        }
    }
    new_ptr
}

/// Global allocator wrapper that routes `>= 4 KiB` allocations to the shared huge-page pool when `--fast` enables it.
pub struct FastThpAlloc;

// SAFETY: Every allocation returned is suitably aligned for `layout`, disjoint from live blocks, and freed by the
// matching `dealloc` (identified by range check against `[POOL_BASE, POOL_BASE + POOL_BYTES)`). When `POOL_ENABLED`
// is false or `size < POOL_MIN`, calls pass directly through to `MiMalloc`.
unsafe impl GlobalAlloc for FastThpAlloc {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.size() >= POOL_MIN {
            // SAFETY: caller upholds `GlobalAlloc::alloc` contract.
            return unsafe { pool_alloc_cold(layout, false) };
        }
        // SAFETY: caller upholds `GlobalAlloc::alloc` contract.
        unsafe { mimalloc_safe::MiMalloc.alloc(layout) }
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if layout.size() >= POOL_MIN {
            // SAFETY: caller upholds `GlobalAlloc::alloc_zeroed` contract.
            return unsafe { pool_alloc_cold(layout, true) };
        }
        // SAFETY: caller upholds `GlobalAlloc::alloc_zeroed` contract.
        unsafe { mimalloc_safe::MiMalloc.alloc_zeroed(layout) }
    }

    #[inline]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if layout.size() >= POOL_MIN {
            // SAFETY: caller upholds `GlobalAlloc::dealloc` contract.
            unsafe { pool_dealloc_cold(ptr, layout) };
            return;
        }
        // SAFETY: `layout.size() < POOL_MIN`, so `ptr` was allocated by `MiMalloc`.
        unsafe { mimalloc_safe::MiMalloc.dealloc(ptr, layout) }
    }

    #[inline]
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if (layout.size() | new_size) >= POOL_MIN {
            // SAFETY: caller upholds `GlobalAlloc::realloc` contract.
            return unsafe { pool_realloc_cold(ptr, layout, new_size) };
        }
        // SAFETY: both old and new sizes are `< POOL_MIN`, so `ptr` belongs to `MiMalloc`.
        unsafe { mimalloc_safe::MiMalloc.realloc(ptr, layout, new_size) }
    }
}

/// Gives mimalloc's heap huge pages once the pool has handed out `bytes` (now, if it already has).
///
/// Called at parse end, before the checker threads start. Every arena mimalloc maps from then on is advised with
/// `MADV_HUGEPAGE`; the first one (64 MiB, `MI_OPTION_ARENA_RESERVE`) stays on 4 KiB pages.
pub fn mimalloc_huge_pages_at(bytes: usize) {
    lock();
    // SAFETY: `LOCK` serializes exclusive access to `STATE`.
    let st = unsafe { &mut *STATE.0.get() };
    if st.bumped * PAGE >= bytes {
        st.mimalloc_thp_at = usize::MAX;
        mimalloc_huge_pages_now();
    } else {
        st.mimalloc_thp_at = bytes.div_ceil(PAGE);
    }
    unlock();
}

fn mimalloc_huge_pages_now() {
    // SAFETY: sets one integer option; mimalloc reads it on each later OS allocation. It does not allocate.
    unsafe { crate::mi_option_set(crate::MI_OPTION_ALLOW_THP, 1) };
}

/// Enables the shared huge-page pool for `>= 4 KiB` allocations for the rest of this one-shot process.
pub fn enable() {
    // Release publishes enablement before worker threads spawn.
    POOL_ENABLED.store(true, Ordering::Release);
}

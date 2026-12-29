//! The process-wide address range behind compressed `P<T>` handles (`cfg(compressed_ptrs)`: on unix unless
//! `plain-ptrs` is enabled, see build.rs; notes/mem-pointer-compression.md).
//!
//! The first chunk request reserves `RESERVE_MAP_LEN` bytes of address space with no access (32 GiB on macOS and
//! Linux x86-64; 4–32 GiB = 28 GiB on Linux arm64 with `BASE_ADDR = 0`), and every arena chunk of every thread arena
//! and region is carved from it and committed on hand-out, so `base() + (handle << UNIT_SHIFT)` (just
//! `handle << UNIT_SHIFT` when `BASE_ADDR == 0`) turns any handle into an address. Offsets below `RESERVE_START`
//! (`GRANULE`, or 4 GiB when `BASE_ADDR == 0`) are never handed out, so handle 0 is never an object (the
//! `Option<P<T>>` niche). Released chunks (region slabs) are decommitted and their ranges reused.
//!
//! Linux: thread-arena chunks from 2 MiB up (`alloc_chunk` with `huge`) are whole, aligned 2 MiB blocks advised
//! with `MADV_HUGEPAGE`, so the kernel backs them with transparent huge pages where THP is `madvise` or `always`
//! (notes/linux-x86-round.md). Region slabs are released piecemeal and keep 4 KiB pages, except after
//! `advise_huge_slabs` (one-shot lint runs).

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// Every chunk is advised for transparent huge pages, not only `huge` ones (`advise_huge_slabs`).
static HUGE_SLABS: AtomicBool = AtomicBool::new(false);

/// From now on, advises every chunk for transparent huge pages on Linux, region slabs included.
///
/// For one-shot runs that keep what they parse until they exit (`tsrs --lint`): most of their memory is fresh slabs,
/// and faulting it in 4 KiB at a time cost a small project's lint run about 12% of its CPU. Releasing part of a
/// huge page splits it, which these runs rarely do before exit; long-lived processes keep 4 KiB slabs so that
/// released memory goes back to the system.
pub fn advise_huge_slabs() {
    // Relaxed is sufficient for a hint that a racing allocation can miss.
    HUGE_SLABS.store(true, Ordering::Relaxed);
}

/// Handles count units of `1 << UNIT_SHIFT` bytes, so every `P` target is 8-aligned.
pub(crate) const UNIT_SHIFT: u32 = 3;
/// Native reservations span 2^32 units (32 GiB). The interpreter backs
/// the entire range with an allocation, so it uses a smaller limit.
pub const RESERVE: usize = if cfg!(miri) { 64 << 20 } else { 1 << (32 + UNIT_SHIFT) };
/// Chunk sizes and offsets are multiples of this (a multiple of every supported page size).
pub const GRANULE: usize = 64 << 10;
/// Size and alignment of `huge` chunks: on Linux the transparent huge page of a 4 KiB-page kernel (x86-64, arm64).
///
/// A fault gets a huge page only if the aligned 2 MiB around it lies inside one advised read-write mapping, so a chunk
/// must not share a 2 MiB block with a neighbour. Elsewhere `GRANULE` (macOS has no huge pages for anonymous memory).
#[cfg(target_os = "linux")]
pub const HUGE_CHUNK: usize = 2 << 20;
#[cfg(not(target_os = "linux"))]
pub const HUGE_CHUNK: usize = GRANULE;

/// Keeps handle reconstruction to a constant-base address calculation.
///
/// The reservation has a fixed address. Turning a handle into an
/// address costs an add, no load (a loaded base cost ~25% more instructions). 64 TiB + 4 GiB is clear of
/// every placement seen on the supported platforms: macOS keeps 4-448 GiB for the binary, the shared cache
/// and its malloc zones and places other mappings upward from 448 GiB; mimalloc hints from 2 to 30 TiB; Linux
/// x86-64 puts PIE binaries near 85 TiB and maps top-down below the stack (near 128 TiB). It needs a 47-bit
/// address space.
///
/// On Linux arm64, kernels can give a process 39 bits (512 GiB) or 42 bits (4 TiB) instead of 48, and 4-32 GiB
/// is clear of every placement at all of those widths: non-PIE binaries sit at 4 MiB, PIE binaries at 2/3 of
/// the address space (341 GiB with 39 bits, 170 TiB with 48), bottom-up mappings start at 1/4 of it (128 GiB
/// with 39 bits), top-down mappings sit below the stack, and mimalloc's hints start at 2 TiB. Starting the
/// mapping at 4 GiB (`RESERVE_START`) with `BASE_ADDR = 0` keeps 28 GiB of usable address space while turning
/// every `P::get` into a single `lsl x, w, #3` with no base register materialization (`movz #0x1100000000`) or
/// `add x, base, w, uxtw #3`.
///
/// On macOS and Linux x86-64 (`0x4001_0000_0000`), one `movz` materializes the base on arm64 (`0x4001 << 32`),
/// and bit 32 overlaps the offset range (`handle << 3` < 2^35), so LLVM emits `add x, base, w, uxtw #3` rather
/// than `mov w, w` + `orr`.
pub(crate) const BASE_ADDR: usize =
    if cfg!(all(target_os = "linux", target_arch = "aarch64")) { 0 } else { 0x4001_0000_0000 };
/// First offset inside the handle space handed out to chunks (`GRANULE` when `BASE_ADDR != 0`, 4 GiB on
/// zero-based Linux arm64 so low virtual addresses stay unmapped).
pub(crate) const RESERVE_START: usize =
    if cfg!(all(target_os = "linux", target_arch = "aarch64")) { 4usize << 30 } else { GRANULE };
/// Start address of the `mmap` reservation.
pub(crate) const RESERVE_MAP_ADDR: usize = if BASE_ADDR == 0 { RESERVE_START } else { BASE_ADDR };
/// Length of the `mmap` reservation.
pub(crate) const RESERVE_MAP_LEN: usize =
    if BASE_ADDR == 0 { RESERVE - RESERVE_START } else { RESERVE };
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const _: () = assert!(
    RESERVE_MAP_ADDR + RESERVE_MAP_LEN <= 1 << 37,
    "the arena must end below 128 GiB, where a 39-bit kernel starts bottom-up mappings"
);

static MAPPING: std::sync::atomic::AtomicPtr<u8> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

/// The start of the reservation. A handle exists only after the first chunk, i.e. after the reservation.
#[inline]
pub fn base() -> *mut u8 {
    let mapping = MAPPING.load(Ordering::Acquire);
    // Preserve the planned address even before the first allocation.
    if cfg!(miri) { mapping } else { mapping.with_addr(BASE_ADDR) }
}

/// Native code can fold the address into the arithmetic. Miri places
/// the backing allocation itself, including under strict provenance.
#[inline]
pub(crate) fn address() -> usize {
    if cfg!(miri) { base().addr() } else { BASE_ADDR }
}

/// Contains the original mapping pointer. Written once under CHUNKS,
/// before any allocation or compressed handle can be published. Only
/// code that already holds one may read this location non-atomically.
#[inline]
pub(crate) fn base_slot() -> *const *mut u8 {
    MAPPING.as_ptr().cast_const()
}

pub struct Chunks {
    /// Offset of the first never-used byte.
    pub next: usize,
    /// Released ranges, offset -> length (coalesced).
    pub free: BTreeMap<usize, usize>,
    /// Bytes handed out and not released.
    pub live: usize,
    /// Highest `next` so far.
    pub peak: usize,
}

static CHUNKS: Mutex<Chunks> =
    Mutex::new(Chunks { next: RESERVE_START, free: BTreeMap::new(), live: 0, peak: RESERVE_START });

/// Aborts on a full range, saying what fills it and how to stay within it.
#[cold]
fn exhausted(live: usize) -> ! {
    eprintln!(
        "tsrs: the arena address range is exhausted ({} MiB of the {} GiB range in use). It holds the compiler data \
         of every project open in this process: open fewer projects at once (release API snapshots, close files) or \
         split the work across processes. A build of tsrs with the tsrs_core/plain-ptrs feature has no such limit \
         (it uses more memory).",
        live >> 20,
        RESERVE_MAP_LEN >> 30
    );
    std::process::abort()
}

#[cold]
fn fail(what: &str) -> ! {
    let live = CHUNKS.try_lock().map_or(0, |c| c.live);
    eprintln!(
        "tsrs: {what} (compressed pointers: one {} GiB address range for every arena; {} MiB of it in use). \
         Build with the tsrs_core/plain-ptrs feature to lift the limit.",
        RESERVE_MAP_LEN >> 30,
        live >> 20
    );
    std::process::abort()
}

// Miri cannot reserve a fixed range with mmap and mprotect. Give the
// interpreter a real, suitably aligned allocation with the same lifetime
// as MAPPING. The vector owns the capacity without borrowing its contents.
#[cfg(miri)]
fn reserve() -> *mut u8 {
    #[repr(align(2097152))]
    struct Page {
        _byte: u8,
    }
    static MEMORY: std::sync::OnceLock<Vec<Page>> = std::sync::OnceLock::new();
    let mut pages = Vec::<Page>::with_capacity(RESERVE / size_of::<Page>());
    let p = pages.as_mut_ptr().cast();
    assert!(MEMORY.set(pages).is_ok());
    p
}

#[cfg(all(unix, not(miri)))]
fn reserve() -> *mut u8 {
    let flags = libc::MAP_PRIVATE | libc::MAP_ANON;
    // FreeBSD and DragonFly have no MAP_NORESERVE. Reserve inaccessible
    // anonymous pages there and commit ranges with mprotect as usual.
    #[cfg(not(any(target_os = "freebsd", target_os = "dragonfly")))]
    let flags = flags | libc::MAP_NORESERVE;
    // SAFETY: a fresh anonymous mapping with no access at a hint; nothing else refers to it.
    let p = unsafe {
        libc::mmap(
            std::ptr::without_provenance_mut(RESERVE_MAP_ADDR),
            RESERVE_MAP_LEN,
            libc::PROT_NONE,
            flags,
            -1,
            0,
        )
    };
    if p == libc::MAP_FAILED {
        fail("could not reserve the arena address range");
    }
    if p.addr() != RESERVE_MAP_ADDR {
        // SAFETY: the mapping just made, unused.
        unsafe { libc::munmap(p, RESERVE_MAP_LEN) };
        fail(&format!(
            "the arena address range at {RESERVE_MAP_ADDR:#x} is taken (the system placed it at {:#x})",
            p.addr()
        ));
    }
    p.cast()
}

#[cfg(unix)]
fn commit(p: *mut u8, len: usize, huge: bool, reused: usize) {
    #[cfg(not(miri))]
    {
        // Advise the pages before changing protection so the kernel can join adjacent huge ranges.
        #[cfg(target_os = "linux")]
        if huge || HUGE_SLABS.load(Ordering::Relaxed) {
            // SAFETY: `p .. p + len` lies inside the reservation. Advice only: it fails on kernels without THP and does
            // nothing where THP is `never`, and either way the chunk works with 4 KiB pages.
            unsafe { libc::madvise(p.cast(), len, libc::MADV_HUGEPAGE) };
        }
        #[cfg(not(target_os = "linux"))]
        let _ = huge;
        // SAFETY: `p .. p + len` lies inside the reservation and is not in use.
        if unsafe { libc::mprotect(p.cast(), len, libc::PROT_READ | libc::PROT_WRITE) } != 0 {
            fail("could not commit arena memory");
        }
    }
    #[cfg(miri)]
    let reused = {
        let _ = (huge, reused);
        len
    };
    #[cfg(all(not(miri), target_os = "linux"))]
    let _ = reused;
    #[cfg(any(miri, not(target_os = "linux")))]
    if reused != 0 {
        // The range can include untouched alignment padding. Clear only the
        // prefix below the old high-water mark. Apple can skip absent pages.
        #[cfg(all(not(miri), target_vendor = "apple"))]
        // SAFETY: the caller exclusively holds this committed prefix.
        unsafe {
            libc::madvise(p.cast(), reused, libc::MADV_FREE_REUSE);
            if libc::madvise(p.cast(), reused, libc::MADV_ZERO) == 0 {
                return;
            }
        }
        // SAFETY: these pages are writable and no prior allocations survive.
        unsafe { p.write_bytes(0, reused) };
    }
}

#[cfg(unix)]
fn decommit(p: *mut u8, len: usize) {
    // Do not replace any part of the original allocation. A later chunk
    // can span multiple coalesced releases, and every compressed handle
    // must still identify a byte of the same mapping as the base.
    #[cfg(target_vendor = "apple")]
    const ADVICE: libc::c_int = libc::MADV_FREE_REUSABLE;
    #[cfg(not(target_vendor = "apple"))]
    const ADVICE: libc::c_int = libc::MADV_DONTNEED;
    if cfg!(miri) {
        return;
    }
    // SAFETY: only unused whole pages in the reservation are discarded.
    let result = unsafe { libc::madvise(p.cast(), len, ADVICE) };
    // Linux guarantees zero-fill on next access after a successful discard.
    // Other platforms explicitly clear recycled pages before use.
    if cfg!(target_os = "linux") && result != 0 {
        fail("could not release arena memory");
    }
    // SAFETY: there are no live objects or users of this range.
    if unsafe { libc::mprotect(p.cast(), len, libc::PROT_NONE) } != 0 {
        fail("could not protect unused arena memory");
    }
}

impl Chunks {
    /// Offset (a multiple of `align`) of a free range of `size` bytes (both multiples of `GRANULE`): first fit among
    /// the released ranges, else the end. What alignment skips stays free. `None` when the reservation is exhausted.
    pub fn take(&mut self, size: usize, align: usize) -> Option<usize> {
        if size == 0 || size > RESERVE || align == 0 || align > RESERVE {
            return None;
        }
        let found = self.free.iter().find_map(|(&off, &len)| {
            let start = off.next_multiple_of(align);
            (start + size <= off + len).then_some((off, len, start))
        });
        let start = if let Some((off, len, start)) = found {
            self.free.remove(&off);
            if start > off {
                self.free.insert(off, start - off);
            }
            if off + len > start + size {
                self.free.insert(start + size, off + len - (start + size));
            }
            start
        } else {
            let start = self.next.next_multiple_of(align);
            if start + size > RESERVE {
                return None;
            }
            // No free range ends at `next` (`put` lowers `next` instead), so the gap is a range of its own.
            if start > self.next {
                self.free.insert(self.next, start - self.next);
            }
            self.next = start + size;
            self.peak = self.peak.max(self.next);
            start
        };
        self.live += size;
        Some(start)
    }

    /// Returns the range `off .. off + size` (from `take`), merged with its free neighbours.
    pub fn put(&mut self, mut off: usize, size: usize) {
        self.live -= size;
        let mut len = size;
        if let Some((&prev, &prev_len)) = self.free.range(..off).next_back()
            && prev + prev_len == off
        {
            self.free.remove(&prev);
            off = prev;
            len += prev_len;
        }
        if let Some(next_len) = self.free.remove(&(off + len)) {
            len += next_len;
        }
        if off + len == self.next {
            self.next = off;
        } else {
            self.free.insert(off, len);
        }
    }
}

/// The owner of one committed range in the process reservation.
///
/// Both fields count granules. The first granule stays inaccessible.
/// Keeping the owner in a slab or its cache costs one word.
#[must_use = "dropping the chunk releases its address range"]
pub struct Chunk {
    first: NonZeroU32,
    count: u32,
}

const _: () = assert!(RESERVE / GRANULE <= u32::MAX as usize);

impl Chunk {
    fn offset(&self) -> usize {
        self.first.get() as usize * GRANULE
    }

    /// Committed size, including any rounding for huge pages.
    pub fn size(&self) -> usize {
        self.count as usize * GRANULE
    }

    /// The pointer is usable only while the owner is alive.
    pub fn as_ptr(&self) -> *mut u8 {
        base().wrapping_add(self.offset())
    }

    /// Thread arenas live until exit. Retired slab ranges must also
    /// remain reserved even after their physical pages are discarded.
    pub(crate) fn into_permanent(self) -> *mut u8 {
        std::mem::ManuallyDrop::new(self).as_ptr()
    }
}

impl Drop for Chunk {
    fn drop(&mut self) {
        decommit(self.as_ptr(), self.size());
        CHUNKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .put(self.offset(), self.size());
    }
}

/// Allocate at least `size` zero-filled bytes. The start and size are
/// multiples of `GRANULE`, or `HUGE_CHUNK` for huge pages.
pub fn alloc_chunk(size: usize, huge: bool) -> Chunk {
    let align = if huge { HUGE_CHUNK } else { GRANULE };
    let size = size.checked_next_multiple_of(align).expect("arena chunk size overflow");
    let mut c = CHUNKS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    // The lock already synchronizes all allocators with the first reservation.
    if MAPPING.load(Ordering::Relaxed).is_null() {
        let mapping = reserve();
        // Publish the reservation to handle conversions outside the chunk lock.
        MAPPING.store(mapping, Ordering::Release);
    }
    let peak = c.peak;
    let Some(off) = c.take(size, align) else {
        let live = c.live;
        drop(c);
        exhausted(live);
    };
    drop(c);
    let chunk = Chunk {
        first: NonZeroU32::new((off / GRANULE) as u32).expect("the first granule is reserved"),
        count: (size / GRANULE) as u32,
    };
    commit(chunk.as_ptr(), size, huge, peak.saturating_sub(off).min(size));
    chunk
}

#[cfg(unix)]
pub use crate::memsplit::page_size;

/// Gives the memory of the whole pages inside `p .. p + len` (part of a chunk from `alloc_chunk`) back to the
/// system without returning the range: it is never handed out again, so no later object gets the address of
/// one that was there (a stale key in a table keyed by address stays stale). For a freed file region whose
/// neighbours in its slab are alive (`arena::Region::retire_on_free`). Linux: `MADV_DONTNEED` (no mapping
/// split, so no growth in the number of mappings; a stray read sees zeros). Other platforms also make the pages
/// inaccessible after asking the kernel to reclaim them.
///
/// Discarded ranges still count toward the reservation limit.
///
/// # Safety
/// Nothing may use the memory afterwards.
#[cfg(unix)]
pub(crate) unsafe fn discard(p: *mut u8, len: usize) {
    if cfg!(miri) {
        return;
    }
    let page = page_size();
    let start = p.addr().next_multiple_of(page);
    let end = (p.addr() + len) & !(page - 1);
    if end <= start {
        return;
    }
    let q = p.with_addr(start);
    #[cfg(target_os = "linux")]
    // SAFETY: whole pages inside the reservation that nothing uses any more (this function's contract). Advice
    // only: if it fails the pages stay resident and nothing else changes.
    unsafe {
        libc::madvise(q.cast(), end - start, libc::MADV_DONTNEED)
    };
    #[cfg(not(target_os = "linux"))]
    decommit(q, end - start);
}

/// Bytes of the reservation handed out as chunks and not released.
pub(crate) fn reserved_in_use() -> usize {
    CHUNKS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).live
}

/// How far into the reservation chunks have ever been carved (released ranges are reused before it grows).
pub(crate) fn reserved_high_water() -> usize {
    let peak = CHUNKS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).peak;
    if BASE_ADDR == 0 { peak.saturating_sub(RESERVE_START) } else { peak }
}

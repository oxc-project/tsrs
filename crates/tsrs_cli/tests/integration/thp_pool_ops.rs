// The `--fast` huge-page pool (src/thp_pool.rs, compiled in here) under long random sequences of allocate, free,
// realloc and alloc_zeroed over many sizes and alignments: no two live blocks may overlap, every live block keeps the
// bytes written to it (realloc all it keeps), zeroed blocks read as zero, and the pool's live-byte count for
// `TSRS_MEM_SPLIT` drops to zero once every block is freed. Each test uses a pool of its own, not the process's
// allocator.

#[path = "../../src/thp_pool.rs"]
#[expect(
    dead_code,
    reason = "the tests drive a pool of their own, not the global allocator wrapper"
)]
mod thp_pool;

use std::alloc::Layout;
use std::collections::BTreeMap;
use std::sync::Mutex;
use thp_pool::Pool;

const PAGE: usize = 4096;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// The sizes a sequence draws.
#[derive(Clone, Copy)]
enum Sizes {
    /// From 1 byte to 4 MiB, most under 128 KiB: mimalloc's sizes, the per-thread caches and every pool path.
    Mixed,
    /// 16 to 40 pages, so that a few free-list buckets hold every free block.
    Narrow,
    /// 64 to 79 pages, one free-list bucket, between 1-page blocks that stay live so that freed blocks rarely merge
    /// into larger ones: a request then often misses the 8 blocks the bucket scan looks at.
    OneBucket,
    /// 1 page.
    Pin,
}

fn draw_layout(rng: &mut Rng, sizes: Sizes) -> Layout {
    let size = match sizes {
        Sizes::Narrow => (16 + rng.below(25)) * PAGE - rng.below(2) * rng.below(PAGE),
        Sizes::OneBucket => (64 + rng.below(16)) * PAGE - rng.below(2) * rng.below(PAGE),
        Sizes::Pin => PAGE,
        Sizes::Mixed => match rng.below(100) {
            0..25 => 1 + rng.below(PAGE),
            25..80 => (1 + rng.below(32)) * PAGE - rng.below(2) * rng.below(PAGE),
            80..97 => (33 + rng.below(300)) * PAGE - rng.below(PAGE),
            _ => (1 + rng.below(1024)) * PAGE,
        },
    };
    let align = match sizes {
        Sizes::Pin => 4096,
        _ => [1, 8, 16, 64, 4096, 8192][rng.below(6)],
    };
    Layout::from_size_align(size.max(1), align).unwrap()
}

struct Block {
    ptr: *mut u8,
    layout: Layout,
    fill: u8,
}

// SAFETY: a block is a test-owned allocation; one thread at a time uses it.
unsafe impl Send for Block {}

/// Every live block's address range, to catch the pool handing out memory that a live block holds.
#[derive(Default)]
struct Ranges(BTreeMap<usize, usize>);

impl Ranges {
    fn insert(&mut self, b: &Block) {
        let (start, end) = (b.ptr.addr(), b.ptr.addr() + b.layout.size());
        if let Some((&s, &e)) = self.0.range(..end).next_back() {
            assert!(e <= start, "[{start:#x}, {end:#x}) overlaps the live block [{s:#x}, {e:#x})");
        }
        self.0.insert(start, end);
    }

    fn remove(&mut self, b: &Block) {
        assert_eq!(self.0.remove(&b.ptr.addr()), Some(b.ptr.addr() + b.layout.size()));
    }
}

/// The offset of the first of the `len` bytes at `ptr` that is not `fill`, except that the first `head` bytes must be
/// 0xff. The test reads a block only through copies of bytes it wrote (or that `alloc_zeroed` zeroed), never through a
/// reference into the block.
fn mismatch(ptr: *const u8, len: usize, head: usize, fill: u8) -> Option<usize> {
    let mut want = [fill; PAGE];
    want[..head].fill(0xff);
    let mut got = [0u8; PAGE];
    let mut at = 0;
    while at < len {
        let n = (len - at).min(PAGE);
        // SAFETY: `[ptr + at, ptr + at + n)` lies in a live block that only this thread uses, and its bytes are
        // initialized.
        unsafe { std::ptr::copy_nonoverlapping(ptr.add(at), got.as_mut_ptr(), n) };
        if got[..n] != want[..n] {
            return got[..n].iter().zip(&want[..n]).position(|(g, w)| g != w).map(|i| at + i);
        }
        want[..head].fill(fill);
        at += n;
    }
    None
}

/// Writes all of `b`, the first 8 bytes all ones and the rest `b.fill`: a pool that mistakes a live block for a free
/// one then reads no list links from it, and the overlap check reports the mistake instead of a crash.
fn fill(b: &Block) {
    let len = b.layout.size();
    // SAFETY: `b.ptr` is a live block of `len` bytes that only this thread uses.
    unsafe {
        std::ptr::write_bytes(b.ptr, b.fill, len);
        std::ptr::write_bytes(b.ptr, 0xff, len.min(8));
    }
}

/// Checks the first `len` bytes of `b`, all of which `fill` wrote.
fn check_prefix(b: &Block, len: usize, what: &str) {
    let head = len.min(8);
    match mismatch(b.ptr, len, head, b.fill) {
        Some(at) if at < head => panic!("{what}: {:p} lost its first bytes", b.ptr),
        Some(at) => panic!("{what}: {:p} ({} bytes) changed at byte {at}", b.ptr, b.layout.size()),
        None => {}
    }
}

fn check(b: &Block, what: &str) {
    check_prefix(b, b.layout.size(), what);
}

fn alloc(pool: &Pool, rng: &mut Rng, sizes: Sizes) -> Block {
    let layout = draw_layout(rng, sizes);
    let zeroed = rng.below(4) == 0;
    // SAFETY: `layout` has a non-zero size.
    let ptr = unsafe {
        if layout.size() >= PAGE {
            pool.alloc_large(layout, zeroed)
        } else if zeroed {
            std::alloc::GlobalAlloc::alloc_zeroed(&mimalloc_safe::MiMalloc, layout)
        } else {
            std::alloc::GlobalAlloc::alloc(&mimalloc_safe::MiMalloc, layout)
        }
    };
    assert!(!ptr.is_null(), "out of memory for {layout:?}");
    assert_eq!(ptr.addr() % layout.align(), 0, "{layout:?} misaligned at {ptr:p}");
    let b = Block { ptr, layout, fill: 1 + rng.below(250) as u8 };
    if zeroed {
        assert_eq!(
            mismatch(ptr, layout.size(), 0, 0),
            None,
            "alloc_zeroed({layout:?}) at {ptr:p} is not zero"
        );
    }
    b
}

fn free(pool: &Pool, b: &Block) {
    // SAFETY: `b` came from `alloc` or `realloc` with its layout.
    unsafe {
        if b.layout.size() >= PAGE {
            pool.dealloc_large(b.ptr, b.layout);
        } else {
            std::alloc::GlobalAlloc::dealloc(&mimalloc_safe::MiMalloc, b.ptr, b.layout);
        }
    }
}

fn realloc(pool: &Pool, rng: &mut Rng, sizes: Sizes, b: &Block) -> Block {
    let new_size = draw_layout(rng, sizes).size();
    // SAFETY: `b` came from `alloc` or `realloc` with its layout; `new_size` is non-zero and small.
    let ptr = unsafe {
        if (b.layout.size() | new_size) >= PAGE {
            pool.realloc_large(b.ptr, b.layout, new_size)
        } else {
            std::alloc::GlobalAlloc::realloc(&mimalloc_safe::MiMalloc, b.ptr, b.layout, new_size)
        }
    };
    assert!(!ptr.is_null(), "out of memory for {new_size} bytes");
    let layout = Layout::from_size_align(new_size, b.layout.align()).unwrap();
    assert_eq!(ptr.addr() % layout.align(), 0, "{layout:?} misaligned at {ptr:p}");
    let moved = Block { ptr, layout, fill: b.fill };
    // Every byte moved with the block, as far as both sizes cover it.
    check_prefix(&moved, b.layout.size().min(new_size), "realloc");
    moved
}

/// `ops` random operations on `pool` from one thread, checking the ranges in `ranges` (shared by every thread).
fn run(
    pool: &Pool,
    ranges: &Mutex<Ranges>,
    handoff: &Mutex<Vec<Block>>,
    seed: u64,
    ops: usize,
    sizes: Sizes,
) {
    let mut rng = Rng(seed);
    let mut live: Vec<Block> = Vec::new();
    let mut pins: Vec<Block> = Vec::new();
    let cap = match sizes {
        Sizes::OneBucket => 100 + rng.below(200),
        _ => 64 + rng.below(1500),
    };
    for op in 0..ops {
        // Phases: grow toward `cap`, then shrink, so that runs of frees leave many free blocks to reuse.
        let growing = (op / 2000) % 2 == 0;
        let r = rng.below(100);
        if matches!(sizes, Sizes::OneBucket) && rng.below(2) == 0 {
            // A 1-page block that stays live until the end, between the larger ones.
            let b = alloc(pool, &mut rng, Sizes::Pin);
            ranges.lock().unwrap().insert(&b);
            fill(&b);
            pins.push(b);
        } else if live.is_empty() || (live.len() < cap && r < if growing { 60 } else { 25 }) {
            let b = alloc(pool, &mut rng, sizes);
            ranges.lock().unwrap().insert(&b);
            fill(&b);
            live.push(b);
        } else if r < 85 {
            let b = live.swap_remove(rng.below(live.len()));
            // Some blocks are freed by another thread.
            if rng.below(8) == 0 {
                handoff.lock().unwrap().push(b);
            } else {
                release(pool, ranges, &b, "free");
            }
        } else {
            let b = live.swap_remove(rng.below(live.len()));
            check(&b, "realloc");
            ranges.lock().unwrap().remove(&b);
            let b = realloc(pool, &mut rng, sizes, &b);
            ranges.lock().unwrap().insert(&b);
            fill(&b);
            live.push(b);
        }
        if op % 64 == 0 {
            let handed = handoff.lock().unwrap().pop();
            if let Some(b) = handed {
                release(pool, ranges, &b, "free on another thread");
            }
        }
    }
    for b in live.into_iter().chain(pins) {
        release(pool, ranges, &b, "end");
    }
}

/// Checks and frees `b`, which stays in `ranges` until then.
fn release(pool: &Pool, ranges: &Mutex<Ranges>, b: &Block, what: &str) {
    check(b, what);
    ranges.lock().unwrap().remove(b);
    free(pool, b);
}

fn new_pool() -> &'static Pool {
    let pool = Box::leak(Box::new(Pool::new()));
    pool.enable();
    pool
}

#[test]
fn random_sequences_keep_live_blocks_apart() {
    for (seed, sizes) in [
        (1, Sizes::OneBucket),
        (2, Sizes::Mixed),
        (3, Sizes::Narrow),
        (4, Sizes::OneBucket),
        (5, Sizes::Mixed),
        (6, Sizes::Narrow),
    ] {
        let pool = new_pool();
        let ranges = Mutex::new(Ranges::default());
        let handoff = Mutex::new(Vec::new());
        run(pool, &ranges, &handoff, seed, 60_000, sizes);
        for b in handoff.into_inner().unwrap() {
            release(pool, &ranges, &b, "end");
        }
        assert_eq!(
            pool.mem_split().1,
            0,
            "the pool still counts live bytes after every block was freed"
        );
    }
}

#[test]
fn random_sequences_on_eight_threads_keep_live_blocks_apart() {
    for sizes in [Sizes::Narrow, Sizes::Mixed, Sizes::OneBucket] {
        let pool = new_pool();
        let ranges = Mutex::new(Ranges::default());
        let handoff = Mutex::new(Vec::new());
        std::thread::scope(|s| {
            for t in 0..8 {
                let (ranges, handoff) = (&ranges, &handoff);
                s.spawn(move || run(pool, ranges, handoff, 100 + t, 20_000, sizes));
            }
        });
        for b in handoff.into_inner().unwrap() {
            release(pool, &ranges, &b, "end");
        }
        assert_eq!(
            pool.mem_split().1,
            0,
            "the pool still counts live bytes after every block was freed"
        );
    }
}

/// The free top block is larger than the request when the list scan (8 blocks) misses it: what it does not use must
/// stay free, and its last page must not still say that the whole block is free.
#[test]
fn a_larger_free_top_block_keeps_its_remainder() {
    let pool = new_pool();
    let block = |pages: usize| pool.alloc(pages * PAGE, false).unwrap();
    let mut seventeens = Vec::new();
    let mut separators = Vec::new();
    for _ in 0..8 {
        seventeens.push(block(17));
        separators.push(block(1));
    }
    let top = block(19);
    // SAFETY: `top` is a live 19-page block of `pool`, not used again.
    unsafe { pool.dealloc(top, 19 * PAGE) };
    // The eight 17-page blocks go in front of the 19-page one in the 16-19 page bucket.
    for &p in &seventeens {
        // SAFETY: `p` is a live 17-page block of `pool`, not used again.
        unsafe { pool.dealloc(p, 17 * PAGE) };
    }
    let a = block(18);
    let b = block(20);
    let (handed_out, live, resident) = pool.mem_split();
    assert_eq!(live, (18 + 20 + 8) * PAGE, "live bytes");
    assert!(live <= handed_out && resident <= handed_out, "{handed_out} {live} {resident}");
    let mut ranges = Ranges::default();
    for (ptr, pages) in [(a, 18), (b, 20)].into_iter().chain(separators.iter().map(|&p| (p, 1))) {
        ranges.insert(&Block {
            ptr,
            layout: Layout::from_size_align(pages * PAGE, 1).unwrap(),
            fill: 0,
        });
    }
}

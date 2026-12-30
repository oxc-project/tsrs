use std::collections::BTreeMap;

use tsrs_core::reserve::*;

#[test]
fn released_ranges_are_reused_and_coalesced() {
    let mut c = Chunks { next: GRANULE, free: BTreeMap::new(), live: 0, peak: GRANULE };
    let a = c.take(GRANULE, GRANULE).unwrap();
    let b = c.take(3 * GRANULE, GRANULE).unwrap();
    let d = c.take(GRANULE, GRANULE).unwrap();
    assert_eq!((a, b, d), (GRANULE, 2 * GRANULE, 5 * GRANULE));
    c.put(a, GRANULE);
    c.put(b, 3 * GRANULE);
    assert_eq!(c.free.len(), 1);
    assert_eq!(c.take(4 * GRANULE, GRANULE), Some(a));
    c.put(d, GRANULE);
    assert_eq!(c.next, d);
    assert_eq!(c.live, 4 * GRANULE);
    assert_eq!(c.take(RESERVE, GRANULE), None);
}

#[test]
fn aligned_takes_leave_the_skipped_range_free() {
    const A: usize = 32 * GRANULE;
    let mut c = Chunks { next: GRANULE, free: BTreeMap::new(), live: 0, peak: GRANULE };
    let small = c.take(GRANULE, GRANULE).unwrap();
    let big = c.take(A, A).unwrap();
    assert_eq!((small, big), (GRANULE, A));
    // The gap between them serves unaligned takes first, then aligned ones fit only past `big`.
    assert_eq!(
        c.free.iter().map(|(&o, &l)| (o, l)).collect::<Vec<_>>(),
        [(2 * GRANULE, A - 2 * GRANULE)]
    );
    assert_eq!(c.take(3 * GRANULE, GRANULE), Some(2 * GRANULE));
    assert_eq!(c.take(GRANULE, A), Some(2 * A));
    assert_eq!(c.live, 5 * GRANULE + A);
    // Everything back: the free ranges coalesce and `next` returns to the start.
    c.put(big, A);
    c.put(2 * A, GRANULE);
    c.put(2 * GRANULE, 3 * GRANULE);
    c.put(small, GRANULE);
    assert_eq!((c.next, c.live, c.free.len()), (GRANULE, 0, 0));
    // A released range is reused at its first aligned offset, its unaligned head stays free.
    let x = c.take(A, GRANULE).unwrap();
    let y = c.take(GRANULE, GRANULE).unwrap();
    c.put(x, A);
    assert_eq!(c.take(A / 2, A / 2), Some(A / 2));
    assert_eq!(
        c.free.iter().map(|(&o, &l)| (o, l)).collect::<Vec<_>>(),
        [(GRANULE, A / 2 - GRANULE), (A, GRANULE)]
    );
    assert!(y > x);
}

#[test]
fn chunks_are_committed_and_zeroed() {
    let p = alloc_chunk(1, false);
    assert_eq!(p.size(), GRANULE);
    assert!(p.as_ptr().addr() - base().addr() >= GRANULE);
    // SAFETY: fresh, committed.
    unsafe {
        assert_eq!(*p.as_ptr().add(GRANULE - 1), 0);
        p.as_ptr().write(7);
    }
    drop(p);
    let h = alloc_chunk(1, true);
    assert_eq!(h.size(), HUGE_CHUNK);
    assert_eq!((h.as_ptr().addr() - base().addr()) % HUGE_CHUNK, 0);
    // SAFETY: fresh, committed.
    unsafe {
        assert_eq!(*h.as_ptr().add(HUGE_CHUNK - 1), 0);
        h.as_ptr().write(7);
    }
}

#[test]
fn a_worker_returns_the_whole_rounded_chunk() {
    if !crate::isolated::in_child("reserve_test::a_worker_returns_the_whole_rounded_chunk") {
        return;
    }
    let first = alloc_chunk(HUGE_CHUNK + 1, true);
    let start = first.as_ptr().addr();
    assert_eq!(first.size(), 2 * HUGE_CHUNK);
    // Keep the following range live. The replacement fits only if the
    // worker returned all the bytes, including the rounding at the end.
    let next = alloc_chunk(HUGE_CHUNK, true);
    std::thread::spawn(move || drop(first)).join().unwrap();
    let reused = alloc_chunk(2 * HUGE_CHUNK, true);
    assert_eq!(reused.as_ptr().addr(), start);
    assert_eq!(next.as_ptr().addr(), start + reused.size());
}

// Mimalloc can disable huge pages for the entire process before main.
// Change the process policy only in a fresh child.
#[cfg(all(target_os = "linux", not(miri)))]
#[test]
fn arena_startup_respects_the_huge_page_override() {
    use rustix::thread::{disable_transparent_huge_pages, transparent_huge_pages_are_disabled};

    let name = "reserve_test::arena_startup_respects_the_huge_page_override";
    if !crate::isolated::in_child(name) {
        crate::isolated::in_child_with_env(name, &[("MIMALLOC_ALLOW_THP", "0")]);
        return;
    }
    // Older kernels and some sandboxes cannot change this policy.
    if disable_transparent_huge_pages(true).is_err() {
        return;
    }
    assert!(transparent_huge_pages_are_disabled().unwrap());
    tsrs_core::allocator::init_mimalloc();
    assert_eq!(
        transparent_huge_pages_are_disabled().unwrap(),
        std::env::var_os("MIMALLOC_ALLOW_THP").is_some()
    );
}

/// After `advise_huge_slabs` (lint runs), slab-sized chunks are advised for transparent huge pages like large
/// thread-arena chunks: their mapping carries `hg` in /proc/self/smaps.
#[test]
#[cfg(target_os = "linux")]
#[cfg_attr(
    miri,
    ignore = "re-runs itself in a child process and reads /proc, which Miri's isolation forbids"
)]
fn advised_slabs_get_huge_pages() {
    // Kernels without transparent huge pages reject the advice.
    if !std::path::Path::new("/sys/kernel/mm/transparent_hugepage").exists()
        || !crate::isolated::in_child("reserve_test::advised_slabs_get_huge_pages")
    {
        return;
    }
    let before = alloc_chunk(GRANULE, false);
    assert!(!advised_for_huge_pages(before.as_ptr()), "slabs keep 4 KiB pages by default");
    advise_huge_slabs();
    let after = alloc_chunk(GRANULE, false);
    assert!(
        advised_for_huge_pages(after.as_ptr()),
        "slabs are advised for huge pages after advise_huge_slabs"
    );
}

/// A command graph lives until exit. It can request large pages for
/// whole chunks without changing how editor graphs return short-lived slabs.
#[test]
#[cfg(target_os = "linux")]
#[cfg_attr(
    miri,
    ignore = "re-runs itself in a child process and reads /proc, which Miri's isolation forbids"
)]
fn only_large_process_graph_chunks_request_huge_pages() {
    use tsrs_core::arena::GraphArena;
    static COMMAND: GraphArena = GraphArena::new(GRANULE);

    if !std::path::Path::new("/sys/kernel/mm/transparent_hugepage").exists()
        || !crate::isolated::in_child(
            "reserve_test::only_large_process_graph_chunks_request_huge_pages",
        )
    {
        return;
    }
    let input = vec![0x2au8; HUGE_CHUNK + 37];
    let temporary = GraphArena::<()>::new(GRANULE);
    let ordinary = temporary.local().alloc_slice(&input);
    assert!(!advised_for_huge_pages(ordinary.as_ptr().cast_mut()));

    COMMAND.process_lifetime();
    let worker = COMMAND.local();
    let small = worker.alloc_slice(&[1u8, 2]);
    let large = worker.alloc_slice(&input);
    assert!(!advised_for_huge_pages(small.as_ptr().cast_mut()));
    assert!(advised_for_huge_pages(large.as_ptr().cast_mut()));
    assert_eq!(large.as_ptr().addr() % HUGE_CHUNK, 0);
    assert_eq!(worker.allocated_bytes(), GRANULE + 2 * HUGE_CHUNK);
    assert_eq!(large, ordinary);
}

#[cfg(target_os = "linux")]
fn advised_for_huge_pages(p: *mut u8) -> bool {
    let smaps = std::fs::read_to_string("/proc/self/smaps").unwrap();
    let mut inside = false;
    for line in smaps.lines() {
        if let Some((start, end)) =
            line.split_once(' ').and_then(|(range, _)| range.split_once('-'))
            && let (Ok(start), Ok(end)) =
                (usize::from_str_radix(start, 16), usize::from_str_radix(end, 16))
        {
            inside = (start..end).contains(&p.addr());
        } else if inside && let Some(flags) = line.strip_prefix("VmFlags:") {
            return flags.split_whitespace().any(|flag| flag == "hg");
        }
    }
    panic!("no mapping holds {:#x}", p.addr());
}

#[test]
fn invalid_chunk_requests_leave_the_range_unchanged() {
    let mut chunks = Chunks { next: GRANULE, free: BTreeMap::new(), live: 0, peak: GRANULE };
    for (size, align) in [(0, GRANULE), (usize::MAX, GRANULE), (GRANULE, 0), (GRANULE, usize::MAX)]
    {
        assert_eq!(chunks.take(size, align), None);
    }
    assert_eq!((chunks.next, chunks.peak, chunks.live), (GRANULE, GRANULE, 0));
    assert!(chunks.free.is_empty());
}

#[test]
fn a_recycled_prefix_and_fresh_tail_are_both_zero_filled() {
    if !crate::isolated::in_child(
        "reserve_test::a_recycled_prefix_and_fresh_tail_are_both_zero_filled",
    ) {
        return;
    }
    let old = alloc_chunk(2 * GRANULE, false);
    let start = old.as_ptr().addr();
    // SAFETY: the test exclusively owns each committed chunk until its release.
    unsafe {
        old.as_ptr().write_bytes(0x5a, 2 * GRANULE);
        drop(old);
        let next = alloc_chunk(3 * GRANULE, false);
        assert_eq!(next.as_ptr().addr(), start);
        assert!(std::slice::from_raw_parts(next.as_ptr(), next.size()).iter().all(|&b| b == 0));
    }
}

#[test]
fn graph_slice_spans_two_released_chunks() {
    use tsrs_core::arena::RecordArena;
    const CHUNK: usize = 2 << 20;

    if !crate::isolated::in_child_with_env(
        "reserve_test::graph_slice_spans_two_released_chunks",
        &[("TSRS_ARENA_POISON", "0")],
    ) {
        return;
    }
    // These requests exceed the slab cache. Keep a third chunk live so
    // the first two must coalesce inside the reservation.
    let first = RecordArena::<u64>::new(CHUNK);
    let second = RecordArena::<u64>::new(CHUNK);
    let third = RecordArena::<u64>::new(CHUNK);
    let start = first.alloc(1).addr();
    assert_eq!(second.alloc(2).addr(), start + CHUNK);
    let sentinel = third.alloc(3);
    assert_eq!(sentinel.addr(), start + 2 * CHUNK);
    drop(first);
    drop(second);
    let joined = RecordArena::<()>::new(2 * CHUNK);
    let mut input = vec![0u8; 2 * CHUNK];
    input[CHUNK - 1] = 42;
    input[CHUNK] = 98;
    let copy = joined.alloc_slice(&input);
    assert_eq!(copy.as_ptr().addr(), start);
    assert_eq!(copy, input);
    assert_eq!(*sentinel, 3);
}

#[test]
fn first_handle_uses_the_reserved_mapping() {
    if !crate::isolated::in_child("reserve_test::first_handle_uses_the_reserved_mapping") {
        return;
    }

    let base_address = base().addr();
    let arena = tsrs_core::arena::RecordArena::<()>::new(4096);
    let value = arena.alloc_copy([11_u64, 22]);
    assert_eq!(base().addr(), base_address);
    assert!(value.to_bits() >= GRANULE);
    assert_eq!(base_address + value.to_bits(), value.addr());
    let field = &value.into_ref()[1];
    assert_eq!(*field, 22);
}

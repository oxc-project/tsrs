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
    // SAFETY: fresh, committed.
    unsafe {
        assert_eq!(*p.add(GRANULE - 1), 0);
        p.write(7);
        release_chunk(p, 1);
    }
    assert!(p.addr() - base().addr() >= GRANULE);
    let h = alloc_chunk(HUGE_CHUNK, true);
    assert_eq!((h.addr() - base().addr()) % HUGE_CHUNK, 0);
    // SAFETY: fresh, committed.
    unsafe {
        assert_eq!(*h.add(HUGE_CHUNK - 1), 0);
        h.write(7);
    }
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
    assert!(!advised_for_huge_pages(before), "slabs keep 4 KiB pages by default");
    advise_huge_slabs();
    let after = alloc_chunk(GRANULE, false);
    assert!(
        advised_for_huge_pages(after),
        "slabs are advised for huge pages after advise_huge_slabs"
    );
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
    let start = old.addr();
    // SAFETY: the test exclusively owns each committed chunk until its release.
    unsafe {
        old.write_bytes(0x5a, 2 * GRANULE);
        release_chunk(old, 2 * GRANULE);
        let next = alloc_chunk(3 * GRANULE, false);
        assert_eq!(next.addr(), start);
        assert!(std::slice::from_raw_parts(next, 3 * GRANULE).iter().all(|&b| b == 0));
        release_chunk(next, 3 * GRANULE);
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

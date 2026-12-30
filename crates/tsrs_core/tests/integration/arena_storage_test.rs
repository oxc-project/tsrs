use tsrs_core::arena::{GraphArena, Region};

#[test]
fn a_region_can_resume_after_a_sibling_claims_the_tail() {
    let first = Region::new(4096);
    let a = first.allocator().alloc(7u32);
    let second = Region::new(4096);
    let b = second.allocator().alloc(8u32);
    let c = first.allocator().alloc(9u32);
    for (r, value) in [(&first, a), (&second, b), (&first, c)] {
        assert!(Region::containing(value.addr()).unwrap().ptr_eq(r));
    }
    assert_eq!((*a, *b, *c), (7, 8, 9));
}

#[test]
fn a_large_chunk_accepts_many_small_writes_before_growing() {
    let region = Region::new(1 << 20);
    let writer = region.allocator();
    let a = writer.alloc(12_u64);
    for i in 0..1024 {
        let b = writer.alloc(i);
        assert_eq!(*b, i);
    }
    assert_eq!(region.chunks().len(), 1);
    assert_eq!(*a, 12);
}

#[test]
fn a_graph_can_span_multiple_worker_chunks_with_aligned_values() {
    #[repr(align(128))]
    #[derive(Clone, Copy)]
    struct Aligned(u32);

    let graph = GraphArena::<()>::new(4096);
    let worker = graph.local();
    let first = worker.alloc_slice(&[1_u8; 4095]);
    let mut values = Vec::new();
    for i in 0..128 {
        values.push(worker.alloc_copy(Aligned(i)));
    }
    let bytes = worker.alloc_slice(&vec![4_u8; 128 << 10]);
    assert!(worker.contains(first.as_ptr().addr()));
    assert!(worker.contains(bytes.as_ptr().addr() + bytes.len() - 1));
    assert!(first.iter().all(|&x| x == 1));
    for (i, value) in (0u32..).zip(values) {
        assert_eq!(value.0, i);
        assert_eq!(value.addr() % 128, 0);
        assert!(worker.contains(value.addr()));
    }
}

#[test]
fn a_worker_can_return_a_region_with_live_borrows_and_resume_on_another_thread() {
    let region = Region::new(4096);
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| region.allocator().alloc(1u64)).join().unwrap();
        let b = scope.spawn(|| region.allocator().alloc(2u64)).join().unwrap();
        (a, b)
    });
    let c = region.allocator().alloc(3u64);
    assert_eq!((*a, *b, *c), (1, 2, 3));
    for value in [a, b, c] {
        assert!(Region::containing(value.addr()).unwrap().ptr_eq(&region));
    }
}

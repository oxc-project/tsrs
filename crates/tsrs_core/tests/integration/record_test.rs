use std::sync::Arc;

use tsrs_core::arena::{GraphArena, RecordArena, RecordBatch, RecordOwner, Records};
use tsrs_core::ptr::record::{Attached, Joined};
use tsrs_core::{P, SharedCell};

#[repr(align(64))]
struct Aligned<'a>(&'a str);

#[test]
fn joined_records_keep_padded_and_empty_payloads_with_their_headers() {
    let source = String::from("source");
    let owner = RecordOwner::<(Records<_>, Records<_>)>::new(4096);
    let (padded, empty) = owner.writer().split();
    let (header, data) = Joined::allocate(&padded, Aligned(&source), |p| p);
    let (other, unit) = Joined::allocate(&empty, (), |p| p);
    assert!(std::ptr::eq(*header, data));
    assert_eq!(data.0, source);
    assert_eq!(std::ptr::from_ref(data).addr() % 64, 0);
    assert!(std::ptr::eq(*other, unit));
}

#[test]
fn payload_handle_borrows_the_published_block() {
    let text = String::from("original");
    let graph = GraphArena::new(4096);
    let (header, payload) =
        Joined::allocate_with_handle(&graph.writer(), Aligned(&text), |value| value);
    assert_eq!(payload.0, text);
    assert!(std::ptr::eq(*header, payload.into_ref()));
    assert_eq!(payload.addr() % 64, 0);
    assert_ne!(header.addr(), payload.addr());
}

#[test]
fn joined_records_borrow_their_final_payload_and_drop_even_after_a_panic() {
    let shared = Arc::new(23);
    {
        type Bound<'a> = Joined<&'a usize, Arc<usize>>;
        let graph = GraphArena::<Bound<'_>>::new(4096);
        let (header, payload) =
            Bound::allocate(&graph.writer(), Arc::clone(&shared), |slot| slot.as_ref());
        assert!(std::ptr::eq(*header, payload.as_ref()));
        let fail = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ =
                Bound::allocate(&graph.writer(), Arc::clone(&shared), |_| panic!("header failed"));
        }));
        assert!(fail.is_err());
        assert_eq!(Arc::strong_count(&shared), 3);
        assert_eq!(**header, 23);
    }
    assert_eq!(Arc::strong_count(&shared), 1);
}

#[test]
fn joined_batch_keeps_direct_borrows_across_growth() {
    type Bound<'a> = Joined<&'a u64, u64>;
    let graph = GraphArena::<Bound<'_>>::new(4096);
    let batch = RecordBatch::default();
    let pairs = (0..4096)
        .map(|n| Bound::allocate_batch(&batch, || graph.writer(), n, |value| value))
        .collect::<Vec<_>>();
    for (index, (header, payload)) in pairs.into_iter().enumerate() {
        assert!(std::ptr::eq(*header, payload));
        assert_eq!(**header, index as u64);
    }
}

#[test]
fn joined_payload_crosses_workers_and_drops_once() {
    let data = Arc::<str>::from("retained");
    {
        let graph = GraphArena::new(4096);
        let (header, payload) = std::thread::scope(|scope| {
            scope
                .spawn(|| Joined::allocate(&graph.writer(), Arc::clone(&data), |slot| slot))
                .join()
                .unwrap()
        });
        assert!(std::ptr::eq(*header, payload));
        assert_eq!(Arc::strong_count(&data), 2);
    }
    assert_eq!(Arc::strong_count(&data), 1);
}

#[test]
fn records_inside_large_slabs_keep_their_payload_across_threads_and_reuse() {
    for name in ["first", "second", "third"] {
        const SIZE: usize = (1 << 20) + 4096;
        let owner = RecordArena::<()>::new(SIZE);
        let (first, _) = Joined::allocate_local(&owner, Aligned("prefix"), |p| p);
        owner.alloc_slice(&vec![0_u8; SIZE - 512]);
        let (last, _) = Joined::allocate_local(&owner, Aligned(name), |p| p);
        std::thread::scope(|scope| {
            let reader = scope.spawn(|| {
                assert_eq!(first.0, "prefix");
                assert_eq!(last.0, name);
            });
            {
                let other = RecordArena::<()>::new(1 << 20);
                let (another, _) = Joined::allocate_local(&other, Aligned("other"), |p| p);
                assert_eq!(another.0, "other");
            }
            reader.join().unwrap();
        });
        assert_eq!(last.0, name);
    }
}

#[test]
fn batched_payloads_keep_padding_and_borrows_across_refills() {
    let text = String::from("shared record");
    let graph = GraphArena::new(4096);
    let batch = RecordBatch::default();
    let mut records = Vec::new();
    for n in 0..65_u32 {
        let (header, _) =
            Joined::allocate_batch(&batch, || graph.writer(), Aligned(&text), |p| (n, p));
        records.push(header);
    }
    drop(batch);
    for (n, record) in (0_u32..).zip(records) {
        let (index, value) = *record;
        assert_eq!(index, n);
        assert_eq!(std::ptr::from_ref(value).addr() % 64, 0);
        assert!(std::ptr::eq(value.0, text.as_str()));
    }
}

#[test]
fn attached_header_retains_identity_after_publication() {
    struct Header<'a>(SharedCell<Option<P<'a, Attached<Header<'a>, u64>>>>);
    let graph = &GraphArena::<()>::new(4096);
    let record = P::new(graph, Attached { header: Header(SharedCell::new(None)), data: 9 });
    let header = record.header();
    assert_eq!(header.addr(), record.addr());
    header.0.set(Some(record));
    std::thread::scope(|scope| {
        scope.spawn(move || {
            let source = header.0.get().unwrap();
            assert_eq!(source.header(), header);
            assert_eq!(source.data, 9);
        });
    });
}

#[test]
fn attached_header_borrows_only_its_own_payload() {
    let text = String::from("borrowed");
    let graph = GraphArena::new(4096);
    let data = Arc::new(text.as_str());
    {
        let batch = RecordBatch::default();
        let first = batch
            .alloc(Attached { header: SharedCell::new(5_u64), data: Arc::clone(&data) }, || {
                graph.writer()
            });
        let second = batch
            .alloc(Attached { header: SharedCell::new(5_u64), data: Arc::clone(&data) }, || {
                graph.writer()
            });
        let header = first.header();
        assert_ne!(header, second.header());
        header.set(7);
        assert_eq!(first.header.get(), 7);
        assert_eq!(second.header.get(), 5);
        assert!(Arc::ptr_eq(&data, &second.data));
        assert_eq!(Arc::strong_count(&data), 3);
    }
    drop(graph);
    assert_eq!(Arc::strong_count(&data), 1);
}

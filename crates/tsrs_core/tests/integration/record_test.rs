use std::sync::Arc;

use tsrs_core::arena::{GraphArena, RecordArena};
use tsrs_core::ptr::record::{Block, Family, Leaf, Link, Parent, Path};
use tsrs_core::ptr::{PointerPair, TaggedLink};

struct Payloads<'a>(std::marker::PhantomData<&'a ()>);

#[repr(align(64))]
struct Aligned<'a>(&'a str);

impl<'a> Family for Payloads<'a> {
    type Slots = TestFields<'a>;
    type Tree = (Leaf<Aligned<'a>>, (Leaf<Arc<str>>, Leaf<()>));
}

use tsrs_core::ptr::record::{Field, Project, Publish};
enum TestFields<'a> {
    Aligned(Field<'a, Aligned<'a>>),
    Shared(Field<'a, Arc<str>>),
    Empty(Field<'a, ()>),
}

macro_rules! test_field {
    ($family:ident, $slots:ident, $variant:ident, $data:ty) => {
        impl<'a, L> Project<$family<'a>, L> for $data {
            fn slots() -> $slots<'a> {
                $slots::$variant(Field::default())
            }
            fn project<'s>(fields: &'s $slots<'a>, _: &'s L) -> Option<&'s Self> {
                if let $slots::$variant(field) = fields { field.get() } else { None }
            }
        }
        impl<'a, L> Publish<'a, $family<'a>, L> for $data {
            fn publish(&'a self, fields: &$slots<'a>, _: &L) {
                let $slots::$variant(field) = fields else { unreachable!() };
                field.publish(self);
            }
        }
    };
}
test_field!(Payloads, TestFields, Aligned, Aligned<'a>);
test_field!(Payloads, TestFields, Shared, Arc<str>);
test_field!(Payloads, TestFields, Empty, ());

type Header<'a> = Parent<'a, u64, u16>;
type OwnedBlock<'a> = Block<Payloads<'a>, u32, Header<'a>, Arc<str>>;

#[test]
fn typed_block_keeps_padded_and_empty_payloads_with_their_headers() {
    let source = String::from("source");
    let owner = tsrs_core::arena::RecordOwner::<(
        tsrs_core::arena::Records<_>,
        tsrs_core::arena::Records<_>,
    )>::new(4096);
    let (padded, empty) = owner.writer().split();
    let (left, right) = Path::<Payloads<'_>, _>::root().split();
    let record = left.pack(7, Header::new(9, 0, 0), Aligned(&source)).allocate(&padded);
    let empty = right.split().1.pack(3, Header::new(8, 0, 192), ()).allocate(&empty);
    let parent = owner.alloc_copy(73_u64);
    record.label().set_parent(Some(parent));
    record.label().mark(1);
    assert_eq!(record.label().markers(), 1);
    assert_eq!(record.label().kind(), 9);
    assert_eq!(record.label().parent(), Some(parent));
    assert_eq!(*record.fields(), 7);
    assert_eq!(record.tag(), 0);
    assert_eq!(record.label().variant(), 0);
    assert_eq!(record.handle(|header| header).addr(), std::ptr::from_ref(record).addr());
    assert!(empty.try_payload(left).is_none());
    assert_eq!(empty.tag(), 192);
    let (left, right) = Path::<Payloads<'_>, _>::root().split();
    let data = record.payload(left);
    assert_eq!(data.0, source);
    assert_eq!(std::ptr::from_ref(data).addr() % 64, 0);
    let _: &() = empty.payload(right.split().1);
}

#[test]
fn joined_records_borrow_their_final_payload_and_drop_even_after_a_panic() {
    use tsrs_core::ptr::record::Joined;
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
    use tsrs_core::ptr::record::Joined;
    type Bound<'a> = Joined<&'a u64, u64>;
    let graph = GraphArena::<Bound<'_>>::new(4096);
    let batch = tsrs_core::arena::RecordBatch::default();
    let pairs = (0..4096)
        .map(|n| Bound::allocate_batch(&batch, || graph.writer(), n, |value| value))
        .collect::<Vec<_>>();
    for (index, (header, payload)) in pairs.into_iter().enumerate() {
        assert!(std::ptr::eq(*header, payload));
        assert_eq!(**header, index as u64);
    }
}

#[test]
fn typed_block_keeps_the_payload_live_on_other_workers_and_drops_it_once() {
    let data = Arc::<str>::from("retained");
    {
        let graph = GraphArena::<OwnedBlock<'_>>::new(4096);
        let (header, payload) = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let path = Path::<Payloads<'_>, _>::root().split().1.split().0;
                    path.pack(42, Header::new(1, 0, 128), Arc::clone(&data))
                        .allocate_pair(&graph.writer())
                })
                .join()
                .unwrap()
        });
        let path = Path::<Payloads<'_>, _>::root().split().1.split().0;
        assert!(std::ptr::eq(header.payload(path), payload));
        assert_eq!(header.tag(), 128);
        assert_eq!(Arc::strong_count(&data), 2);
    }
    assert_eq!(Arc::strong_count(&data), 1);
}

#[test]
#[should_panic(expected = "record variant")]
fn typed_block_rejects_a_wrong_payload_even_on_the_same_branch() {
    let owner = RecordArena::new(4096);
    let (wrong, right) = Path::<Payloads<'_>, _>::root().split().1.split();
    let record = right.pack(7, Header::new(9, 0, 192), ()).allocate(&owner.writer());
    let _ = record.payload(wrong);
}

#[test]
#[should_panic(expected = "record variant")]
fn changing_link_flags_cannot_change_the_payload_type() {
    let owner = RecordArena::new(4096);
    let path = Path::<Payloads<'_>, _>::root().split().0;
    let link = Link::<u64, u64, 1>::new(TaggedLink::new(0, PointerPair::Direct(None)));
    let record = path.pack(7, link, Aligned("data")).allocate(&owner.writer());
    let parent = owner.alloc_copy(17_u64);
    record.label().publish(TaggedLink::new(2, PointerPair::Indirect(parent)));
    assert_eq!(record.label().snapshot().indirect(), Some(parent));
    record.label().publish(TaggedLink::new(1 << 31, PointerPair::Direct(None)));
}

#[test]
#[should_panic(expected = "wrong record variant")]
fn mismatched_typed_label_cannot_publish_a_block() {
    let path = Path::<Payloads<'_>, _>::root().split().0;
    let _ = path.pack(7, Header::new(9, 0, 128), Aligned("hello"));
}

#[test]
#[should_panic(expected = "addr_eq")]
fn a_nontransparent_projection_cannot_supply_a_handle() {
    let owner = RecordArena::new(4096);
    let path = Path::<Payloads<'_>, _>::root().split().0;
    let record = path.pack(7, Header::new(1, 0, 0), Aligned("hello")).allocate(&owner.writer());
    let _ = record.handle(|header| header.fields());
}

#[test]
fn payload_handle_borrows_the_published_block() {
    let owner = RecordArena::new(4096);
    let text = String::from("visible");
    let path = Path::<Payloads<'_>, _>::root().split().0;
    let (record, payload) =
        path.pack(7, Header::new(1, 0, 0), Aligned(&text)).allocate_with_handle(&owner.writer());
    std::thread::scope(|scope| {
        scope.spawn(move || {
            assert_eq!(payload.0, "visible");
            assert!(std::ptr::eq(record.payload(path), payload.into_ref()));
        });
    });
}

struct Dense<'a>(std::marker::PhantomData<&'a ()>);
enum DenseFields<'a> {
    A(Field<'a, u32>),
    B(Field<'a, u16>),
    C(Field<'a, u8>),
    D(Field<'a, bool>),
}
test_field!(Dense, DenseFields, A, u32);
test_field!(Dense, DenseFields, B, u16);
test_field!(Dense, DenseFields, C, u8);
test_field!(Dense, DenseFields, D, bool);

impl<'a> Family for Dense<'a> {
    type Slots = DenseFields<'a>;
    const BITS: u8 = 2;
    type Tree = ((Leaf<u32>, Leaf<u16>), (Leaf<u8>, Leaf<bool>));
}

#[test]
fn dense_choices_project_only_the_matching_payload() {
    use tsrs_core::ptr::record::Choice;

    let owner = RecordArena::new(4096);
    let (left, right) = Path::<Dense, _>::root().split();
    let (a, b) = left.split();
    let (c, d) = right.split();
    assert_eq!([a.index(), b.index(), c.index(), d.index()], [0, 1, 2, 3]);
    let label = Choice { kind: c.index(), flag: true, attributes: () };
    let record = c.pack(7, label, 42u8).allocate_local(&owner);
    assert_eq!(*record.payload(c), 42);
    assert!(record.label().flag);
    assert!(record.try_payload(d).is_none());
    assert!(record.try_payload(a).is_none());
}

#[test]
#[should_panic(expected = "self.depth < 8")]
fn too_few_bits_cannot_alias_two_record_types() {
    struct Narrow;
    impl Family for Narrow {
        type Slots = ();
        const BITS: u8 = 1;
        type Tree = (Leaf<u8>, (Leaf<u16>, Leaf<u32>));
    }
    let _ = Path::<Narrow, _>::root().split().1.split();
}

#[test]
fn records_inside_large_slabs_keep_their_payload_across_threads_and_reuse() {
    for name in ["first", "second", "third"] {
        const SIZE: usize = (1 << 20) + 4096;
        let path = Path::<Payloads<'_>, _>::root().split().0;
        let owner = RecordArena::new(SIZE);
        let first = path.pack(1, Header::new(9, 0, 0), Aligned("prefix")).allocate(&owner.writer());
        // Cross multiple lookup spans while staying within a single slab.
        owner.alloc_slice(&vec![0_u8; SIZE - 512]);
        let last = path.pack(2, Header::new(9, 0, 0), Aligned(name)).allocate(&owner.writer());
        std::thread::scope(|scope| {
            let reader = scope.spawn(|| {
                assert_eq!(first.payload(path).0, "prefix");
                assert_eq!(last.payload(path).0, name);
            });
            {
                let other = RecordArena::new(1 << 20);
                let path = Path::<Payloads<'_>, _>::root().split().0;
                let another =
                    path.pack(3, Header::new(9, 0, 0), Aligned("other")).allocate(&other.writer());
                assert_eq!(another.payload(path).0, "other");
            }
            reader.join().unwrap();
        });
        assert_eq!(last.payload(path).0, name);
    }
}

#[test]
fn batched_payloads_keep_padding_and_borrows_across_refills() {
    let text = String::from("shared record");
    let graph = GraphArena::new(4096);
    let batch = tsrs_core::arena::RecordBatch::default();
    let path = Path::<Payloads<'_>, _>::root().split().0;
    let mut records = Vec::new();
    for n in 0..65_u32 {
        let record = path
            .pack(n, Header::new(9, 0, 0), Aligned(&text))
            .allocate_batch(&batch, || graph.writer());
        records.push(record.handle(|header| header));
    }
    let mark = graph.local().alloc_copy(99_u64);
    records[0].label().set_parent(Some(mark));
    for (n, record) in (0_u32..).zip(&records) {
        assert_eq!(*record.fields(), n);
        let value = record.payload(path);
        assert_eq!(std::ptr::from_ref(value).addr() % 64, 0);
        assert!(std::ptr::eq(value.0, text.as_str()));
    }
    assert_eq!(records[0].label().parent(), Some(mark));
    assert!(records[1].label().parent().is_none());
}

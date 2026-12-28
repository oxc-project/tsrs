use std::sync::Arc;

use tsrs_core::arena::{GraphArena, RecordArena};
use tsrs_core::ptr::record::{Block, Family, Leaf, Link, Parent, Path};
use tsrs_core::ptr::{PointerPair, TaggedLink};

struct Payloads<'a>(std::marker::PhantomData<&'a ()>);

#[repr(align(64))]
struct Aligned<'a>(&'a str);

impl<'a> Family for Payloads<'a> {
    type Tree = (Leaf<Aligned<'a>>, (Leaf<Arc<String>>, Leaf<()>));
}

type Header<'a> = Parent<'a, u64, u16>;
type OwnedBlock<'a> = Block<Payloads<'a>, u32, Header<'a>, Arc<String>>;

#[test]
fn typed_block_keeps_padded_and_empty_payloads_with_their_headers() {
    let owner = RecordArena::new(4096);
    let source = String::from("source");
    let (left, right) = Path::<Payloads<'_>, _>::root().split();
    let record = left.pack(7, Header::new(9, 9, 0), Aligned(&source)).allocate_local(&owner);
    let empty = right.split().1.pack(3, Header::new(8, 8, 0), ()).allocate_local(&owner);
    let parent = owner.alloc_copy(73_u64);
    record.label().set_parent(Some(parent));
    record.label().mark(1);
    assert_eq!(record.label().markers(), 1);
    assert_eq!(record.label().kind(|code| code), 9);
    assert_eq!(record.label().parent(), Some(parent));
    assert_eq!(*record.fields(), 7);
    assert_eq!(record.tag(), 0);
    assert_eq!(record.handle(record).addr(), std::ptr::from_ref(record).addr());
    assert!(empty.try_payload(left).is_none());
    assert_eq!(empty.tag(), 192);
    let (left, right) = Path::<Payloads<'_>, _>::root().split();
    let data = record.payload(left);
    assert_eq!(data.0, source);
    assert_eq!(std::ptr::from_ref(data).addr() % 64, 0);
    let _: &() = empty.payload(right.split().1);
}

#[test]
fn typed_block_keeps_the_payload_live_on_other_workers_and_drops_it_once() {
    let data = Arc::new(String::from("retained"));
    {
        let graph = GraphArena::<OwnedBlock<'_>>::new(4096);
        let (header, payload) = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let path = Path::<Payloads<'_>, _>::root().split().1.split().0;
                    path.pack(42, Header::new(1, 1, 0), Arc::clone(&data))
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
    let record = right.pack(7, Header::new(9, 9, 0), ()).allocate_local(&owner);
    let _ = record.payload(wrong);
}

#[test]
#[should_panic(expected = "record variant")]
fn changing_link_flags_cannot_change_the_payload_type() {
    let owner = RecordArena::new(4096);
    let path = Path::<Payloads<'_>, _>::root().split().0;
    let link = Link::<u64, u64, 1>::new(TaggedLink::new(0, PointerPair::Direct(None)));
    let record = path.pack(7, link, Aligned("data")).allocate_local(&owner);
    let parent = owner.alloc_copy(17_u64);
    record.label().publish(TaggedLink::new(2, PointerPair::Indirect(parent)));
    assert_eq!(record.label().snapshot().indirect(), Some(parent));
    record.label().publish(TaggedLink::new(1 << 31, PointerPair::Direct(None)));
}

#[test]
#[should_panic(expected = "addr_eq")]
fn another_record_cannot_supply_a_transparent_view() {
    let owner = RecordArena::new(4096);
    let path = Path::<Payloads<'_>, _>::root().split().0;
    let record = path.pack(7, Header::new(9, 9, 0), Aligned("hello")).allocate_local(&owner);
    let other = path.pack(8, Header::new(1, 1, 0), Aligned("world")).allocate_local(&owner);
    let _ = record.handle(other);
}

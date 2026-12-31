use tsrs_core::SharedCell as Cell;
use tsrs_core::ptr::*;

struct Thing<'db> {
    n: Cell<i32>,
    next: Cell<Option<P<'db, Thing<'db>>>>,
}

#[test]
fn pointer_choice_preserves_the_empty_variant_and_the_borrow() {
    use PointerChoice::{First, Second};
    let db = &tsrs_core::arena::GraphArena::<()>::new(4096);
    let first = P::new(db, 3_u32);
    let second = P::new(db, 7_u64);
    let slot = Cell::new(PointerChoice::default());
    assert_eq!(size_of_val(&slot), size_of::<usize>());
    assert!(matches!(slot.replace(Second(None)), First(None)));
    assert!(matches!(slot.replace(Second(Some(second))), Second(None)));
    assert!(matches!(slot.replace(First(Some(first))), Second(Some(p)) if p == second));
    assert!(matches!(slot.get(), First(Some(p)) if p == first));
    slot.set(First(None));
    assert!(matches!(slot.get(), First(None)));
}

#[test]
fn identity_and_mutation() {
    let db = &tsrs_core::arena::GraphArena::<()>::new(4096);

    let a = P::new(db, Thing { n: Cell::new(1), next: Cell::new(None) });
    let b = P::new(db, Thing { n: Cell::new(1), next: Cell::new(None) });
    assert_ne!(a, b);
    assert_eq!(a, a);
    a.next.set(Some(b));
    b.next.set(Some(a));
    a.next.get().unwrap().n.set(5);
    assert_eq!(b.n.get(), 5);
    assert_eq!(std::mem::size_of::<Option<P<Thing>>>(), std::mem::size_of::<usize>());
}

#[test]
fn field_borrow_survives_replacing_the_published_handle() {
    let db = &tsrs_core::arena::GraphArena::<()>::new(4096);
    let first = P::new(db, [37u32, 41]);
    let slot = Cell::new(Some(first));
    let field = &slot.get().unwrap().into_ref()[1];
    slot.set(Some(P::new(db, [43, 47])));
    assert!(std::ptr::eq(field, &raw const first[1]));
    assert_eq!(*field, 41);
    assert_eq!(slot.get().unwrap()[1], 47);
}

#[test]
fn pointer_pair_keeps_both_referents_through_publication() {
    type Pair<'a> = PointerPair<'a, u16, u64>;
    let db = &tsrs_core::arena::GraphArena::<()>::new(4096);

    let direct = P::new(db, 71u16);
    let indirect = P::new(db, 89u64);
    let cell = Cell::<Pair>::default();
    assert_eq!(std::mem::size_of_val(&cell), std::mem::size_of::<usize>());
    assert!(matches!(cell.get(), Pair::Direct(None)));
    cell.set(Pair::Direct(Some(direct)));
    let Pair::Direct(Some(first)) = cell.replace(Pair::Indirect(indirect)) else {
        panic!("lost direct pointer");
    };
    assert_eq!(first, direct);
    assert_eq!(*first, 71);
    let Pair::Indirect(second) = cell.take() else {
        panic!("lost indirect pointer");
    };
    assert_eq!(second, indirect);
    assert_eq!(*second, 89);
    assert!(matches!(cell.get(), Pair::Direct(None)));
}

#[test]
fn slices_and_strings() {
    let db = &tsrs_core::arena::GraphArena::<()>::new(4096);

    let s = alloc_slice(db, &[1, 2, 3]);
    assert_eq!(s, &[1, 2, 3]);
    let strings = tsrs_core::arena::RecordArena::new(4096);
    let v = strings.alloc_vec(vec![String::from("a"), String::from("b")]);
    assert_eq!(v.len(), 2);
    assert_eq!(alloc_str(db, "hello"), "hello");
}

#[test]
fn option_slice_cell() {
    let db = &tsrs_core::arena::GraphArena::<()>::new(4096);

    let c: OptionSliceCell<i32> = OptionSliceCell::default();
    assert_eq!(c.get(), None);
    c.set(Some(&[]));
    assert_eq!(c.get(), Some(&[][..]));
    c.set(Some(alloc_slice(db, &[1, 2])));
    assert_eq!(c.get(), Some(&[1, 2][..]));
}

#[test]
fn thin_slices_keep_identity() {
    let db = &tsrs_core::arena::GraphArena::<()>::new(4096);

    for len in
        [0usize, 1, 3, u16::MAX as usize - 1, u16::MAX as usize, u16::MAX as usize + 1, 200_000]
    {
        let elements = (0..len as u32).collect::<Vec<_>>();
        let s = elements.as_slice();
        let c = ThinSliceCell::new(db, s);
        assert!(std::ptr::eq(c.get(), s), "len {len}");
        let o: OptionThinSliceCell<u32> = OptionThinSliceCell::default();
        o.set(db, Some(s));
        assert!(std::ptr::eq(o.get().unwrap(), s), "len {len}");
        o.set(db, None);
        assert_eq!(o.get(), None);
    }
    let empty: &'static [u64] = &[];
    assert!(std::ptr::eq(ThinSliceCell::new(db, empty).get(), empty));
}

#[test]
fn packed_str() {
    let db = &tsrs_core::arena::GraphArena::<()>::new(4096);

    let short: &'static str = "identifier";
    assert!(std::ptr::eq(PackedStr::new(db, short).as_str(), short));
    assert_eq!(PackedStr::new(db, "").as_str(), "");
    let input = "x".repeat(u16::MAX as usize + 3);
    let long = input.as_str();
    assert!(std::ptr::eq(PackedStr::new(db, long).as_str(), long));
    let unicode = "é".repeat(u16::MAX as usize / 2) + "x";
    let exact = unicode.as_str();
    assert!(std::ptr::eq(PackedStr::new(db, exact).as_str(), exact));

    let cell = Cell::new(PackedStr::new(db, short));
    assert!(std::ptr::eq(cell.replace(PackedStr::new(db, long)).as_str(), short));
    assert!(std::ptr::eq(cell.get().as_str(), long));
    cell.set(PackedStr::new(db, exact));
    assert!(std::ptr::eq(cell.get().as_str(), exact));
}

#[test]
fn borrowed_descriptors_preserve_input_and_share_the_owner() {
    use tsrs_core::arena::RecordArena;

    let records = RecordArena::<()>::new(4096);
    let s = "a".repeat(1 << 16);
    let items = vec![17u32; 1 << 16];
    let text = Cell::new(PackedText::new_in(&records, &s[..1]));
    let slice = Cell::new(Some(PackedSlice::new_in(&records, &items[..1])));
    assert_eq!(size_of::<PackedText<'_>>(), 8);
    assert_eq!(size_of::<PackedSlice<'_, u32>>(), 8);
    // Both the optional descriptor and its published cell fit in one word.
    #[cfg(target_pointer_width = "64")]
    {
        assert_eq!(std::mem::size_of_val(&slice), 8);
        assert_eq!(size_of::<Option<PackedSlice<'_, u32>>>(), 8);
    }
    #[cfg(target_pointer_width = "32")]
    assert_eq!(size_of::<Option<PackedSlice<'_, u32>>>(), 8);

    for len in [0, 1, 65534, 65535, 65536] {
        let prefix = &s[..len];
        let elements = &items[..len];
        text.set(PackedText::new_in(&records, prefix));
        slice.set(Some(PackedSlice::new_in(&records, elements)));
        let _growth = records.alloc_slice(&[0u8; 8192]);
        let stored = slice.replace(None).unwrap();
        assert!(std::ptr::eq(text.get().as_str(), prefix));
        assert!(std::ptr::eq(stored.get(), elements));
        #[cfg(target_pointer_width = "64")]
        assert_eq!(stored.is_long(), len == 65536);
    }
    std::thread::scope(|scope| {
        scope.spawn(|| assert!(std::ptr::eq(text.get().as_str(), s.as_str())));
    });
}

#[test]
fn byte_slices_and_strings_preserve_an_odd_address() {
    let input = "a".repeat((1 << 16) + 1);
    let offset = usize::from(input.as_ptr().addr().is_multiple_of(2));
    let db = &tsrs_core::arena::GraphArena::<()>::new(4096);
    let bytes = Cell::new(None);
    for len in [0, 1, 65534, 65535, 65536] {
        let source = &input[offset..][..len];
        assert_eq!(source.as_ptr().addr() & 1, 1);
        let text = PackedText::new(db, source);
        bytes.set(Some(ThinSlice::new(db, source.as_bytes())));
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let value = bytes.replace(None).unwrap();
                assert!(std::ptr::eq(text.as_str(), source));
                assert!(std::ptr::eq(value.get(), source.as_bytes()));
                #[cfg(target_pointer_width = "64")]
                assert_eq!(value.is_long(), len >= 65535 || source.as_ptr().addr() >> 48 != 0);
            });
        });
    }
}

#[test]
fn overflow_descriptors_outlive_the_allocating_region() {
    static ITEMS: [u16; 1 << 16] = [17; 1 << 16];
    let db = &tsrs_core::arena::GraphArena::<()>::new(4096);

    let input = "x".repeat(1 << 16);
    let long = input.as_str();
    let (text, slice) = {
        let region = tsrs_core::arena::Region::new_scratch(4096);
        let _entered = region.enter();
        (PackedStr::new(db, long), ThinSlice::new(db, &ITEMS))
    };
    assert!(std::ptr::eq(text.as_str(), long));
    let items: &[u16] = &ITEMS;
    assert!(std::ptr::eq(slice.get(), items));
}

#[test]
fn tagged_link_replaces_flags_and_target_together() {
    type Link<'a> = TaggedLink<'a, u16, u64, { 1 << 29 }>;
    let db = &tsrs_core::arena::GraphArena::<()>::new(4096);

    let parent = P::new(db, 71u16);
    let record = P::new(db, 89u64);
    let empty = Link::new(0, PointerPair::Direct(None));
    let cell = Cell::new(empty);
    assert_eq!(std::mem::size_of::<Link>(), 8 + std::mem::size_of::<usize>());
    cell.set(Link::new(1 << 31, PointerPair::Direct(Some(parent))));
    let old = cell.replace(Link::new(0x25, PointerPair::Indirect(record)));
    assert_eq!(old.flags(), 1 << 31);
    assert!(matches!(old.target(), PointerPair::Direct(Some(p)) if *p == 71));
    let mut snapshot = cell.get();
    assert_eq!(snapshot.flags(), 0x25);
    snapshot.set_flags(snapshot.flags() | (1 << 30));
    cell.set(snapshot);
    let tail = cell.replace(empty);
    assert_eq!(tail.flags(), (1 << 30) | 0x25);
    assert_eq!(*tail.indirect().unwrap(), 89);
    assert!(matches!(cell.get().target(), PointerPair::Direct(None)));
}

#[test]
fn link_flags_cannot_forge_a_different_pointer_type() {
    type Link<'a> = TaggedLink<'a, u16, u64, 1>;
    let db = &tsrs_core::arena::GraphArena::<()>::new(4096);

    let direct = P::new(db, 17u16);
    let target = PointerPair::Direct(Some(direct));
    assert!(std::panic::catch_unwind(|| Link::new(1, target)).is_err());
    let mut link = Link::new(0, target);
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| link.set_flags(1))).is_err());
    assert!(matches!(link.target(), PointerPair::Direct(Some(p)) if p == direct));
}

#[test]
fn published_links_borrow_their_record_owner() {
    use tsrs_core::arena::RecordArena;

    #[repr(align(8))]
    struct Entry<'a> {
        name: &'a str,
        parent: Cell<HeaderLink<'a, Entry<'a>>>,
    }

    let owner = RecordArena::new(4096);
    let first = owner.alloc(Entry {
        name: owner.alloc_str("first"),
        parent: Cell::new(HeaderLink::new(None, 0)),
    });
    let second = owner.alloc(Entry {
        name: owner.alloc_str("second"),
        parent: Cell::new(HeaderLink::new(Some(first), 3)),
    });
    first.parent.set(HeaderLink::new(Some(second), 0x7ffff));
    assert!(std::ptr::eq(first.get(), first.into_ref()));
    let table = owner.alloc_copy(17u64);
    let link = Cell::new(TaggedLink::<_, _, 1>::new(2, PointerPair::Direct(Some(first))));
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let before = link.replace(TaggedLink::new(4, PointerPair::Indirect(table)));
            let PointerPair::Direct(Some(entry)) = before.target() else {
                panic!("lost direct pointer")
            };
            assert_eq!(entry.name, "first");
            assert_eq!(before.flags(), 2);
            let parent = entry.parent.get();
            assert_eq!(parent.metadata(), 0x7ffff);
            let other = parent.parent().unwrap();
            assert_eq!(other.name, "second");
            assert_eq!(other.parent.get().parent(), Some(entry));
        });
    });
    assert_eq!(link.get().flags(), 4);
    assert_eq!(link.get().indirect(), Some(table));
}

#[test]
fn typed_pairs_keep_their_variant_and_their_owners() {
    use tsrs_core::arena::GraphArena;
    type Pair<'a, 'b> = PackedPair<'a, 'b, u8, u16, u32, u64>;

    let file = GraphArena::<()>::new(4096);
    let symbol = P::new(&file, 4u8);
    let checker = GraphArena::<()>::new(4096);
    let mapper = P::new(&checker, 5u16);
    let ty = P::new(&checker, 6u32);
    let name = P::new(&checker, 7u32);
    let extra = P::new(&checker, 8u64);
    assert!(matches!(Pair::default().unpack(), PairValue::Primary(None, None)));
    for (left, right) in
        [(None, None), (None, Some(mapper)), (Some(symbol), None), (Some(symbol), Some(mapper))]
    {
        let value = Pair::pack(PairValue::Primary(left, right));
        let PairValue::Primary(a, b) = value.unpack() else { panic!("expected primary pair") };
        assert_eq!((a, b), (left, right));
    }
    for (left, right) in
        [(None, None), (None, Some(name)), (Some(ty), None), (Some(ty), Some(name))]
    {
        let value = Pair::pack(PairValue::Secondary(left, right));
        let PairValue::Secondary(a, b) = value.unpack() else { panic!("expected secondary pair") };
        assert_eq!((a, b), (left, right));
    }
    let PairValue::Indirect(tail) = Pair::indirect(extra).unpack() else {
        panic!("expected indirect handle")
    };
    assert_eq!(*tail, 8);
}

#[test]
fn typed_pairs_accept_wide_indirect_handles_without_truncation() {
    type Pair<'a> = PackedPair<'a, 'a, u32, u32, u32, u32>;
    let arena = tsrs_core::arena::GraphArena::<()>::new(4096);
    let wide = P::new(&arena, 42u32);
    let right = Pair::pack(PairValue::Primary(None, Some(wide)));
    assert!(matches!(right.unpack(), PairValue::Primary(None, Some(p)) if p == wide));
    let right = Pair::pack(PairValue::Secondary(None, Some(wide)));
    assert!(matches!(right.unpack(), PairValue::Secondary(None, Some(p)) if p == wide));
    let primary = Pair::pack(PairValue::Primary(Some(wide), None));
    assert!(matches!(primary.unpack(), PairValue::Primary(Some(p), None) if *p == 42));
    let secondary = Pair::pack(PairValue::Secondary(Some(wide), None));
    assert!(matches!(secondary.unpack(), PairValue::Secondary(Some(p), None) if *p == 42));
    assert!(matches!(Pair::indirect(wide).unpack(), PairValue::Indirect(p) if *p == 42));
}

#[test]
fn packed_lists_distinguish_empty_missing_and_deferred_values() {
    type List<'a> = ThinSlice<'a, u32, Option<&'a str>>;
    let label = String::from("deferred");
    let source = vec![17_u32; 1 << 16];
    let graph = tsrs_core::arena::GraphArena::<()>::new(4096);
    let empty = List::from_slice(&graph, &[]);
    let missing = List::alternate_in(graph.local(), None);
    let eager = List::from_slice(&graph, &source);
    let lazy = List::alternate_in(graph.local(), Some(&label));
    let saved = lazy.clone();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            assert_eq!(empty.try_get(), Ok(&[][..]));
            assert_eq!(missing.try_get(), Err(None));
            assert_eq!(lazy.try_get(), Err(Some(label.as_str())));
            assert_eq!(saved.try_get(), lazy.try_get());
            assert!(std::ptr::eq(eager.try_get().unwrap(), source.as_slice()));
        });
    });
}

#[test]
fn aligned_lists_preserve_the_borrow_even_for_an_empty_subslice() {
    use tsrs_core::{SharedCell, arena::GraphArena, ptr::AlignedSlice};
    let db = &GraphArena::<()>::new(4096);
    let values = [1u32, 2, 3];
    let cell = SharedCell::new(AlignedSlice::optional(db, None));
    assert!(cell.get().as_option().is_none());
    for items in [&[] as &[u32], &values[1..1], &values[1..2], &values[..]] {
        cell.set(AlignedSlice::optional(db, Some(items)));
        assert!(std::ptr::eq(cell.get().as_option().unwrap(), items));
        cell.set(AlignedSlice::new(db, items));
        assert!(std::ptr::eq(cell.get().get(), items));
    }
}

#[test]
fn array_lists_keep_empty_short_and_long_borrows() {
    use tsrs_core::{SharedCell, arena::GraphArena, ptr::ArraySlice};
    let db = &GraphArena::<()>::new(4096);
    let values = [1u32, 2, 3, 4, 5, 6];
    let cell = SharedCell::new(ArraySlice::optional(db, None));
    for items in [
        &[] as &[u32],
        &values[1..1],
        &values[1..2],
        &values[1..3],
        &values[1..4],
        &values[1..5],
        &values[..],
    ] {
        assert!(cell.get().as_option().is_none());
        cell.set(ArraySlice::optional(db, Some(items)));
        assert!(std::ptr::eq(cell.get().as_option().unwrap(), items));
        cell.set(ArraySlice::new(db, items));
        let old = cell.replace(ArraySlice::default());
        assert!(std::ptr::eq(old.get(), items));
    }
}

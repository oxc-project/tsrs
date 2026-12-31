use tsrs_ast::{NodeFactory, NodeFlags, lazylist::LazyNodeList};
use tsrs_core::{TextRange, alloc_vec};

#[test]
fn missing_and_present_empty_lists_stay_distinct_when_cloned() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let factory = NodeFactory::fresh(db);
    let loc = TextRange::new(12, 12);
    let empty = factory.new_node_list_at(loc, &[]);
    let missing = factory.new_missing_node_list(loc);
    for (list, expected) in [(empty, false), (missing, true)] {
        let cloned = list.clone_list(&factory);
        for value in [list, cloned] {
            assert_eq!(value.loc(), loc);
            assert_eq!(value.is_missing(), expected);
            assert_eq!(value.nodes(), []);
            assert!(value.lazy_record().is_none());
        }
        cloned.loc.set(TextRange::new(5, 5));
        assert_eq!(list.loc(), loc);
    }
}

#[test]
fn all_slice_lengths_keep_their_identity_without_a_lazy_record() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let factory = NodeFactory::fresh(db);
    let item = factory.new_identifier("item");
    let storage = alloc_vec(db, vec![item; 65_536]);
    for nodes in std::iter::once(storage).chain((0..=8).map(|len| &storage[1..][..len])) {
        let list = factory.new_node_list_from_static(nodes);
        assert!(list.lazy_record().is_none());
        assert!(std::ptr::eq(list.nodes(), nodes));
        assert!(std::ptr::eq(list.clone_list(&factory).nodes(), nodes));
    }
}

#[test]
fn pending_lists_share_the_record_but_keep_independent_locations() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let factory = NodeFactory::fresh(db);
    let record = tsrs_ast::store(db, LazyNodeList::new(2, 42, 0, NodeFlags::None, 0));
    let loc = TextRange::new(2, 42);
    let first = factory.new_lazy_node_list(loc, record);
    let second = factory.new_lazy_node_list(loc, record);
    first.loc.set(TextRange::new(5, 12));
    assert_eq!(first.loc(), TextRange::new(5, 12));
    assert_eq!(second.loc(), loc);
    let owner = factory.new_identifier("owner");
    record.set_owner(owner);
    for list in [first, second] {
        assert!(!list.is_missing());
        assert_eq!(list.nodes().len(), 0);
        assert!(!list.is_missing());
        assert_eq!(list.lazy_record(), Some(record));
        assert_eq!(list.lazy_record().unwrap().owner(), owner);
    }
}

use tsrs_core::SharedCell as Cell;
use tsrs_core::arena::RecordArena;
use tsrs_core::linkstore::*;

#[derive(Default)]
struct Links {
    n: Cell<i32>,
}

#[test]
fn link_store() {
    let owner = tsrs_core::arena::RecordOwner::<(
        tsrs_core::arena::Records<Links>,
        tsrs_core::arena::Records<Links>,
    )>::new(4096);
    let (by_object, by_index) = owner.writer().split();
    let store = LinkStore::with_writer(by_object);
    let k = owner.alloc_copy(1);
    assert!(!store.has(k));
    store.get(k).n.set(5);
    assert_eq!(store.try_get(k).unwrap().n.get(), 5);
    assert_eq!(store.get(k), store.get(k));

    let previous = store.get(k);
    store.clear();
    assert!(!store.has(k));
    assert_ne!(store.get(k), previous);
    assert_eq!(store.get(k).n.get(), 0);
    drop(store);
    assert_eq!(previous.n.get(), 5);

    let paged = PagedLinkStore::with_writer(by_index);
    assert!(!paged.has(3));
    let first = paged.get(3);
    first.n.set(7);
    assert!(!paged.has(4)); // A page does not create its other links.
    assert_eq!(paged.get(3).n.get(), 7);
    paged.get(4).n.set(8);
    assert_eq!(paged.try_get(4).unwrap().n.get(), 8);
    paged.get(LINK_PAGE_SIZE as u64 + 3).n.set(10);
    assert_eq!(first, paged.get(3)); // Growing the page index does not move existing links.
    paged.get(1 << 40).n.set(9);
    assert_eq!(paged.try_get(1 << 40).unwrap().n.get(), 9);
}

#[test]
fn page_handles_outlive_their_index_and_borrow_record_contents() {
    #[derive(Default)]
    struct Value<'a> {
        words: Vec<&'a str>,
    }
    let text = String::from("borrowed");
    let owner = RecordArena::<Value<'_>>::new(4096);
    let dense = owner.alloc(Value { words: vec![&text] });
    let handles = {
        let pages = PagedLinkStore::new(&owner);
        let keys = [(1 << 24) - 1, 1 << 24, u64::MAX];
        assert!(keys.iter().all(|&key| pages.try_get(key).is_none()));
        let values = keys.map(|key| pages.get(key));
        assert_eq!(keys.map(|key| pages.try_get(key).unwrap()), values);
        values
    };
    assert_ne!(handles[0], handles[1]);
    assert_ne!(handles[1], handles[2]);
    assert!(handles.iter().all(|v| v.words.is_empty()));
    assert_eq!(dense.words, ["borrowed"]);
}

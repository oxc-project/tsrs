use tsrs_ast::Symbol;
use tsrs_ast::SymbolFlags;
use tsrs_checker::checker_11::*;
use tsrs_core::alloc_str;

#[test]
fn ordered_counts_reuse_without_leaking_nested_state() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    let first = Symbol::new(db.config, SymbolFlags::Property, "first");
    let second = Symbol::new(db.config, SymbolFlags::Property, "second");
    let third = Symbol::new(db.config, SymbolFlags::Property, "third");

    let mut outer = NameCounts::default();
    outer.lists.push(db.local_records().alloc_slice(&[second, first]));
    outer.lists.push(db.local_records().alloc_slice(&[first, third, second]));
    outer.count_lists(5);
    assert_eq!(
        outer.entries.iter().map(|&(name, _, count)| (name, count)).collect::<Vec<_>>(),
        [("second", 2), ("first", 2), ("third", 1)]
    );

    let mut inner = NameCounts::default();
    inner.lists.push(db.local_records().alloc_slice(&[third, first]));
    inner.lists.push(db.local_records().alloc_slice(&[third]));
    inner.count_lists(3);
    assert_eq!(
        inner.entries.iter().map(|&(name, _, count)| (name, count)).collect::<Vec<_>>(),
        [("third", 2), ("first", 1)]
    );
    assert_eq!(
        outer.entries.iter().map(|&(name, _, count)| (name, count)).collect::<Vec<_>>(),
        [("second", 2), ("first", 2), ("third", 1)]
    );

    let entries = outer.entries.as_ptr();
    let table = outer.table.as_ptr();
    outer.lists.clear();
    outer.lists.push(db.local_records().alloc_slice(&[first, third]));
    outer.count_lists(2);
    assert_eq!(outer.entries.as_ptr(), entries);
    assert_eq!(outer.table.as_ptr(), table);
    assert_eq!(
        outer.entries.iter().map(|&(name, _, count)| (name, count)).collect::<Vec<_>>(),
        [("first", 1), ("third", 1)]
    );
}

#[test]
fn first_list_names_keep_order_and_count_later_occurrences() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    let names: Vec<&str> = (0..200).map(|i| alloc_str(db.config, &i.to_string())).collect();
    let symbols: Vec<_> =
        names.iter().map(|&name| Symbol::new(db.config, SymbolFlags::Property, name)).collect();
    // Another constituent's properties: the same names, held by other symbols and strings.
    let later: Vec<_> = names
        .iter()
        .rev()
        .step_by(3)
        .map(|&name| Symbol::new(db.config, SymbolFlags::Property, alloc_str(db.config, name)))
        .collect();

    let mut counts = NameCounts::default();
    counts.lists.push(db.local_records().alloc_slice(&symbols));
    counts.lists.push(db.local_records().alloc_slice(&later));
    counts.count_lists(symbols.len() + later.len());
    assert_eq!(
        counts.entries.iter().map(|&(name, _, count)| (name, count)).collect::<Vec<_>>(),
        names
            .iter()
            .enumerate()
            .map(|(i, &name)| (name, if (199 - i) % 3 == 0 { 2 } else { 1 }))
            .collect::<Vec<_>>()
    );
}

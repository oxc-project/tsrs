use tsrs_ast::Symbol;
use tsrs_ast::SymbolFlags;
use tsrs_checker::checker_11::*;
use tsrs_core::alloc_slice;
use tsrs_core::alloc_str;

#[test]
fn ordered_counts_reuse_without_leaking_nested_state() {
    let first = Symbol::new(SymbolFlags::Property, "first");
    let second = Symbol::new(SymbolFlags::Property, "second");
    let third = Symbol::new(SymbolFlags::Property, "third");

    let mut outer = NameCounts::default();
    outer.lists.push(alloc_slice(&[second, first]));
    outer.lists.push(alloc_slice(&[first, third, second]));
    outer.count_lists(5);
    assert_eq!(
        outer.entries.iter().map(|&(name, _, count)| (name, count)).collect::<Vec<_>>(),
        [("second", 2), ("first", 2), ("third", 1)]
    );

    let mut inner = NameCounts::default();
    inner.lists.push(alloc_slice(&[third, first]));
    inner.lists.push(alloc_slice(&[third]));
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
    outer.lists.push(alloc_slice(&[first, third]));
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
    let names: Vec<&'static str> = (0..200).map(|i| alloc_str(&i.to_string())).collect();
    let symbols: Vec<_> =
        names.iter().map(|&name| Symbol::new(SymbolFlags::Property, name)).collect();
    // Another constituent's properties: the same names, held by other symbols and strings.
    let later: Vec<_> = names
        .iter()
        .rev()
        .step_by(3)
        .map(|&name| Symbol::new(SymbolFlags::Property, alloc_str(name)))
        .collect();

    let mut counts = NameCounts::default();
    counts.lists.push(alloc_slice(&symbols));
    counts.lists.push(alloc_slice(&later));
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

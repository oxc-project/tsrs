use rustc_hash::FxHashMap;
use std::cell::Cell;
use std::sync::atomic::Ordering;
use tsrs_ast as ast;
use tsrs_ast::Symbol;
use tsrs_ast::SymbolFlags;
use tsrs_checker::*;
use tsrs_core::P;

#[test]
fn link_store_preserves_nil_key_through_growth() {
    let mut store = LinkStore::<u64, Cell<u32>>::default();
    let nil_links = store.get(None);
    nil_links.set(42);
    for i in 0..4096 {
        let key = P::new(i);
        let links = store.get(key);
        assert_ne!(links, nil_links);
        links.set(i as u32);
    }
    assert_eq!(store.get(None), nil_links);
    assert_eq!(nil_links.get().get(), 42);
}

#[test]
fn type_node_and_signature_links_keep_mixed_ids_separate() {
    let factory = ast::NodeFactory::default();
    let nodes: Vec<_> =
        std::iter::repeat_with(|| factory.new_identifier("node")).take(4096).collect();
    let mut first_types = NodeValueLinkStore::<TypeNodeLinks>::default();
    let mut first_signatures = NodeValueLinkStore::<SignatureLinks>::default();
    let mut second_types = NodeValueLinkStore::<TypeNodeLinks>::default();
    let mut second_signatures = NodeValueLinkStore::<SignatureLinks>::default();
    for (i, &node) in nodes.iter().enumerate() {
        if i % 2 == 0 {
            ast::get_node_id(node);
        }
        assert!(!first_types.has(node), "type links already present at {i}");
        assert!(!first_signatures.has(node), "signature links already present at {i}");
        for (types, signatures, id) in [
            (&mut first_types, &mut first_signatures, i + 1),
            (&mut second_types, &mut second_signatures, i + 2),
        ] {
            let t = Type::alloc(
                TypeFlags::Any,
                ObjectFlags::None,
                TypeId(id as u32),
                IntrinsicType::default(),
            );
            let s = P::new(Signature::default());
            s.id.set(SignatureId(id as u32));
            types.get(node).resolved_type.set(Some(t));
            signatures.get(node).resolved_signature.set(Some(s));
        }
    }
    for (i, &node) in nodes.iter().enumerate() {
        assert_eq!(first_types.get(node).resolved_type.get().unwrap().id, TypeId(i as u32 + 1));
        assert_eq!(
            first_signatures.get(node).resolved_signature.get().unwrap().id.get(),
            SignatureId(i as u32 + 1)
        );
        assert_eq!(second_types.get(node).resolved_type.get().unwrap().id, TypeId(i as u32 + 2));
        assert_eq!(
            second_signatures.get(node).resolved_signature.get().unwrap().id.get(),
            SignatureId(i as u32 + 2)
        );
    }
    let clone = nodes[0].clone_node(&factory);
    assert!(!first_types.has(clone));
    assert!(!first_signatures.has(clone));
}

#[test]
fn node_value_link_fork_copies_a_frozen_record_on_first_write() {
    if !tsrs_core::sharedgraph::COMPILED_IN {
        return;
    }
    let node = ast::NodeFactory::default().new_identifier("node");
    let seed = Box::leak(Box::new(NodeValueLinkStore::<Cell<u32>>::default()));
    seed.get(node).set(7);
    let seed: &'static NodeValueLinkStore<Cell<u32>> = seed;
    let mut fork = seed.fork();
    assert_eq!(fork.try_get(node).unwrap().get().get(), 7);
    fork.get(node).set(8);
    assert_eq!(fork.get(node).get().get(), 8);
    assert_eq!(seed.try_get(node).unwrap().get().get(), 7);
}

/// Go's dense limit (`maxPageCount` pages of 256 ids), which the reserved range used to stop at.
const GO_PAGE_LINK_COUNT: u64 = 0x100_0000;

#[test]
fn symbol_link_store_separates_reserved_and_ordinary_ids() {
    let ordinary = Symbol::new(SymbolFlags::None, "");
    let ordinary_id = ast::get_symbol_id(ordinary).0;
    assert!(ordinary_id < ast::BLOCK_ID_OFFSET);

    let mut store: SymbolArenaLinkStore<Cell<u32>> = SymbolArenaLinkStore::default();
    store.get(ordinary).set(7);
    let symbols: Vec<_> =
        std::iter::repeat_with(|| Symbol::new(SymbolFlags::None, "")).take(600).collect();
    for (index, &symbol) in symbols.iter().enumerate() {
        assert!(store.try_get_if_id_assigned(symbol).is_none());
        let link = store.get(symbol);
        link.set(index as u32 + 100);
        assert_eq!(store.get(symbol), link, "symbol {index} changed links immediately");
        assert!(ast::get_symbol_id(symbol).0 >= ast::BLOCK_ID_OFFSET);
    }
    assert_eq!(store.get(ordinary).get().get(), 7);
    for (index, &symbol) in symbols.iter().enumerate() {
        assert_eq!(store.get(symbol).get().get(), index as u32 + 100);
        assert_eq!(store.try_get_if_id_assigned(symbol).unwrap().get().get(), index as u32 + 100);
    }
}

// The merged-symbol table is Go's `symbolLinkStore[*ast.Symbol]`: a lookup gives a symbol without an id a reserved
// id, as Go's `TryGet` does (the id is observable through unique-symbol names), recorded merges come back for their
// own symbols only, and a symbol numbered elsewhere with an ordinary id cannot alias a reserved one.
#[test]
fn merged_symbol_store_numbers_symbols_on_lookup() {
    let ordinary = Symbol::new(SymbolFlags::None, "ordinary");
    let ordinary_id = ast::get_symbol_id(ordinary).0;
    assert!(ordinary_id < ast::BLOCK_ID_OFFSET);
    let ordinary_target = Symbol::new(SymbolFlags::None, "ordinary_target");

    let mut store = SymbolLinkStore::<Cell<Option<P<Symbol>>>>::default();
    store.get(ordinary).set(Some(ordinary_target));
    let symbols: Vec<_> =
        std::iter::repeat_with(|| Symbol::new(SymbolFlags::None, "s")).take(600).collect();
    let targets: Vec<_> =
        std::iter::repeat_with(|| Symbol::new(SymbolFlags::None, "t")).take(600).collect();
    for (index, &symbol) in symbols.iter().enumerate() {
        assert!(ast::get_assigned_symbol_id(symbol).is_none());
        assert_eq!(
            store.try_get(symbol).and_then(Cell::get),
            None,
            "symbol {index} already merged"
        );
        let id = ast::get_assigned_symbol_id(symbol).expect("lookup assigns an id").0;
        assert!(id >= ast::BLOCK_ID_OFFSET, "symbol {index} got ordinary id {id}");
        if index % 2 == 0 {
            store.get(symbol).set(Some(targets[index]));
        }
    }
    for (index, &symbol) in symbols.iter().enumerate() {
        let expected = (index % 2 == 0).then(|| targets[index]);
        assert_eq!(store.try_get(symbol).and_then(Cell::get), expected, "symbol {index}");
        assert!(std::ptr::eq(store.get(symbol), store.get(symbol)));
    }
    assert_eq!(ast::get_symbol_id(ordinary).0, ordinary_id);
    assert_eq!(store.try_get(ordinary).and_then(Cell::get), Some(ordinary_target));
}

#[test]
fn merged_symbol_fork_reads_the_seed_and_keeps_its_own_merges() {
    if !tsrs_core::sharedgraph::COMPILED_IN {
        return;
    }
    let [merged, later, seed_target, fork_target] =
        ["merged", "later", "seed_target", "fork_target"]
            .map(|n| Symbol::new(SymbolFlags::None, n));
    let seed = Box::leak(Box::new(SymbolLinkStore::<Cell<Option<P<Symbol>>>>::default()));
    seed.get(merged).set(Some(seed_target));
    // Numbers `later` through the seed, next to `merged`: the fork's write may copy the seed's group of both.
    assert_eq!(seed.try_get(later).and_then(Cell::get), None);
    let seed: &'static SymbolLinkStore<Cell<Option<P<Symbol>>>> = seed;
    let mut fork = seed.fork();
    assert_eq!(fork.try_get(merged).and_then(Cell::get), Some(seed_target));
    fork.get(later).set(Some(fork_target));
    assert_eq!(fork.try_get(merged).and_then(Cell::get), Some(seed_target));
    assert_eq!(fork.try_get(later).and_then(Cell::get), Some(fork_target));
    assert_eq!(seed.try_get(later).and_then(Cell::get), None);
}

// A narrow group stores slot offsets from its first slot in 16 bits. A group that gets a link again after more
// than 2^16 other links must get its dense form and keep every earlier id's slot.
#[test]
fn narrow_groups_turn_dense_without_losing_slots() {
    let mut store: IdLinkStore<Cell<u64>> = IdLinkStore::default();
    let mut ids: Vec<u32> = vec![5, 7];
    ids.extend((0..70_000u32).map(|i| 128 + i));
    ids.extend([9, 127]);
    for &id in &ids {
        store.get(id).set(u64::from(id) + 1);
    }
    assert!(store.index[0].unwrap().dense.get().is_some());
    assert!(store.index[1].unwrap().dense.get().is_none());
    for &id in &ids {
        assert_eq!(store.try_get(id).map(|v| (*v).get()), Some(u64::from(id) + 1), "id {id}");
    }
    for id in [0u32, 6, 8, 10, 126, 70_200] {
        assert!(store.try_get(id).is_none(), "id {id}");
    }
}

fn scrambled(mut ids: Vec<u32>, seed: u64) -> Vec<u32> {
    let mut x = seed;
    for i in (1..ids.len()).rev() {
        x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ids.swap(i, (x >> 33) as usize % (i + 1));
    }
    ids
}

// Inline values: an id must reach its own cell through both levels wherever it falls in its group and block, and a
// cell must stay where it is while later ids allocate tables and groups and grow the block index (callers keep
// the reference across other accesses). An id outside every allocated group reads as absent.
#[test]
fn inline_ids_reach_their_own_stable_cells() {
    let mut store: InlineIdStore<Cell<u32>> = InlineIdStore::default();
    let mut ids: Vec<u32> = (0..4000u32).map(|i| (i * 7919) % 300_000).collect();
    ids.extend([
        0,
        1,
        31,
        32,
        33,
        1023,
        1024,
        1025,
        65_535,
        65_536,
        65_537,
        (1 << 20) - 1,
        1 << 20,
        (1 << 24) + 5,
    ]);
    let ids = scrambled(ids, 12345);
    let mut expected: FxHashMap<u32, u32> = FxHashMap::default();
    let mut held: Vec<(u32, *const Cell<u32>)> = Vec::new();
    for (n, &id) in ids.iter().enumerate() {
        let value = store.get(id);
        if value.get() == 0 {
            value.set(n as u32 + 1);
            expected.insert(id, n as u32 + 1);
        }
        held.push((id, std::ptr::from_ref(value)));
    }
    for &(id, address) in &held {
        assert!(std::ptr::eq(store.get(id), address), "id {id} moved");
    }
    for id in (0..300_000u32).chain([(1 << 20) - 1, 1 << 20, (1 << 24) + 5]) {
        assert_eq!(
            store.try_get(id).map_or(0, std::cell::Cell::get),
            expected.get(&id).copied().unwrap_or(0),
            "id {id}"
        );
    }
    assert!(store.try_get(5_000_000).is_none());
    assert!(store.try_get((1 << 24) + 64).is_none()); // same block as (1 << 24) + 5, another group
}

// The block index grows by a quarter, once per new top block: values written before every growth must still be
// found after it, through the new index.
#[test]
fn inline_index_growth_keeps_every_value() {
    let mut store: InlineIdStore<Cell<u32>> = InlineIdStore::default();
    for b in 0..3000u32 {
        store.get(b * 1024 + b % 1024).set(b + 1);
    }
    for b in 0..3000u32 {
        assert_eq!(
            store.try_get(b * 1024 + b % 1024).map(std::cell::Cell::get),
            Some(b + 1),
            "block {b}"
        );
        assert_eq!(
            store.try_get(b * 1024 + (b + 32) % 1024).map(std::cell::Cell::get),
            None,
            "block {b}"
        );
    }
}

// Reference kinds live in the slot: meanings must accumulate per symbol through the table's growth, and a symbol
// never referenced must read as `None` without getting a record.
#[test]
fn reference_kinds_accumulate_in_their_slots() {
    let symbols: Vec<P<Symbol>> =
        std::iter::repeat_with(|| Symbol::new(SymbolFlags::None, "")).take(20000).collect();
    let mut store = SymbolReferenceLinkStore::default();
    for (i, &symbol) in symbols.iter().enumerate().filter(|(i, _)| i % 3 != 0) {
        store.add_reference_kinds(symbol, SymbolFlags::Value);
        if i % 2 == 0 {
            store.add_reference_kinds(symbol, SymbolFlags::Type);
        }
    }
    for (i, &symbol) in symbols.iter().enumerate() {
        let expected = match (i % 3 != 0, i % 2 == 0) {
            (false, _) => SymbolFlags::None,
            (true, false) => SymbolFlags::Value,
            (true, true) => SymbolFlags::Value | SymbolFlags::Type,
        };
        assert_eq!(store.reference_kinds(symbol), expected, "symbol {i}");
    }
    assert_eq!(store.slots.len(), symbols.len() - symbols.len().div_ceil(3));
}

// A wrong index hands out another id's links: the checker would read a foreign symbol's type without any visible
// error. Every id must map to the slot it was given, in a scrambled order across many groups.
#[test]
fn groups_map_ids_to_their_slots() {
    let mut store: IdLinkStore<Cell<u32>> = IdLinkStore::default();
    let ids = scrambled((0..3000u32).map(|i| (i * 7919) % 40_000).collect(), 12345);
    let mut expected: FxHashMap<u32, u32> = FxHashMap::default();
    for (n, &id) in ids.iter().enumerate() {
        let links = store.get(id);
        if links.get().get() == 0 {
            links.set(n as u32 + 1);
            expected.insert(id, n as u32 + 1);
        }
    }
    for id in 0..40_000u32 {
        assert_eq!(store.try_get(id).map(|v| (*v).get()), expected.get(&id).copied(), "id {id}");
    }
}

// A program past Go's 16M reserved ids (the counters are process-wide, so all its checkers' ids count) must keep
// the dense path: each fresh generator takes a block of 256 ids for its first id, so 65,536 of them move the
// counters past the old cap. Every store must then hand back the links it created, and the symbol store must
// have indexed them densely instead of hashing them.
#[test]
fn ids_past_the_old_cap_stay_dense() {
    if !crate::isolated::in_child("links_test::ids_past_the_old_cap_stay_dense") {
        return;
    }
    let factory = ast::NodeFactory::default();
    let blocks = GO_PAGE_LINK_COUNT / tsrs_core::LINK_PAGE_SIZE as u64;
    for _ in 0..blocks {
        ast::SymbolIdGenerator::default().get_symbol_id(Symbol::new(SymbolFlags::None, ""));
        ast::NodeIdGenerator::default().get_node_id(factory.new_identifier("n"));
    }

    let mut symbols: SymbolArenaLinkStore<Cell<u32>> = SymbolArenaLinkStore::default();
    let mut nodes: NodeLinkStore<Cell<u32>> = NodeLinkStore::default();
    let mut values: NodeValueLinkStore<Cell<u32>> = NodeValueLinkStore::default();
    let held: Vec<_> = (0..600u32)
        .map(|i| {
            let symbol = Symbol::new(SymbolFlags::None, "");
            symbols.get(symbol).set(i + 1);
            let node = factory.new_identifier("n");
            nodes.get(node).set(i + 1);
            values.get(node).set(i + 1);
            (symbol, node, i + 1)
        })
        .collect();
    for &(symbol, node, n) in &held {
        let id = ast::get_symbol_id(symbol).0;
        let key = u32::try_from(id - ast::BLOCK_ID_OFFSET).unwrap();
        assert!(u64::from(key) >= GO_PAGE_LINK_COUNT, "symbol id {id} is below the old cap");
        assert!(ast::get_node_id(node).0 - ast::BLOCK_ID_OFFSET >= GO_PAGE_LINK_COUNT);
        let link = symbols.get(symbol);
        assert_eq!(link.get().get(), n);
        assert_eq!(symbols.try_get_if_id_assigned(symbol), Some(link));
        assert_eq!(symbols.block_store.try_get(key), Some(link));
        assert!(
            symbols.block_store.index.len() as u32 > key >> 7,
            "symbol key {key} was not indexed"
        );
        let cell = nodes.get(node);
        assert_eq!(cell.get(), n);
        assert!(std::ptr::eq(nodes.try_get_if_id_assigned(node).unwrap(), cell));
        let value = values.get(node);
        assert_eq!(value.get().get(), n);
        assert_eq!(values.try_get(node), Some(value));
    }
}

// A symbol that a checker has made has that checker's links in front of it. Another checker's links of the same symbol are
// in that checker's table, and so are the links of symbols that no checker has made.
#[test]
fn value_links_of_a_symbol_belong_to_one_checker() {
    let mut first = ValueLinkStore::default();
    let mut second = ValueLinkStore::default();
    let declared = Symbol::new(SymbolFlags::Property, "declared");
    let own = Symbol::new_behind_links(
        SymbolFlags::Property | SymbolFlags::Transient,
        "own",
        first.state_of_new(),
    );
    let instance = Symbol::new_shared_data_behind_links(declared, first.state_of_new());
    assert_eq!((own.name(), instance.name()), ("own", "declared"));
    for symbol in [declared, own, instance] {
        assert!(first.resolved_type(symbol).is_none());
        assert_eq!(ast::get_assigned_raw_symbol_id(symbol), 0, "reading a type assigns no id");
        assert!(!first.has(symbol));
        let links = first.get(symbol);
        links.set_target(Some(own));
        symbol.set_check_flags(ast::CheckFlags::Readonly);
        assert_eq!(symbol.check_flags(), ast::CheckFlags::Readonly);
        assert!(std::ptr::eq(links, first.get(symbol)));
        assert!(first.try_get(symbol).is_some_and(|l| std::ptr::eq(l, links)));

        assert!(!second.has(symbol));
        assert_eq!(second.get(symbol).target(), None);
        second.get(symbol).set_target(Some(declared));
        assert_eq!(second.get(symbol).target(), Some(declared));
        assert_eq!(links.target(), Some(own));
    }
}

// The same for the second kind of links, which only the members of mapped types have in front of them.
#[test]
fn mapped_links_of_a_symbol_belong_to_one_checker() {
    let mut first = ValueLinkStore::default();
    let mut second = ValueLinkStore::default();
    let declared = Symbol::new(SymbolFlags::Property, "declared");
    let flags = SymbolFlags::Property | SymbolFlags::Transient;
    let spread = Symbol::new_behind_links(flags, "spread", first.state_of_new());
    let member = Symbol::new_behind_mapped_links(flags, "member", first.state_of_new());
    member.set_check_flags(ast::CheckFlags::Mapped);
    assert_eq!((member.name(), member.check_flags()), ("member", ast::CheckFlags::Mapped));
    assert!(first.try_mapped(spread).is_none());
    for symbol in [declared, spread, member] {
        let links = first.mapped(symbol);
        links.synthetic_origin.set(Some(spread));
        assert!(std::ptr::eq(links, first.mapped(symbol)));
        assert!(first.try_mapped(symbol).is_some_and(|l| std::ptr::eq(l, links)));

        assert!(second.try_mapped(symbol).is_none());
        second.mapped(symbol).synthetic_origin.set(Some(declared));
        assert_eq!(links.synthetic_origin.get(), Some(spread));
        first.get(symbol).set_target(Some(declared));
        assert_eq!(first.get(symbol).target(), Some(declared));
        assert_eq!(first.mapped(symbol).synthetic_origin.get(), Some(spread));
    }
}

// A language server makes checkers for days, and one of them can meet a symbol that a much earlier one has made. It must not
// take the links there for its own, not even when the numbers that tell checkers apart have run out.
#[test]
fn links_of_a_symbol_stay_its_checkers_however_many_follow() {
    if !crate::isolated::in_child(
        "links_test::links_of_a_symbol_stay_its_checkers_however_many_follow",
    ) {
        return;
    }
    let with_symbol = || {
        let mut checker = ValueLinkStore::default();
        let symbol = Symbol::new_behind_mapped_links(
            SymbolFlags::Property | SymbolFlags::Transient,
            "own",
            checker.state_of_new(),
        );
        checker.get(symbol).set_target(Some(symbol));
        checker.mapped(symbol).synthetic_origin.set(Some(symbol));
        (checker, symbol)
    };
    let mut checkers = vec![with_symbol()];
    for later in 1..70_000 {
        let checker = ValueLinkStore::default();
        assert!(!checker.has(checkers[0].1), "checker {later} later");
        assert!(checker.try_mapped(checkers[0].1).is_none(), "checker {later} later");
    }
    NEWEST_OWNER.store(LAST_OWNER - 2, Ordering::Relaxed);
    checkers.extend(std::iter::repeat_with(with_symbol).take(4)); // the last two numbers, and twice none
    for (i, (checker, _)) in checkers.iter().enumerate() {
        for (j, &(_, symbol)) in checkers.iter().enumerate() {
            let target = checker.try_get(symbol).and_then(ValueSymbolLinks::target);
            assert_eq!(target, (i == j).then_some(symbol), "checker {i} and the symbol of {j}");
            let origin = checker.try_mapped(symbol).and_then(|links| links.synthetic_origin.get());
            assert_eq!(origin, (i == j).then_some(symbol), "checker {i} and the symbol of {j}");
        }
    }
}

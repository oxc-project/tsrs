use rustc_hash::FxHashMap;
use std::cell::Cell;
use std::sync::atomic::Ordering;
use tsrs_ast as ast;
use tsrs_ast::NodeHandle as _;
use tsrs_ast::Symbol;
use tsrs_ast::SymbolFlags;
use tsrs_checker::*;
use tsrs_core::P;

#[test]
fn link_store_preserves_nil_key_through_growth() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    let mut store = LinkStore::<u64, Cell<u32>>::default();
    store.get(None).set(42);
    for i in 0..4096 {
        let key = db.local_records().alloc_copy(i);
        let links = store.get(key);
        assert_eq!(links.get(), 0);
        links.set(i as u32);
    }
    assert_eq!(store.get(None).get(), 42);
}

#[test]
fn type_node_and_signature_links_keep_mixed_ids_separate() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    let factory = ast::NodeFactory::fresh(db.config);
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
                db,
                TypeFlags::Any,
                ObjectFlags::None,
                TypeId(id as u32),
                IntrinsicType::default(),
            );
            let s = db.record(Signature::default());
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
fn node_value_link_fork_is_independent_of_the_seed() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    let node = ast::NodeFactory::fresh(db.config).new_identifier("node");
    let mut seed = NodeValueLinkStore::<Cell<u32>>::default();
    seed.get(node).set(7);
    let mut fork = seed.fork();
    assert_eq!(fork.try_get(node).unwrap().get(), 7);
    fork.get(node).set(8);
    assert_eq!(fork.get(node).get(), 8);
    assert_eq!(seed.try_get(node).unwrap().get(), 7);
}

/// Go's dense limit (`maxPageCount` pages of 256 ids), which the reserved range used to stop at.
const GO_PAGE_LINK_COUNT: u64 = 0x100_0000;

#[test]
fn symbol_link_store_separates_reserved_and_ordinary_ids() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    let ordinary = Symbol::new(db.config, SymbolFlags::None, "");
    let ordinary_id = ast::get_symbol_id(ordinary).0;
    assert!(ordinary_id < ast::BLOCK_ID_OFFSET);

    let mut store: SymbolArenaLinkStore<Cell<u32>> = SymbolArenaLinkStore::default();
    store.get(ordinary).set(7);
    let symbols: Vec<_> = std::iter::repeat_with(|| Symbol::new(db.config, SymbolFlags::None, ""))
        .take(600)
        .collect();
    for (index, &symbol) in symbols.iter().enumerate() {
        assert!(store.try_get_if_id_assigned(symbol).is_none());
        let link = store.get(symbol);
        link.set(index as u32 + 100);
        assert_eq!(
            store.get(symbol).get(),
            index as u32 + 100,
            "symbol {index} changed links immediately"
        );
        assert!(ast::get_symbol_id(symbol).0 >= ast::BLOCK_ID_OFFSET);
    }
    assert_eq!(store.get(ordinary).get(), 7);
    for (index, &symbol) in symbols.iter().enumerate() {
        assert_eq!(store.get(symbol).get(), index as u32 + 100);
        assert_eq!(store.try_get_if_id_assigned(symbol).unwrap().get(), index as u32 + 100);
    }
}

// The merged-symbol table is Go's `symbolLinkStore[*ast.Symbol]`: a lookup gives a symbol without an id a reserved
// id, as Go's `TryGet` does (the id is observable through unique-symbol names), recorded merges come back for their
// own symbols only, and a symbol numbered elsewhere with an ordinary id cannot alias a reserved one.
#[test]
fn merged_symbol_store_numbers_symbols_on_lookup() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    let ordinary = Symbol::new(db.config, SymbolFlags::None, "ordinary");
    let ordinary_id = ast::get_symbol_id(ordinary).0;
    assert!(ordinary_id < ast::BLOCK_ID_OFFSET);
    let ordinary_target = Symbol::new(db.config, SymbolFlags::None, "ordinary_target");

    let mut store = SymbolLinkStore::<Cell<Option<P<Symbol>>>>::default();
    store.get(ordinary).set(Some(ordinary_target));
    let symbols: Vec<_> = std::iter::repeat_with(|| Symbol::new(db.config, SymbolFlags::None, "s"))
        .take(600)
        .collect();
    let targets: Vec<_> = std::iter::repeat_with(|| Symbol::new(db.config, SymbolFlags::None, "t"))
        .take(600)
        .collect();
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
        let address = std::ptr::from_ref(store.get(symbol));
        assert!(std::ptr::eq(store.get(symbol), address));
    }
    assert_eq!(ast::get_symbol_id(ordinary).0, ordinary_id);
    assert_eq!(store.try_get(ordinary).and_then(Cell::get), Some(ordinary_target));
}

#[test]
fn merged_symbol_fork_reads_the_seed_and_keeps_its_own_merges() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    let [merged, later, seed_target, fork_target] =
        ["merged", "later", "seed_target", "fork_target"]
            .map(|n| Symbol::new(db.config, SymbolFlags::None, n));
    let mut seed = SymbolLinkStore::<Cell<Option<P<Symbol>>>>::default();
    seed.get(merged).set(Some(seed_target));
    // Number both symbols in the same block so the fork also exercises partially filled groups.
    assert_eq!(seed.try_get(later).and_then(Cell::get), None);
    let mut fork = seed.fork();
    assert_eq!(fork.try_get(merged).and_then(Cell::get), Some(seed_target));
    fork.get(later).set(Some(fork_target));
    assert_eq!(fork.try_get(merged).and_then(Cell::get), Some(seed_target));
    assert_eq!(fork.try_get(later).and_then(Cell::get), Some(fork_target));
    assert_eq!(seed.try_get(later).and_then(Cell::get), None);
}

// Grow the first group long after its initial insertions, then fill every
// remaining slot in a fork. All 128 local indices must remain distinct.
#[test]
fn late_insertions_preserve_early_slots_and_missing_ids() {
    let mut store: IdLinkStore<Cell<u64>> = IdLinkStore::default();
    let mut ids: Vec<u32> = vec![5, 7];
    ids.extend((0..70_000u32).map(|i| 128 + i));
    ids.extend((0..128).rev().filter(|i| !matches!(i, 0 | 5 | 6 | 7 | 8 | 10 | 126)));
    for &id in &ids {
        store.get(id).set(u64::from(id) + 1);
    }
    for &id in &ids {
        assert_eq!(store.try_get(id).map(Cell::get), Some(u64::from(id) + 1), "id {id}");
    }
    for id in [0u32, 6, 8, 10, 126, 70_200] {
        assert!(store.try_get(id).is_none(), "id {id}");
    }
    let mut fork = store.clone();
    for id in [0u32, 6, 8, 10, 126] {
        fork.get(id).set(u64::from(id) + 1);
        assert!(store.try_get(id).is_none(), "id {id}");
    }
    for id in 0..128 {
        assert_eq!(fork.try_get(id).map(Cell::get), Some(u64::from(id) + 1), "id {id}");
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
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    let symbols: Vec<P<Symbol>> =
        std::iter::repeat_with(|| Symbol::new(db.config, SymbolFlags::None, ""))
            .take(20000)
            .collect();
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

#[test]
fn dense_group_reservation_preserves_holes_in_both_copies() {
    let mut original = IdLinkStore::<Cell<u32>>::default();
    for id in [0, 1, 2, 3, 4, 5, 6, 127, 8] {
        original.get(id).set(id + 1);
    }
    let mut fork = original.clone();
    assert!(original.try_get(7).is_none());
    assert!(fork.try_get(9).is_none());
    original.get(9).set(10);
    fork.get(7).set(8);
    assert!(original.try_get(7).is_none());
    assert!(fork.try_get(9).is_none());
    for store in [&original, &fork] {
        assert_eq!(store.try_get(8).map(Cell::get), Some(9));
        assert_eq!(store.try_get(127).map(Cell::get), Some(128));
    }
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
        if links.get() == 0 {
            links.set(n as u32 + 1);
            expected.insert(id, n as u32 + 1);
        }
    }
    for id in 0..40_000u32 {
        assert_eq!(store.try_get(id).map(Cell::get), expected.get(&id).copied(), "id {id}");
    }
}

// A program past Go's 16M reserved ids (the counters are process-wide, so all its checkers' ids count) must keep
// the dense path: each fresh generator takes a block of 256 ids for its first id, so 65,536 of them move the
// counters past the old cap. Every store must then hand back the links it created, and the symbol store must
// have indexed them densely instead of hashing them.
#[test]
fn ids_past_the_old_cap_stay_dense() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    if !crate::isolated::in_child("links_test::ids_past_the_old_cap_stay_dense") {
        return;
    }
    let factory = ast::NodeFactory::fresh(db.config);
    let blocks = GO_PAGE_LINK_COUNT / tsrs_core::LINK_PAGE_SIZE as u64;
    for _ in 0..blocks {
        ast::SymbolIdGenerator::default().get_symbol_id(Symbol::new(
            db.config,
            SymbolFlags::None,
            "",
        ));
        ast::NodeIdGenerator::default().get_node_id(factory.new_identifier("n"));
    }

    let mut symbols: SymbolArenaLinkStore<Cell<u32>> = SymbolArenaLinkStore::default();
    let mut nodes: NodeLinkStore<Cell<u32>> = NodeLinkStore::default();
    let mut values: NodeValueLinkStore<Cell<u32>> = NodeValueLinkStore::default();
    let held: Vec<_> = (0..600u32)
        .map(|i| {
            let symbol = Symbol::new(db.config, SymbolFlags::None, "");
            symbols.get(symbol).set(i + 1);
            let node = factory.new_identifier("n");
            nodes.get(node).set(i + 1);
            values.get(node).set(i + 1);
            (symbol, node, i + 1)
        })
        .collect();
    assert!(
        symbols.block_store.indexed_groups().len() < 32,
        "allocated the prefix below the first block"
    );
    for &(symbol, node, n) in &held {
        let id = ast::get_symbol_id(symbol).0;
        let key = u32::try_from(id - ast::BLOCK_ID_OFFSET).unwrap();
        assert!(u64::from(key) >= GO_PAGE_LINK_COUNT, "symbol id {id} is below the old cap");
        assert!(ast::get_node_id(node).0 - ast::BLOCK_ID_OFFSET >= GO_PAGE_LINK_COUNT);
        let link = symbols.get(symbol);
        assert_eq!(link.get(), n);
        assert_eq!(symbols.try_get_if_id_assigned(symbol).map(Cell::get), Some(n));
        assert_eq!(symbols.block_store.try_get(key).map(Cell::get), Some(n));
        assert!(
            symbols.block_store.indexed_groups().contains(&((key >> 7) as usize)),
            "symbol key {key} was not indexed"
        );
        let cell = nodes.get(node);
        assert_eq!(cell.get(), n);
        let address = std::ptr::from_ref(cell);
        assert!(std::ptr::eq(nodes.try_get_if_id_assigned(node).unwrap(), address));
        let value = values.get(node);
        assert_eq!(value.get(), n);
        assert_eq!(values.try_get(node).map(Cell::get), Some(n));
    }
}

#[test]
fn link_store_owns_and_drops_records_after_growth_and_fork() {
    use std::sync::Arc;
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    let key = db.local_records().alloc_copy(42u64);
    let token = Arc::new(());
    let mut fork = {
        let mut seed = LinkStore::<u64, Vec<Arc<()>>>::default();
        seed.get(key).push(Arc::clone(&token));
        for i in 0..4096u64 {
            seed.get(db.local_records().alloc_copy(i));
        }
        let fork = seed.fork();
        assert_eq!(Arc::strong_count(&token), 3);
        fork
    };
    assert_eq!(Arc::strong_count(&token), 2);
    assert_eq!(fork.get(key).len(), 1);
    drop(fork);
    assert_eq!(Arc::strong_count(&token), 1);
}

#[test]
fn long_type_parameter_lists_keep_their_descriptors_with_the_checker() {
    let config = tsrs_tsoptions::ConfigStorage::new();
    let files = config.files.local();
    let before = files.used_bytes();
    for _ in 0..2 {
        let db = &tsrs_checker::CheckerStorage::new(&config);
        let t =
            Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(1), IntrinsicType::default());
        let limit = usize::from(u16::MAX);
        let types = db.local_records().alloc_slice(&vec![t; limit + 1]);
        for len in [0, 1, limit, limit + 1] {
            let params = &types[..len];
            let links = TypeNodeLinks::default();
            let signature = db.record(Signature::default());
            links.set_outer_type_parameters(db, Some(params));
            signature.set_type_parameters(db, Some(params));
            assert_eq!(links.outer_type_parameters(), Some(params));
            assert_eq!(signature.type_parameters_option(), Some(params));

            let fork = links.clone();
            links.set_outer_type_parameters(db, None);
            signature.set_type_parameters(db, None);
            assert!(links.outer_type_parameters().is_none());
            assert!(signature.type_parameters_option().is_none());
            assert_eq!(fork.outer_type_parameters(), Some(params));
        }
        assert_eq!(files.used_bytes(), before);
    }
}

#[test]
fn forked_type_links_do_not_share_a_mutable_outer_parameter_list() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    let node = ast::NodeFactory::fresh(db.config).new_identifier("type");
    let mut seed = NodeValueLinkStore::<TypeNodeLinks>::default();
    seed.get(node).set_outer_type_parameters(db, Some(&[]));
    let mut fork = seed.fork();
    let t = Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(1), IntrinsicType::default());
    fork.get(node).set_outer_type_parameters(db, Some(db.local_records().alloc_slice(&[t])));
    assert_eq!(fork.get(node).outer_type_parameters().unwrap(), &[t]);
    assert_eq!(seed.get(node).outer_type_parameters().unwrap(), &[]);
}

#[test]
fn paged_links_grow_after_forking_a_partial_page() {
    let db = &tsrs_core::arena::GraphArena::<()>::new(4096);
    let keys: Vec<_> = (0..4097u32).map(|v| P::new(db, v)).collect();
    let mut hashed = LinkStore::<u32, Cell<u32>>::default();
    let mut indexed = IdLinkStore::<Cell<u32>>::default();
    // A full page and a partial page whose length is not a power of two.
    let end = 1777;
    for (id, &key) in keys[..end].iter().enumerate() {
        hashed.get(key).set(id as u32 + 1);
        indexed.get(id as u32).set(id as u32 + 1);
    }
    let mut hashed_fork = hashed.fork();
    let mut indexed_fork = indexed.clone();
    for (id, &key) in keys.iter().enumerate() {
        let expected = if id < end { id as u32 + 1 } else { 0 };
        assert_eq!(hashed_fork.get(key).replace(id as u32 + 2), expected);
        assert_eq!(indexed_fork.get(id as u32).replace(id as u32 + 2), expected);
    }
    for (id, &key) in keys.iter().enumerate().rev() {
        let expected = if id < end { id as u32 + 1 } else { 0 };
        assert_eq!(hashed.get(key).get(), expected);
        assert_eq!(indexed.get(id as u32).get(), expected);
        assert_eq!(hashed_fork.get(key).get(), id as u32 + 2);
        assert_eq!(indexed_fork.get(id as u32).get(), id as u32 + 2);
    }
}

#[test]
fn zero_sized_links_can_cross_a_page_boundary() {
    let mut store = IdLinkStore::<()>::default();
    for i in 0..2050 {
        store.get(i);
    }
    for i in 0..2050 {
        assert_eq!(store.try_get(i), Some(&()));
    }
    assert!(store.try_get(2050).is_none());
}

#[test]
fn a_late_group_can_extend_both_ends_after_a_fork() {
    const START: u32 = 0x7fff_0000;
    let mut store = IdLinkStore::<Cell<u32>>::default();
    store.get(START).set(51);
    store.get(START + 127).set(64);
    assert!(store.indexed_groups().len() <= 16);
    assert!(store.try_get(0).is_none());
    assert!(store.try_get(START - 1).is_none());
    let mut fork = store.clone();
    for k in 1..=220 {
        let delta = k * 129;
        store.get(START - delta).set(k);
        fork.get(START + delta).set(k);
    }
    for k in 1..=220 {
        let delta = k * 129;
        assert_eq!(store.try_get(START - delta).map(Cell::get), Some(k));
        assert_eq!(fork.try_get(START + delta).map(Cell::get), Some(k));
        assert!(store.try_get(START + delta).is_none());
        assert!(fork.try_get(START - delta).is_none());
    }
    for index in [&store, &fork] {
        assert_eq!(index.try_get(START).map(Cell::get), Some(51));
        assert_eq!(index.try_get(START + 127).map(Cell::get), Some(64));
        assert!(index.indexed_groups().len() < 512);
    }
}

#[test]
fn link_identity_keys_survive_growth_outside_the_first_range() {
    let mut slots = IdentityTable::default();
    let first = usize::MAX & !(u32::MAX as usize);
    for low in 0..2048usize {
        slots.insert_absent(first | low, low);
        if first != 0 {
            slots.insert_absent(low, low + 2048);
        }
    }
    let copy = slots.clone();
    for low in 0..2048usize {
        assert_eq!(copy.get(first | low), Some(&low));
        if first != 0 {
            assert_eq!(copy.get(low), Some(&(low + 2048)));
        }
    }
    assert!(copy.get(2048).is_none());
    assert_eq!(copy.len(), if first == 0 { 2048 } else { 4096 });
}

#[test]
fn prefix_becomes_sparse_without_renumbering_existing_links() {
    let mut prefix = IdLinkStore::<Cell<u32>>::default();
    for k in 0..64 {
        prefix.get(k).set(k + 10);
    }
    let mut fork = prefix.clone();
    prefix.get(127).set(137);
    for k in 64..127 {
        assert!(prefix.try_get(k).is_none());
    }
    fork.get(64).set(640);
    assert!(fork.try_get(127).is_none());
    assert!(prefix.try_get(64).is_none());
    for k in (64..127).rev() {
        prefix.get(k).set(k + 10);
    }
    for k in 0..128 {
        assert_eq!(prefix.try_get(k).map(Cell::get), Some(k + 10));
    }
    for k in 0..64 {
        assert_eq!(fork.try_get(k).map(Cell::get), Some(k + 10));
    }
    assert_eq!(fork.try_get(64).map(Cell::get), Some(640));
}

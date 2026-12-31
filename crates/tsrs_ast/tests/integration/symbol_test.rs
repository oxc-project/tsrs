use tsrs_ast::*;
use tsrs_core::P;

#[test]
fn file_writer_records_outlive_the_binding_thread() {
    let graph = tsrs_core::arena::GraphBuffer::new(8192);
    let db: &FileStorage<'_> = &graph.graph_with_records();
    let declaration = NodeFactory::fresh(db).new_identifier("member");
    let (table, flow) = std::thread::scope(|scope| {
        scope
            .spawn(move || {
                let writer = FileWriter::from(db);
                let slot = writer.alloc_ref_dropless(declaration);
                let member =
                    Symbol::new_declared(writer, SymbolFlags::Property, "member", None, slot);
                let table = writer.store(SymbolTable::default());
                table.set(db, member.name(), member);
                let flow = writer.store(FlowNode::new(FlowFlags::Start, Some(declaration), None));
                (table, flow)
            })
            .join()
            .unwrap()
    });
    let member = table.lookup("member").unwrap();
    assert_eq!(member.declarations(), &[declaration]);
    assert_eq!(member.value_declaration(), Some(declaration));
    assert_eq!(flow.node(), Some(declaration));
}

#[test]
fn optional_symbol_tables_allocate_only_for_values() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let source = Symbol::new(db, SymbolFlags::Class, "source");
    let alias = Symbol::new_shared_data(db, source);
    let parent = Symbol::new(db, SymbolFlags::Module, "parent");
    source.set_parent(Some(parent));

    alias.set_members(db, None);
    source.set_exports(db, None);
    alias.set_export_symbol(db, None);
    assert!(source.tables().is_none());
    assert!(alias.tables().is_none());
    assert_eq!(alias.parent(), Some(parent));

    let members = SymbolTable::new(db);
    alias.set_members(db, Some(members));
    let tail = source.tables().unwrap();
    assert_eq!(alias.tables(), Some(tail));
    assert_eq!(source.members(), Some(members));
    assert_eq!(source.parent(), Some(parent));

    let exports = SymbolTable::new(db);
    let export_symbol = Symbol::new(db, SymbolFlags::Alias, "export");
    source.set_exports(db, Some(exports));
    alias.set_export_symbol(db, Some(export_symbol));
    assert_eq!(source.tables(), Some(tail));
    assert_eq!(alias.exports(), Some(exports));
    assert_eq!(source.export_symbol(), Some(export_symbol));

    source.set_members(db, None);
    alias.set_exports(db, None);
    source.set_export_symbol(db, None);
    assert_eq!(source.tables(), Some(tail));
    assert_eq!(alias.members(), None);
    assert_eq!(source.exports(), None);
    assert_eq!(alias.export_symbol(), None);
}

#[test]
fn instantiated_symbol_shares_data_but_not_identity_or_flags() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let factory = NodeFactory::fresh(db);
    let first = factory.new_identifier("first");
    let second = factory.new_identifier("second");
    let source = Symbol::new(db, SymbolFlags::Property, "original");
    let parent = Symbol::new(db, SymbolFlags::Class, "parent");
    let export = Symbol::new(db, SymbolFlags::Alias, "export");
    source.set_declarations(db, &[first]);
    source.set_value_declaration(db, Some(first));
    source.set_parent(Some(parent));
    source.set_export_symbol(db, Some(export));

    let instance = Symbol::new_shared_data(db, source);
    let nested = Symbol::new_shared_data(db, instance);
    assert!(source.shared_data_owner().is_none());
    assert_eq!(instance.shared_data_owner(), Some(source));
    assert_eq!(nested.shared_data_owner(), Some(source));
    assert_ne!(source, instance);
    assert_ne!(instance, nested);
    assert_ne!(get_symbol_id(source), get_symbol_id(instance));
    assert_ne!(get_symbol_id(instance), get_symbol_id(nested));
    assert_eq!(instance.flags(), SymbolFlags::Property | SymbolFlags::Transient);
    assert_eq!(instance.check_flags(), CheckFlags::None);
    assert_eq!(instance.name(), "original");
    assert_eq!(instance.declarations(), &[first]);
    assert_eq!(instance.value_declaration(), Some(first));
    assert_eq!(instance.parent(), Some(parent));
    assert_eq!(instance.export_symbol(), Some(export));

    // Lazy table creation through either symbol changes the same data.
    assert_eq!(get_members(db, instance), get_members(db, source));
    assert_eq!(get_exports(db, source), get_exports(db, instance));
    let members = SymbolTable::new(db);
    let exports = SymbolTable::new(db);
    instance.set_members(db, Some(members));
    source.set_exports(db, Some(exports));
    assert_eq!(source.members(), Some(members));
    assert_eq!(instance.exports(), Some(exports));

    let aliases = SymbolTable::new(db);
    aliases.set(db, source.name(), source);
    aliases.set(db, "renamed", instance);
    instance.set_declarations(db, &[second]);
    assert_eq!(instance.name(), "original");
    assert_eq!(nested.name(), "original");
    assert_eq!(aliases.lookup("original"), Some(source));
    assert_eq!(aliases.lookup("renamed"), Some(instance));
    assert_eq!(source.declarations(), &[second]);
    // Replacing the first declaration preserves the old value declaration in the tail.
    assert_eq!(instance.value_declaration(), Some(first));
    instance.set_value_declaration(db, Some(second));
    assert_eq!(source.value_declaration(), Some(second));
    instance.set_parent(None);
    source.set_export_symbol(db, None);
    assert_eq!(source.parent(), None);
    assert_eq!(instance.export_symbol(), None);

    source.set_flags(SymbolFlags::Class);
    source.set_check_flags(CheckFlags::Readonly);
    instance.set_check_flags(CheckFlags::None);
    assert_eq!(instance.name(), "original");
    assert_eq!(instance.declarations(), &[second]);
    instance.set_check_flags(CheckFlags::Instantiated | CheckFlags::Late);
    assert_eq!(source.flags(), SymbolFlags::Class);
    assert_eq!(instance.flags(), SymbolFlags::Property | SymbolFlags::Transient);
    assert_eq!(source.check_flags(), CheckFlags::Readonly);
    assert_eq!(instance.check_flags(), CheckFlags::Instantiated | CheckFlags::Late);

    // Neither kind of semantic flags determines the allocation layout.
    instance.set_flags(SymbolFlags::None);
    nested.set_check_flags(CheckFlags::all());
    nested.set_check_flags(CheckFlags::None);
    source.set_check_flags(CheckFlags::all());
    assert_eq!(nested.check_flags().bits(), 0);
    assert_eq!(source.check_flags(), CheckFlags::all());
    assert_eq!(nested.name(), "original");
    assert_eq!(instance.declarations(), &[second]);
    assert!(source.tables().is_some());
    assert!(!source.shares_data());
    assert!(instance.shares_data());
}

#[test]
fn nested_symbol_inherits_selected_flags_from_its_immediate_source() {
    let db = &tsrs_ast::FileStorage::new(8192);
    let owner = Symbol::new_with_check_flags(
        db,
        SymbolFlags::Property,
        "source",
        CheckFlags::Late | CheckFlags::Mapped,
    );
    let first = NodeFactory::fresh(db).new_identifier("first");
    owner.set_declarations(db, &[first]);
    owner.set_value_declaration(db, Some(first));
    owner.set_members(db, Some(SymbolTable::new(db)));
    let inherited = CheckFlags::Readonly
        | CheckFlags::Late
        | CheckFlags::OptionalParameter
        | CheckFlags::RestParameter;
    let instance = Symbol::new_shared_data_with_flags(
        db,
        owner,
        CheckFlags::Readonly | CheckFlags::SyntheticProperty,
        inherited,
    );
    assert_eq!(
        instance.check_flags(),
        CheckFlags::Readonly | CheckFlags::SyntheticProperty | CheckFlags::Late
    );
    let selected = CheckFlags::Readonly | CheckFlags::OptionalParameter | CheckFlags::RestParameter;
    instance.set_check_flags(selected | CheckFlags::DeferredType);
    let nested =
        Symbol::new_shared_data_with_flags(db, instance, CheckFlags::Instantiated, inherited);
    instance.set_check_flags(CheckFlags::None);
    assert_eq!(owner.check_flags(), CheckFlags::Late | CheckFlags::Mapped);
    assert_eq!(nested.check_flags(), CheckFlags::Instantiated | selected);
    assert_eq!(nested.shared_data_owner(), Some(owner));
    assert_eq!(nested.value_declaration(), Some(first));
    assert_eq!(nested.members(), owner.members());
    assert_eq!(nested.declarations(), &[first]);
}

#[test]
fn symbol_constructors_reject_check_flags_that_overlap_layout_bits() {
    let db = &tsrs_ast::FileStorage::new(8192);
    let owner = Symbol::new(db, SymbolFlags::Property, "source");
    for reserved in [SHARED_DATA, 1 << 30, 1 << 29] {
        let invalid = CheckFlags::from_bits_retain(reserved);
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                Symbol::new_with_check_flags(db, SymbolFlags::Property, "new", invalid);
            }))
            .is_err()
        );
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                Symbol::new_shared_data_with_flags(db, owner, invalid, CheckFlags::None);
            }))
            .is_err()
        );
    }
}

#[test]
fn symbol_check_flags_reject_layout_bit_without_changing_data() {
    let db = &tsrs_ast::FileStorage::new(8192);

    for symbol in [
        Symbol::new(db, SymbolFlags::None, ""),
        Symbol::new_shared_data(db, Symbol::new(db, SymbolFlags::Property, "source")),
    ] {
        symbol.set_check_flags(CheckFlags::Readonly);
        let name = symbol.name();
        for reserved in [SHARED_DATA, 1 << 30, 1 << 29] {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                symbol.set_check_flags(CheckFlags::from_bits_retain(reserved));
            }));
            assert!(result.is_err());
            assert_eq!(symbol.check_flags(), CheckFlags::Readonly);
            assert_eq!(symbol.name(), name);
        }
    }
}

#[test]
fn shared_symbol_names_and_layout_survive_check_flag_changes() {
    let db = &tsrs_ast::FileStorage::new(8192);

    for len in [16_383, 65_535] {
        let name = tsrs_core::alloc_str(db, &"x".repeat(len));
        let source = Symbol::new(db, SymbolFlags::Property, name);
        let instance = Symbol::new_shared_data(db, source);
        assert!(std::ptr::eq(instance.name(), name));
        let first = NodeFactory::fresh(db).new_identifier("first");
        let members = SymbolTable::new(db);
        source.set_check_flags(CheckFlags::all());
        instance.set_declarations(db, &[first]);
        instance.set_value_declaration(db, Some(first));
        source.set_members(db, Some(members));
        assert_eq!(source.check_flags(), CheckFlags::all());
        assert_eq!(instance.check_flags(), CheckFlags::None);

        source.set_check_flags(CheckFlags::None);
        instance.set_check_flags(CheckFlags::Readonly);
        assert!(std::ptr::eq(source.name(), name));
        assert!(std::ptr::eq(instance.name(), name));
        assert_eq!(source.check_flags(), CheckFlags::None);
        assert_eq!(instance.check_flags(), CheckFlags::Readonly);
        assert_eq!(instance.members(), Some(members));
        assert_eq!(instance.value_declaration(), Some(first));
        assert_eq!(instance.declarations_and_value_declaration(), (&[first][..], Some(first)));
    }
}

#[test]
fn shared_symbol_keeps_long_declarations_and_value_declaration() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let factory = NodeFactory::fresh(db);
    let first = factory.new_identifier("first");
    let second = factory.new_identifier("second");
    let source = Symbol::new(db, SymbolFlags::Property, "long");
    let declarations = tsrs_core::alloc_vec(db, vec![first; 65536]);
    source.set_declarations_static(db, declarations);
    source.set_value_declaration(db, Some(first));
    let instance = Symbol::new_shared_data(db, source);
    assert_eq!(instance.declarations().as_ptr(), declarations.as_ptr());
    assert_eq!(instance.declarations().len(), declarations.len());
    #[cfg(target_pointer_width = "64")]
    assert!(source.declaration_storage().is_long());
    instance.append_declarations(db, &[second]);
    assert_eq!(source.declarations().len(), 65537);
    assert_eq!(source.declarations()[65536], second);
    instance.set_declarations_static(db, &[]);
    assert_eq!(source.declarations(), &[]);
    assert_eq!(instance.value_declaration(), Some(first));
    instance.set_value_declaration(db, None);
    assert_eq!(source.value_declaration(), None);
}

#[test]
fn name_proxy_uses_the_outer_table_graph() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let region = tsrs_core::arena::Region::new_scratch(4096);
    let _scope = region.enter_scratch();
    let table = SymbolTable::new(db);
    let target = Symbol::new(db, SymbolFlags::Property, "target");
    let before = db.local().used_bytes();
    table.set(db, "alias", target);
    assert_eq!(table.lookup("alias"), Some(target));
    assert_eq!(db.local().used_bytes() - before, size_of::<Symbol>() + size_of::<SymbolData>());
}

#[test]
fn inline_filter_collision_survives_promotion_and_delete() {
    let db = &tsrs_ast::FileStorage::new(8192);

    // Both positions in the table's rejection filter coincide.
    let mut seen = [None; 1024];
    let (a, b) = (0..=1024)
        .find_map(|i| {
            let key = tsrs_core::alloc_str(db, &format!("property_inline_collision_{i:03}"));
            let hash = HashedName::new(key).hash();
            let tag = (hash & 31) | (((hash >> 6) & 31) << 5);
            seen[tag as usize].replace(key).map(|old| (old, key))
        })
        .unwrap();
    let first = Symbol::new(db, SymbolFlags::Property, a);
    let second = Symbol::new(db, SymbolFlags::Property, b);
    let alias = Symbol::new(db, SymbolFlags::Property, "alias");
    let source = SymbolTable::new(db);
    source.set(db, a, first);
    assert_eq!(source.lookup(b), None);
    source.set(db, b, alias);
    assert_eq!(source.lookup(b), Some(alias));
    source.set(db, b, second);
    source.set(db, a, alias);
    for more in [0, 1, 4, 8, 16] {
        let table = source.clone_value();
        table.reserve(more);
        assert_eq!(table.lookup_entry(a), Some((a, alias)));
        assert_eq!(table.lookup_entry(b), Some((b, second)));
        assert_eq!(table.keys(), [a, b]);
        assert_eq!(table.values(), [alias, second]);
        let mut filter = NameFilter::default();
        filter.add_keys(&table);
        assert!(filter.may_contain(HashedName::new(a)));
        assert!(filter.may_contain(HashedName::new(b)));
        table.delete(a);
        assert_eq!(table.entry(0), (b, second));
        assert_eq!(table.insert_if_absent(db, a, first), Ok(1));
        assert_eq!(table.entries(), [(b, second), (a, first)]);
    }
}

#[test]
fn full_key_collision_keeps_both_symbol_slots_after_growth() {
    // Equal 32-bit symbol-map hashes. The two halves of the short name
    // mix in opposite order. Both names must still be compared as text.
    let a = "A123456712345670";
    let b = "GTURSPQV7WTURSPQ";
    assert_eq!(HashedName::new(a).hash(), HashedName::new(b).hash());
    let db = &tsrs_ast::FileStorage::new(8192);
    let first = Symbol::new(db, SymbolFlags::Property, a);
    let second = Symbol::new(db, SymbolFlags::Property, b);
    let instance = Symbol::new_shared_data(db, second);
    let alias = Symbol::new(db, SymbolFlags::Property, "different");
    let table = SymbolTable::new(db);
    table.set(db, a, first);
    assert_eq!(table.lookup(b), None);
    table.set(db, b, alias);
    let query = b.to_owned();
    for len in [2, 3, 5, 9, 17, 48] {
        for i in table.len()..len {
            let name = tsrs_core::alloc_str(db, &format!("member{i}"));
            table.set(db, name, Symbol::new(db, SymbolFlags::Property, name));
        }
        assert_eq!(table.lookup(a), Some(first));
        assert_eq!(table.lookup_entry(&query), Some((b, alias)));
        assert_eq!(table.index_of_hashed(HashedName::new(&query)), Some(1));
        table.set(db, b, second);
        assert_eq!(table.lookup(b), Some(second));
        table.set(db, b, instance);
        instance.set_check_flags(CheckFlags::Readonly);
        assert_eq!(table.lookup_entry(&query), Some((b, instance)));
        assert_eq!(table.lookup(a), Some(first));
        assert_eq!(table.len(), len);
        table.set(db, b, alias);
    }
    table.delete(a);
    assert_eq!(table.lookup(a), None);
    assert_eq!(table.lookup_entry(&query), Some((b, alias)));
    assert_eq!(table.index_of_hashed(HashedName::new(&query)), Some(0));
}

#[test]
fn name_filter_keeps_every_key() {
    let db = &tsrs_ast::FileStorage::new(8192);

    // Linear and indexed tables, keys up to and past 16 bytes, and an odd key (not its symbol's name).
    let small = SymbolTable::new(db);
    let large = SymbolTable::new(db);
    let mut names = Vec::new();
    for i in 0..200 {
        let name = tsrs_core::alloc_str(db, &format!("member{i}{}", "x".repeat(i % 23)));
        names.push(name);
        let table = if i < 10 { &small } else { &large };
        table.set(db, name, Symbol::new(db, SymbolFlags::Property, name));
    }
    small.set(db, "odd", Symbol::new(db, SymbolFlags::Property, "other"));
    names.push("odd");
    let mut filter = NameFilter::default();
    filter.add_keys(&small);
    filter.add_keys(&large);
    for name in names {
        assert!(filter.may_contain(HashedName::new(name)), "{name}");
    }
    assert!(!NameFilter::default().may_contain(HashedName::new("member0")));
}

#[test]
fn index_finds_every_key_through_growth_and_deletes() {
    let db = &tsrs_ast::FileStorage::new(8192);

    // Past the linear limit and 255 entries, presized and grown, with deletes, an odd key and a replaced symbol.
    for presized in [0, 20, 300] {
        let table = if presized == 0 {
            SymbolTable::new(db)
        } else {
            SymbolTable::with_capacity(db, presized)
        };
        let names: Vec<&str> =
            (0..600).map(|i| tsrs_core::alloc_str(db, &format!("k{i}"))).collect();
        let mut expected: Vec<(&str, P<Symbol>)> = Vec::new();
        for (i, &name) in names.iter().enumerate() {
            let symbol = Symbol::new(db, SymbolFlags::Property, if i == 7 { "odd" } else { name });
            table.set(db, name, symbol);
            expected.push((name, symbol));
            if i % 97 == 50 {
                let gone = expected.remove(i / 3).0;
                table.delete(gone);
                assert!(table.lookup(gone).is_none(), "{gone}");
            }
            if i % 89 == 3 {
                let replaced = Symbol::new(db, SymbolFlags::Property, expected[i / 2].0);
                table.set(db, expected[i / 2].0, replaced);
                expected[i / 2].1 = replaced;
            }
            for &(name, symbol) in &expected {
                assert!(table.lookup(name) == Some(symbol), "{name} after {i}");
            }
            assert!(table.lookup("absent").is_none());
        }
        assert_eq!(table.entries(), expected);
    }
}

#[test]
fn reserve_and_insert_if_absent_preserve_order_and_existing_symbols() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let table = SymbolTable::with_capacity_value(2);
    let mut expected = Vec::new();
    for batch in 0..4 {
        table.reserve(20);
        for i in 0..20 {
            let id = batch * 20 + i;
            let name = tsrs_core::alloc_str(db, &format!("sym_{id}"));
            let sym = Symbol::new(db, SymbolFlags::Property, name);
            assert_eq!(table.insert_if_absent(db, name, sym), Ok(id));
            expected.push((name, sym));
            let dup = Symbol::new(db, SymbolFlags::Property, name);
            assert_eq!(table.insert_if_absent(db, name, dup), Err((id, sym)));
        }
    }
    assert_eq!(table.entries(), expected);
}

#[test]
fn cleared_table_refills_in_insertion_order_and_finds_only_new_keys() {
    let db = &tsrs_ast::FileStorage::new(8192);

    // The member-layout scratch table: filled past the linear limit (indexed), cleared, refilled with other names.
    let table = SymbolTable::with_capacity_value(0);
    let name = |prefix: &str, i: usize| tsrs_core::alloc_str(db, &format!("{prefix}{i}"));
    let old: Vec<&str> = (0..40).map(|i| name("old", i)).collect();
    for &n in &old {
        table.set(db, n, Symbol::new(db, SymbolFlags::Property, n));
    }
    table.clear();
    assert!(table.is_empty());
    for (round, count) in [(0, 20), (1, 5)] {
        let mut expected = Vec::new();
        for i in 0..count {
            let n = name(&format!("new{round}_"), i);
            let symbol = Symbol::new(db, SymbolFlags::Property, n);
            assert_eq!(table.insert_if_absent(db, n, symbol), Ok(i));
            expected.push((n, symbol));
        }
        assert_eq!(table.entries(), expected);
        assert_eq!(table.clone_value().entries(), expected);
        for &(n, symbol) in &expected {
            assert!(table.lookup(n) == Some(symbol), "{n}");
        }
        for &n in &old {
            assert!(table.lookup(n).is_none(), "{n}");
        }
        table.clear();
    }
}

#[test]
fn constructed_tables_keep_the_first_slot_and_last_value_for_an_alias() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let first = Symbol::new(db, SymbolFlags::Property, "first");
    let last = Symbol::new(db, SymbolFlags::Property, "last");
    let alias = "a long property name with unicode λ";
    for count in [0, 2, 5, 11, 22] {
        let mut entries = vec![(alias, first)];
        for i in 0..count {
            let name = tsrs_core::alloc_str(db, &format!("field{i}"));
            entries.push((name, first));
        }
        entries.push((alias, last));
        let table = SymbolTable::from_entries(db, entries.into_iter());
        let key = String::from(alias);
        assert_eq!(table.len(), count + 1);
        assert_eq!(table.index_of_hashed(HashedName::new(&key)), Some(0));
        assert_eq!(table.lookup_entry(&key), Some((alias, last)));
        assert_eq!(table.lookup_hashed(HashedName::new(&key)), Some(last));
        table.delete(&key);
        assert_eq!(table.lookup(&key), None);
        if count > 0 {
            assert_eq!(table.lookup_entry("field0"), Some(("field0", first)));
            assert_eq!(table.index_of_hashed(HashedName::new("field0")), Some(0));
        }
    }
}

#[test]
fn proxy_replacement_preserves_the_key_during_index_growth() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let table = SymbolTable::new(db);
    let key = "a long property name with unicode λ";
    let direct = Symbol::new(db, SymbolFlags::Property, key);
    let other = Symbol::new(db, SymbolFlags::Property, "target");
    table.set(db, key, direct);
    table.set(db, key, other);
    for i in 0..256 {
        let name = tsrs_core::alloc_str(db, &format!("field{i}"));
        table.insert_if_absent(db, name, other).unwrap();
    }
    let mut filter = NameFilter::default();
    filter.add_keys(&table);
    assert!(filter.may_contain(HashedName::new(key)));
    assert_eq!(table.lookup_hashed(HashedName::new(key)), Some(other));
    assert!(table.lookup("target").is_none());
    let snapshot = table.clone_value();
    table.set(db, key, direct);
    table.reserve(4096);
    assert_eq!(table.lookup(key), Some(direct));
    assert_eq!(snapshot.lookup(key), Some(other));
    table.delete(key);
    assert_eq!(table.lookup("field255"), Some(other));
    assert!(table.lookup(key).is_none());
}

#[test]
fn cleared_linear_table_grows_and_tracks_deletes() {
    let db = &tsrs_ast::FileStorage::new(8192);

    for size in [1, 4, 8, 16] {
        let table = SymbolTable::with_capacity(db, size);
        let symbol = Symbol::new(db, SymbolFlags::Property, "first");
        table.set(db, "first", symbol);
        table.clear();
        table.reserve(16);
        assert!(table.is_empty());
        table.set(db, "second", symbol);
        assert_eq!(table.lookup("first"), None);
        assert_eq!(table.lookup("second"), Some(symbol));
        assert_eq!(table.len(), 1);
        table.delete("second");
        assert!(table.is_empty());
        assert_eq!(table.len(), 0);
        table.reserve(32);
        assert_eq!(table.entries().len(), 0);
    }
}

#[test]
fn cloned_table_keeps_its_filter_and_entries_across_clear() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let table = SymbolTable::new(db);
    let symbol = Symbol::new(db, SymbolFlags::Property, "source");
    table.set(db, "alias", symbol);
    let snapshot = table.clone_table(db);
    table.clear_and_free();
    assert!(!table.has("alias"));
    assert_eq!(snapshot.lookup_hashed(HashedName::new("alias")), Some(symbol));
    let other = Symbol::new(db, SymbolFlags::Property, "other");
    table.set(db, "other", other);
    assert_eq!(table.lookup("other"), Some(other));
    assert!(!snapshot.has("other"));
}

#[test]
fn layout_snapshots_keep_first_symbols_and_slots_after_reuse() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let mut members = LayoutMembers::default();
    let symbols: Vec<_> = (0..80)
        .map(|i| {
            Symbol::new(db, SymbolFlags::Property, tsrs_core::alloc_str(db, &format!("field{i}")))
        })
        .collect();
    for len in [80, 0, 1, 2, 3, 4, 8, 16, 17, 32] {
        for &symbol in &symbols[..len] {
            assert!(members.insert(symbol));
            assert!(!members.insert(Symbol::new(db, SymbolFlags::Method, symbol.name())));
        }
        let snapshot = members.clone();
        members.clear();
        assert!(members.is_empty());
        assert_eq!(snapshot.len(), len);
        assert_eq!(snapshot.values(), symbols[..len]);
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(snapshot.as_slice(), &symbols[..len]);
            assert_eq!(members.as_slice(), &[]);
        }
        let mut filter = NameFilter::default();
        filter.add_layout_keys(&snapshot);
        for (i, &symbol) in symbols[..len].iter().enumerate() {
            let key = HashedName::new(symbol.name());
            assert!(filter.may_contain(key));
            assert_eq!(snapshot.index_of_hashed(key), Some(i));
            assert_eq!(snapshot.symbol_at(i), symbol);
        }
        assert_eq!(snapshot.index_of_hashed(HashedName::new("missing")), None);
    }
}

#[test]
fn checker_batches_keep_instances_and_long_names_live_across_refills() {
    let long = "x".repeat(1 << 16);
    let db = &tsrs_ast::FileStorage::new(8192);
    let (first, last) = {
        let batch = tsrs_ast::SymbolBatches::default();
        let create =
            |name| Symbol::new_in(db, Some(&batch), SymbolFlags::Property, name, CheckFlags::Late);
        let instance = |source| {
            Symbol::new_shared_in(
                db,
                Some(&batch),
                source,
                CheckFlags::Instantiated,
                CheckFlags::Late,
            )
        };
        let first = create(&long);
        let mut last = instance(first);
        for _ in 0..64 {
            let short = create("short");
            let copy = instance(short);
            assert_ne!(copy, short);
            assert_eq!(copy.name(), "short");
            last = instance(last);
        }
        (first, last)
    };
    let node = NodeFactory::fresh(db).new_identifier("declared");
    first.set_declarations(db, &[node]);
    assert_eq!(first.name(), long);
    assert_eq!(last.name(), long);
    assert_eq!(last.declarations(), &[node]);
    assert_eq!(last.check_flags(), CheckFlags::Instantiated | CheckFlags::Late);
}

#[test]
fn copying_declarations_keeps_a_snapshot_and_the_receivers_value() {
    let db = &tsrs_ast::FileStorage::new(8192);
    let factory = NodeFactory::fresh(db);
    let first = factory.new_identifier("first");
    let second = factory.new_identifier("second");
    let source = Symbol::new(db, SymbolFlags::Property, "original");
    let target = Symbol::new(db, SymbolFlags::Property, "copy");
    let declarations = tsrs_core::alloc_vec(db, vec![first; 65536]);
    source.set_declarations_static(db, declarations);
    let before = db.local().used_bytes();
    target.copy_declarations_from(db, source);
    assert_eq!(db.local().used_bytes(), before);
    assert!(std::ptr::eq(target.declarations(), declarations));
    target.set_value_declaration(db, Some(first));
    source.set_declarations(db, &[second]);
    assert!(std::ptr::eq(target.declarations(), declarations));
    target.copy_declarations_from(db, source);
    assert_eq!(target.declarations(), &[second]);
    assert_eq!(target.value_declaration(), Some(first));
    assert_eq!(source.value_declaration(), None);
}

#[test]
fn property_copies_only_the_members_declarations_parent_and_value() {
    let db = &FileStorage::new(8192);
    let factory = NodeFactory::fresh(db);
    let first = factory.new_identifier("a");
    let second = factory.new_identifier("b");
    let owner = Symbol::new(db, SymbolFlags::Method, "m");
    let member = Symbol::new_shared_data(db, owner);
    let parent = Symbol::new(db, SymbolFlags::Class, "C");
    let batches = SymbolBatches::default();
    member.set_parent(Some(parent));
    owner.set_declarations(db, &[first, second]);
    for value in [Some(first), Some(second), None, Some(first)] {
        owner.set_value_declaration(db, value);
        let property = Symbol::new_property_in(db, &batches, member, CheckFlags::Readonly);
        assert!(!property.shares_data());
        assert_eq!(
            property.flags(),
            SymbolFlags::Method | SymbolFlags::Property | SymbolFlags::Transient
        );
        assert_eq!(property.name(), "m");
        assert_eq!(property.check_flags(), CheckFlags::Readonly);
        assert_eq!(property.parent(), Some(parent));
        assert_eq!(property.value_declaration(), value);
        assert!(std::ptr::eq(property.declarations(), owner.declarations()));
        property.set_parent(None);
        property.set_declarations(db, &[]);
        assert_eq!(owner.parent(), Some(parent));
        assert_eq!(owner.value_declaration(), value);
        assert_eq!(owner.declarations(), &[first, second]);
        assert_eq!(property.value_declaration(), value);
    }
}

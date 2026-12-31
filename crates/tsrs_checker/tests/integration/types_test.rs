use tsrs_ast::Symbol;
use tsrs_ast::SymbolFlags;
use tsrs_checker::*;
use tsrs_core::P;

#[test]
fn compact_type_node_links_keep_nil_distinct_from_empty() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    let t1 =
        Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(1), IntrinsicType::default());
    let t2 =
        Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(2), IntrinsicType::default());
    let links = TypeNodeLinks::default();
    links.resolved_type.set(Some(t1));
    assert!(links.outer_type_parameters().is_none());
    links.set_outer_type_parameters(db, None);
    assert!(links.outer_type_parameter_record().is_none());

    links.set_outer_type_parameters(db, Some(&[]));
    assert_eq!(links.outer_type_parameters().unwrap().len(), 0);
    let header = links.outer_type_parameter_record().unwrap();
    let list = db.local_records().alloc_slice(&[t1, t2]);
    links.set_outer_type_parameters(db, Some(list));
    assert_eq!(links.outer_type_parameter_record(), Some(header));
    assert_eq!(links.outer_type_parameters().unwrap().as_ptr(), list.as_ptr());
    for _ in 0..1024 {
        let other = TypeNodeLinks::default();
        other.set_outer_type_parameters(db, Some(list));
    }
    let fork = links.clone();
    assert_ne!(fork.outer_type_parameter_record(), Some(header));
    assert_eq!(fork.resolved_type.replace(Some(t2)), Some(t1));
    fork.set_outer_type_parameters(db, Some(&[]));
    assert_eq!(fork.outer_type_parameters(), Some(&[][..]));
    assert_eq!(fork.resolved_type.get(), Some(t2));
    assert_eq!(links.outer_type_parameters(), Some(list));
    assert_eq!(links.resolved_type.get(), Some(t1));
    links.set_outer_type_parameters(db, None);
    assert!(links.outer_type_parameters().is_none());
    assert_eq!(links.resolved_type.get(), Some(t1));
}

#[test]
fn compact_signature_extra_keeps_optional_state_independent() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    let t1 =
        Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(1), IntrinsicType::default());
    let t2 =
        Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(2), IntrinsicType::default());
    let no_predicate = db.local_records().alloc_dropless(TypePredicate::default());
    let predicate = db.local_records().alloc_dropless(TypePredicate::default());
    let sig = db.record(Signature::default());
    sig.flags.set(SignatureFlags::HasRestParameter);
    sig.resolved_return_type.set(Some(t1));
    assert!(sig.rare.tail().is_none());
    assert!(sig.type_parameters_option().is_none());
    assert_eq!(sig.type_parameters(), []);
    sig.set_type_parameters(db, None);
    sig.set_this_parameter(db, None);
    sig.set_composite(db, None);
    sig.set_resolved_type_predicate(db, None, no_predicate);
    assert!(sig.rare.tail().is_none());
    sig.set_resolved_type_predicate(db, Some(no_predicate), no_predicate);
    assert!(sig.rare.tail().is_none());
    assert_eq!(sig.resolved_type_predicate(no_predicate), Some(no_predicate));
    assert_eq!(sig.flags(), SignatureFlags::HasRestParameter);
    sig.set_type_parameters(db, Some(&[]));
    assert_eq!(sig.resolved_type_predicate(no_predicate), Some(no_predicate));
    sig.set_resolved_type_predicate(db, None, no_predicate);
    assert!(sig.resolved_type_predicate(no_predicate).is_none());
    assert!(sig.type_parameters_option().is_some());
    let tail = sig.rare.tail().unwrap();
    let list = db.local_records().alloc_slice(&[t1, t2]);
    sig.set_type_parameters(db, Some(list));
    assert_eq!(sig.rare.tail(), Some(tail));
    assert_eq!(sig.type_parameters().as_ptr(), list.as_ptr());
    let this_parameter = Symbol::new(db.config, SymbolFlags::None, "");
    let composite = db.local_records().alloc_dropless(CompositeSignature::default());
    sig.set_this_parameter(db, Some(this_parameter));
    sig.set_composite(db, Some(composite));
    sig.set_isolated_signature_type(db, Some(t2));
    sig.set_resolved_type_predicate(db, Some(predicate), no_predicate);
    assert_eq!(sig.rare.tail(), Some(tail));

    let clone = db.record(Signature::default());
    clone.set_type_parameters(db, sig.type_parameters_option());
    clone.set_this_parameter(db, sig.this_parameter());
    clone.set_composite(db, sig.composite());
    assert_ne!(clone.rare.tail(), sig.rare.tail());
    assert_eq!(clone.type_parameters(), list);
    assert_eq!(clone.this_parameter(), Some(this_parameter));
    assert_eq!(clone.composite(), Some(composite));
    assert!(clone.isolated_signature_type().is_none());
    assert!(clone.resolved_type_predicate(no_predicate).is_none());
    clone.set_this_parameter(db, None);
    assert_eq!(sig.this_parameter(), Some(this_parameter));

    for _ in 0..1024 {
        let other = db.record(Signature::default());
        other.set_type_parameters(db, Some(list));
        other.set_resolved_type_predicate(db, Some(predicate), no_predicate);
    }
    assert_eq!(sig.rare.tail(), Some(tail));
    assert_eq!(sig.type_parameters(), list);
    assert_eq!(sig.isolated_signature_type(), Some(t2));
    assert_eq!(sig.resolved_type_predicate(no_predicate), Some(predicate));
    sig.set_resolved_type_predicate(db, Some(no_predicate), no_predicate);
    assert_eq!(sig.resolved_type_predicate(no_predicate), Some(no_predicate));
    sig.set_resolved_type_predicate(db, None, no_predicate);
    assert!(sig.resolved_type_predicate(no_predicate).is_none());
    sig.set_type_parameters(db, None);
    sig.set_this_parameter(db, None);
    sig.set_composite(db, None);
    assert_eq!(sig.rare.tail(), Some(tail));
    assert!(sig.type_parameters_option().is_none());
    assert_eq!(sig.resolved_return_type.get(), Some(t1));
    assert_eq!(sig.flags(), SignatureFlags::HasRestParameter);
}

#[test]
fn union_and_intersection_caches_keep_independent_tails() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    let union = UnionType::default();
    let intersection = IntersectionType::default();
    assert!(union.property_cache(false).is_none());
    assert!(intersection.property_cache(true).is_none());

    let first = union.property_cache_for_write(db, false);
    let second = intersection.property_cache_for_write(db, true);
    assert_ne!(first, second);
    assert!(union.property_cache(true).is_none());
    assert!(intersection.property_cache(false).is_none());

    let third = union.property_cache_for_write(db, true);
    let fourth = intersection.property_cache_for_write(db, false);
    assert_ne!(first, third);
    assert_ne!(second, fourth);
    assert_eq!(union.property_cache(false), Some(first));
    assert_eq!(intersection.property_cache(true), Some(second));
    assert_eq!(union.property_cache(true), Some(third));
    assert_eq!(intersection.property_cache(false), Some(fourth));
    assert!(union.origin().is_none());
}

#[test]
fn anonymous_object_views_agree_for_plain_instantiated_and_callable_types() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);
    for (index, flags) in
        [ObjectFlags::None, ObjectFlags::Instantiated, ObjectFlags::SingleSignatureType]
            .into_iter()
            .enumerate()
    {
        let expected = if flags.is_empty() { 40 } else { 56 };
        let flags = flags | ObjectFlags::Anonymous;
        let before = db.local_records().used_bytes();
        let ty = Type::alloc(
            db,
            TypeFlags::Object,
            flags,
            TypeId(index as u32 + 1),
            ObjectType::default(),
        );
        if cfg!(target_pointer_width = "64") && !tsrs_core::sharedgraph::COMPILED_IN {
            assert_eq!(db.local_records().used_bytes() - before, expected);
        }
        assert_eq!(ty.data_tag(), <ObjectType as TypePayload>::TAG);
        assert_eq!(ty.object_flags(), flags);
        assert!(ty.target().is_none());
        let view = ty.as_object_type();
        assert!(std::ptr::eq(ty.data().as_object_type().unwrap(), view));
        let structured: &StructuredType<'_, '_> = view;
        assert!(std::ptr::eq(ty.as_structured_type(), structured));
        assert!(ty.try_as_type_reference().is_none());
    }
}

#[test]
fn typed_payloads_survive_arena_growth() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    let mut next_id = 1;
    macro_rules! type_case {
        ($payload:ty, $cast:ident, $bases:expr) => {{
            let t = Type::alloc(
                db,
                TypeFlags::Any,
                ObjectFlags::None,
                TypeId(next_id),
                <$payload>::default(),
            );
            next_id += 1;
            let payload = std::ptr::from_ref(t.$cast()).addr();
            assert_eq!(t.data_tag(), <$payload as TypePayload>::TAG);
            // All payloads share the same semantic flags. Only the record variant chooses the view.
            assert_eq!(t.flags(), TypeFlags::Any);
            assert_eq!(std::ptr::from_ref(t.$cast()).addr(), payload);
            (t, $bases)
        }};
    }

    // constrained, structured, object, reference, interface, union/intersection.
    // Rust keeps structured base constraints in the checker, rather than in the payload.
    let cases = [
        type_case!(IntrinsicType, as_intrinsic_type, [false, false, false, false, false, false]),
        type_case!(LiteralType, as_literal_type, [false, false, false, false, false, false]),
        type_case!(
            UniqueESSymbolType,
            as_unique_es_symbol_type,
            [false, false, false, false, false, false]
        ),
        type_case!(TypeParameter, as_type_parameter, [true, false, false, false, false, false]),
        type_case!(IndexType, as_index_type, [true, false, false, false, false, false]),
        type_case!(
            IndexedAccessType,
            as_indexed_access_type,
            [true, false, false, false, false, false]
        ),
        type_case!(
            TemplateLiteralType,
            as_template_literal_type,
            [true, false, false, false, false, false]
        ),
        type_case!(
            StringMappingType,
            as_string_mapping_type,
            [true, false, false, false, false, false]
        ),
        type_case!(
            SubstitutionType,
            as_substitution_type,
            [true, false, false, false, false, false]
        ),
        type_case!(ConditionalType, as_conditional_type, [true, false, false, false, false, false]),
        type_case!(ObjectType, as_object_type, [false, true, true, false, false, false]),
        type_case!(TypeReference, as_type_reference, [false, true, true, true, false, false]),
        type_case!(InterfaceType, as_interface_type, [false, true, true, true, true, false]),
        type_case!(TupleType, as_tuple_type, [false, true, true, true, true, false]),
        type_case!(
            InstantiationExpressionType,
            as_instantiation_expression_type,
            [false, true, true, false, false, false]
        ),
        type_case!(MappedType, as_mapped_type, [false, true, true, false, false, false]),
        type_case!(
            ReverseMappedType,
            as_reverse_mapped_type,
            [false, true, true, false, false, false]
        ),
        type_case!(
            EvolvingArrayType,
            as_evolving_array_type,
            [false, true, true, false, false, false]
        ),
        type_case!(UnionType, as_union_type, [false, true, false, false, false, true]),
        type_case!(
            IntersectionType,
            as_intersection_type,
            [false, true, false, false, false, true]
        ),
    ];
    for (t, expected) in cases {
        assert_eq!(
            [
                t.try_as_constrained_type().is_some(),
                t.try_as_structured_type().is_some(),
                t.try_as_object_type().is_some(),
                t.try_as_type_reference().is_some(),
                t.try_as_interface_type().is_some(),
                t.try_as_union_or_intersection_type().is_some(),
            ],
            expected,
            "{:?}",
            t.data_tag()
        );
    }

    let first = cases[0].0;
    let first_payload = std::ptr::from_ref(first.as_intrinsic_type());
    for _ in 0..1024 {
        let _ = Type::alloc(
            db,
            TypeFlags::Any,
            ObjectFlags::None,
            TypeId(next_id),
            IntrinsicType::default(),
        );
        next_id += 1;
    }
    assert_eq!(first.id(), TypeId(1));
    assert_eq!(std::ptr::from_ref(first.as_intrinsic_type()), first_payload);
}

type SymbolFields<'db> = (
    Option<P<'db, Symbol<'db>>>,
    Option<P<'db, tsrs_checker::mapper::TypeMapper<'db, 'db>>>,
    Option<P<'db, Type<'db, 'db>>>,
    Option<P<'db, Type<'db, 'db>>>,
    Option<P<'db, Type<'db, 'db>>>,
);
fn fields<'db>(l: &ValueSymbolLinks<'db, 'db>, symbol: P<'db, Symbol<'db>>) -> SymbolFields<'db> {
    (l.target(symbol), l.mapper(), l.containing_type(), l.name_type(), l.write_type())
}

#[test]
fn value_symbol_links_synthetic_mode_keeps_every_field() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    let t1 =
        Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(1), IntrinsicType::default());
    let t2 =
        Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(2), IntrinsicType::default());
    let s = Symbol::new(db.config, SymbolFlags::Property, "p");
    let m = new_simple_type_mapper(&tsrs_checker::MapperPool::new(db), t1, t2);

    // A synthetic property: containing and name type in the words of target and mapper, then a target moves them.
    let l = ValueSymbolLinks::default();
    l.set_containing_type(db, Some(t1));
    l.set_name_type(db, Some(t2));
    l.set_target(db, None);
    assert_eq!(fields(&l, s), (None, None, Some(t1), Some(t2), None));
    l.set_write_type(db, Some(t1));
    assert_eq!(fields(&l, s), (None, None, Some(t1), Some(t2), Some(t1)));
    l.set_mapper(db, Some(m));
    assert_eq!(fields(&l, s), (None, Some(m), Some(t1), Some(t2), Some(t1)));
    l.set_target(db, Some(s));
    l.set_containing_type(db, None);
    assert_eq!(fields(&l, s), (Some(s), Some(m), None, Some(t2), Some(t1)));

    // An instantiated symbol keeps containing/name types in the tail.
    let l = ValueSymbolLinks::default();
    l.set_target(db, Some(s));
    l.set_name_type(db, Some(t2));
    l.set_target(db, None);
    l.set_containing_type(db, Some(t1));
    assert_eq!(fields(&l, s), (None, None, Some(t1), Some(t2), None));
    l.set_mapper(db, Some(m));
    assert_eq!(fields(&l, s), (None, Some(m), Some(t1), Some(t2), None));
}

#[test]
fn forked_value_symbol_links_own_their_promoted_tail() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    let t1 =
        Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(1), IntrinsicType::default());
    let t2 =
        Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(2), IntrinsicType::default());
    let t3 =
        Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(3), IntrinsicType::default());
    let target = Symbol::new(db.config, SymbolFlags::Property, "p");
    let mapper = new_simple_type_mapper(&tsrs_checker::MapperPool::new(db), t1, t2);

    let mut seed = IdLinkStore::<ValueSymbolLinks>::default();
    let links = seed.get(1);
    links.set_target(db, Some(target));
    links.set_mapper(db, Some(mapper));
    links.set_containing_type(db, Some(t1));
    links.set_name_type(db, Some(t2));
    links.set_write_type(db, Some(t3));
    let original = (Some(target), Some(mapper), Some(t1), Some(t2), Some(t3));
    assert_eq!(fields(links, target), original);

    let mut fork = seed.clone();
    let copied = fork.get(1);
    assert_eq!(fields(copied, target), original);
    copied.set_target(db, None);
    copied.set_mapper(db, None);
    copied.set_containing_type(db, None);
    copied.set_name_type(db, None);
    copied.set_write_type(db, None);
    assert_eq!(fields(copied, target), (None, None, None, None, None));
    assert_eq!(fields(seed.get(1), target), original);
}

#[test]
fn synthetic_types_preserve_seed_slots_when_forked() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    let mut seed = SyntheticTypes::default();
    let t = Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(1), IntrinsicType::default());
    let shared = seed.insert(t);
    let mut fork = seed.fork();
    assert_eq!(fork.get(shared), t);
    let seed_id = seed.insert(t);
    let fork_id = fork.insert(t);
    assert_eq!(seed_id.slot, fork_id.slot);
    assert_ne!(seed_id.checker, fork_id.checker);
    assert_eq!(fork.get(fork_id), t);
}

#[test]
#[should_panic(expected = "synthetic expression belongs to another checker")]
fn synthetic_types_reject_foreign_slot_with_same_index() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    let mut seed = SyntheticTypes::default();
    let t = Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(1), IntrinsicType::default());
    let mut fork = seed.fork();
    fork.insert(t);
    let foreign = seed.insert(t);
    fork.get(foreign);
}

#[test]
fn signature_arity_retains_full_width_at_inline_boundaries() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);
    let no_predicate = db.local_records().alloc_dropless(TypePredicate::default());
    for n in [
        0,
        1,
        125,
        126,
        127,
        128,
        254,
        255,
        256,
        65_533,
        65_534,
        65_535,
        65_536,
        1_000_000,
        u32::MAX as usize - 1,
    ] {
        let sig = Signature::new_with_arity(db, n);
        assert_eq!(sig.min_argument_count(), n);
        assert_eq!(sig.resolved_min_argument_count(), None);
        assert_eq!(sig.rare.tail().is_none(), n < 255);
        for resolved in [n, 3, 125, 126, 127, 128, 254, 255, 65_535, 100_000, 0] {
            sig.set_resolved_type_predicate(db, Some(no_predicate), no_predicate);
            sig.set_resolved_min_argument_count(db, resolved);
            assert_eq!(sig.resolved_type_predicate(no_predicate), Some(no_predicate));
            sig.set_resolved_type_predicate(db, None, no_predicate);
            assert_eq!(sig.resolved_type_predicate(no_predicate), None);
            assert_eq!(sig.resolved_min_argument_count(), Some(resolved));
            assert_eq!(sig.min_argument_count(), n);
        }
    }
}

#[test]
fn symbol_links_keep_both_pairs_when_cloned() {
    let config = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config);
    let a = Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(1), IntrinsicType::default());
    let b = Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(2), IntrinsicType::default());
    let target = Symbol::new(db.config, SymbolFlags::Property, "p");
    let mapper = new_simple_type_mapper(&tsrs_checker::MapperPool::new(db), a, b);
    assert!(b.to_bits() >= 1 << 34);
    assert!(mapper.to_bits() >= 1 << 34);

    for synthetic_first in [false, true] {
        let links = ValueSymbolLinks::default();
        if synthetic_first {
            links.set_containing_type(db, Some(a));
            links.set_name_type(db, Some(b));
            assert_eq!(fields(&links, target), (None, None, Some(a), Some(b), None));
        }
        links.set_target(db, Some(target));
        links.set_mapper(db, Some(mapper));
        if !synthetic_first {
            assert_eq!(fields(&links, target), (Some(target), Some(mapper), None, None, None));
            links.set_name_type(db, Some(b));
            links.set_containing_type(db, Some(a));
        }
        let fork = links.clone();
        fork.set_target(db, None);
        fork.set_name_type(db, None);
        assert_eq!(fields(&fork, target), (None, Some(mapper), Some(a), None, None));
        assert_eq!(fields(&links, target), (Some(target), Some(mapper), Some(a), Some(b), None));
    }
}

#[test]
fn an_instantiated_target_survives_promotion_and_a_fork() {
    let storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&storage);
    let a = Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(1), IntrinsicType::default());
    let b = Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(2), IntrinsicType::default());
    let source = Symbol::new(db.config, SymbolFlags::Property, "p");
    let first = Symbol::new_shared_data(db.config, source);
    let mapper = new_simple_type_mapper(&tsrs_checker::MapperPool::new(db), a, b);
    for target in [source, first] {
        let symbol = Symbol::new_shared_data(db.config, target);
        let links = ValueSymbolLinks::instantiated(db, symbol, target, mapper, None);
        assert_eq!(fields(&links, symbol), (Some(target), Some(mapper), None, None, None));
        links.set_write_type(db, Some(a));
        let fork = links.clone();
        fork.set_target(db, None);
        fork.set_write_type(db, Some(b));
        assert_eq!(fields(&links, symbol), (Some(target), Some(mapper), None, None, Some(a)));
        assert_eq!(fields(&fork, symbol), (None, Some(mapper), None, None, Some(b)));
    }
}

#[test]
fn mapped_keys_and_origins_survive_writes_and_checker_forks() {
    let storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&storage);
    let a = Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(1), IntrinsicType::default());
    let b = Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(2), IntrinsicType::default());
    let source = Symbol::new(db.config, SymbolFlags::Property, "p");
    let other = Symbol::new(db.config, SymbolFlags::Property, "q");
    for key in [a, b] {
        let links = ValueSymbolLinks::mapped(db, b, a, key, Some(source));
        let fork = links.clone();
        fork.set_name_type(db, Some(b));
        assert_eq!(fork.mapped_key(), Some(key));
        assert_eq!(fork.synthetic_origin(), Some(source));
        fork.set_origin(db, other);
        fork.set_mapped_key(db, b);
        assert_eq!(links.name_type(), Some(a));
        assert_eq!(links.mapped_key(), Some(key));
        assert_eq!(links.synthetic_origin(), Some(source));
        assert_eq!(fork.synthetic_origin(), Some(other));
        assert_eq!(fork.mapped_key(), Some(b));
        assert_eq!(fork.containing_type(), Some(b));
    }
    let spread = ValueSymbolLinks::default();
    spread.set_origin(db, source);
    assert_eq!(spread.synthetic_origin(), Some(source));
    assert_eq!(spread.target(other), None);
    spread.set_name_type(db, Some(a));
    assert_eq!(spread.synthetic_origin(), Some(source));
    assert_eq!(spread.mapped_key(), None);
}

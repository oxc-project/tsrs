use tsrs_checker::inference::new_inference_info;
use tsrs_checker::*;
use tsrs_core::P;

fn mapper_type<'db: 'cx, 'cx>(
    db: tsrs_checker::CheckerDb<'db, 'cx>,
    id: u32,
) -> P<'cx, Type<'db, 'cx>> {
    Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(id), IntrinsicType::default())
}

#[test]
fn pair_mapper_keeps_both_slices_and_uses_the_first_match() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);
    let pool = MapperPool::new(db);

    let a = mapper_type(db, 1);
    let b = mapper_type(db, 2);
    let other = mapper_type(db, 1);
    let sources = db.local_records().alloc_slice(&[a, b]);
    let targets = db.local_records().alloc_slice(&[b, a]);
    let mapper = new_array_type_mapper(db, sources, targets);
    let another = new_array_type_mapper(db, sources, targets);
    assert_ne!(mapper, another);
    assert_eq!(mapper.kind(), TypeMapperKind::Array);
    assert!(!mapper.maps_this_only());
    assert_eq!(mapper.map_known(a), Some(b));
    assert_eq!(mapper.map_known(b), Some(a));
    assert_eq!(mapper.map_known(other), Some(other));
    let duplicate = new_array_type_mapper(db, db.local_records().alloc_slice(&[a, a]), targets);
    assert_eq!(duplicate.map_known(a), Some(b));

    assert!(!mapper.escaped());
    escape_mapper(new_merged_type_mapper(&pool, mapper, duplicate));
    assert!(mapper.escaped());
    assert!(duplicate.escaped());
    assert!(!another.escaped());
    let TypeMapperData::Array { sources: stored_sources, targets: stored_targets } = mapper.data()
    else {
        panic!("pair must decode as an array");
    };
    assert!(std::ptr::eq(stored_sources, sources));
    assert!(std::ptr::eq(stored_targets, targets));
}

#[test]
fn copied_pairs_survive_reusing_the_target_buffer() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);
    let a = mapper_type(db, 1);
    let b = mapper_type(db, 2);
    let sources = db.local_records().alloc_slice(&[a, b]);
    let (swapped, same) = {
        let mut buffer = [b, a];
        let first = new_array_type_mapper_copying_targets(db, sources, &buffer);
        buffer.swap(0, 1);
        (first, new_array_type_mapper_copying_targets(db, sources, &buffer))
    };
    assert_eq!(swapped.map_known(a), Some(b));
    assert_eq!(swapped.map_known(b), Some(a));
    assert_eq!(same.map_known(a), Some(a));
    assert_eq!(same.map_known(b), Some(b));
    let TypeMapperData::Array { sources: kept, targets } = swapped.data() else {
        panic!("pair must decode as an array");
    };
    assert!(std::ptr::eq(kept, sources));
    assert_eq!(targets, [b, a]);
}

#[test]
fn pair_mapper_preserves_unaligned_and_longer_target_slices() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    let a = mapper_type(db, 1);
    let b = mapper_type(db, 2);
    let c = mapper_type(db, 3);
    let sources = db.local_records().alloc_slice(&[a, b]);
    let all = db.local_records().alloc_slice(&[c, b, a]);
    // On 32-bit targets the second slot may only be four-byte aligned.
    let pair: &[P<Type>; 2] = all[1..].try_into().unwrap();
    for targets in [pair.as_slice(), all] {
        let mapper = new_array_type_mapper(db, sources, targets);
        assert_eq!(mapper.map_known(a), Some(targets[0]));
        assert_eq!(mapper.map_known(b), Some(targets[1]));
        assert_eq!(mapper.map_known(c), Some(c));
        let TypeMapperData::Array { sources: stored_sources, targets: stored_targets } =
            mapper.data()
        else {
            panic!("fallback must decode as an array");
        };
        assert!(std::ptr::eq(stored_sources, sources));
        assert!(std::ptr::eq(stored_targets, targets));
    }
}

#[test]
fn compact_mapper_kinds_and_payloads_survive_arena_growth() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);
    let pool = MapperPool::new(db);

    assert_eq!(std::mem::size_of::<TypeMapper>(), 2 * std::mem::size_of::<usize>());
    let source = Type::alloc(
        db,
        TypeFlags::TypeParameter,
        ObjectFlags::None,
        TypeId(1),
        TypeParameter::default(),
    );
    let target =
        Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(2), IntrinsicType::default());
    let other =
        Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(3), IntrinsicType::default());
    let parameter = source.as_type_parameter();
    assert!(!parameter.is_this_type());
    parameter.set_is_this_type(true);
    assert!(parameter.is_this_type());
    parameter.set_is_this_type(false);
    assert!(!parameter.is_this_type());
    parameter.set_is_this_type(true);

    let simple = new_simple_type_mapper(&pool, source, target);
    let array = new_array_type_mapper(
        db,
        db.local_records().alloc_slice(&[source, other]),
        db.local_records().alloc_slice(&[target, source]),
    );
    let this_array = new_array_type_mapper(
        db,
        db.local_records().alloc_slice(&[source]),
        db.local_records().alloc_slice(&[target]),
    );
    let merged = new_merged_type_mapper(&pool, simple, array);
    let array_to_single =
        new_array_to_single_type_mapper(db, db.local_records().alloc_slice(&[source]), target);
    let factory = tsrs_ast::NodeFactory::fresh(db.config);
    let parent = factory.new_type_reference_node(factory.new_identifier("Foo"), None);
    let deferred = new_deferred_type_mapper(db, db.local_records().alloc_slice(&[source]), parent);
    assert_eq!(deferred.map_known(source), None);
    assert_eq!(deferred.map_known(other), Some(other));
    let function = new_function_type_mapper(db, |_, t| t);
    let composite = new_composite_type_mapper(&pool, array, simple);

    assert_eq!(simple.kind(), TypeMapperKind::Simple);
    assert_eq!(array.kind(), TypeMapperKind::Array);
    assert_eq!(merged.kind(), TypeMapperKind::Merged);
    for mapper in [array_to_single, deferred, function, composite] {
        assert_eq!(mapper.kind(), TypeMapperKind::Unknown);
    }
    for mapper in [simple, this_array, array_to_single, deferred] {
        assert!(mapper.maps_this_only());
    }
    for mapper in [array, merged, function, composite] {
        assert!(!mapper.maps_this_only());
    }

    for i in 4..1028 {
        let t =
            Type::alloc(db, TypeFlags::Any, ObjectFlags::None, TypeId(i), IntrinsicType::default());
        new_simple_type_mapper(&pool, t, other);
    }
    assert!(
        matches!(simple.data(), TypeMapperData::Simple { source: s, target: t } if s == source && t == target)
    );
    assert!(
        matches!(array.data(), TypeMapperData::Array { sources, targets } if sources == [source, other] && targets == [target, source])
    );
    assert!(
        matches!(merged.data(), TypeMapperData::Merged { m1, m2 } if m1 == simple && m2 == array)
    );
    assert!(
        matches!(array_to_single.data(), TypeMapperData::ArrayToSingle { sources, target: t } if sources == [source] && t == target)
    );
    assert!(
        matches!(deferred.data(), TypeMapperData::Deferred { sources, parent: p } if sources == [source] && p == parent)
    );
    assert!(matches!(function.data(), TypeMapperData::Function { .. }));
    assert!(
        matches!(composite.data(), TypeMapperData::Composite { m1, m2 } if m1 == array && m2 == simple)
    );
}

#[test]
fn cloned_inference_context_keeps_the_external_callback_after_region_drop() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);
    let pool = MapperPool::new(db);

    let parameter = Type::alloc(
        db,
        TypeFlags::TypeParameter,
        ObjectFlags::None,
        TypeId(1),
        TypeParameter::default(),
    );
    let callback: TypeComparer = &|_, _, _, _| Ternary::TRUE;
    let clone = {
        let region = tsrs_core::arena::Region::new(4096);
        let context = {
            let _scope = region.enter();
            Checker::new_inference_context_worker(
                db,
                &[new_inference_info(db, parameter)],
                None,
                InferenceFlags::None,
                callback,
            )
        };
        Checker::clone_inference_context(&pool, Some(context), InferenceFlags::None).unwrap()
    };
    assert!(std::ptr::eq(clone.external_comparer().unwrap(), callback));
    assert_eq!(clone.inferences.get()[0].type_parameter(), parameter);
}

#[test]
fn lazy_inference_mappers_follow_the_context_across_nested_regions() {
    use tsrs_core::arena::Region;

    fn check() {
        let config_storage = tsrs_tsoptions::ConfigStorage::new();
        let db = &tsrs_checker::CheckerStorage::new(&config_storage);

        let context = db.local_records().alloc_dropless(InferenceContext::default());
        let (fixing, non_fixing) = {
            let _outer = Region::new_scratch(4096).enter();
            let scratch = Region::new_scratch(4096).enter_scratch();
            let fixing = context.mapper(db).unwrap();
            assert!(db.local_records().contains(context.addr()));
            assert!(db.local_records().contains(fixing.addr()));
            assert!(!db.config.local().contains(fixing.addr()));
            let temp_config = tsrs_tsoptions::ConfigStorage::new();
            let local_db = &tsrs_checker::CheckerStorage::new(&temp_config);
            let local = local_db.local_records().alloc_dropless(InferenceContext::default());
            let other = local.mapper(local_db).unwrap();
            assert!(local_db.local_records().contains(other.addr()));
            assert!(!db.local_records().contains(other.addr()));
            assert!(!local_db.local_records().contains(fixing.addr()));
            drop(scratch);
            let non_fixing = context.non_fixing_mapper(db).unwrap();
            assert!(db.local_records().contains(non_fixing.addr()));
            (fixing, non_fixing)
        };
        assert!(db.local_records().contains(fixing.addr()));
        assert!(db.local_records().contains(non_fixing.addr()));
        assert_eq!(context.own_mappers(), [Some(fixing), Some(non_fixing)]);
        assert!(
            matches!(fixing.data(), TypeMapperData::Inference { n, fixing: true } if n == context)
        );
        assert!(
            matches!(non_fixing.data(), TypeMapperData::Inference { n, fixing: false } if n == context)
        );
    }

    check();
    let _owner = Region::new_scratch(4096).enter();
    check();
}

#[test]
fn inference_mappers_keep_identity_and_context_alive() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);
    let pool = MapperPool::new(db);

    let parameter = Type::alloc(
        db,
        TypeFlags::TypeParameter,
        ObjectFlags::None,
        TypeId(1),
        TypeParameter::default(),
    );
    let info = new_inference_info(db, parameter);
    let context = Checker::new_inference_context_worker(
        db,
        &[info],
        None,
        InferenceFlags::None,
        &|_, _, _, _| Ternary::TRUE,
    );
    if tsrs_core::lazymembers::lazy_inference_mappers() {
        assert_eq!(context.own_mappers(), [None, None]);
    }
    let fixing = context.mapper(db).unwrap();
    let non_fixing = context.non_fixing_mapper(db).unwrap();
    assert_ne!(fixing, non_fixing);
    assert_eq!(context.mapper(db), Some(fixing));
    assert_eq!(context.non_fixing_mapper(db), Some(non_fixing));
    assert!(matches!(fixing.data(), TypeMapperData::Inference { n, fixing: true } if n == context));
    assert!(
        matches!(non_fixing.data(), TypeMapperData::Inference { n, fixing: false } if n == context)
    );

    let clone =
        Checker::clone_inference_context(&pool, Some(context), InferenceFlags::None).unwrap();
    assert_ne!(clone.inferences.get()[0], info);
    assert_eq!(clone.inferences.get()[0].type_parameter(), parameter);
    assert_ne!(clone.mapper(db).unwrap(), fixing);
    escape_mapper(fixing);
    assert!(context.escaped());
    assert!(non_fixing.escaped());
    let snapshot =
        InferenceSnapshot::capture(&pool, Some(context), InferenceFlags::NoDefault).unwrap();
    let retained = snapshot.retain_mapper(db);
    snapshot.recycle(&pool);
    let TypeMapperData::Inference { n: retained_context, fixing: true } = retained.data() else {
        panic!("expected a fixing inference mapper");
    };
    assert_ne!(retained_context, context);
    assert_ne!(retained_context.inferences.get()[0], info);
    assert!(retained_context.escaped());
    assert!(retained.escaped());
    for _ in 0..1024 {
        let snapshot =
            InferenceSnapshot::capture(&pool, Some(context), InferenceFlags::None).unwrap();
        snapshot.recycle(&pool);
    }
    assert_eq!(retained_context.mapper(db), Some(retained));
    assert_eq!(retained_context.inferences.get()[0].type_parameter(), parameter);
    assert!(retained_context.non_fixing_mapper(db).unwrap().escaped());
    assert!(matches!(fixing.data(), TypeMapperData::Inference { n, fixing: true } if n == context));
    assert!(
        matches!(non_fixing.data(), TypeMapperData::Inference { n, fixing: false } if n == context)
    );
}

#[test]
fn direct_mapper_probes_share_the_active_type_id_table() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    let a = mapper_type(db, 1);
    let b = mapper_type(db, 2);
    let mut cache = clearablemap::ActiveMapperCache::default();
    let ids = [0, 1, 8, 15, 16, 17, 92, u32::MAX];
    for _ in 0..2 {
        for id in ids {
            let key = checker_11::get_active_mapper_cache_key(mapper_type(db, id), None);
            assert_eq!(cache.insert_id_if_absent(TypeId(id), a), None);
            assert_eq!(cache.insert_id_if_absent(TypeId(id), b), Some(a));
            assert_eq!(cache.get(key), Some(a));
            cache.insert(key, b);
            assert_eq!(cache.insert_id_if_absent(TypeId(id), a), Some(b));
        }
        for id in ids {
            let key = checker_11::get_active_mapper_cache_key(mapper_type(db, id), None);
            assert_eq!(cache.get(key), Some(b));
        }
        cache.clear();
    }
}

#[test]
fn active_mapper_cache_reuses_storage_without_reviving_old_results() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    let a = mapper_type(db, 1);
    let b = mapper_type(db, 2);
    let mut cache = clearablemap::ActiveMapperCache::default();
    let keys: Vec<_> = (1u32..=1024)
        .flat_map(|i| {
            [
                checker_11::get_active_mapper_cache_key(mapper_type(db, i), None),
                CacheHashKey::hash_128(&i.to_ne_bytes()),
            ]
        })
        .collect();
    assert!(cache.is_empty());
    for chunk in [4, 8, 100, 512, 2048, 3] {
        for &key in &keys[..chunk] {
            assert_eq!(cache.get(key), None);
            cache.insert(key, a);
        }
        for &key in &keys[..chunk] {
            assert_eq!(cache.get(key), Some(a));
            cache.insert(key, b);
            assert_eq!(cache.get(key), Some(b));
        }
        cache.clear();
        cache.clear();
        cache.insert(CacheHashKey::default(), b);
        for &key in &keys {
            assert_eq!(cache.get(key), None);
        }
        assert_eq!(cache.get(CacheHashKey::default()), Some(b));
        cache.clear();
    }
}

#[test]
fn array_mappers_keep_slice_identity_and_copy_temporary_targets() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);
    let a = mapper_type(db, 1);
    let b = mapper_type(db, 2);
    let c = mapper_type(db, 3);
    let other = mapper_type(db, 1);
    let mut keys = [a; 33];
    let mut values = [c; 33];
    keys[..5].copy_from_slice(&[a, b, a, c, b]);
    values[..5].copy_from_slice(&[b, c, c, a, b]);
    for len in (1..=17).chain([32, 33]) {
        let sources = db.local_records().alloc_slice(&keys[..len]);
        let targets = db.local_records().alloc_slice(&values[..len]);
        let m = new_array_type_mapper(db, sources, targets);
        let TypeMapperData::Array { sources: xs, targets: ys } = m.data() else {
            panic!("expected array mapper")
        };
        assert!(std::ptr::eq(xs, sources));
        assert!(std::ptr::eq(ys, targets));
        let mut buf = targets.to_vec();
        let copy = new_array_type_mapper_copying_targets(db, sources, &buf);
        buf.fill(a);
        for mapper in [m, copy] {
            assert!(!mapper.escaped());
            escape_mapper(mapper);
            assert!(mapper.escaped());
            let TypeMapperData::Array { sources: x, targets: y } = mapper.data() else {
                panic!("expected array mapper");
            };
            assert!(std::ptr::eq(x, sources));
            assert_eq!(y, targets);
            assert_eq!(mapper.map_known(a), Some(b));
            assert_eq!(mapper.map_known(b), Some(if len >= 2 { c } else { b }));
            assert_eq!(mapper.map_known(other), Some(other));
            assert_eq!(mapper.map_known(c), Some(if len >= 4 { a } else { c }));
            assert_eq!(mapper.kind(), TypeMapperKind::Array);
        }
    }
}

#[test]
fn inference_lists_borrow_singletons_and_keep_merged_slices() {
    let lists = tsrs_core::arena::GraphArena::<()>::new(4096);
    let storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&storage);
    let context = InferenceContext::default();
    let a = new_inference_info(db, mapper_type(db, 1));
    let b = new_inference_info(db, mapper_type(db, 2));
    let source = db.local_records().alloc_slice(&[a, b]);
    for list in [&source[..1], source, &source[1..1], &source[1..]] {
        context.inferences.set(&lists, list);
        assert!(std::ptr::eq(context.inferences.get(), list));
    }
}

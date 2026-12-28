use tsrs_checker::inference::new_inference_info;
use tsrs_checker::*;
use tsrs_core::{P, alloc_slice};

fn mapper_type(id: u32) -> P<Type> {
    Type::alloc(TypeFlags::Any, ObjectFlags::None, TypeId(id), IntrinsicType::default())
}

#[test]
fn pair_mapper_keeps_both_slices_and_uses_the_first_match() {
    let a = mapper_type(1);
    let b = mapper_type(2);
    let other = mapper_type(1);
    let sources = alloc_slice(&[a, b]);
    let targets = tsrs_core::alloc([b, a]);
    assert_eq!(P::try_from_ref(targets), Some(P::from_ref(targets)));
    let mapper = new_array_type_mapper(sources, targets);
    let another = new_array_type_mapper(sources, targets);
    assert_ne!(mapper, another);
    assert_eq!(mapper.kind(), TypeMapperKind::Array);
    assert!(!mapper.maps_this_only());
    assert_eq!(mapper.map_known(a), Some(b));
    assert_eq!(mapper.map_known(b), Some(a));
    assert_eq!(mapper.map_known(other), Some(other));
    let duplicate = new_array_type_mapper(alloc_slice(&[a, a]), targets);
    assert_eq!(duplicate.map_known(a), Some(b));

    assert!(!mapper.escaped());
    escape_mapper(new_merged_type_mapper(mapper, duplicate));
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
fn pair_mapper_preserves_unaligned_and_longer_target_slices() {
    let a = mapper_type(1);
    let b = mapper_type(2);
    let c = mapper_type(3);
    let sources = alloc_slice(&[a, b]);
    let all = tsrs_core::alloc([c, b, a]);
    // Skipping one four-byte handle places this pair between compressed handle positions.
    let pair: &[P<Type>; 2] = all[1..].try_into().unwrap();
    assert_eq!(P::try_from_ref(pair).is_none(), tsrs_core::COMPRESSED_PTRS);
    for targets in [pair.as_slice(), all.as_slice()] {
        let mapper = new_array_type_mapper(sources, targets);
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
    assert_eq!(
        std::mem::size_of::<TypeMapper>(),
        if std::mem::size_of::<tsrs_core::P<Type>>() == 4 { 16 } else { 24 }
    );
    let source = Type::alloc(
        TypeFlags::TypeParameter,
        ObjectFlags::None,
        TypeId(1),
        TypeParameter::default(),
    );
    let target =
        Type::alloc(TypeFlags::Any, ObjectFlags::None, TypeId(2), IntrinsicType::default());
    let other = Type::alloc(TypeFlags::Any, ObjectFlags::None, TypeId(3), IntrinsicType::default());
    source.as_type_parameter().is_this_type.set(true);

    let simple = new_simple_type_mapper(source, target);
    let array =
        new_array_type_mapper(alloc_slice(&[source, other]), alloc_slice(&[target, source]));
    let this_array = new_array_type_mapper(alloc_slice(&[source]), alloc_slice(&[target]));
    let merged = new_merged_type_mapper(simple, array);
    let array_to_single = new_array_to_single_type_mapper(alloc_slice(&[source]), target);
    let factory = tsrs_ast::NodeFactory::default();
    let parent = factory.new_type_reference_node(factory.new_identifier("Foo"), None);
    let deferred = new_deferred_type_mapper(alloc_slice(&[source]), parent);
    assert_eq!(deferred.map_known(source), None);
    assert_eq!(deferred.map_known(other), Some(other));
    let function = new_function_type_mapper(|_, t| t);
    let composite = new_composite_type_mapper(array, simple);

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
        let t = Type::alloc(TypeFlags::Any, ObjectFlags::None, TypeId(i), IntrinsicType::default());
        new_simple_type_mapper(t, other);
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
    let parameter = Type::alloc(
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
                &[new_inference_info(parameter)],
                None,
                InferenceFlags::None,
                callback,
            )
        };
        Checker::clone_inference_context(Some(context), InferenceFlags::None).unwrap()
    };
    assert!(std::ptr::eq(clone.external_comparer().unwrap(), callback));
    assert_eq!(clone.inferences.get()[0].type_parameter(), parameter);
}

#[test]
fn lazy_inference_mappers_follow_the_context_across_nested_regions() {
    use tsrs_core::arena::Region;
    use tsrs_core::ptr::allocated_here;

    fn check() {
        let context = P::new(InferenceContext::default());
        let (fixing, non_fixing) = {
            let _outer = Region::new_scratch(4096).enter();
            let scratch = Region::new_scratch(4096).enter_scratch();
            let fixing = context.mapper().unwrap();
            assert!(!allocated_here(fixing));
            let local = P::new(InferenceContext::default());
            assert!(allocated_here(local.mapper().unwrap()));
            drop(scratch);
            let non_fixing = context.non_fixing_mapper().unwrap();
            assert!(!allocated_here(non_fixing));
            (fixing, non_fixing)
        };
        assert!(allocated_here(fixing));
        assert!(allocated_here(non_fixing));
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
    let parameter = Type::alloc(
        TypeFlags::TypeParameter,
        ObjectFlags::None,
        TypeId(1),
        TypeParameter::default(),
    );
    let info = new_inference_info(parameter);
    let context = Checker::new_inference_context_worker(
        &[info],
        None,
        InferenceFlags::None,
        &|_, _, _, _| Ternary::TRUE,
    );
    if tsrs_core::lazymembers::lazy_inference_mappers() {
        assert_eq!(context.own_mappers(), [None, None]);
    }
    let fixing = context.mapper().unwrap();
    let non_fixing = context.non_fixing_mapper().unwrap();
    assert_ne!(fixing, non_fixing);
    assert_eq!(context.mapper(), Some(fixing));
    assert_eq!(context.non_fixing_mapper(), Some(non_fixing));
    assert!(matches!(fixing.data(), TypeMapperData::Inference { n, fixing: true } if n == context));
    assert!(
        matches!(non_fixing.data(), TypeMapperData::Inference { n, fixing: false } if n == context)
    );

    let clone = Checker::clone_inference_context(Some(context), InferenceFlags::None).unwrap();
    assert_ne!(clone.inferences.get()[0], info);
    assert_eq!(clone.inferences.get()[0].type_parameter(), parameter);
    assert_ne!(clone.mapper().unwrap(), fixing);
    escape_mapper(fixing);
    assert!(context.escaped());
    assert!(non_fixing.escaped());
    let retained =
        Checker::with_inference_snapshot(Some(context), InferenceFlags::NoDefault, |snapshot| {
            snapshot.unwrap().retain_mapper()
        });
    let TypeMapperData::Inference { n: retained_context, fixing: true } = retained.data() else {
        panic!("expected a fixing inference mapper");
    };
    assert_ne!(retained_context, context);
    assert_ne!(retained_context.inferences.get()[0], info);
    assert!(retained_context.escaped());
    assert!(retained.escaped());
    for _ in 0..1024 {
        Checker::with_inference_snapshot(Some(context), InferenceFlags::None, |snapshot| {
            assert!(snapshot.is_some());
        });
    }
    assert_eq!(retained_context.mapper(), Some(retained));
    assert_eq!(retained_context.inferences.get()[0].type_parameter(), parameter);
    assert!(retained_context.non_fixing_mapper().unwrap().escaped());
    assert!(matches!(fixing.data(), TypeMapperData::Inference { n, fixing: true } if n == context));
    assert!(
        matches!(non_fixing.data(), TypeMapperData::Inference { n, fixing: false } if n == context)
    );
}

#[test]
fn direct_mapper_probes_share_the_active_type_id_table() {
    let a = mapper_type(1);
    let b = mapper_type(2);
    let mut cache = clearablemap::ActiveMapperCache::default();
    let ids = [0, 1, 8, 15, 16, 17, 92, u32::MAX];
    for _ in 0..2 {
        for id in ids {
            let key = checker_11::get_active_mapper_cache_key(mapper_type(id), None);
            assert_eq!(cache.insert_id_if_absent(TypeId(id), a), None);
            assert_eq!(cache.insert_id_if_absent(TypeId(id), b), Some(a));
            assert_eq!(cache.get(key), Some(a));
            cache.insert(key, b);
            assert_eq!(cache.insert_id_if_absent(TypeId(id), a), Some(b));
        }
        for id in ids {
            let key = checker_11::get_active_mapper_cache_key(mapper_type(id), None);
            assert_eq!(cache.get(key), Some(b));
        }
        cache.clear();
    }
}

#[test]
fn active_mapper_cache_reuses_storage_without_reviving_old_results() {
    let a = mapper_type(1);
    let b = mapper_type(2);
    let mut cache = clearablemap::ActiveMapperCache::default();
    let keys: Vec<_> = (1u32..=1024)
        .flat_map(|i| {
            [
                checker_11::get_active_mapper_cache_key(mapper_type(i), None),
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

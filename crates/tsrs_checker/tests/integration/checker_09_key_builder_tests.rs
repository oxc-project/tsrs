use tsrs_checker::checker_09::*;
use tsrs_checker::*;
use tsrs_core::P;

fn types<'db: 'cx, 'cx>(
    db: tsrs_checker::CheckerDb<'db, 'cx>,
    count: usize,
) -> Vec<P<'cx, Type<'db, 'cx>>> {
    (0..count)
        .map(|i| {
            Type::alloc(
                db,
                TypeFlags::Any,
                ObjectFlags::None,
                TypeId(u32::try_from(i + 1).unwrap()),
                IntrinsicType::default(),
            )
        })
        .collect()
}

#[test]
fn type_list_keys_keep_the_go_byte_stream_across_spills() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    for count in [0, 1, 46, 47, 256, 4096] {
        let types = types(db, count);
        let prefix = "x".repeat(count);
        let mut expected = prefix.as_bytes().to_vec();
        expected.push(17);
        expected.extend_from_slice(&123u32.to_le_bytes());
        expected.extend_from_slice(&(count as u64).to_le_bytes());
        for t in &types {
            expected.extend_from_slice(&t.id.0.to_le_bytes());
        }
        expected.extend_from_slice(b"suffix");

        let mut builder = KeyBuilder::default();
        builder.write_string(&prefix);
        builder.write_byte(17);
        builder.write_uint32(123);
        builder.write_types(&types);
        builder.write_string("suffix");
        let hash = CacheHashKey::hash_128(&expected);
        assert_eq!(builder.hash(), hash, "type count {count}");
        assert_eq!(builder.hash(), hash, "repeat hash, type count {count}");

        builder.write_byte(b'!');
        expected.push(b'!');
        assert_eq!(builder.hash(), CacheHashKey::hash_128(&expected));
    }
}

#[test]
fn type_list_keys_reserve_before_spilling() {
    let config_storage = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config_storage);

    for count in [0, 1, 8, 46, 47, 256, 4096] {
        let types = types(db, count);
        let size = 8 + 4 * count;
        let mut builder = KeyBuilder::default();
        builder.write_types(&types);
        assert_eq!(builder.overflow_buffer.is_some(), size > builder.inline_buffer.len());
        let pointer = builder.overflow_buffer.as_ref().map(Vec::as_ptr);
        if let Some(overflow) = &builder.overflow_buffer {
            assert!(overflow.capacity() >= size, "type count {count}");
        }
        let mut expected = Vec::with_capacity(size);
        expected.extend_from_slice(&(count as u64).to_le_bytes());
        for t in &types {
            expected.extend_from_slice(&t.id.0.to_le_bytes());
        }
        assert_eq!(builder.hash(), CacheHashKey::hash_128(&expected));
        assert_eq!(builder.overflow_buffer.as_ref().map(Vec::as_ptr), pointer);
        assert_eq!(builder.hash(), CacheHashKey::hash_128(&expected));
        assert_eq!(get_type_list_key(&types), CacheHashKey::hash_128(&expected));
    }
}

#[test]
fn object_cache_preserves_both_words_when_the_high_word_changes() {
    use tsrs_checker::packedmap::ObjectInstantiations;
    let prefix = u128::from(u64::MAX) << 64;
    let mut map = ObjectInstantiations::default();
    for i in 0..512_u128 {
        map.insert(CacheHashKey::from_u128(prefix | i), i);
    }
    let seed = map.clone();
    let low = CacheHashKey::from_u128(1);
    assert_eq!(map.get(&low), None);
    map.insert(low, 512);
    map.insert(low, 513);
    for i in 0..512_u128 {
        let key = CacheHashKey::from_u128(prefix | i);
        assert_eq!(map.get(&key), Some(i));
        assert_eq!(seed.get(&key), Some(i));
    }
    assert_eq!(map.get(&low), Some(513));
    assert_eq!(seed.get(&low), None);
}

#[test]
fn pair_and_general_cache_keys_with_equal_low_words_fork_independently() {
    use tsrs_checker::packedmap::TypeSetCache;
    let config = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config);
    let types = types(db, 4);
    let short = CacheHashKey::from_u128((7_u128 << 64) | 8);
    let other = CacheHashKey::from_u128((9_u128 << 64) | 8);
    let mut seed = TypeSetCache::<7>::default();
    seed.insert(short, types[0]);
    seed.insert(other, types[1]);
    assert_eq!(seed.get(&short), Some(types[0]));
    assert_eq!(seed.get(&other), Some(types[1]));
    // Native maps only search their own entries. A shared-graph build
    // also reads through to the seed after it is frozen by fork().
    if !tsrs_core::sharedgraph::COMPILED_IN {
        seed.insert(short, types[2]);
        assert_eq!(seed.get(&short), Some(types[2]));
        assert_eq!(seed.get(&other), Some(types[1]));
        seed.insert(other, types[3]);
        assert_eq!(seed.get(&short), Some(types[2]));
        assert_eq!(seed.get(&other), Some(types[3]));
        return;
    }
    let mut left = seed.fork();
    let mut right = seed.fork();
    left.insert(short, types[2]);
    right.insert(other, types[3]);
    assert_eq!(left.get(&short), Some(types[2]));
    assert_eq!(left.get(&other), Some(types[1]));
    assert_eq!(right.get(&short), Some(types[0]));
    assert_eq!(right.get(&other), Some(types[3]));
}

#[test]
fn pair_cache_replaces_reduced_and_direct_results_after_growth() {
    use tsrs_checker::packedmap::TypeSetCache;
    let config = tsrs_tsoptions::ConfigStorage::new();
    let db = &tsrs_checker::CheckerStorage::new(&config);
    let inputs = types(db, 258);
    let mut cache = TypeSetCache::<UNION_PAIR_HI>::default();
    let mut entries = Vec::new();
    for (i, pair) in inputs.windows(2).enumerate() {
        let key = get_union_key(pair, None, AliasArg::None);
        let result = Type::alloc(
            db,
            TypeFlags::Union,
            ObjectFlags::None,
            TypeId(u32::try_from(i + 1000).unwrap()),
            UnionType::new(db, pair),
        );
        let initial = if i % 2 == 0 { result } else { pair[0] };
        cache.insert(key, initial);
        entries.push((key, result, initial));
    }
    for &(key, _, initial) in &entries {
        assert_eq!(cache.get(&key), Some(initial));
    }
    for &(key, result, _) in &entries {
        // A different pair can also be the reduced result. Its two
        // constituent IDs cannot stand in for the original key.
        for replacement in [result, inputs[0], result, entries[0].1, inputs[1], result] {
            cache.insert(key, replacement);
            assert_eq!(cache.get(&key), Some(replacement));
        }
    }
    for &(key, result, _) in &entries {
        assert_eq!(cache.get(&key), Some(result));
    }
    if tsrs_core::sharedgraph::COMPILED_IN {
        let mut left = cache.fork();
        let right = cache.fork();
        for &(key, result, _) in &entries {
            left.insert(key, inputs[0]);
            assert_eq!(left.get(&key), Some(inputs[0]));
            assert_eq!(right.get(&key), Some(result));
            left.insert(key, result);
            assert_eq!(left.get(&key), Some(result));
        }
    }
}

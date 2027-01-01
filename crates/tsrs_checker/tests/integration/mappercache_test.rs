use tsrs_checker::mappercache::MapperCache;
use tsrs_checker::*;
use tsrs_core::P;

fn types<'db: 'cx, 'cx>(db: CheckerDb<'db, 'cx>, count: u32) -> Vec<P<'cx, Type<'db, 'cx>>> {
    (1..=count)
        .map(|id| {
            Type::alloc(
                db,
                TypeFlags::Any,
                ObjectFlags::None,
                TypeId(id.wrapping_mul(77)),
                IntrinsicType::default(),
            )
        })
        .collect()
}

#[test]
fn a_cleared_mapper_cache_holds_nothing_of_before() {
    let config = tsrs_tsoptions::ConfigStorage::new();
    let db = &CheckerStorage::new(&config);
    let types = types(db, 300);
    let mut cache = MapperCache::default();
    for round in 0..400usize {
        let n = round * 37 % 300;
        assert!(cache.is_empty());
        for i in 0..n {
            assert!(cache.get(types[i]).is_none());
            cache.insert(types[i], types[(i + round) % 300]);
            cache.insert(types[i / 2], types[round % 300]);
        }
        for i in 0..300 {
            let expected = match i {
                _ if i >= n => None,
                _ if i <= (n - 1) / 2 => Some(types[round % 300]),
                _ => Some(types[(i + round) % 300]),
            };
            assert!(cache.get(types[i]) == expected, "round {round}, type {i}");
        }
        for place in [0, 5, 63, usize::MAX] {
            let t = types[299];
            assert!(!cache.holds_parameter(t, place, t) && cache.holds_parameter(t, place, t));
        }
        cache.clear();
        if round % 7 == 0 {
            // As if this were one of the last generations.
            cache.generation = u32::MAX - 1;
            cache.insert(types[1], types[1]);
            cache.clear();
            assert_eq!(cache.generation, 0);
        }
    }
}

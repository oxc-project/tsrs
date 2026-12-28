use tsrs_module::types::ModeAwareCacheKey;

use tsrs_core::ModuleKind;

use tsrs_module::cache::*;

#[test]
fn mode_aware_cache_get_borrows_name_and_checks_mode() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let mut cache = ModeAwareCache::default();
    cache.insert(ModeAwareCacheKey::new(db, "pkg", ModuleKind::ES_NEXT), 1);
    cache.insert(ModeAwareCacheKey::new(db, "pkg", ModuleKind::COMMON_JS), 2);

    assert_eq!(mode_aware_cache_get(&cache, "pkg", ModuleKind::ES_NEXT), Some(&1));
    assert_eq!(mode_aware_cache_get(&cache, "pkg", ModuleKind::COMMON_JS), Some(&2));
    assert_eq!(mode_aware_cache_get(&cache, "other", ModuleKind::ES_NEXT), None);
}

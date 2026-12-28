// Port of the content-mapped parse cache cases of project/refcountcache_test.go.

use tsrs_ast::{ContentMapperSourceFileInfo, SourceFileParseOptions};
use tsrs_compiler::DuplicateSourceFile;
use tsrs_core::ScriptKind;
use tsrs_core::tspath::Path;
use tsrs_project::parsecache::{
    ContentMappedFileInput, ContentMappedInputs, ContentMappedParseCacheKey,
    content_mapped_parse_cache_key_for_duplicate, content_mapped_parse_cache_key_for_file,
    new_content_mapped_parse_cache,
};
use tsrs_project::refcountcache::RefCountCacheOptions;

fn parse_options(file_name: &str) -> SourceFileParseOptions {
    SourceFileParseOptions {
        file_name: file_name.to_string(),
        path: Path::new(file_name.to_string()),
        ..Default::default()
    }
}

fn input(file_name: &str, text: &str) -> ContentMappedFileInput {
    ContentMappedFileInput {
        parse_options: parse_options(file_name),
        text: text.to_owned(),
        script_kind: ScriptKind::TS,
    }
}

// refcountcache_test.go:22
#[test]
fn content_mapped_parse_cache_bundle_lifetime() {
    let cache = new_content_mapped_parse_cache(RefCountCacheOptions::default());
    let key = ContentMappedParseCacheKey {
        source_file_parse_options: parse_options("/component.vue"),
        hash: 0,
    };

    // The cache owns the complete transform result as one value, so reuse preserves every file's identity.
    let acquired = cache
        .acquire_or_error(&key, 0, || {
            Ok::<_, ()>(ContentMappedInputs {
                canonical: Some(input("/component.vue", "export {};")),
                supplemental: vec![
                    input("/component.vue.0.ts", "const a = 0;"),
                    input("/component.vue.1.ts", "const b = 1;"),
                ],
            })
        })
        .unwrap();
    let reused = cache
        .acquire_or_error(&key, 0, || -> Result<ContentMappedInputs, ()> {
            panic!("cached bundle should be reused")
        })
        .unwrap();
    let canonical = acquired.canonical().unwrap();
    assert!(canonical.same_file(reused.canonical().unwrap()));
    assert_eq!(canonical.text(), "export {};");
    assert_eq!(canonical.script_kind(), ScriptKind::TS);
    assert_eq!(canonical.diagnostic_codes().len(), 0);
    assert_eq!(acquired.supplemental().len(), 2);
    assert_eq!(reused.supplemental().len(), 2);
    for (first, second) in acquired.supplemental().zip(reused.supplemental()) {
        assert!(first.same_file(second));
        assert!(!first.same_file(canonical));
    }
    let options = std::ptr::from_ref(canonical.parse_options());
    let region = tsrs_core::arena::Region::containing(options.addr()).unwrap().weak();

    // Canonical and supplemental files share the bundle's refcount and disappear after its final release.
    drop(acquired);
    assert!(cache.has(&key));
    assert!(region.upgrade().is_some());
    {
        let mut files = reused.supplemental();
        assert_eq!(files.next().unwrap().file_name(), "/component.vue.0.ts");
        assert_eq!(files.next().unwrap().text(), "const b = 1;");
    }
    drop(reused);
    assert!(!cache.has(&key));
    assert!(region.upgrade().is_none());
}

#[test]
fn mapped_input_producers_keep_the_callers_allocation_target() {
    use tsrs_core::arena::{Region, current_region};
    use tsrs_core::ptr::allocated_here;

    let cache = new_content_mapped_parse_cache(RefCountCacheOptions::default());
    let key = ContentMappedParseCacheKey {
        source_file_parse_options: parse_options("/input.vue"),
        hash: 0,
    };
    let root = Region::new(4096);
    let base = root.enter();
    let caller = Region::new_scratch(4096);
    let scope = caller.enter_scratch();
    let Err(error) = cache.acquire_or_error(&key, 0, || Err(tsrs_core::P::new(42u64))) else {
        panic!("the failed producer must not publish an entry");
    };
    assert!(allocated_here(error));
    assert_eq!(*error, 42);
    assert!(!cache.has(&key));
    let lease = cache
        .acquire_or_error(&key, 0, || {
            assert!(current_region().unwrap().ptr_eq(&caller));
            Ok::<_, ()>(ContentMappedInputs {
                canonical: None,
                supplemental: vec![input("/input.vue.0.ts", "export {};")],
            })
        })
        .unwrap();
    assert!(current_region().unwrap().ptr_eq(&caller));
    let file = lease.supplemental().next().unwrap();
    let options = std::ptr::from_ref(file.parse_options());
    let owner = Region::containing(options.addr()).unwrap();
    assert!(!owner.ptr_eq(&root));
    assert!(Region::containing(file.text().as_ptr().addr()).unwrap().ptr_eq(&owner));
    let saved = owner.weak();
    drop(owner);
    drop(scope);
    drop(caller);
    drop(base);
    drop(root);
    assert!(saved.upgrade().is_some());
    assert!(lease.canonical().is_none());
    assert_eq!(file.text(), "export {};");
    drop(lease);
    assert!(saved.upgrade().is_none());
}

#[test]
fn a_failed_or_unwinding_transform_leaves_the_cache_ready_to_retry() {
    let cache = new_content_mapped_parse_cache(RefCountCacheOptions::default());
    let key = ContentMappedParseCacheKey {
        source_file_parse_options: parse_options("/retry.vue"),
        hash: 0,
    };
    assert!(cache.acquire_or_error(&key, 0, || Err(())).is_err());
    assert!(!cache.has(&key));
    let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = cache.acquire_or_error(&key, 0, || -> Result<ContentMappedInputs, ()> {
            panic!("aborted transform")
        });
    }));
    assert!(failure.is_err());
    assert!(!cache.has(&key));
    let lease = cache
        .acquire_or_error(&key, 0, || {
            Ok::<_, ()>(ContentMappedInputs {
                canonical: Some(input("/retry.vue", "")),
                supplemental: Vec::new(),
            })
        })
        .unwrap();
    assert_eq!(lease.canonical().unwrap().file_name(), "/retry.vue");
    drop(lease);
    assert!(!cache.has(&key));
}

// refcountcache_test.go:49
#[test]
fn content_mapped_parse_cache_key_reconstruction() {
    let acquire_options = parse_options("/component.box");
    let mut mapped_options = acquire_options.clone();
    mapped_options.external_module_indicator_options.force = true;
    let hash = xxhash_rust::xxh3::xxh3_128(b"cache key");
    let file = tsrs_parser::parse_source_file(mapped_options.clone(), "export {};", ScriptKind::TS);
    file.hash.set(hash);
    file.set_content_mapper_info(ContentMapperSourceFileInfo {
        content_mapper: "mapper".into(),
        parse_options: acquire_options.clone(),
        ..Default::default()
    });
    let expected =
        ContentMappedParseCacheKey { source_file_parse_options: acquire_options.clone(), hash };
    assert_eq!(content_mapped_parse_cache_key_for_file(file), expected);

    let duplicate = DuplicateSourceFile {
        parse_options: mapped_options,
        content_mapper_parse_options: acquire_options,
        hash,
        script_kind: ScriptKind::Unknown,
        content_mapper: "mapper".into(),
        is_content_mapper_failure_stub: false,
    };
    assert_eq!(content_mapped_parse_cache_key_for_duplicate(&duplicate), expected);
}

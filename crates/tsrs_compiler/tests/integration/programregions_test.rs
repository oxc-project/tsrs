use std::sync::Arc;

use tsrs_compiler::{ProgramOptions, ProgramRegions, new_compiler_host, new_program};
use tsrs_core::{CompilerOptions, P, Tristate, tspath};
use tsrs_tsoptions::new_parsed_command_line;
use tsrs_vfs::vfstest;

#[test]
fn deferred_binding_uses_the_file_graph() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for single_threaded in [Tristate::True, Tristate::False] {
        let regions = Arc::new(ProgramRegions::default());
        let config = new_parsed_command_line(
            P::new_owned(
                db,
                CompilerOptions {
                    no_lib: Tristate::True,
                    types: Some(Vec::new()),
                    ..Default::default()
                },
            ),
            vec!["/index.ts".into()],
            Vec::new(),
            tspath::ComparePathsOptions::default(),
        );
        let host = new_compiler_host(
            db,
            "/",
            Arc::new(vfstest::from_map([("/index.ts", "export const value = 1;")], true)),
            "",
            None,
            None,
            None,
        );
        let mut options = ProgramOptions::new(db.store_config(config), host);
        options.single_threaded = single_threaded;
        options.regions = Some(Arc::clone(&regions));
        let program = new_program(db, &tsrs_compiler::Context::default(), options).unwrap();
        let file = program.get_source_file("/index.ts").unwrap();
        assert!(!file.is_bound());
        program.bind_source_files();
        assert!(std::ptr::eq(file.db, &raw const db.config.files));
        assert!(file.locals().unwrap().lookup("value").is_some());
        if single_threaded.is_true() {
            assert!(db.local().contains(file.locals().unwrap().addr()));
        }
    }
}

#[test]
fn in_progress_resolution_keeps_loader_regions_until_last_request() {
    use tsrs_module::{Resolver, ResolverOptions};
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for (unwind, explicit_loader) in [(false, true), (true, true), (false, false), (true, false)] {
        let config_region = tsrs_core::arena::Region::new_scratch(64 << 10);
        let config_owner = config_region.weak();
        let config_scope = config_region.enter();
        let regions = Arc::new(ProgramRegions::default());
        let owner = Arc::downgrade(&regions);
        let config = new_parsed_command_line(
            P::new_owned(
                db,
                CompilerOptions {
                    no_lib: Tristate::True,
                    types: Some(Vec::new()),
                    ..Default::default()
                },
            ),
            vec!["/index.ts".into()],
            Vec::new(),
            tspath::ComparePathsOptions::default(),
        );
        let host = new_compiler_host(
            db,
            "/",
            Arc::new(vfstest::from_map([("/index.ts", "export const value = 1;")], true)),
            "",
            None,
            None,
            None,
        );
        let mut options = ProgramOptions::new(db.store_config(config), host);
        // Explicit host resources are held until all resolver requests finish.
        options.retain_region(config_region.clone());
        drop(config_scope);
        drop(config_region);
        // A parallel loader hands its own resolver to a background drop thread. Drop it
        // synchronously so that only the pending request owns the regions at the assertion.
        options.single_threaded = Tristate::True;
        options.regions = explicit_loader.then_some(regions);
        let pending = Arc::new(std::sync::Mutex::new(None));
        let capture = Arc::clone(&pending);
        options.create_module_resolver = Some(Arc::new(move |options| {
            // A callback can start a second request with the same loader host before the build ends.
            let resolver = tsrs_module::new_resolver(
                db,
                ResolverOptions::with_host(options.host.clone(), options.compiler_options),
            );
            *capture.lock().unwrap() = Some(resolver);
            assert!(!unwind, "unwind after handing the request its resolver");
            Box::new(tsrs_module::new_resolver(db, options))
        }));
        let build_region = tsrs_core::arena::Region::new_scratch(64 << 10);
        let build_owner = build_region.weak();
        let build_scope = build_region.enter();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            drop(new_program(db, &tsrs_compiler::Context::default(), options).unwrap());
        }));
        drop(build_scope);
        drop(build_region);
        assert_eq!(result.is_err(), unwind);
        let resolver = pending.lock().unwrap().take().unwrap();
        assert!(config_owner.upgrade().is_some());
        assert_eq!(owner.upgrade().is_some(), explicit_loader);
        assert_eq!(build_owner.upgrade().is_some(), !explicit_loader);
        let (resolved, _) = resolver
            .resolve_module_name_from_directory("./index", "/", tsrs_core::ModuleKind::NONE)
            .unwrap();
        assert_eq!(resolved.resolved_file_name, "/index.ts");
        drop(resolver);
        assert!(config_owner.upgrade().is_none());
        assert!(build_owner.upgrade().is_none());
        assert!(owner.upgrade().is_none(), "loader data retained after final request");
    }
}

#[test]
fn unwinding_root_parse_releases_its_loader_and_restores_the_outer_parse() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use tsrs_compiler::{LeafMode, LeafSettings, enable_file_regions, fileregions::parse_task};

    if !super::isolated::in_child(
        "programregions_test::unwinding_root_parse_releases_its_loader_and_restores_the_outer_parse",
        &[],
    ) {
        return;
    }
    enable_file_regions(LeafSettings { mode: LeafMode::Keep, ..Default::default() }, "/");
    let outer = Arc::new(ProgramRegions::default());
    let inner = Arc::new(ProgramRegions::default());
    parse_task(true, Some(&outer), || {
        let result = catch_unwind(AssertUnwindSafe(|| {
            parse_task(true, Some(&inner), || panic!("aborted parse"));
        }));
        assert!(result.is_err());
        assert_eq!(Arc::strong_count(&inner), 1);
        assert_eq!(Arc::strong_count(&outer), 2);
    });
    assert_eq!(Arc::strong_count(&outer), 1);
}

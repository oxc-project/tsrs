use std::sync::Arc;

use tsrs_compiler::{ProgramOptions, ProgramRegions, new_compiler_host, new_program};
use tsrs_core::{CompilerOptions, P, Tristate, tspath};
use tsrs_tsoptions::new_parsed_command_line;
use tsrs_vfs::vfstest;

// Each command reads its memory target once. Isolate the two defaults.
const LEAF_ENV: &[(&str, &str)] = &[
    ("TSRS_FREE_LEAVES", ""),
    ("TSRS_MAX_MEMORY", ""),
    ("TSRS_FILE_TIMES", ""),
    ("TSRS_WORK_CENSUS", ""),
];

#[test]
fn leaf_tracking_is_off_without_a_memory_target() {
    if super::isolated::in_child(
        "programregions_test::leaf_tracking_is_off_without_a_memory_target",
        LEAF_ENV,
    ) {
        assert_eq!(tsrs_compiler::leaf_settings_from_env(1).mode, tsrs_compiler::LeafMode::Off);
    }
}

#[test]
fn leaf_tracking_respects_the_checker_cutoff_under_a_memory_target() {
    if !super::isolated::in_child(
        "programregions_test::leaf_tracking_respects_the_checker_cutoff_under_a_memory_target",
        LEAF_ENV,
    ) {
        return;
    }
    tsrs_compiler::set_max_memory_from_cli(1 << 30);
    let expected = if cfg!(all(unix, target_pointer_width = "64")) {
        tsrs_compiler::LeafMode::Free
    } else {
        tsrs_compiler::LeafMode::Off
    };
    assert_eq!(tsrs_compiler::leaf_settings_from_env(16).mode, expected);
    assert_eq!(tsrs_compiler::leaf_settings_from_env(17).mode, tsrs_compiler::LeafMode::Off);
}

#[test]
fn shared_check_publishes_deferred_members_with_their_file() {
    if !super::isolated::in_child(
        "programregions_test::shared_check_publishes_deferred_members_with_their_file",
        &[("TSRS_CHECK_SHARED", "1")],
    ) || !tsrs_core::ptr::shared_check::enabled()
    {
        return;
    }

    tsrs_compiler::enable_lazy_dts();
    let db = &tsrs_ast::FileStorage::new(8192);
    let file = tsrs_parser::parse_source_file(
        db,
        tsrs_ast::SourceFileParseOptions { file_name: "/api.d.ts".into(), ..Default::default() },
        "interface Entry { value: string; read(): number }",
        tsrs_core::ScriptKind::TS,
    );
    assert_eq!(file.lazy_lists().len(), 1);
    tsrs_binder::bind_source_file(file);
    assert_ne!(file.lazy_lists()[0].state(), tsrs_ast::lazylist::DEFERRED);
    let entry = file.locals().unwrap().lookup("Entry").unwrap();
    let members = entry.members().unwrap();
    assert!(members.lookup("read").is_some());
    let value = members.lookup("value").unwrap();
    let write = std::panic::AssertUnwindSafe(|| value.set_flags(value.flags()));
    assert!(std::panic::catch_unwind(write).is_err());
}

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
        assert!(std::ptr::eq(file.db, &raw const db.files));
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

#[test]
fn bound_declarations_borrow_immutable_list_entries() {
    let db = &tsrs_ast::FileStorage::new(8192);
    let file = tsrs_parser::parse_source_file(
        db,
        tsrs_ast::SourceFileParseOptions { file_name: "/input.ts".into(), ..Default::default() },
        "const a = 1, b = 2; const obj = { first: a, second: b }; var c = 0; var c = 3;",
        tsrs_core::ScriptKind::TS,
    );
    tsrs_binder::bind_source_file(file);
    let declarations = |i: usize| {
        file.statements.nodes()[i]
            .as_variable_statement()
            .declaration_list()
            .as_variable_declaration_list()
            .declarations()
            .nodes()
    };
    let properties = declarations(1)[0].initializer().unwrap().properties();
    for group in [declarations(0), properties] {
        assert_eq!(group.len(), 2);
        for slot in group {
            let symbol = slot.symbol().unwrap();
            let seen = symbol.declarations();
            assert_eq!(seen, std::slice::from_ref(slot));
            assert!(std::ptr::eq(seen.as_ptr(), slot));
            assert_eq!(symbol.value_declaration(), Some(*slot));
        }
    }
    // A merge must keep both syntax lists intact.
    let c = file.locals().unwrap().lookup("c").unwrap();
    assert_eq!(c.declarations(), &[declarations(2)[0], declarations(3)[0]]);
    assert_eq!(declarations(2).len(), 1);
    assert_eq!(declarations(3).len(), 1);
}

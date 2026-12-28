use std::sync::Arc;

use tsrs_compiler::{ProgramOptions, ProgramRegions, new_compiler_host, new_program};
use tsrs_core::{CompilerOptions, P, Tristate, tspath};
use tsrs_tsoptions::new_parsed_command_line;
use tsrs_vfs::vfstest;

#[test]
fn deferred_binding_uses_program_regions() {
    for single_threaded in [Tristate::True, Tristate::False] {
        let regions = Arc::new(ProgramRegions::default());
        let config = new_parsed_command_line(
            P::new(CompilerOptions {
                no_lib: Tristate::True,
                types: Some(Vec::new()),
                ..Default::default()
            }),
            vec!["/index.ts".into()],
            Vec::new(),
            tspath::ComparePathsOptions::default(),
        );
        let host = new_compiler_host(
            "/",
            Arc::new(vfstest::from_map([("/index.ts", "export const value = 1;")], true)),
            "",
            None,
            None,
            None,
        );
        let mut options = ProgramOptions::new(P::new(config), host);
        options.single_threaded = single_threaded;
        options.regions = Some(Arc::clone(&regions));
        let program = new_program(&tsrs_compiler::Context::default(), options).unwrap();
        let file = program.get_source_file("/index.ts").unwrap();
        assert!(!file.is_bound());
        program.bind_source_files();
        let locals = file.locals().unwrap().addr();
        assert!(regions.contains_address(locals));
    }
}

#[test]
fn in_progress_resolution_keeps_loader_regions_until_last_request() {
    use tsrs_module::{Resolver, ResolverOptions};

    for (unwind, explicit_loader) in [(false, true), (true, true), (false, false), (true, false)] {
        let config_region = tsrs_core::arena::Region::new_scratch(64 << 10);
        let config_owner = config_region.weak();
        let config_scope = config_region.enter();
        let regions = Arc::new(ProgramRegions::default());
        let owner = Arc::downgrade(&regions);
        let config = new_parsed_command_line(
            P::new(CompilerOptions {
                no_lib: Tristate::True,
                types: Some(Vec::new()),
                ..Default::default()
            }),
            vec!["/index.ts".into()],
            Vec::new(),
            tspath::ComparePathsOptions::default(),
        );
        let host = new_compiler_host(
            "/",
            Arc::new(vfstest::from_map([("/index.ts", "export const value = 1;")], true)),
            "",
            None,
            None,
            None,
        );
        let mut options = ProgramOptions::new(P::new(config), host);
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
            let resolver = tsrs_module::new_resolver(ResolverOptions::with_host(
                options.host.clone(),
                options.compiler_options,
            ));
            *capture.lock().unwrap() = Some(resolver);
            assert!(!unwind, "unwind after handing the request its resolver");
            Box::new(tsrs_module::new_resolver(options))
        }));
        let build_region = tsrs_core::arena::Region::new_scratch(64 << 10);
        let build_owner = build_region.weak();
        let build_scope = build_region.enter();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            drop(new_program(&tsrs_compiler::Context::default(), options).unwrap());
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

// The programs updated from a full build share its symlink cache, whichever of them fills it. It is freed with the full
// build's regions; in a thread arena every full build of a watch session would leave one behind.
#[test]
fn symlink_cache_uses_program_regions() {
    let regions = Arc::new(ProgramRegions::default());
    let config = new_parsed_command_line(
        P::new(CompilerOptions {
            no_lib: Tristate::True,
            types: Some(Vec::new()),
            ..Default::default()
        }),
        vec!["/index.ts".into()],
        Vec::new(),
        tspath::ComparePathsOptions::default(),
    );
    let host = |text: &str| {
        new_compiler_host(
            "/",
            Arc::new(vfstest::from_map([("/index.ts", text)], true)),
            "",
            None,
            None,
            None,
        )
    };
    let mut options = ProgramOptions::new(P::new(config), host("export const value = 1;"));
    options.regions = Some(Arc::clone(&regions));
    let first = new_program(&tsrs_compiler::Context::default(), options).unwrap();
    let file = first.get_source_file("/index.ts").unwrap();
    let path = file.path();
    let (second, _, reused) =
        first.reuse_program(path, host("export const value = 2;"), None, None);
    assert!(reused);
    let second = second.unwrap();

    let cache = second.get_symlink_cache().addr();
    assert!(regions.0.lock().unwrap().values().any(|region| {
        region.chunks().iter().any(|&(start, size)| (start..start + size).contains(&cache))
    }));
    let (third, _, reused) =
        second.reuse_program(path, host("export const value = 3;"), None, None);
    assert!(reused);
    assert_eq!(third.unwrap().get_symlink_cache().addr(), cache);
}

// The walk ahead (filesparser.rs `prefetch`) resolves the automatic type directives on the worker pool. What that
// allocates must be in the program's regions: a worker thread's own arena keeps it, once more for every rebuild of a
// watch session.
#[test]
fn automatic_type_directives_use_program_regions() {
    let regions = Arc::new(ProgramRegions::default());
    let config = new_parsed_command_line(
        P::new(CompilerOptions {
            no_lib: Tristate::True,
            types: Some(vec!["wired".into()]),
            ..Default::default()
        }),
        // Two files to parse: with one there is no parallel round.
        vec!["/a.ts".into(), "/b.ts".into()],
        Vec::new(),
        tspath::ComparePathsOptions::default(),
    );
    let types = "/node_modules/@types/wired/index.d.ts";
    let files = [
        ("/a.ts", "export const a = wired;"),
        ("/b.ts", "export const b = 1;"),
        (types, "declare const wired: number;"),
    ];
    let host =
        new_compiler_host("/", Arc::new(vfstest::from_map(files, true)), "", None, None, None);
    let mut options = ProgramOptions::new(P::new(config), host);
    options.single_threaded = Tristate::False;
    options.regions = Some(Arc::clone(&regions));
    let program = new_program(&tsrs_compiler::Context::default(), options).unwrap();
    let reasons = &program.get_include_reasons()[&tspath::Path::from(types)];
    assert_eq!(reasons.len(), 1);
    let reason = reasons[0].addr();
    assert!(
        regions.0.lock().unwrap().values().any(|region| {
            region.chunks().iter().any(|&(start, size)| (start..start + size).contains(&reason))
        }),
        "the include reason of {types} is not in the program's regions"
    );
    // SAFETY: this program has no shared versions or live checker handles; regions remain owned here.
    unsafe { free_unshared_program(program) };
}

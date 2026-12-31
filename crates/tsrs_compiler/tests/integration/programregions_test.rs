use std::sync::Arc;

use tsrs_compiler::{
    ProgramOptions, ProgramRegions, free_unshared_program, new_compiler_host, new_program,
};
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
        assert!(regions.0.lock().unwrap().values().any(|region| {
            region.chunks().iter().any(|&(start, size)| (start..start + size).contains(&locals))
        }));
        // SAFETY: this program has no shared versions or live checker handles; regions remain owned here.
        unsafe { free_unshared_program(program) };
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

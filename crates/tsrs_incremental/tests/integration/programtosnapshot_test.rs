// program_to_snapshot takes shortcuts when the new program shares files with the old state's program (versions of
// shared files, the deleted-file and global-scope passes, reference sets compared by their shared part once). Each
// test checks that the snapshot is the one the full computation gives.

use std::sync::{Arc, Mutex};

use tsrs_compiler::{
    CompilerHost, Context, Program as CompilerProgram, ProgramOptions, new_compiler_host,
    new_program,
};
use tsrs_core::collections::OrderedMap;
use tsrs_core::tspath::{self, ComparePathsOptions, Path};
use tsrs_core::{CompilerOptions, P, Tristate};
use tsrs_tsoptions::{self as tsoptions, ParseConfigHost};
use tsrs_vfs::{FS, vfstest};

use tsrs_incremental::BuildInfo;
use tsrs_incremental::emit::ProgramLike;
use tsrs_incremental::program::Program;
use tsrs_incremental::snapshot::{FileEmitKind, FileInfo, Snapshot};

struct ConfigHost {
    fs: Arc<dyn FS>,
}

impl ParseConfigHost for ConfigHost {
    fn fs(&self) -> &dyn FS {
        &*self.fs
    }
    fn get_current_directory(&self) -> &'static str {
        "/"
    }
}

const FILES: [(&str, &str); 8] = [
    (
        "/src/tsconfig.json",
        r#"{ "compilerOptions": { "noLib": true, "types": [], "checkers": 2 } }"#,
    ),
    ("/src/a.ts", "export const a = 1;\n"),
    (
        "/src/b.ts",
        "/// <reference path=\"./g.ts\" />\nimport { a } from './a';\nexport const b = a;\n",
    ),
    // A script: it affects the global scope.
    ("/src/g.ts", "declare var g: number;\n"),
    // Ambient modules: every file references the files declaring them.
    ("/src/m.d.ts", "declare module \"m\" { export const x: number; }\n"),
    ("/src/c.ts", "import { x } from \"m\";\nexport const c = x;\n"),
    ("/src/d.ts", "import { b } from './b';\nexport const d = b;\n"),
    // A module augmentation: the importers of a.ts reference it.
    (
        "/src/aug.ts",
        "import './a';\ndeclare module './a' { interface I { x: number } }\nexport {};\n",
    ),
];

fn with(changes: &[(&'static str, Option<&'static str>)]) -> Vec<(&'static str, &'static str)> {
    let mut files: Vec<(&str, &str)> = FILES.to_vec();
    for &(name, text) in changes {
        files.retain(|&(n, _)| n != name);
        if let Some(text) = text {
            files.push((name, text));
        }
    }
    files
}

fn compiler_host<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    files: &[(&'static str, &'static str)],
) -> Arc<dyn CompilerHost<'db> + 'db> {
    let fs: Arc<dyn FS> = Arc::new(vfstest::from_map(files.iter().copied(), true));
    new_compiler_host(db, "/", fs, "", None, None, None)
}

fn compiler_program<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    files: &[(&'static str, &'static str)],
) -> Arc<CompilerProgram<'db>> {
    compiler_program_with(db, files, compiler_host(db, files))
}

fn compiler_program_with<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    files: &[(&'static str, &'static str)],
    host: Arc<dyn CompilerHost<'db> + 'db>,
) -> Arc<CompilerProgram<'db>> {
    let fs: Arc<dyn FS> = Arc::new(vfstest::from_map(files.iter().copied(), true));
    let config_host = &ConfigHost { fs };
    let (config, diagnostics) = tsoptions::get_parsed_command_line_of_config_file(
        db,
        "/src/tsconfig.json",
        None,
        None,
        config_host,
        None,
    );
    assert_eq!(diagnostics, [] as [tsrs_core::P<tsrs_ast::Diagnostic>; 0]);
    new_program(
        db,
        &tsrs_compiler::Context::default(),
        ProgramOptions::new(db.store_config(config.unwrap()), host),
    )
    .unwrap()
}

// A host that hands out the file it parsed first for each path, like the watch's source file cache.
struct CachingHost<'db> {
    inner: Arc<dyn CompilerHost<'db> + 'db>,
    cache: Arc<Mutex<rustc_hash::FxHashMap<Path, P<'db, tsrs_ast::SourceFile<'db>>>>>,
}

impl<'db> CompilerHost<'db> for CachingHost<'db> {
    fn fs(&self) -> &dyn FS {
        self.inner.fs()
    }
    fn default_library_path(&self) -> &str {
        self.inner.default_library_path()
    }
    fn get_current_directory(&self) -> &str {
        self.inner.get_current_directory()
    }
    fn trace(&self, msg: &'static tsrs_diagnostics::Message, args: &[&dyn std::fmt::Display]) {
        self.inner.trace(msg, args);
    }
    fn get_source_file(
        &self,
        opts: tsrs_ast::SourceFileParseOptions,
    ) -> Option<P<'db, tsrs_ast::SourceFile<'db>>> {
        if let Some(&file) = self.cache.lock().unwrap().get(&opts.path) {
            return Some(file);
        }
        let path = opts.path.clone();
        let file = self.inner.get_source_file(opts)?;
        self.cache.lock().unwrap().insert(path, file);
        Some(file)
    }
    fn get_content_mapped_source_files(
        &self,
        parse_options: tsrs_ast::SourceFileParseOptions,
        mapper: &tsrs_tsoptions::Mapper,
    ) -> Result<tsrs_contentmapper::SourceFiles<'db>, tsrs_contentmapper::Error> {
        self.inner.get_content_mapped_source_files(parse_options, mapper)
    }
    fn content_mapper_project(&self) -> Option<Arc<dyn tsrs_contentmapper::Project>> {
        self.inner.content_mapper_project()
    }
    fn get_resolved_project_reference(
        &self,
        file_name: &str,
        path: Path,
    ) -> Option<P<'db, tsoptions::ParsedCommandLine<'db>>> {
        self.inner.get_resolved_project_reference(file_name, path)
    }
}

fn incremental<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    program: Arc<CompilerProgram<'db>>,
    old: Option<Arc<Program<'db>>>,
) -> Arc<Program<'db>> {
    tsrs_incremental::new_program(
        program,
        old,
        tsrs_incremental::create_host(compiler_host(db, &FILES)),
        None,
        false,
    )
}

// Per file: the version, whether it affects the global scope, and its references, sorted.
fn file_states(program: &Program<'_>) -> Vec<(Path, String, bool, Vec<String>)> {
    let snapshot = &program.snapshot;
    let mut paths = snapshot.file_infos.keys();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let info = snapshot.file_infos.load(&path).unwrap();
            let mut references: Vec<String> = snapshot
                .referenced_map
                .get_references(&path)
                .map_or_default(|refs| refs.iter().map(std::string::ToString::to_string).collect());
            references.sort();
            (path, info.version, info.affects_global_scope, references)
        })
        .collect()
}

fn changed_files(program: &Program<'_>) -> Vec<String> {
    let mut changed: Vec<String> = program
        .snapshot
        .changed_files_set
        .keys()
        .iter()
        .map(std::string::ToString::to_string)
        .collect();
    changed.sort();
    changed
}

#[test]
fn a_reused_program_has_the_snapshot_of_a_fresh_one() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let old_program = compiler_program(db, &FILES);
    let old = incremental(db, Arc::clone(&old_program), None);
    let edited = with(&[("/src/a.ts", Some("export const a = 1;\nconst local = 2;\n"))]);
    let (reused, _, ok) =
        old_program.reuse_program(&Path::from("/src/a.ts"), compiler_host(db, &edited), None, None);
    assert!(ok);
    let reused = incremental(db, reused.unwrap(), Some(Arc::clone(&old)));

    // The same files, parsed again: nothing is shared with the old state's program.
    let fresh_program = compiler_program(db, &edited);
    let fresh = incremental(db, Arc::clone(&fresh_program), Some(Arc::clone(&old)));
    let from_scratch = incremental(db, Arc::clone(&fresh_program), None);

    assert_eq!(file_states(&reused), file_states(&from_scratch));
    assert_eq!(file_states(&fresh), file_states(&from_scratch));
    assert_eq!(changed_files(&reused), ["/src/a.ts"]);
    assert_eq!(changed_files(&fresh), ["/src/a.ts"]);
    let b = file_states(&reused).into_iter().find(|(p, ..)| p.as_str() == "/src/b.ts").unwrap();
    assert_eq!(b.3, ["/src/a.ts", "/src/aug.ts", "/src/g.ts", "/src/m.d.ts"]);
}

// A reused program keeps the references of the files it did not reparse (programtosnapshot.rs `keeps_references`):
// they are the ones a fresh snapshot computes when the reparsed file declares module augmentations or ambient modules.
#[test]
fn a_reused_program_keeps_the_references_of_the_other_files() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for (name, text) in [
        (
            "/src/aug.ts",
            "import './a';\ndeclare module './a' { interface I { y: string } }\nexport {};\n",
        ),
        (
            "/src/m.d.ts",
            "declare module \"m\" { export const x: string; export const z: number; }\n",
        ),
        ("/src/g.ts", "declare var g: string;\n"),
    ] {
        let old_program = compiler_program(db, &FILES);
        let old = incremental(db, Arc::clone(&old_program), None);
        let edited = with(&[(name, Some(text))]);
        let (reused, _, ok) =
            old_program.reuse_program(&Path::from(name), compiler_host(db, &edited), None, None);
        assert!(ok, "{name}");
        let reused = incremental(db, reused.unwrap(), Some(Arc::clone(&old)));
        assert_eq!(
            file_states(&reused),
            file_states(&incremental(db, compiler_program(db, &edited), None)),
            "{name}"
        );
        assert_eq!(changed_files(&reused), [name]);
    }
}

#[test]
fn deleting_a_global_file_changes_every_file() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let old = incremental(db, compiler_program(db, &FILES), None);
    let new = incremental(
        db,
        compiler_program(db, &with(&[("/src/g.ts", None)])),
        Some(Arc::clone(&old)),
    );
    assert_eq!(
        changed_files(&new),
        ["/src/a.ts", "/src/aug.ts", "/src/b.ts", "/src/c.ts", "/src/d.ts", "/src/m.d.ts"]
    );
}

#[test]
fn deleting_a_module_changes_its_importers_only() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let old = incremental(db, compiler_program(db, &FILES), None);
    let new = incremental(
        db,
        compiler_program(db, &with(&[("/src/d.ts", None)])),
        Some(Arc::clone(&old)),
    );
    assert_eq!(changed_files(&new), [] as [std::string::String; 0]);
    assert!(new.snapshot.build_info_emit_pending.get());
}

#[test]
fn a_file_that_stops_affecting_the_global_scope_changes_every_file() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let old = incremental(db, compiler_program(db, &FILES), None);
    let new = incremental(
        db,
        compiler_program(db, &with(&[("/src/g.ts", Some("export {};\ndeclare var g: number;\n"))])),
        Some(Arc::clone(&old)),
    );
    assert_eq!(
        changed_files(&new),
        [
            "/src/a.ts",
            "/src/aug.ts",
            "/src/b.ts",
            "/src/c.ts",
            "/src/d.ts",
            "/src/g.ts",
            "/src/m.d.ts"
        ]
    );
}

#[test]
fn a_new_ambient_module_changes_the_shared_references() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let old_program = compiler_program(db, &FILES);
    let old = incremental(db, Arc::clone(&old_program), None);
    let new_program = compiler_program(
        db,
        &with(&[("/src/n.d.ts", Some("declare module \"n\" { export const y: number; }\n"))]),
    );
    let new = incremental(db, Arc::clone(&new_program), Some(Arc::clone(&old)));
    assert_eq!(file_states(&new), file_states(&incremental(db, Arc::clone(&new_program), None)));
    let a = file_states(&new).into_iter().find(|(p, ..)| p.as_str() == "/src/a.ts").unwrap();
    assert_eq!(a.3, ["/src/m.d.ts", "/src/n.d.ts"]);
}

// A program built in full keeps no references, even for the files it shares with the old state's program: the
// module resolution may differ (here a file that was missing appears).
#[test]
fn a_full_rebuild_that_shares_files_looks_up_their_references_again() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let cache = Arc::new(Mutex::new(rustc_hash::FxHashMap::default()));
    let before = with(&[("/src/e.ts", Some("import { x } from './x';\nexport const e = x;\n"))]);
    let after = with(&[
        ("/src/e.ts", Some("import { x } from './x';\nexport const e = x;\n")),
        ("/src/x.ts", Some("export const x = 1;\n")),
    ]);
    let old_program = compiler_program_with(
        db,
        &before,
        Arc::new(CachingHost { inner: compiler_host(db, &before), cache: Arc::clone(&cache) }),
    );
    let old = incremental(db, Arc::clone(&old_program), None);
    let new_program = compiler_program_with(
        db,
        &after,
        Arc::new(CachingHost { inner: compiler_host(db, &after), cache }),
    );
    let e = Path::from("/src/e.ts");
    assert_eq!(
        old_program.get_source_file_by_path(&e),
        new_program.get_source_file_by_path(&e),
        "e.ts is shared"
    );
    let new = incremental(db, Arc::clone(&new_program), Some(Arc::clone(&old)));
    assert_eq!(file_states(&new), file_states(&incremental(db, Arc::clone(&new_program), None)));
    let e = file_states(&new).into_iter().find(|(p, ..)| p.as_str() == "/src/e.ts").unwrap();
    assert_eq!(e.3, ["/src/m.d.ts", "/src/x.ts"]);
}

#[test]
fn mixed_deletions_visit_a_global_file_after_a_non_global_file() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let old = incremental(db, compiler_program(db, &FILES), None);
    let deleted = [Path::from("/src/d.ts"), Path::from("/src/g.ts")];
    let ordered: Vec<Path> =
        old.snapshot.file_infos.keys().into_iter().filter(|path| deleted.contains(path)).collect();
    assert_eq!(ordered.len(), 2);
    // Make the last deleted entry global so stopping at the first deletion misses it.
    for (index, path) in ordered.iter().enumerate() {
        let mut info = old.snapshot.file_infos.load(path).unwrap();
        info.affects_global_scope = index == 1;
        old.snapshot.file_infos.store(path.clone(), info);
        old.snapshot.changed_files_set.add(path.clone());
        old.snapshot.affected_files_pending_emit.store(path.clone(), FileEmitKind::Js);
    }
    old.snapshot.build_info_emit_pending.set(false);

    let remaining = with(&[("/src/d.ts", None), ("/src/g.ts", None)]);
    let current = incremental(db, compiler_program(db, &remaining), Some(Arc::clone(&old)));
    assert_eq!(
        changed_files(&current),
        ["/src/a.ts", "/src/aug.ts", "/src/b.ts", "/src/c.ts", "/src/m.d.ts"]
    );
    for path in &deleted {
        assert!(!current.snapshot.changed_files_set.has(path), "{path} remained changed");
        assert!(
            current.snapshot.affected_files_pending_emit.load(path).is_none(),
            "{path} remained pending emit"
        );
    }
    assert!(current.snapshot.build_info_emit_pending.get());
}

#[test]
fn deleted_pending_paths_without_file_info_are_not_reused() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let old = incremental(db, compiler_program(db, &FILES), None);
    let missing = Path::from("/src/missing.ts");
    assert!(old.snapshot.file_infos.load(&missing).is_none());
    old.snapshot.changed_files_set.add(missing.clone());
    old.snapshot.affected_files_pending_emit.store(missing.clone(), FileEmitKind::Js);
    old.snapshot.build_info_emit_pending.set(false);

    let current = incremental(db, compiler_program(db, &FILES), Some(Arc::clone(&old)));
    assert!(!current.snapshot.changed_files_set.has(&missing));
    assert!(current.snapshot.affected_files_pending_emit.load(&missing).is_none());
    assert!(current.snapshot.build_info_emit_pending.get());
}

const DELETION_TEST_LIB: &str = "interface Array<T> {}\ninterface Boolean {}\ninterface CallableFunction {}\ninterface Function {}\ninterface IArguments {}\ninterface NewableFunction {}\ninterface Number {}\ninterface Object {}\ninterface RegExp {}\ninterface String {}\ninterface LibraryConsumer { property: RemovedGlobal; }\n";
const DELETION_TEST_GLOBAL: &str = "interface RemovedGlobal {}\n";
const DELETION_TEST_CONFIG: &str = r#"{ "compilerOptions": { "target": "es5", "incremental": true, "noEmit": true, "types": [], "tsBuildInfoFile": "/src/state.tsbuildinfo" } }"#;
const DELETION_TEST_SKIP_LIB_CONFIG: &str = r#"{ "compilerOptions": { "target": "es5", "incremental": true, "noEmit": true, "types": [], "tsBuildInfoFile": "/src/state.tsbuildinfo", "skipLibCheck": true } }"#;
const DELETION_TEST_SKIP_DEFAULT_LIB_CONFIG: &str = r#"{ "compilerOptions": { "target": "es5", "incremental": true, "noEmit": true, "types": [], "tsBuildInfoFile": "/src/state.tsbuildinfo", "skipDefaultLibCheck": true } }"#;

fn deletion_test_files(config: &'static str, global: bool) -> Vec<(&'static str, &'static str)> {
    let mut files = vec![
        ("/src/tsconfig.json", config),
        ("/lib/lib.d.ts", DELETION_TEST_LIB),
        ("/src/consumer.ts", "export const unchanged = 1;\n"),
    ];
    if global {
        files.push(("/src/global.d.ts", DELETION_TEST_GLOBAL));
    }
    files
}

fn deletion_test_program<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    files: &[(&'static str, &'static str)],
) -> Arc<CompilerProgram<'db>> {
    let fs: Arc<dyn FS> = Arc::new(vfstest::from_map(files.iter().copied(), true));
    compiler_program_with(db, files, new_compiler_host(db, "/", fs, "/lib", None, None, None))
}

// Go newDeletionTestProgram: the program of the given roots under /project with the given options instead of a
// tsconfig, the library also served under the default library name of those options.
fn deletion_test_program_with_options<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    files: &[(&'static str, &'static str)],
    roots: &[&str],
    options: P<'db, CompilerOptions>,
) -> Arc<CompilerProgram<'db>> {
    let mut files: Vec<(String, &str)> =
        files.iter().map(|&(name, text)| (name.to_string(), text)).collect();
    let library = files.iter().find(|(name, _)| name == "/lib/lib.d.ts").unwrap().1;
    let default_library = format!("/lib/{}", tsoptions::get_default_lib_file_name(&options));
    files.retain(|(name, _)| *name != default_library);
    files.push((default_library, library));
    let fs: Arc<dyn FS> = Arc::new(vfstest::from_map(files, true));
    let host = new_compiler_host(db, "/project", fs, "/lib", None, None, None);
    let config = tsoptions::new_parsed_command_line(
        options,
        roots.iter().map(|name| tspath::get_normalized_absolute_path(name, "/project")).collect(),
        Vec::new(),
        ComparePathsOptions {
            current_directory: "/project".to_string(),
            use_case_sensitive_file_names: true,
        },
    );
    new_program(
        db,
        &tsrs_compiler::Context::default(),
        ProgramOptions::new(db.store_config(config), host),
    )
    .unwrap()
}

#[test]
fn global_deletion_invalidates_live_default_library_diagnostics() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let before = deletion_test_files(DELETION_TEST_CONFIG, true);
    let old = incremental(db, deletion_test_program(db, &before), None);
    let ctx = Context::default();
    assert_eq!(old.get_semantic_diagnostics(&ctx, None).len(), 0);
    let library = Path::from("/lib/lib.d.ts");
    assert!(
        old.snapshot.semantic_diagnostics_per_file.load(&library).is_some(),
        "default={} files={:?}",
        tsoptions::get_default_lib_file_name(&old.get_program().options()),
        old.get_program().get_source_files().iter().map(|f| f.file_name()).collect::<Vec<_>>()
    );

    let after = deletion_test_files(DELETION_TEST_CONFIG, false);
    let current = incremental(db, deletion_test_program(db, &after), Some(Arc::clone(&old)));
    assert!(current.snapshot.semantic_diagnostics_per_file.load(&library).is_none());
    assert!(!current.snapshot.changed_files_set.has(&library));
    let diagnostics = current.get_semantic_diagnostics(&ctx, None);
    assert_eq!(diagnostics.iter().map(|d| d.code()).collect::<Vec<_>>(), [2304]);
    assert_eq!(diagnostics[0].file().unwrap().path(), &library);
}

#[test]
fn global_deletion_preserves_skipped_default_library_diagnostics() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for config in [DELETION_TEST_SKIP_LIB_CONFIG, DELETION_TEST_SKIP_DEFAULT_LIB_CONFIG] {
        let before = deletion_test_files(config, true);
        let old = incremental(db, deletion_test_program(db, &before), None);
        let ctx = Context::default();
        assert_eq!(old.get_semantic_diagnostics(&ctx, None).len(), 0);
        let library = Path::from("/lib/lib.d.ts");
        let old_cache = old.snapshot.semantic_diagnostics_per_file.load(&library).unwrap();

        let after = deletion_test_files(config, false);
        let current = incremental(db, deletion_test_program(db, &after), Some(Arc::clone(&old)));
        let new_cache = current.snapshot.semantic_diagnostics_per_file.load(&library).unwrap();
        assert!(Arc::ptr_eq(&old_cache, &new_cache), "{config}");
        assert!(!current.snapshot.changed_files_set.has(&library), "{config}");
        assert_eq!(current.get_semantic_diagnostics(&ctx, None).len(), 0, "{config}");
    }
}

// Go TestGlobalFileDeletionAfterNonGlobalFile: whichever of the two deleted files the deleted-file pass visits first,
// removing the one that affected the global scope invalidates every file.
#[test]
fn global_file_deletion_after_non_global_file() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for global_first in [false, true] {
        let files = deletion_test_files(DELETION_TEST_CONFIG, false);
        let old = incremental(db, deletion_test_program(db, &files), None);
        let deleted = [Path::from("/empty.d.ts"), Path::from("/globals.d.ts")];
        for path in &deleted {
            old.snapshot.file_infos.store(path.clone(), FileInfo::default());
        }
        // Enumerate both possible orders without relying on SyncMap iteration order.
        let ordered: Vec<Path> = old
            .snapshot
            .file_infos
            .keys()
            .into_iter()
            .filter(|path| deleted.contains(path))
            .collect();
        let global = &ordered[usize::from(!global_first)];
        let info = FileInfo { affects_global_scope: true, ..Default::default() };
        old.snapshot.file_infos.store(global.clone(), info);
        old.snapshot.build_info_emit_pending.set(false);

        let current = incremental(db, deletion_test_program(db, &files), Some(Arc::clone(&old)));
        assert!(
            current.snapshot.changed_files_set.has(&Path::from("/src/consumer.ts")),
            "global first: {global_first}"
        );
        assert!(current.snapshot.build_info_emit_pending.get(), "global first: {global_first}");
    }
}

// Go TestGlobalFileOrderChanged
#[test]
fn global_file_order_changed() {
    let paths = |paths: &[&str]| paths.iter().map(|&path| Path::from(path)).collect::<Vec<_>>();
    for (name, old_order, new_order, changed) in [
        ("unchanged", &["/a", "/module", "/b"][..], &["/a", "/module", "/b"][..], false),
        ("global reorder", &["/a", "/module", "/b"], &["/b", "/module", "/a"], true),
        ("module reorder", &["/a", "/module", "/b"], &["/module", "/a", "/b"], false),
        ("global added", &["/a", "/b"], &["/a", "/new", "/b"], false),
        ("global removed", &["/a", "/removed", "/b"], &["/a", "/b"], false),
        ("reorder with removal", &["/a", "/removed", "/b"], &["/b", "/a"], true),
    ] {
        let snapshot = |order: &[&str]| {
            let mut snapshot = Snapshot::default();
            snapshot.file_order = paths(order);
            for path in &snapshot.file_order {
                let info = FileInfo {
                    affects_global_scope: path.as_str() != "/module",
                    ..Default::default()
                };
                snapshot.file_infos.store(path.clone(), info);
            }
            snapshot
        };
        assert_eq!(
            tsrs_incremental::global_file_order_changed(&snapshot(old_order), &snapshot(new_order)),
            changed,
            "{name}"
        );
    }
}

#[test]
fn restored_external_diagnostics_retain_source_text_and_keys() {
    use tsrs_incremental::{
        BuildInfoDiagnostic, BuildInfoDiagnosticsOfFile, BuildInfoReader,
        BuildInfoSemanticDiagnostic,
    };

    struct Reader;
    impl<'db> BuildInfoReader<'db> for Reader {
        fn read_build_info(&self, _: &tsoptions::ParsedCommandLine<'db>) -> Option<BuildInfo> {
            let external = BuildInfoDiagnostic {
                code: 123,
                source: "mapper".into(),
                message_text: "already localized {0}".into(),
                message_key: "external_123".into(),
                message_args: vec!["unchanged".into()],
                ..Default::default()
            };
            Some(BuildInfo {
                version: tsrs_core::version().into(),
                tsrs_version: tsrs_incremental::TSRS_VERSION.into(),
                file_names: vec!["/src/a.ts".into()],
                semantic_diagnostics_per_file: vec![BuildInfoSemanticDiagnostic {
                    file_id: 0,
                    diagnostics: Some(BuildInfoDiagnosticsOfFile {
                        file_id: 1,
                        diagnostics: vec![external],
                    }),
                }],
                ..Default::default()
            })
        }
    }
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let program = incremental(db, compiler_program(db, &FILES), None);
    let compiler = program.get_program();
    let file = compiler.get_source_file("/src/a.ts").unwrap();
    let Some(previous) = tsrs_incremental::read_build_info_program(
        db,
        compiler.command_line(),
        &Reader,
        compiler.host().as_ref(),
    ) else {
        assert!(!tsrs_incremental::reuses_own_build_info());
        return;
    };
    let cache = previous.snapshot.semantic_diagnostics_per_file.load(file.path()).unwrap();
    program.snapshot.semantic_diagnostics_per_file.store(file.path().clone(), cache);
    drop(previous);
    let diagnostics = program.get_semantic_diagnostics(&Context::default(), Some(file));
    assert_eq!(diagnostics.len(), 1);
    let diagnostic = diagnostics[0];
    assert_eq!(diagnostic.source(), "mapper");
    assert_eq!(diagnostic.message_key().as_str(), "external_123");
    assert_eq!(diagnostic.message_args(), ["unchanged"]);
    assert_eq!(diagnostic.localize(), "already localized {0}");
}

// Go TestBuildInfoCompilerOptionsCachedRoundTrip: the options of the build info a build keeps in memory for the next
// one (as `-b --watch` does) read back like the ones decoded from its JSON, for list and `paths` options with values
// and empty ones.
#[test]
fn build_info_compiler_options_cached_round_trip() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let strings = |values: &[&str]| Some(values.iter().map(|&v| v.to_string()).collect::<Vec<_>>());
    for empty in [false, true] {
        let mut paths = OrderedMap::default();
        paths.insert("second".to_string(), strings(&["./second", "./fallback"]));
        paths.insert("first".to_string(), strings(&[]));
        let mut options = CompilerOptions {
            incremental: Tristate::True,
            paths: Some(Arc::new(paths)),
            paths_base_path: "/project".to_string(),
            root_dirs: strings(&["/project/src", "/generated"]),
            type_roots: strings(&["/project/types"]),
            types: strings(&["custom"]),
            custom_conditions: strings(&["custom"]),
            module_suffixes: strings(&[".custom", ""]),
            lib: strings(&["lib.es5.d.ts"]),
            ..Default::default()
        };
        if empty {
            options.paths = Some(Arc::new(OrderedMap::default()));
            options.root_dirs = strings(&[]);
            options.type_roots = strings(&[]);
            options.types = strings(&[]);
            options.custom_conditions = strings(&[]);
            options.module_suffixes = strings(&[]);
            options.lib = strings(&[]);
        }
        let options = P::new_owned(db, options);
        let program = incremental(
            db,
            deletion_test_program_with_options(
                db,
                &[("/lib/lib.d.ts", DELETION_TEST_LIB), ("/project/consumer.ts", "export {};")],
                &["consumer.ts"],
                options,
            ),
            None,
        );
        let info = tsrs_incremental::snapshot_to_build_info(
            &program.snapshot,
            program.get_program(),
            "/project/dist/state.tsbuildinfo",
        )
        .unwrap();
        let restored = BuildInfo::unmarshal(&info.marshal()).unwrap();
        let cached_options = info.get_compiler_options("/project/dist");
        let disk_options = restored.get_compiler_options("/project/dist");
        assert!(cached_options.equals(&disk_options), "empty: {empty}");
        assert!(
            !tsoptions::compiler_options_affect_emit(Some(&*options), Some(&cached_options)),
            "empty: {empty}"
        );
        assert!(
            !tsoptions::compiler_options_affect_semantic_diagnostics(
                Some(&*options),
                Some(&cached_options)
            ),
            "empty: {empty}"
        );
        assert_eq!(
            cached_options.paths.as_ref().unwrap().keys().collect::<Vec<_>>(),
            options.paths.as_ref().unwrap().keys().collect::<Vec<_>>(),
            "empty: {empty}"
        );
    }
}

#[test]
fn unchanged_diagnostics_survive_the_previous_program() {
    let config = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config);
    let ctx = Context::default();
    let path = Path::from("/src/e.ts");
    let before = with(&[("/src/e.ts", Some("export const e = missing;\n"))]);
    let previous = incremental(db, compiler_program(db, &before), None);
    let diagnostics = previous.get_semantic_diagnostics(&ctx, None);
    let original =
        diagnostics.iter().find(|d| d.file().is_some_and(|f| f.path() == &path)).copied().unwrap();
    assert_eq!(original.code(), 2304);
    let cached =
        Arc::downgrade(&previous.snapshot.semantic_diagnostics_per_file.load(&path).unwrap());
    // As in Go's repopulateDiagnosticsOfFile, the unrelated edit does not
    // change this file's diagnostic chain. Only the new snapshot survives.
    let after = with(&[
        ("/src/e.ts", Some("export const e = missing;\n")),
        ("/src/d.ts", Some("export const d = 2;\n")),
    ]);
    let current = incremental(db, compiler_program(db, &after), Some(previous));
    let entry = current.snapshot.semantic_diagnostics_per_file.load(&path).unwrap();
    assert!(Arc::ptr_eq(&cached.upgrade().unwrap(), &entry));
    assert!(current.get_semantic_diagnostics(&ctx, None).contains(&original));

    let fixed = with(&[("/src/e.ts", Some("export const e = 1;\n"))]);
    let next = incremental(db, compiler_program(db, &fixed), Some(current));
    assert!(
        !next
            .get_semantic_diagnostics(&ctx, None)
            .iter()
            .any(|d| d.file().is_some_and(|f| f.path() == &path))
    );
}

#[test]
fn watch_history_rebinds_cached_diagnostics_after_both_old_graphs_drop() {
    let files = [
        (
            "/src/tsconfig.json",
            r#"{ "compilerOptions": { "noLib": true, "incremental": true, "noEmit": true, "types": [] } }"#,
        ),
        (
            "/src/lib.d.ts",
            "interface Array<T> {} interface Boolean {} interface CallableFunction {} interface Function {} interface IArguments {} interface NewableFunction {} interface Number {} interface Object {} interface RegExp {} interface String {}",
        ),
        ("/src/model.ts", "export interface Model { value: number }"),
        ("/src/use.ts", "import type { Model } from './model'; export const m: Model = {};"),
        ("/src/edit.ts", "export const n = 1;"),
    ];
    let ctx = Context::default();
    let path = Path::from("/src/use.ts");
    let clean = Path::from("/src/model.ts");
    let (checkpoint, states) = {
        let config = tsrs_compiler::ConfigStorage::new();
        let db = &tsrs_compiler::ProgramStorage::new(&config);
        let program = incremental(db, compiler_program(db, &files), None);
        let diagnostics = program.get_semantic_diagnostics(&ctx, None);
        assert_eq!(diagnostics.iter().map(|d| d.code()).collect::<Vec<_>>(), [2741]);
        // A cold entry must also serialize exactly like a live diagnostic.
        let saved = program.watch_snapshot().restore(db);
        let [live, cold] = [&program.snapshot, &saved.snapshot].map(|snapshot| {
            tsrs_incremental::snapshot_to_build_info(
                snapshot,
                program.get_program(),
                "/src/tsconfig.tsbuildinfo",
            )
            .unwrap()
            .marshal()
        });
        assert_eq!(cold, live);
        (saved.watch_snapshot(), file_states(&program))
    };
    // Checkpoint the cold cache once more, before resolving a single diagnostic.
    let saved = {
        let config = tsrs_compiler::ConfigStorage::new();
        let db = &tsrs_compiler::ProgramStorage::new(&config);
        let old = checkpoint.restore(db);
        assert_eq!(file_states(&old), states);
        assert!(old.program.is_none());
        old.watch_snapshot()
    };
    let config = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config);
    let mut changed = files;
    changed[4].1 = "export const n = 2;";
    let current = incremental(db, compiler_program(db, &changed), Some(saved.restore(db)));
    for file in [&clean, &path] {
        assert!(current.snapshot.semantic_diagnostics_per_file.load(file).is_some());
    }
    let diagnostics = current.get_semantic_diagnostics(&ctx, None);
    assert_eq!(diagnostics.len(), 1);
    let error = diagnostics[0];
    assert_eq!(error.code(), 2741);
    assert_eq!(error.file(), current.get_program().get_source_file_by_path(&path));
    assert_eq!(error.related_information().len(), 1);
    assert_eq!(
        error.related_information()[0].file(),
        current.get_program().get_source_file_by_path(&clean)
    );

    changed[2].1 = "export interface Model { value?: number }";
    let next =
        incremental(db, compiler_program(db, &changed), Some(current.watch_snapshot().restore(db)));
    assert_eq!(next.get_semantic_diagnostics(&ctx, None), []);
}

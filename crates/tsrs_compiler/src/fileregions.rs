//! Track root files that a single diagnostic pass can retire after checking.
//!
//! Predicted leaves enter a registry during loading. Classification requires
//! a checked module with no incoming references and no declarations visible
//! outside the file. After collecting diagnostics we remove its registration.
//! Checkers skip retired trees and the source index rejects their node IDs.
//!
//! The file graph owns syntax and binder records for the entire graph lifetime.
//! A copied handle or a borrowed slice can outlive this pass. Retiring a file
//! therefore cannot release the pages containing those records.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use rustc_hash::{FxHashMap, FxHashSet};
use tsrs_ast::{self as ast, SourceFile, SymbolFlags};
use tsrs_core::arena::Region;
use tsrs_core::{P, PKey, ScriptKind};

use crate::program::Program;
use crate::programregions::ProgramRegions;

/// How the program tracks candidate leaves (`ProgramOptions::leaf_files`; `TSRS_FREE_LEAVES`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum LeafMode {
    /// Nothing (the default; `TSRS_FREE_LEAVES=0`, and everywhere but the CLI's `--noEmit` check).
    #[default]
    Off,
    /// Retire leaves once checked (the CLI's default where allowed).
    Free,
    /// Count leaves and retain their registrations (`TSRS_FREE_LEAVES=keep`).
    Keep,
}

/// `LeafSettings::mode` of `enable`: 0 off, 1 free, 2 keep.
static MODE: AtomicU8 = AtomicU8::new(0);
static STATS: AtomicBool = AtomicBool::new(false);
/// `bind_in_file_regions`.
static OWN_FILE_REGIONS: AtomicBool = AtomicBool::new(false);
/// `LeafSettings::every_file`.
static EVERY_FILE: AtomicBool = AtomicBool::new(false);
/// The directory predicted paths are matched relative to (`enable`).
static CURRENT_DIRECTORY: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Path fragments of the files predicted to be leaves (`predicted_leaf`), matched in the path relative to the current
/// directory (so that a checkout under a `test` directory does not match every file). Tests, stories and mocks: on the
/// bench projects nothing imports them and they are nearly all of the leaves' bytes (vscode 99%, t3code-server 97%,
/// formbricks-web and supabase-studio 95%; notes/mem-free-leaf-files.md). The loader can only confirm a leaf after it
/// knows which files import it.
const PREDICTED_LEAF_PATTERNS: &[&str] =
    &[".test.", ".spec.", "/test/", "/tests/", "/__tests__/", ".stories.", "/__mocks__/"];

/// The program whose root file the host is parsing (`parse_task`), as its own regions if it has them.
struct RootParse(Option<Arc<ProgramRegions>>);

thread_local! {
    static ROOT_PARSE: std::cell::RefCell<Option<RootParse>> = const { std::cell::RefCell::new(None) };
}

/// Includes speculative parses. Binding does not need the registry lock.
pub(crate) type Registry = Mutex<FxHashSet<PKey>>;

/// The CLI's single process-lifetime program.
static REGIONS: LazyLock<Registry> = LazyLock::new(Default::default);

/// File keys are valid only within the lifetime of their loader regions.
/// Only the process-lifetime loader uses the global registry.
fn registry(own: Option<&ProgramRegions>) -> &Registry {
    own.map_or(&REGIONS, |regions| &regions.1)
}

// `TSRS_FREE_LEAVES=stats` / `keep` counters: written before and during the pass, read after its threads joined.
static LEAVES: AtomicUsize = AtomicUsize::new(0);
static FREED: AtomicUsize = AtomicUsize::new(0);
static CANDIDATES: AtomicUsize = AtomicUsize::new(0);
static CHECKED_FILES: AtomicUsize = AtomicUsize::new(0);
static MISSED: AtomicUsize = AtomicUsize::new(0);
static MISSED_NODES: AtomicUsize = AtomicUsize::new(0);
static LEAF_NODES: AtomicUsize = AtomicUsize::new(0);

/// What `TSRS_FREE_LEAVES` asks for where freeing is allowed (`leaf_settings_from_env`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct LeafSettings {
    pub mode: LeafMode,
    /// `stats_report` reports.
    pub stats: bool,
    /// Track all TypeScript roots, including those the path prediction misses.
    pub every_file: bool,
}

/// Preserve the CLI's checker-count cutoff for the single-pass policy.
const MAX_DEFAULT_CHECKERS: usize = 16;

/// Keeps lazy declaration parsing within its supported CLI modes.
///
/// Whether the CLI may parse declaration-file member lists lazily (notes/mem-lazy-dts-members.md):
/// Enabled by `--fast` or `TSRS_LAZY_DTS=1`. The shared-object check publishes each file at the end of binding.
pub fn lazy_dts_allowed() -> bool {
    let enabled = std::env::var_os("TSRS_LAZY_DTS")
        .map_or_else(tsrs_core::fast::enabled, |v| v != "0" && v != "off");
    enabled && !tsrs_core::ptr::shared_check::enabled()
}

/// Enables lazy declaration parsing for subsequent CLI programs.
///
/// Parses and binds declaration-file member lists lazily in every program created from here on, process-wide
/// (the CLI before `new_program` when no declaration file is type-checked; `TSRS_LAZY_DTS=force` in the test
/// runner, to check that forcing every list gives the same baselines). Never in the language server or the
/// API.
pub fn enable_lazy_dts() {
    tsrs_parser::enable_lazy_dts();
    tsrs_binder::enable_lazy_dts();
    // Relaxed: see `LAZY_DTS`.
    LAZY_DTS.store(true, std::sync::atomic::Ordering::Relaxed);
}

// Relaxed (stores and loads): set by the CLI before the program is created.
static LAZY_DTS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Before the checkers of a multi-checker pass are created: parses and binds, in parallel on the worker pool,
/// the lazy member lists that every checker asks for at the start, so that the checkers do not wait for one
/// another on them (notes/mem-lazy-dts-members.md, "Shared lists"). Two sets, each a property of the program,
/// not of a run:
///
/// - the global libraries: every declaration file that enters the program through a default lib, a `lib`
///   option or `/// <reference lib>`, an automatic type directive, the `types` option or a
///   `/// <reference types>` directive, and the files those pull in with `/// <reference path>`
///   (`@types/node`'s `index.d.ts` references the rest of the package). Their globals and ambient modules
///   are what every checker resolves first; module-scoped packages that enter only through imports stay lazy;
/// - the interfaces and classes that merge into the global scope more than once (declared in several script
///   files or `declare global` blocks): `initialize_checker` clones the first symbol's tables and merges
///   the others into them.
///
/// Forcing a list early changes nothing observable (`lazylist`). `TSRS_LAZY_DTS_SHARED=0` forces only the
/// merges.
pub(crate) fn force_shared_lists<'db>(program: &crate::program::Program<'db>) {
    use rayon::prelude::*;

    // Relaxed: see `LAZY_DTS`.
    if !LAZY_DTS.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let mut lists: Vec<P<'db, tsrs_ast::lazylist::LazyNodeList<'db>>> = Vec::new();
    if std::env::var_os("TSRS_LAZY_DTS_SHARED").is_none_or(|v| v != "0") {
        lists.extend(global_library_files(program).iter().flat_map(|file| {
            file.lazy_lists().iter().copied().filter(|l| l.state() == tsrs_ast::lazylist::DEFERRED)
        }));
    }
    let mut by_name: FxHashMap<&'db str, Vec<P<'db, tsrs_ast::Symbol<'db>>>> = FxHashMap::default();
    let mut add = |table: Option<P<'db, tsrs_ast::SymbolTable<'db>>>| {
        if let Some(table) = table {
            table.for_each(|name, symbol| by_name.entry(name).or_default().push(symbol));
        }
    };
    for &file in &program.files {
        if !ast::is_external_or_common_js_module(file) {
            add(file.locals());
        }
        for &augmentation in file.module_augmentations() {
            let declaration = augmentation.parent().unwrap();
            if ast::is_global_scope_augmentation(declaration) {
                add(declaration.symbol().and_then(|s| s.exports()));
            }
        }
    }
    // collects lists to force; forcing order cannot be seen
    lists.extend(
        by_name
            .values()
            .filter_map(|symbols| {
                if symbols.len() > 1 {
                    Some(
                        symbols
                            .iter()
                            .filter_map(|s| s.lazy_list())
                            .filter(|l| l.state() == tsrs_ast::lazylist::DEFERRED),
                    )
                } else {
                    None
                }
            })
            .flatten(),
    );
    tsrs_core::phases::time(program.options().diagnostics_enabled(), "Lazy lists: shared", || {
        crate::program::worker_pool().install(|| lists.par_iter().for_each(|l| l.ensure()));
    });
}

/// The declaration files of the global libraries (`force_shared_lists`), in program order.
fn global_library_files<'db>(
    program: &crate::program::Program<'db>,
) -> Vec<P<'db, SourceFile<'db>>> {
    use crate::file_include::{FileIncludeKind as K, ReferenceKind};
    let reasons = &program.file_include_data.file_include_reasons;
    let mut global: FxHashSet<&str> = FxHashSet::default();
    let mut by_reference: Vec<(&str, &str)> = Vec::new(); // (referencing file's path, referenced file's path)
    #[expect(
        clippy::iter_over_hash_type,
        reason = "builds a set and an edge list that is closed over below"
    )]
    for (path, rs) in reasons {
        for r in rs {
            match r.kind {
                K::LibFile(_)
                | K::AutomaticTypeDirectiveFile(_)
                | K::Referenced {
                    kind:
                        ReferenceKind::LibReferenceDirective | ReferenceKind::TypeReferenceDirective,
                    ..
                } => {
                    global.insert(path);
                }
                K::Referenced { kind: ReferenceKind::ReferenceFile, file, .. } => {
                    by_reference.push((file.as_str(), path));
                }
                _ => {}
            }
        }
    }
    loop {
        let before = global.len();
        for &(from, to) in &by_reference {
            if global.contains(from) {
                global.insert(to);
            }
        }
        if global.len() == before {
            break;
        }
    }
    program
        .files
        .iter()
        .copied()
        .filter(|f| f.is_declaration_file() && global.contains(&*f.path().0))
        .collect()
}

/// Reads the leaf-reclamation policy selected for CLI programs.
///
/// The default applies to compressed Unix builds with up to `MAX_DEFAULT_CHECKERS`.
/// The comma-separated `TSRS_FREE_LEAVES` options select tracking at any
/// checker count (1), disable tracking (0), count without retiring (keep),
/// report the counts (stats) or consider all TypeScript roots (all).
pub fn leaf_settings_from_env(checkers: usize) -> LeafSettings {
    if crate::Checker::census_enabled() || crate::checkerpool::file_times_path().is_some() {
        return LeafSettings::default();
    }
    // Keep the existing target policy for single-pass checks.
    if !(tsrs_core::COMPRESSED_PTRS && cfg!(unix)) {
        return LeafSettings::default();
    }
    let mut settings = LeafSettings { mode: LeafMode::Free, stats: false, every_file: false };
    let mut forced = false;
    for word in std::env::var("TSRS_FREE_LEAVES").unwrap_or_default().split(',') {
        match word.trim() {
            "0" | "off" => return LeafSettings::default(),
            "1" | "on" => forced = true,
            "keep" => {
                settings.mode = LeafMode::Keep;
                forced = true;
            }
            "stats" => settings.stats = true,
            "all" => {
                settings.every_file = true;
                forced = true;
            }
            _ => {}
        }
    }
    if !forced && checkers > MAX_DEFAULT_CHECKERS {
        return LeafSettings::default();
    }
    settings
}

/// Bind files associated with registered regions under their owner scopes.
/// Only watch sessions and builds sharing declaration files opt in.
pub fn bind_in_file_regions() {
    // Relaxed: set before the session parses anything; the binding threads get their work through locks taken after.
    OWN_FILE_REGIONS.store(true, Ordering::Relaxed);
    // The same sessions free their programs' regions, so lazily filled data of the objects outside every region (the
    // command lines) must not go to one of those, which it would until the first file region is created.
    tsrs_core::arena::route_by_owner();
}

/// Track root candidates relative to the working directory for subsequent CLI programs.
pub fn enable(settings: LeafSettings, current_directory: &str) {
    let _ = CURRENT_DIRECTORY.set(current_directory.trim_end_matches('/').to_string());
    // Relaxed (all three): set on the main thread before the program, and any worker that reads them, exists.
    STATS.store(settings.stats, Ordering::Relaxed);
    EVERY_FILE.store(settings.every_file, Ordering::Relaxed);
    MODE.store(settings.mode as u8, Ordering::Relaxed);
}

/// The mode `enable` turned on, for a caller that creates its programs elsewhere (the linter).
pub fn enabled_mode() -> LeafMode {
    // Relaxed: see `enable`.
    match MODE.load(Ordering::Relaxed) {
        0 => LeafMode::Off,
        1 => LeafMode::Free,
        _ => LeafMode::Keep,
    }
}

#[inline]
fn tracking() -> bool {
    // Relaxed: see `enable`.
    MODE.load(Ordering::Relaxed) != 0
}

/// Whether `file_name` matches `PREDICTED_LEAF_PATTERNS` (relative to the current directory).
fn predicted_leaf(file_name: &str) -> bool {
    let relative = match CURRENT_DIRECTORY.get() {
        Some(dir) if !dir.is_empty() && file_name.starts_with(dir.as_str()) => {
            &file_name[dir.len()..]
        }
        _ => file_name,
    };
    PREDICTED_LEAF_PATTERNS.iter().any(|pattern| relative.contains(pattern))
}

/// Track predicted TypeScript roots, excluding declaration files.
fn leaf_candidate(file_name: &str, script_kind: ScriptKind) -> bool {
    // Relaxed: see `enable`.
    let every_file = EVERY_FILE.load(Ordering::Relaxed);
    tracking()
        && matches!(script_kind, ScriptKind::TS | ScriptKind::TSX)
        && !tsrs_core::tspath::is_declaration_file_name(file_name)
        && (every_file || predicted_leaf(file_name))
}

#[inline]
fn stats() -> bool {
    // Relaxed: see `enable`.
    STATS.load(Ordering::Relaxed)
}

/// Associate a loader task with its program only when the task loads a root.
/// Imported files already have a referrer and cannot be leaves.
pub fn parse_task<T>(
    root: bool,
    regions: Option<&Arc<ProgramRegions>>,
    parse: impl FnOnce() -> T,
) -> T {
    struct Restore(Option<RootParse>);
    impl Drop for Restore {
        fn drop(&mut self) {
            ROOT_PARSE.set(self.0.take());
        }
    }
    if !tracking() {
        return parse();
    }
    let _restore = Restore(ROOT_PARSE.replace(root.then(|| RootParse(regions.cloned()))));
    parse()
}

/// Whether the current parse should register this file as a candidate.
pub(crate) fn wants_registration(file_name: &str, script_kind: ScriptKind) -> bool {
    ROOT_PARSE.with_borrow(Option::is_some) && leaf_candidate(file_name, script_kind)
}

/// Keep the registry scoped to the loader that issued this parse.
pub(crate) fn register(file: P<'_, SourceFile<'_>>) {
    file.mark_tree_reclaimable();
    ROOT_PARSE.with_borrow(|task| {
        let own = task.as_ref().and_then(|task| task.0.as_deref());
        registry(own).lock().unwrap().insert(file.key());
    });
}

/// Bind into the same file graph as the parser.
pub(crate) fn bind<'db>(file: P<'db, SourceFile<'db>>) {
    // Relaxed: see `bind_in_file_regions`.
    if !file.is_bound()
        && OWN_FILE_REGIONS.load(Ordering::Relaxed)
        && let Some(region) = Region::containing(file.addr())
    {
        {
            let _scope = region.enter();
            tsrs_binder::bind_source_file(file);
        }
        region.trim();
        return;
    }
    tsrs_binder::bind_source_file(file);
}

/// Marks the leaves among `program`'s files before its type-check pass (`SourceFile::set_check_leaf`) when its
/// `leaf_files` mode asks for it, and returns whether the pass should retire them.
pub fn classify(program: &Program<'_>) -> bool {
    let mode = program.leaf_files;
    if mode == LeafMode::Off {
        return false;
    }
    // A second pass would query retired files. The CLI runs one.
    // Relaxed: only the thread that runs the program's passes reads and writes it.
    assert!(
        mode != LeafMode::Free || !program.leaf_pass_started.swap(true, Ordering::Relaxed),
        "fileregions: a second type-check pass after leaf files were freed"
    );
    // The test reads the binder's output (the module symbol's exports, UMD globals, pattern ambient modules). The
    // CLI has bound every file by now (its bind diagnostics come first); creating the checkers would bind them next
    // anyway, in the same order.
    program.bind_source_files();
    let files = &program.files;
    let own = program.opts.regions.as_deref();
    let candidates = registry(own).lock().unwrap();
    let referred = leaf_referred(program, |file| candidates.contains(&file.key()));
    let (mut leaves, mut checked) = (0, 0);
    // `stats`: leaves the prediction missed (unregistered files), and the nodes of both kinds.
    let (mut missed, mut missed_nodes, mut leaf_nodes) = (0, 0, 0);
    for &file in files {
        if !program.skip_type_checking(file, false) {
            checked += 1;
        }
        if !candidates.contains(&file.key()) {
            if stats()
                && matches!(file.script_kind.get(), ScriptKind::TS | ScriptKind::TSX)
                && !referred.contains(&file)
                && adds_nothing(program, file)
            {
                missed += 1;
                missed_nodes += file.node_count.get();
            }
            continue;
        }
        if referred.contains(&file) || !adds_nothing(program, file) {
            continue;
        }
        // Whether the leaf's export table has an entry: asking a module with one resolves the queried symbol, which
        // the checker's scans repeat where they skip the leaf (`Checker::is_unreadable_check_leaf`).
        let has_exports = file
            .symbol()
            .and_then(|symbol| symbol.exports())
            .is_some_and(|exports| !exports.is_empty());
        file.set_check_leaf(true, has_exports);
        leaves += 1;
        if stats() {
            leaf_nodes += file.node_count.get();
        }
    }
    if stats() {
        for (counter, value) in [
            (&LEAVES, leaves),
            (&CHECKED_FILES, checked),
            (&CANDIDATES, candidates.len()),
            (&MISSED, missed),
            (&MISSED_NODES, missed_nodes),
            (&LEAF_NODES, leaf_nodes),
        ] {
            // Added, not stored: a request of the linter has several programs. Relaxed: read on the main thread
            // after the passes' threads joined.
            counter.fetch_add(value, Ordering::Relaxed);
        }
    }
    mode == LeafMode::Free
}

/// Computes the part of `classify` that reads only the loaded program (`leaf_referred`) ahead of the pass, while the
/// checker pool creates its checkers and assigns them files (checkerpool.rs `create_checkers`), so that it is not
/// one more serial step between them and the pass (vscode: 4-5 ms on the 64-vCPU runner, about 1% of the check time
/// at 32 checkers). Does nothing when leaf tracking is disabled.
pub(crate) fn prepare(program: &Program<'_>) {
    if program.leaf_files != LeafMode::Off {
        let candidates = registry(program.opts.regions.as_deref()).lock().unwrap().clone();
        leaf_referred(program, |file| candidates.contains(&file.key()));
    }
}

/// `referred_files` of the files that can be leaves (registered candidates, and every file with `stats`, which also counts
/// the leaves the prediction missed), computed once per program. The program's files, include reasons and resolutions
/// do not change once it is loaded, and all candidates register while it loads.
fn leaf_referred<'db, 's>(
    program: &'s Program<'db>,
    is_candidate: impl Fn(P<'db, SourceFile<'db>>) -> bool + Sync,
) -> &'s FxHashSet<P<'db, SourceFile<'db>>> {
    program
        .leaf_referred
        .get_or_init(|| referred_files(program, |file| stats() || is_candidate(file)))
}

/// The files for which `wanted` holds that another file of the program refers to: every file with an include
/// reason other than being a root (an import, a `/// <reference path>`, a type reference directive, a lib
/// reference, a default lib, an automatic type directive), and every target of a resolved import, module
/// augmentation or type reference directive of another file. A file that refers only to itself is not
/// counted.
///
/// This runs inside the check time, before the pass. The resolutions (vscode: 110k) are read on the worker
/// pool, like the import graph of the checker assignment (checkerpool.rs `get_import_adjacency`), and a
/// resolved name is looked up by the name itself first (`files_by_name`): normalizing every name
/// (`get_source_file_for_resolved_module`) took 24 ms on one thread, and collecting every importer's names
/// before that another 3-5 ms on one thread.
fn referred_files<'db>(
    program: &Program<'db>,
    wanted: impl Fn(P<'db, SourceFile<'db>>) -> bool + Sync,
) -> FxHashSet<P<'db, SourceFile<'db>>> {
    let mut referred = FxHashSet::default();
    // builds a set; the order of insertion cannot be seen
    referred.extend(program.file_include_data.file_include_reasons.iter().filter_map(
        |(path, reasons)| {
            if reasons.iter().any(|r| !r.is_root_file()) {
                if let Some(&file) = program.files_by_path.get(path) {
                    if wanted(file) { Some(file) } else { None }
                } else {
                    None
                }
            } else {
                None
            }
        },
    ));
    let by_name = files_by_name(program);
    let target =
        |from: Option<P<'db, SourceFile<'db>>>, name: &str| -> Option<P<'db, SourceFile<'db>>> {
            let file = by_name
                .get(name)
                .copied()
                .or_else(|| program.get_source_file_for_resolved_module(name))?;
            (Some(file) != from && wanted(file)).then_some(file)
        };
    let modules = |(path, resolutions): (
        &tsrs_core::tspath::Path,
        &tsrs_module::ModeAwareCache<'db, P<'db, tsrs_module::ResolvedModule<'db>>>,
    )| {
        let from = program.files_by_path.get(path).copied();
        resolutions
            .values()
            .filter(|r| r.is_resolved())
            .filter_map(|r| target(from, r.resolved_file_name))
            .collect::<Vec<_>>()
    };
    let types = |(path, resolutions): (
        &tsrs_core::tspath::Path,
        &tsrs_module::ModeAwareCache<'db, P<'db, tsrs_module::ResolvedTypeReferenceDirective<'db>>>,
    )| {
        let from = program.files_by_path.get(path).copied();
        resolutions
            .values()
            .filter(|r| r.is_resolved())
            .filter_map(|r| target(from, r.resolved_file_name))
            .collect::<Vec<_>>()
    };
    let targets: Vec<Vec<P<'db, SourceFile<'db>>>> = if program.single_threaded() {
        program
            .resolved_modules
            .iter()
            .map(modules)
            .chain(program.type_resolutions_in_file.iter().map(types))
            .collect()
    } else {
        use rayon::prelude::*;
        crate::program::worker_pool().install(|| {
            let mut targets: Vec<Vec<P<'db, SourceFile<'db>>>> =
                program.resolved_modules.par_iter().map(modules).collect();
            targets.par_extend(program.type_resolutions_in_file.par_iter().map(types));
            targets
        })
    };
    referred.extend(targets.into_iter().flatten());
    referred
}

/// The program's files by name, for `referred_files`: only files that `files_by_path` maps their own path to, so that
/// finding a resolved name here gives the file `get_source_file_for_resolved_module` would (it looks the normalized
/// name up in `files_by_path`, and a file's path is its normalized name).
fn files_by_name<'db, 's>(
    program: &'s Program<'db>,
) -> FxHashMap<&'s str, P<'db, SourceFile<'db>>> {
    program
        .files
        .iter()
        .filter(|&&file| program.files_by_path.get(file.path()) == Some(&file))
        .map(|file| (file.file_name(), *file))
        .collect()
}

/// Whether nothing of `file` can be reached from another file that does not refer to it. It is a
/// type-checked, non-declaration TypeScript external module (its top-level declarations are module scoped;
/// JavaScript is excluded because `CommonJS` exports and expando assignments can declare globals), with no
/// module augmentation (including `declare global`), no ambient module, no pattern ambient module, no UMD
/// global (`export as namespace`), and no `// @ts-check` directive (read through the file by
/// `skip_type_checking`). And it exports no alias (`export ... from`, `export *`, `export =`, `export { local
/// }`, `export default <name>`): the checker's whole-program loops (`getAlternativeContainingModules`) ask
/// every module whether it re-exports a symbol, and a module whose exports are its own declarations answers
/// no for any symbol declared elsewhere, so they can skip it (`Checker::is_unreadable_check_leaf`).
fn adds_nothing<'db>(program: &Program<'db>, file: P<'db, SourceFile<'db>>) -> bool {
    if program.skip_type_checking(file, false)
        || file.is_declaration_file.get()
        || !matches!(file.script_kind.get(), ScriptKind::TS | ScriptKind::TSX)
        || !ast::is_external_module(file)
        || !file.module_augmentations.get().is_empty()
        || !file.ambient_module_names.get().is_empty()
        || !file.pattern_ambient_modules().is_empty()
        || file.global_exports.get().is_some_and(|g| !g.is_empty())
        || file.check_js_directive().is_some()
    {
        return false;
    }
    let Some(symbol) = file.symbol() else {
        return false;
    };
    let Some(exports) = symbol.exports() else {
        return true;
    };
    exports.entries().iter().all(|&(name, s)| {
        name != ast::INTERNAL_SYMBOL_NAME_EXPORT_EQUALS
            && name != ast::INTERNAL_SYMBOL_NAME_EXPORT_STAR
            && !s.flags().intersects(SymbolFlags::Alias | SymbolFlags::ExportStar)
    })
}

/// The shared-graph seed must skip files that the diagnostic pass can retire.
pub(crate) fn is_candidate<'db>(program: &Program<'db>, file: P<'db, SourceFile<'db>>) -> bool {
    leaf_candidate(file.file_name(), file.script_kind.get())
        && registry(program.opts.regions.as_deref()).lock().unwrap().contains(&file.key())
}

/// Reject single-file queries after the global pass retired this leaf.
pub(crate) fn assert_not_freed<'db>(program: &Program<'db>, file: P<'db, SourceFile<'db>>) {
    assert!(
        !file.is_check_leaf()
            || registry(program.opts.regions.as_deref()).lock().unwrap().contains(&file.key()),
        "fileregions: {} was freed after the type-check pass; its tree can no longer be read",
        file.file_name()
    );
}

/// Flush outstanding checker regions at the end of the pass.
pub fn pass_done() {
    tsrs_core::arena::flush_retired();
}

/// Release the registration after the leaf's last permitted query.
pub fn free<'db>(program: &Program<'db>, file: P<'db, SourceFile<'db>>) {
    let retired = registry(program.opts.regions.as_deref()).lock().unwrap().remove(&file.key());
    if retired && stats() {
        // Relaxed: read after the pass's threads join.
        FREED.fetch_add(1, Ordering::Relaxed);
    }
}

/// The `TSRS_FREE_LEAVES=stats` / `keep` line (for stderr), if asked for.
pub fn stats_report() -> Option<String> {
    if !stats() {
        return None;
    }
    let mb = |b: usize| b as f64 / (1 << 20) as f64;
    // Relaxed (all loads): read on the main thread after the pass's threads joined.
    let load = |c: &AtomicUsize| c.load(Ordering::Relaxed);
    let reserve = tsrs_core::ptr::reserve_stats()
        .map_or_default(|(_, high)| format!("; arena address space used {:.1} MB", mb(high)));
    Some(format!(
        "tsrs: leaf files: {} of {} checked files ({} more not predicted, {:.1}% of the leaves' nodes), {} candidates; freed {} (registrations only, file graph retains syntax and symbols){reserve}\n",
        load(&LEAVES),
        load(&CHECKED_FILES),
        load(&MISSED),
        100.0 * load(&MISSED_NODES) as f64
            / (load(&MISSED_NODES) + load(&LEAF_NODES)).max(1) as f64,
        load(&CANDIDATES),
        load(&FREED),
    ))
}

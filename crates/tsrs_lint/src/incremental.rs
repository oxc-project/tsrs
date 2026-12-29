//! Incremental type-aware linting (`--incremental`): a run type-checks and lints the files that a change since the last
//! run can affect, and reports what the last run found in the others.
//!
//! Each tsconfig program has two files in the build info directory. Its `.tsbuildinfo` is the one `tsc --incremental`
//! writes ([`tsrs_incremental`]): the hash of each file's text, its declaration signature and its references. The
//! `.lintcache` next to it ([`cache`]) has the diagnostics of each file, type errors and rule reports, as the client
//! read them. Nothing depends on modification times, and both files name other files relative to the tsconfig, so they
//! can be restored in another checkout.
//!
//! A cached run must report what a full run reports. Three things make that harder than for `tsc --incremental`:
//!
//! - A rule sees more of another file than its `.d.ts` shows, so the signatures cover more ([`shape`]).
//! - `tsc` counts each file that leads to a changed one through its imports as affected, which is most of a large project
//!   for many edits, and misses a few that do not. [`affected_files`] has its own rules.
//! - An error without a location belongs to no file. A run that has one stores nothing, and one that meets one while it
//!   reuses results starts over without them ([`Outcome::Rerun`]).

mod affected;
mod cache;
mod shape;

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path as FilePath, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use tsrs_ast::{self as ast, Kind, Node, SourceFile};
use tsrs_compiler::Program;
use tsrs_core::tspath::{self, Path};
use tsrs_core::{CompilerOptions, P, Tristate, json};
use tsrs_incremental::snapshot::Snapshot;
use tsrs_incremental::{BuildInfo, BuildInfoReader};
use tsrs_tsoptions::ParsedCommandLine;
use xxhash_rust::xxh3::{Xxh3, xxh3_64, xxh3_128};

use crate::engine::Options;
use crate::payload::{ConfiguredRule, Payload};
use affected::{Affected, affected_files, far_reaching_files};
use cache::{Cache, Entry, Frame};
use shape::{Shape, module_file, relative_name};

/// Where `--incremental` keeps its files.
#[derive(Clone, Debug)]
pub struct Settings {
    directory: PathBuf,
}

impl Settings {
    /// The settings that the command line and the environment ask for. oxlint starts the linter with flags of its own,
    /// so each flag has an environment form. The default directory is where other tools keep caches that Git ignores.
    pub fn new(incremental: bool, directory: Option<String>, cwd: &str) -> Option<Settings> {
        if !incremental && std::env::var_os("TSRS_LINT_INCREMENTAL").is_none_or(|on| on != "1") {
            return None;
        }
        let directory = directory
            .or_else(|| std::env::var("TSRS_LINT_BUILD_INFO_DIR").ok())
            .filter(|directory| !directory.is_empty())
            .unwrap_or_else(|| "node_modules/.cache/tsrs-lint".to_owned());
        Some(Settings { directory: FilePath::new(cwd).join(directory) })
    }
}

/// How [`Session::lint`] ended.
#[derive(PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The output is written.
    Done,
    /// Nothing is written: the program must be created again and linted without stored results.
    Rerun,
}

struct Stored {
    build_info: BuildInfo,
    cache: Cache,
}

/// The incremental run of one tsconfig program.
pub(crate) struct Session {
    config_name: String,
    /// The directory of the tsconfig.
    root: String,
    build_info_file: PathBuf,
    cache_file: PathBuf,
    stored: JoinHandle<Option<Stored>>,
    /// What the client asked for besides rules, for `ProgramFacts::fingerprint`.
    request: String,
    /// `--fix` or `--fix-suggestions`: a report must come with its edits, which are not stored.
    fixes: bool,
    /// Off when the client sent unsaved text: an editor would replace the state of the files on disk at each key.
    saves: bool,
}

impl Session {
    /// Starts to read the stored state, and changes the options of `config` to those of an incremental program. `None`
    /// for a program that is always linted in full.
    pub(crate) fn open(
        settings: &Settings,
        config: &mut ParsedCommandLine,
        payload: &Payload,
        options: Options,
        cwd: &str,
    ) -> Option<Session> {
        let compiler_options = config.compiler_options()?;
        // A mapper's reports depend on more than the program's files. `composite` with `"incremental": false` is an
        // error, which the options below would hide.
        if !config.content_mappers().is_empty()
            || compiler_options.composite.is_true() && compiler_options.incremental.is_false()
        {
            return None;
        }
        let config_name = config.config_name().to_owned();
        let root = tspath::get_directory_path(&config_name);
        let stem = file_stem(&config_name, cwd);
        config.parsed_config.compiler_options = Some(P::new(CompilerOptions {
            incremental: Tristate::True,
            // The build info names files relative to this name, wherever it is kept.
            ts_build_info_file: tspath::combine_paths(&root, &["tsrs-lint.tsbuildinfo"]),
            ..(*compiler_options).clone()
        }));
        let build_info_file = settings.directory.join(format!("{stem}.tsbuildinfo"));
        let cache_file = settings.directory.join(format!("{stem}.lintcache"));
        // Read while the program loads.
        let stored = {
            let (build_info_file, cache_file) = (build_info_file.clone(), cache_file.clone());
            std::thread::spawn(move || {
                let cache = std::fs::read(cache_file).ok()?;
                let build_info = std::fs::read_to_string(build_info_file).ok()?;
                let cache = Cache::decode(&cache, &build_info)?;
                let build_info =
                    BuildInfo::unmarshal_with_canonical_diagnostics(&build_info, true).ok()?;
                Some(Stored { build_info, cache })
            })
        };
        Some(Session {
            config_name,
            root,
            build_info_file,
            cache_file,
            stored,
            request: format!(
                "syntactic={} semantic={} program={} external={} fast={}",
                payload.report_syntactic,
                payload.report_semantic,
                !options.suppress_program_diagnostics,
                options.run_external_code,
                tsrs_core::fast::enabled()
            ),
            fixes: options.fix || options.fix_suggestions,
            saves: payload.source_overrides.is_empty(),
        })
    }

    /// Lints `files` of `program` and writes the output for all of them. `run` lints the files it is given.
    pub(crate) fn lint(
        mut self,
        program: &'static Program,
        files: &[String],
        file_configs: &BTreeMap<String, &[ConfiguredRule]>,
        writer: &mut dyn Write,
        run: &mut dyn FnMut(&[String], &mut dyn Write) -> Result<(), String>,
    ) -> Result<Outcome, String> {
        let requested = requested_files(program, files, file_configs);
        let facts = ProgramFacts::new(program, &self.root, &self.request);
        let stored = std::mem::replace(&mut self.stored, std::thread::spawn(|| None)).join();
        let old = stored
            .ok()
            .flatten()
            .filter(|stored| stored.cache.fingerprint == facts.fingerprint)
            .and_then(|stored| OldState::new(stored, program));
        let Some(mut old) = old else {
            let mut output = Vec::new();
            run(files, &mut output)?;
            writer.write_all(&output).map_err(|error| error.to_string())?;
            self.report_stats(files.len(), files.len());
            if self.saves
                && let Some(frames) = frames_by_file(&output, program, files)
            {
                // Created only now: a full run checks with the checkers as it finds them without `--incremental`.
                let state = new_state(program, None);
                let mut entries = FxHashMap::default();
                self.update_entries(&mut entries, requested.iter().flatten(), frames);
                let far_reaching = FxHashSet::default();
                self.save(program, state, &facts, Affected::default(), far_reaching, entries);
            }
            return Ok(Outcome::Done);
        };

        let state = new_state(program, Some(old.program));
        let affected = affected_files(program, &self.root, &old, &state.snapshot, &facts);
        // A message can have the absolute path of a file, which is another one in another checkout.
        let moved_from = (old.root != self.root).then(|| top_directory(&old.root));
        let is_reusable = |file: &Requested| {
            file.is_listed_once
                && !affected.contains(file.file.path())
                && old.entries.get(file.file.path()).is_some_and(|entry| {
                    entry.rules == file.rules
                        && !entry.frames.iter().any(|frame| {
                            self.fixes && frame.is_rule_report()
                                || moved_from.is_some_and(|directory| frame.contains(directory))
                        })
                })
        };
        let is_reused: Vec<bool> =
            requested.iter().map(|file| file.as_ref().is_some_and(is_reusable)).collect();
        let stale: Vec<String> = files
            .iter()
            .zip(&is_reused)
            .filter(|&(_, &is_reused)| !is_reused)
            .map(|(name, _)| name.clone())
            .collect();
        let mut output = Vec::new();
        run(&stale, &mut output)?;
        let Some(mut frames) = frames_by_file(&output, program, &stale) else {
            return Ok(Outcome::Rerun);
        };

        output.clear();
        for (file, &is_reused) in requested.iter().zip(&is_reused) {
            let Some(Requested { file, .. }) = file else { continue };
            let frames = if is_reused {
                &old.entries[file.path()].frames
            } else if let Some(frames) = frames.get(file.path()) {
                frames
            } else {
                continue;
            };
            if !frames.is_empty() {
                let path = cache::json_path(file.file_name());
                for frame in frames {
                    frame.write(&path, &mut output);
                }
            }
        }
        writer.write_all(&output).map_err(|error| error.to_string())?;
        self.report_stats(files.len(), stale.len());

        let has_changes = affected.files.as_ref().is_none_or(|files| !files.is_empty())
            || state.snapshot.build_info_emit_pending.get();
        if self.saves && (has_changes || !stale.is_empty()) {
            old.entries.retain(|path, _| !affected.contains(path));
            let linted = requested.iter().zip(&is_reused).filter(|&(_, &is_reused)| !is_reused);
            self.update_entries(
                &mut old.entries,
                linted.filter_map(|(file, _)| file.as_ref()),
                std::mem::take(&mut frames),
            );
            self.save(program, state, &facts, affected, old.far_reaching, old.entries);
        }
        Ok(Outcome::Done)
    }

    /// Puts the results of the files a run linted in place of the ones they had.
    fn update_entries<'a>(
        &self,
        entries: &mut FxHashMap<Path, Entry>,
        linted: impl Iterator<Item = &'a Requested>,
        mut frames: FxHashMap<Path, Vec<Frame>>,
    ) {
        for &Requested { file, rules, is_listed_once } in linted {
            let frames = frames.remove(file.path()).unwrap_or_default();
            let is_stored = is_listed_once
                && !frames.iter().any(|frame| {
                    frame.is_resolution_error() || self.fixes && frame.is_rule_report()
                });
            if is_stored {
                entries.insert(file.path().clone(), Entry { rules, frames });
            } else {
                entries.remove(file.path());
            }
        }
    }

    /// Writes both files. The results stand without them, so a failure is only a warning.
    fn save(
        &self,
        program: &'static Program,
        state: P<tsrs_incremental::Program>,
        facts: &ProgramFacts,
        affected: Affected,
        mut far_reaching: FxHashSet<Path>,
        mut entries: FxHashMap<Path, Entry>,
    ) {
        let snapshot = state.snapshot;
        let is_full = affected.files.is_none();
        let shapes = update_signatures(program, &self.root, &snapshot, facts, affected);
        if is_full {
            far_reaching = far_reaching_files(program, &snapshot, facts, &shapes);
        }
        // The build info only has to tell the next run what changes affect: the results are in the cache. Every file is
        // up to date with the program now, and a file without results is linted when it is asked for.
        for file in program.get_source_files() {
            snapshot.semantic_diagnostics_per_file.store(file.path().clone(), Arc::default());
            snapshot.changed_files_set.delete(file.path());
        }
        snapshot.affected_files_pending_emit.clear();
        let name = &program.options().ts_build_info_file;
        let Ok(build_info) = tsrs_incremental::snapshot_to_build_info(&snapshot, program, name)
        else {
            return;
        };
        let build_info = build_info.marshal();
        let mut cache =
            Cache { fingerprint: facts.fingerprint, root: self.root.clone(), ..Default::default() };
        let targets: FxHashSet<&Path> = facts.reach.values().flatten().collect();
        let index_of: FxHashMap<&Path, u32> = (0..)
            .zip(program.get_source_files())
            .filter(|(_, file)| targets.contains(file.path()))
            .map(|(index, file)| (file.path(), index))
            .collect();
        for (index, file) in program.get_source_files().iter().enumerate() {
            if let Some(&digest) = facts.outside.get(file) {
                cache.outside.push((index as u32, digest));
            }
            if let Some(targets) = facts.reach.get(file.path()) {
                let targets = targets.iter().filter_map(|path| index_of.get(path).copied());
                cache.reach.push((index as u32, targets.collect()));
            }
            if far_reaching.contains(file.path()) {
                cache.far_reaching.push(index as u32);
            }
            if let Some(entry) = entries.remove(file.path()) {
                cache.entries.push((index as u32, entry));
            }
        }
        // The cache last: with an older one, or another run's, the hash in it does not match the build info.
        let written = write_file(&self.build_info_file, build_info.as_bytes())
            .and_then(|()| write_file(&self.cache_file, &cache.encode(&build_info)));
        if let Err(error) = written {
            eprintln!("tsrs-lint: could not write {}: {error}", self.cache_file.display());
        }
    }

    /// `TSRS_LINT_INCREMENTAL_STATS=1`: how much of each program was linted, on stderr.
    fn report_stats(&self, files: usize, linted: usize) {
        if std::env::var_os("TSRS_LINT_INCREMENTAL_STATS").is_some_and(|on| on == "1") {
            eprintln!("tsrs-lint: linted {linted} of {files} files of {}", self.config_name);
        }
    }
}

/// A file the client asked for.
struct Requested {
    file: P<SourceFile>,
    /// `Entry::rules`.
    rules: u128,
    /// A file listed under two names is linted twice, which one entry cannot tell.
    is_listed_once: bool,
}

/// `None` for a name that is not in the program, which is left to the run.
fn requested_files(
    program: &Program,
    files: &[String],
    file_configs: &BTreeMap<String, &[ConfiguredRule]>,
) -> Vec<Option<Requested>> {
    let mut listed: FxHashMap<P<SourceFile>, u32> = FxHashMap::default();
    let mut rule_hashes: FxHashMap<*const ConfiguredRule, u128> = FxHashMap::default();
    let mut requested: Vec<Option<Requested>> = files
        .iter()
        .map(|name| {
            let file = program.get_source_file(name)?;
            *listed.entry(file).or_default() += 1;
            // The files of one config of the payload share their rules.
            let rules = file_configs.get(name).copied().unwrap_or_default();
            let rules = *rule_hashes.entry(rules.as_ptr()).or_insert_with(|| hash_rules(rules));
            Some(Requested { file, rules, is_listed_once: true })
        })
        .collect();
    for file in requested.iter_mut().flatten() {
        file.is_listed_once = listed[&file.file] == 1;
    }
    requested
}

/// The order of the rules does not change what they report.
fn hash_rules(rules: &[ConfiguredRule]) -> u128 {
    let mut rules: Vec<String> = rules
        .iter()
        .map(|rule| format!("{}\0{}", rule.name, json::marshal(&rule.options).unwrap_or_default()))
        .collect();
    rules.sort_unstable();
    xxh3_128(rules.join("\0").as_bytes())
}

/// The frames of `output` by the file they are on. `None` if one is on none of `files`: the type-checker reports an
/// error without a location on the tsconfig.
fn frames_by_file(
    output: &[u8],
    program: &Program,
    files: &[String],
) -> Option<FxHashMap<Path, Vec<Frame>>> {
    let payloads = cache::split_frames(output)?;
    let mut frames: FxHashMap<Path, Vec<Frame>> = FxHashMap::default();
    if payloads.is_empty() {
        return Some(frames);
    }
    let by_path: FxHashMap<String, P<SourceFile>> = files
        .iter()
        .filter_map(|name| program.get_source_file(name))
        .map(|file| (cache::json_path(file.file_name()), file))
        .collect();
    for payload in payloads {
        let (frame, path) = Frame::new(payload)?;
        frames.entry(by_path.get(path)?.path().clone()).or_default().push(frame);
    }
    Some(frames)
}

/// What the results of a program's files depend on besides the files.
struct ProgramFacts {
    /// The hash of the request, of the configuration files and of the names of the modules that the compiler imports for
    /// the syntax of a file, such as the JSX runtime: with another one, no stored result is used.
    fingerprint: u128,
    /// The files with an import that leads to no file of the program, and the hash of where those imports lead. The
    /// references of a file do not show when such an import starts to resolve to a JavaScript file, or stops to.
    outside: FxHashMap<P<SourceFile>, u64>,
    /// The files that others import.
    imported: FxHashSet<P<SourceFile>>,
    /// The files that change how files look that do not refer to them, and those files: the modules that a file augments.
    /// An empty list stands for every file.
    reach: FxHashMap<Path, Vec<Path>>,
}

impl ProgramFacts {
    fn new(program: &'static Program, root: &str, request: &str) -> ProgramFacts {
        #[derive(Default)]
        struct OfFile {
            outside: u64,
            imported: Vec<P<SourceFile>>,
            implicit: Vec<P<SourceFile>>,
            reach: Option<Vec<Path>>,
        }
        let of_file = |&file: &P<SourceFile>| {
            let mut of_file = OfFile::default();
            let augmented: Vec<_> = file
                .module_augmentations()
                .iter()
                .filter(|name| ast::is_string_literal(**name))
                .map(|&name| {
                    let module = program.get_resolved_module_from_module_specifier(file, name)?;
                    Some(module_file(program, module.resolved_file_name)?.path().clone())
                })
                .collect();
            // `export as namespace` makes a global name.
            let is_global = |node: &P<Node>| node.kind() == Kind::NamespaceExportDeclaration;
            if file.is_declaration_file() && file.statements().nodes().iter().any(is_global) {
                of_file.reach = Some(Vec::new());
            } else if !augmented.is_empty() {
                of_file.reach =
                    Some(augmented.into_iter().collect::<Option<_>>().unwrap_or_default());
            }
            let Some(modules) = program.get_resolved_modules().get(file.path()) else {
                return (file, of_file);
            };
            let (jsx_runtime, _) = program.get_jsx_runtime_import_specifier(file.path());
            let helpers = program
                .get_import_helpers_import_specifier(file.path())
                .map_or("", |specifier| specifier.text());
            for (specifier, module) in modules {
                let (name, mode) = (specifier.name(), specifier.mode);
                if let Some(target) = module_file(program, module.resolved_file_name) {
                    // These are not in the references of the file.
                    if name == jsx_runtime || name == helpers {
                        of_file.implicit.push(target);
                    }
                    of_file.imported.push(target);
                } else {
                    let target = relative_name(program, root, module.resolved_file_name);
                    // A sum, because the map has no order.
                    of_file.outside = of_file
                        .outside
                        .wrapping_add(xxh3_64(format!("{name}\0{mode:?}\0{target}").as_bytes()));
                }
            }
            (file, of_file)
        };
        let files: Vec<_> = tsrs_compiler::worker_pool()
            .install(|| program.get_source_files().par_iter().map(of_file).collect());

        let mut facts = ProgramFacts {
            fingerprint: 0,
            outside: FxHashMap::default(),
            imported: FxHashSet::default(),
            reach: FxHashMap::default(),
        };
        let mut implicit: FxHashSet<Path> = FxHashSet::default();
        for (file, of_file) in files {
            if of_file.outside != 0 {
                facts.outside.insert(file, of_file.outside);
            }
            if let Some(reach) = of_file.reach {
                facts.reach.insert(file.path().clone(), reach);
            }
            facts.imported.extend(of_file.imported);
            implicit.extend(of_file.implicit.iter().map(|file| file.path().clone()));
        }

        let mut texts: Vec<String> =
            implicit.iter().map(|path| relative_name(program, root, path)).collect();
        facts.reach.extend(implicit.into_iter().map(|path| (path, Vec::new())));
        let mut add_config = |config: P<ParsedCommandLine>| {
            let names = std::iter::once(config.config_name().to_owned());
            texts.extend(names.chain(config.extended_source_files()).map(|name| {
                let text = program.host().fs().read_file(&name).unwrap_or_default();
                format!("{}\0{text}", relative_name(program, root, &name))
            }));
        };
        add_config(program.command_line());
        program.range_resolved_project_reference(|_, config, _, _| {
            if let Some(config) = config {
                add_config(config);
            }
            false
        });
        texts.sort_unstable();
        let mut hash = Xxh3::new();
        hash.update(request.as_bytes());
        for text in &texts {
            hash.update(&(text.len() as u64).to_le_bytes());
            hash.update(text.as_bytes());
        }
        facts.fingerprint = hash.digest128();
        facts
    }

    /// Whether another file can see anything of `file`.
    fn is_visible(&self, file: P<SourceFile>) -> bool {
        self.imported.contains(&file)
            || self.reach.contains_key(file.path())
            || !ast::is_external_or_common_js_module(file)
            || !file.module_augmentations().is_empty()
    }
}

/// Whether a [`Shape`] says what other files see of `file`, and not just its text.
fn has_shape(file: P<SourceFile>) -> bool {
    !file.is_declaration_file() && !file.is_js() && !ast::is_json_source_file(file)
}

/// What the last run stored, for this program.
struct OldState {
    program: P<tsrs_incremental::Program>,
    root: String,
    outside: FxHashMap<Path, u64>,
    reach: FxHashMap<Path, Vec<Path>>,
    /// [`far_reaching_files`] of the last run that computed the shapes of all files.
    far_reaching: FxHashSet<Path>,
    entries: FxHashMap<Path, Entry>,
}

impl OldState {
    fn new(stored: Stored, program: &'static Program) -> Option<OldState> {
        struct Reader(std::cell::RefCell<Option<BuildInfo>>);
        impl BuildInfoReader for Reader {
            fn read_build_info(&self, _: &ParsedCommandLine) -> Option<BuildInfo> {
                self.0.take()
            }
        }
        let Stored { build_info, cache } = stored;
        let old = tsrs_incremental::read_build_info_program(
            program.command_line(),
            &Reader(std::cell::RefCell::new(Some(build_info))),
            &**program.host(),
        )?;
        let path = |file: u32| old.snapshot.file_order.get(file as usize).cloned();
        Some(OldState {
            program: old,
            root: cache.root,
            outside: cache
                .outside
                .into_iter()
                .map(|(file, digest)| Some((path(file)?, digest)))
                .collect::<Option<_>>()?,
            reach: cache
                .reach
                .into_iter()
                .map(|(file, targets)| {
                    Some((path(file)?, targets.into_iter().map(path).collect::<Option<_>>()?))
                })
                .collect::<Option<_>>()?,
            far_reaching: cache.far_reaching.into_iter().map(path).collect::<Option<_>>()?,
            entries: cache
                .entries
                .into_iter()
                .map(|(file, entry)| Some((path(file)?, entry)))
                .collect::<Option<_>>()?,
        })
    }
}

/// The state of `program`, with the changes since `old`.
fn new_state(
    program: &'static Program,
    old: Option<P<tsrs_incremental::Program>>,
) -> P<tsrs_incremental::Program> {
    let host = tsrs_incremental::create_host(Arc::clone(program.host()));
    tsrs_incremental::new_program(program, old, host, None, false)
}

/// Puts the signatures in the snapshot that the next run compares with. Returns the shapes this needed.
fn update_signatures(
    program: &'static Program,
    root: &str,
    snapshot: &Snapshot,
    facts: &ProgramFacts,
    affected: Affected,
) -> FxHashMap<P<SourceFile>, Shape> {
    let mut outdated: Vec<P<SourceFile>> = program.get_source_files().to_vec();
    outdated.retain(|&file| {
        has_shape(file)
            && (affected.contains(file.path())
                // A new file, or one that no other could see.
                || snapshot
                    .file_infos
                    .load(file.path())
                    .is_some_and(|info| info.signature == info.version))
    });
    let mut shapes = affected.shapes;
    let missing = outdated
        .iter()
        .copied()
        .filter(|&file| facts.is_visible(file) && !shapes.contains_key(&file))
        .collect();
    shapes.extend(shape::shapes(program, root, missing));
    for file in outdated {
        if let Some(mut info) = snapshot.file_infos.load(file.path()) {
            info.signature = shapes
                .get(&file)
                .map_or_else(|| info.version.clone(), |shape| shape.signature.clone());
            snapshot.file_infos.store(file.path().clone(), info);
        }
    }
    shapes
}

/// The name of a tsconfig's files: readable, and different for each tsconfig that a request from `cwd` can use.
fn file_stem(config_name: &str, cwd: &str) -> String {
    let relative = tspath::get_relative_path_from_directory(
        cwd,
        config_name,
        &tspath::ComparePathsOptions {
            current_directory: cwd.to_owned(),
            use_case_sensitive_file_names: true,
        },
    );
    let readable: String = relative
        .trim_start_matches(['.', '/'])
        .trim_end_matches(".json")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let start = readable.len().saturating_sub(80);
    format!("{}-{:08x}", &readable[start..], xxh3_64(relative.as_bytes()) as u32)
}

/// The first directory of an absolute path, with a slash on each side.
fn top_directory(path: &str) -> &str {
    let start = path.find('/').map_or(0, |start| start + 1);
    path[start..].find('/').map_or(path, |end| &path[..=start + end])
}

/// Replaces the file in one step, for the runs that read it meanwhile.
fn write_file(name: &FilePath, content: &[u8]) -> std::io::Result<()> {
    if let Some(directory) = name.parent() {
        std::fs::create_dir_all(directory)?;
    }
    let mut temporary = name.as_os_str().to_owned();
    temporary.push(format!(".{}.tmp", std::process::id()));
    std::fs::write(&temporary, content)?;
    std::fs::rename(&temporary, name)
}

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
//!   for many edits, and misses a few that do not. [`affected_files`] has its own rules, and follows a change by the names
//!   that files import ([`parts`]).
//! - An error without a location belongs to no file. A run that has one stores nothing, and one that meets one while it
//!   reuses results starts over without them ([`Outcome::Rerun`]).

mod affected;
mod cache;
mod parts;
mod printed;
mod shape;

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path as FilePath, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::JoinHandle;

use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use tsrs_ast::{self as ast, Kind, Node, SourceFile};
use tsrs_compiler::Program;
use tsrs_core::tspath::{self, ComparePathsOptions, Path};
use tsrs_core::{CompilerOptions, P, Pattern, PatternKind, Tristate, json, json::Value};
use tsrs_incremental::referencemap::ReferenceMap;
use tsrs_incremental::snapshot::Snapshot;
use tsrs_incremental::statcache::{SnapshotClock, StatCache, StatDiff, StatRecordingFS};
use tsrs_incremental::{BuildInfo, BuildInfoReader};
use tsrs_tsoptions::ParsedCommandLine;
use tsrs_vfs::FS;
use xxhash_rust::xxh3::{Xxh3, xxh3_64, xxh3_128};

use crate::engine::Options;
use crate::payload::{ConfiguredRule, Payload};
use crate::type_matches_specifier::unexpected_package_name;
use affected::{Affected, affected_files};
use cache::{Cache, Entry, Frame};
use parts::{Name, PartHashes, declared_names, has_alias, names_from_others};
use shape::{module_file, relative_name};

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

/// Maximum number of stat-dirty source files to content-hash before falling back to a full load.
const MAX_HASH_CHECK_FILES: usize = 256;

/// Outcome of the pre-program stat-first check in `engine::lint_program`.
pub(crate) enum StatFastPath {
    /// Zero files changed and every requested file was served from `.lintcache` without building a `Program`.
    Done,
    /// Fall back to full `create_program` + `Session::lint`, optionally carrying already-verified
    /// non-racy entries from the previous `StatCache` so `StatRecordingFS` avoids re-probing them.
    Fallback(Option<Arc<tsrs_incremental::VerifiedReuse>>),
}

struct Stored {
    build_info_text: String,
    build_info_hash: u128,
    build_info: Option<BuildInfo>,
    cache: Cache,
    stat_cache: Option<StatCache>,
}

impl Stored {
    fn ensure_build_info(&mut self) -> Option<&BuildInfo> {
        if self.build_info.is_none() {
            let parsed =
                BuildInfo::unmarshal_with_canonical_diagnostics(&self.build_info_text, true)
                    .ok()?;
            if !has_valid_ids(&parsed) {
                return None;
            }
            self.build_info = Some(parsed);
        }
        self.build_info.as_ref()
    }
}

enum Loaded {
    Missing,
    Unusable,
    Incompatible,
    Valid(Box<Stored>),
}

/// The incremental run of one tsconfig program.
pub(crate) struct Session {
    config_name: String,
    /// The directory of the tsconfig.
    root: String,
    build_info_file: PathBuf,
    cache_file: PathBuf,
    clock: SnapshotClock,
    stored: Option<JoinHandle<Loaded>>,
    /// Already-joined result from `try_stat_fast_path`, reused by `lint`.
    loaded: Option<Loaded>,
    /// True when the loaded `.lintcache` lacked a valid `StatCache` or fell back due to a stale
    /// stat/dir check, so `lint` should rewrite `.lintcache` with a fresh `StatCache` even if 0
    /// files needed re-linting.
    refresh_stat_cache: bool,
    /// What the client asked for besides rules, for `ProgramFacts::fingerprint`.
    request: String,
    /// `--fix` or `--fix-suggestions`: a report must come with its edits, which are not stored.
    fixes: bool,
    /// Off when the client sent unsaved text: an editor would replace the state of the files on disk at each key.
    saves: bool,
    /// Whether a rule option names a package, which is one by the name in its `package.json`.
    names_packages: bool,
    /// Number of root files in the tsconfig.
    root_file_count: usize,
    /// Whether this request is a tiny partial subset of a large tsconfig that should not create a new cache.
    sparse: bool,
}

/// Minimum tsconfig root file count before skipping cache creation for tiny partial requests.
const MIN_ROOTS_TO_SKIP_CACHE: usize = 512;
/// Skip creating a brand-new cache when the tsconfig has more than this many root files per requested file:
/// reading, hashing, and validating the full program costs more than linting the few requested files cold.
const MAX_ROOTS_TO_REQUESTED_RATIO: usize = 64;

fn is_sparse_partial_request(requested_count: usize, root_file_count: usize) -> bool {
    root_file_count >= MIN_ROOTS_TO_SKIP_CACHE
        && requested_count.saturating_mul(MAX_ROOTS_TO_REQUESTED_RATIO) < root_file_count
}

fn load_stored(cache_file: &FilePath, build_info_file: &FilePath) -> Loaded {
    let cache = match std::fs::read(cache_file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Loaded::Missing,
        Err(_) => return Loaded::Unusable,
    };
    let Ok(build_info_text) = std::fs::read_to_string(build_info_file) else {
        return Loaded::Unusable;
    };
    let Some(mut cache) = Cache::decode(&cache, &build_info_text) else {
        return Loaded::Unusable;
    };
    let build_info_hash = xxh3_128(build_info_text.as_bytes());
    let stat_cache_bytes = std::mem::take(&mut cache.stat_cache);
    let stat_cache = if stat_cache_bytes.is_empty() {
        None
    } else {
        StatCache::decode(&stat_cache_bytes, &build_info_text)
    };
    // When a valid `StatCache` is embedded, defer unmarshaling the `.tsbuildinfo` JSON until needed
    // so Case 0 (zero files changed) skips JSON parsing completely.
    let build_info = if stat_cache.is_some() {
        None
    } else {
        let Ok(parsed) = BuildInfo::unmarshal_with_canonical_diagnostics(&build_info_text, true)
        else {
            // `Cache::decode` already verified magic, checksum, and the 128-bit hash of `build_info`,
            // so valid JSON rejected here belongs to another diagnostic policy (e.g. `TSRS_FAST=0`).
            return if json::unmarshal(&build_info_text).is_ok() {
                Loaded::Incompatible
            } else {
                Loaded::Unusable
            };
        };
        if !has_valid_ids(&parsed) {
            return Loaded::Unusable;
        }
        Some(parsed)
    };
    Loaded::Valid(Box::new(Stored {
        build_info_text,
        build_info_hash,
        build_info,
        cache,
        stat_cache,
    }))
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
        requested_count: usize,
        clock: SnapshotClock,
        recording: Option<&StatRecordingFS<Arc<dyn FS>>>,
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
        let build_info_file = settings.directory.join(format!("{stem}.tsbuildinfo"));
        let cache_file = settings.directory.join(format!("{stem}.lintcache"));
        if let Some(rec) = recording {
            rec.snapshot_output_dirs(&[&build_info_file, &cache_file]);
        }
        let root_file_count = config.file_names().len();
        let sparse = is_sparse_partial_request(requested_count, root_file_count);
        // An overlapping superset tsconfig (such as a monorepo root config) may own only a handful of requested
        // files while loading thousands of others. When no cache exists yet, skip incremental bookkeeping so the
        // run avoids writing/validating a huge cache for a tiny subset.
        if sparse && !cache_file.exists() {
            return None;
        }
        config.parsed_config.compiler_options = Some(P::new(CompilerOptions {
            incremental: Tristate::True,
            // The build info names files relative to this name, wherever it is kept.
            ts_build_info_file: tspath::combine_paths(&root, &["tsrs-lint.tsbuildinfo"]),
            ..(*compiler_options).clone()
        }));
        let saves = payload.source_overrides.is_empty();
        // Read while the program loads.
        let stored = {
            let (build_info_file, cache_file) = (build_info_file.clone(), cache_file.clone());
            Some(std::thread::spawn(move || {
                let loaded = load_stored(&cache_file, &build_info_file);
                // Remove unreadable or old-format caches right after classifying them on sparse runs so future
                // sparse runs do not keep reading and rejecting them, without waiting until after program load.
                // Valid caches with a policy or fingerprint mismatch are left intact.
                if matches!(loaded, Loaded::Unusable) && saves && sparse {
                    let _ = std::fs::remove_file(&cache_file);
                    let _ = std::fs::remove_file(&build_info_file);
                }
                loaded
            }))
        };
        Some(Session {
            config_name,
            root,
            build_info_file,
            cache_file,
            clock,
            stored,
            loaded: None,
            refresh_stat_cache: false,
            request: format!(
                "syntactic={} semantic={} program={} external={} fast={}",
                payload.report_syntactic,
                payload.report_semantic,
                !options.suppress_program_diagnostics,
                options.run_external_code,
                tsrs_core::fast::enabled()
            ),
            fixes: options.fix || options.fix_suggestions,
            saves,
            names_packages: payload
                .configs
                .iter()
                .flat_map(|config| &config.rules)
                .any(|rule| names_package(&rule.options)),
            root_file_count,
            sparse,
        })
    }

    fn stat_options_hash(&self) -> u128 {
        let mut h = Xxh3::new();
        h.update(b"tsrs-lint-stat-v1\0");
        h.update(self.request.as_bytes());
        h.update(b"\0");
        h.update(tsrs_incremental::TSRS_VERSION.as_bytes());
        h.update(&[
            u8::from(self.names_packages),
            u8::from(tsrs_core::lazymembers::enabled()),
            u8::from(tsrs_compiler::lazy_dts_allowed()),
            u8::from(tsrs_core::compat::go_compatible_history()),
            u8::from(tsrs_core::compat::fast_union_traversal()),
        ]);
        h.digest128()
    }

    fn take_loaded(&mut self) -> Loaded {
        if let Some(loaded) = self.loaded.take() {
            return loaded;
        }
        self.stored.take().and_then(|stored| stored.join().ok()).unwrap_or(Loaded::Missing)
    }

    /// Attempts to satisfy the lint request before building a full `Program` using the `StatCache`
    /// embedded in `.lintcache`:
    /// - Zero files changed (or all stat-dirty files hash-matched) and every requested file is
    ///   reusable: serves cached frames directly and returns [`StatFastPath::Done`].
    /// - Otherwise: returns [`StatFastPath::Fallback`] leaving `self.loaded` populated for
    ///   [`Self::lint`], carrying any verified-clean entries for `StatRecordingFS` reuse.
    pub(crate) fn try_stat_fast_path(
        &mut self,
        config: &ParsedCommandLine,
        files: &[(String, bool)],
        fs: &dyn FS,
        default_lib_path: &str,
        single_threaded: bool,
        file_configs: &BTreeMap<String, &[ConfiguredRule]>,
        writer: &mut dyn Write,
        unmatched: &mut Vec<String>,
    ) -> Result<StatFastPath, String> {
        // Source overrides or project references / content mappers always use the full path.
        if !self.saves
            || !config.content_mappers().is_empty()
            || !config.resolved_project_reference_paths().is_empty()
        {
            return Ok(StatFastPath::Fallback(None));
        }
        let loaded = self.take_loaded();
        let Loaded::Valid(mut stored) = loaded else {
            self.loaded = Some(loaded);
            return Ok(StatFastPath::Fallback(None));
        };
        let Some(mut stat_cache) = stored.stat_cache.take() else {
            self.refresh_stat_cache = true;
            self.loaded = Some(Loaded::Valid(stored));
            return Ok(StatFastPath::Fallback(None));
        };
        let case_sensitive = fs.use_case_sensitive_file_names();
        let options_hash = self.stat_options_hash();
        let diff = stat_cache.validate_and_diff(
            config,
            fs,
            &self.root,
            default_lib_path,
            options_hash,
            single_threaded,
        );
        let StatDiff::Valid { dirty } = diff else {
            self.refresh_stat_cache = true;
            self.loaded = Some(Loaded::Valid(stored));
            return Ok(StatFastPath::Fallback(None));
        };

        // Verify the request + config + implicit-targets fingerprint matches `.lintcache`.
        let implicit_paths: Vec<Path> = stat_cache
            .implicit_targets
            .iter()
            .filter_map(|&idx| {
                stat_cache
                    .files
                    .get(idx as usize)
                    .map(|f| tspath::to_path(&f.file_name, &self.root, case_sensitive))
            })
            .collect();
        let fingerprint = compute_fingerprint(
            &self.request,
            &self.root,
            case_sensitive,
            &implicit_paths,
            config,
            fs,
        );
        if fingerprint != stored.cache.fingerprint {
            let reuse = Some(Arc::new(stat_cache.build_verified_reuse(&dirty)));
            self.loaded = Some(Loaded::Valid(stored));
            return Ok(StatFastPath::Fallback(reuse));
        }

        // Hash-check any stat-dirty source files to distinguish genuine edits from touches /
        // racy-window files. Any genuine content change falls back immediately.
        let mut verified_unchanged: Vec<usize> = Vec::new();
        if !dirty.is_empty() {
            if dirty.len() > MAX_HASH_CHECK_FILES {
                let reuse = Some(Arc::new(stat_cache.build_verified_reuse(&dirty)));
                self.loaded = Some(Loaded::Valid(stored));
                return Ok(StatFastPath::Fallback(reuse));
            }
            for &idx in &dirty {
                let Some(text) = fs.read_file(&stat_cache.files[idx].file_name) else {
                    let reuse = Some(Arc::new(stat_cache.build_verified_reuse(&dirty)));
                    self.loaded = Some(Loaded::Valid(stored));
                    return Ok(StatFastPath::Fallback(reuse));
                };
                let matches = if let Some(m) = stat_cache.content_matches(idx, &text) {
                    m
                } else {
                    let Some(build_info) = stored.ensure_build_info() else {
                        self.loaded = Some(Loaded::Valid(stored));
                        return Ok(StatFastPath::Fallback(None));
                    };
                    if stat_cache.files.len() != build_info.file_infos.len() {
                        self.loaded = Some(Loaded::Valid(stored));
                        return Ok(StatFastPath::Fallback(None));
                    }
                    let hash = tsrs_incremental::compute_hash(&text, false);
                    let old_version = build_info.file_infos[idx].get_file_info().version;
                    hash == old_version
                };
                if !matches {
                    let reuse = Some(Arc::new(stat_cache.build_verified_reuse(&dirty)));
                    self.loaded = Some(Loaded::Valid(stored));
                    return Ok(StatFastPath::Fallback(reuse));
                }
                verified_unchanged.push(idx);
            }
        }

        // Zero files changed: verify every requested file is reusable in `stored.cache.entries`.
        let mut path_to_idx: FxHashMap<Path, u32> =
            FxHashMap::with_capacity_and_hasher(stat_cache.files.len(), rustc_hash::FxBuildHasher);
        for (i, entry) in stat_cache.files.iter().enumerate() {
            path_to_idx
                .insert(tspath::to_path(&entry.file_name, &self.root, case_sensitive), i as u32);
        }
        for (redir_name, target_idx) in &stat_cache.redirects {
            path_to_idx
                .insert(tspath::to_path(redir_name, &self.root, case_sensitive), *target_idx);
        }
        let entries_by_idx: FxHashMap<u32, &Entry> =
            stored.cache.entries.iter().map(|(idx, entry)| (*idx, entry)).collect();
        let has_moved = stored.cache.root != self.root;
        let mut listed: FxHashSet<u32> = FxHashSet::default();
        let mut rule_hashes: FxHashMap<*const ConfiguredRule, u128> = FxHashMap::default();
        let mut dropped_candidates: Vec<String> = Vec::new();
        let mut matched_indices: Vec<Option<u32>> = Vec::with_capacity(files.len());
        let mut program_file_count = 0usize;

        for (name, candidate) in files {
            let path = tspath::to_path(name, &self.root, case_sensitive);
            let Some(&idx) = path_to_idx.get(&path) else {
                if *candidate {
                    dropped_candidates.push(name.clone());
                } else if tsrs_core::get_script_kind_from_file_name(name)
                    != tsrs_core::ScriptKind::Unknown
                {
                    // Non-candidate script file absent from program: let full path report the error.
                    let reuse = Some(Arc::new(stat_cache.build_verified_reuse(&dirty)));
                    self.loaded = Some(Loaded::Valid(stored));
                    return Ok(StatFastPath::Fallback(reuse));
                } else {
                    program_file_count += 1;
                    matched_indices.push(None);
                }
                continue;
            };
            program_file_count += 1;
            if !listed.insert(idx) {
                // Listed twice under two names: let full path handle it.
                let reuse = Some(Arc::new(stat_cache.build_verified_reuse(&dirty)));
                self.loaded = Some(Loaded::Valid(stored));
                return Ok(StatFastPath::Fallback(reuse));
            }
            let rules = file_configs.get(name).copied().unwrap_or_default();
            let rules_hash = *rule_hashes
                .entry(rules.as_ptr())
                .or_insert_with(|| hash_rules_with_case(case_sensitive, &self.root, rules));
            let reusable = entries_by_idx.get(&idx).is_some_and(|entry| {
                entry.rules == rules_hash
                    && !entry.frames.iter().any(|frame| {
                        self.fixes && frame.is_rule_report()
                            || has_moved && frame.has_absolute_path()
                    })
            });
            if !reusable {
                let reuse = Some(Arc::new(stat_cache.build_verified_reuse(&dirty)));
                self.loaded = Some(Loaded::Valid(stored));
                return Ok(StatFastPath::Fallback(reuse));
            }
            matched_indices.push(Some(idx));
        }

        // Everything verified clean and reusable! Write cached frames directly.
        unmatched.extend(dropped_candidates);
        if program_file_count > 0 {
            let mut output = Vec::new();
            for idx in matched_indices.into_iter().flatten() {
                let entry = entries_by_idx[&idx];
                if !entry.frames.is_empty() {
                    let path = cache::json_path(&stat_cache.files[idx as usize].file_name);
                    for frame in &entry.frames {
                        frame.write(&path, &mut output);
                    }
                }
            }
            writer.write_all(&output).map_err(|error| error.to_string())?;
            self.report_stats(program_file_count, 0);
        }
        if !verified_unchanged.is_empty()
            && self.saves
            && stat_cache.refresh_verified_clean(&verified_unchanged, self.clock)
        {
            stored.cache.stat_cache = stat_cache.encode();
            let _ = write_file(
                &self.cache_file,
                &stored.cache.encode_with_hash(stored.build_info_hash),
            );
        }
        Ok(StatFastPath::Done)
    }

    /// Lints `files` of `program` and writes the output for all of them. `run` lints the files it is given.
    pub(crate) fn lint(
        mut self,
        program: &'static Program,
        files: &[String],
        file_configs: &BTreeMap<String, &[ConfiguredRule]>,
        recording: Option<&StatRecordingFS<Arc<dyn FS>>>,
        writer: &mut dyn Write,
        run: &mut dyn FnMut(&[String], &mut dyn Write) -> Result<(), String>,
    ) -> Result<Outcome, String> {
        let Some(requested) = requested_files(program, &self.root, files, file_configs) else {
            run(files, writer)?;
            self.report_stats(files.len(), files.len());
            return Ok(Outcome::Done);
        };
        let skip_new_cache =
            self.sparse || is_sparse_partial_request(files.len(), self.root_file_count);
        let loaded = self.take_loaded();
        let mut stored = match loaded {
            Loaded::Valid(stored) => Some(*stored),
            Loaded::Unusable => {
                // `Session::open` already removes unusable caches when `self.sparse`; only handle the case where
                // candidate filtering turns a non-sparse request into a sparse one.
                if self.saves && !self.sparse && skip_new_cache {
                    let _ = std::fs::remove_file(&self.cache_file);
                    let _ = std::fs::remove_file(&self.build_info_file);
                }
                None
            }
            Loaded::Missing | Loaded::Incompatible => None,
        };
        if stored.is_none() && (!self.saves || skip_new_cache) {
            run(files, writer)?;
            self.report_stats(files.len(), files.len());
            return Ok(Outcome::Done);
        }
        let facts = ProgramFacts::new(program, &self.root, &self.request, self.names_packages);
        let old = stored
            .as_mut()
            .filter(|stored| stored.cache.fingerprint == facts.fingerprint)
            .and_then(|stored| {
                stored.ensure_build_info()?;
                OldState::from_stored(stored, program)
            });
        let Some(mut old) = old else {
            let mut output = Vec::new();
            run(files, &mut output)?;
            writer.write_all(&output).map_err(|error| error.to_string())?;
            self.report_stats(files.len(), files.len());
            if self.saves
                && !skip_new_cache
                && let Some(frames) = frames_by_file(&output, program, files)
            {
                // Created only now: a full run checks with the checkers as it finds them without `--incremental`.
                let state = new_state(program, None);
                let mut entries = FxHashMap::default();
                self.update_entries(&mut entries, requested.iter().flatten(), frames);
                let parts = FxHashMap::default();
                self.save(program, state, &facts, Affected::default(), parts, entries, recording);
            }
            return Ok(Outcome::Done);
        };

        let state = new_state(program, Some(old.program));
        let mut lint_files = |is_linted: &[bool]| {
            let names: Vec<String> = files
                .iter()
                .zip(is_linted)
                .filter(|&(_, &is_linted)| is_linted)
                .map(|(name, _)| name.clone())
                .collect();
            let mut output = Vec::new();
            run(&names, &mut output)?;
            Ok::<_, String>(
                frames_by_file(&output, program, &names).map(|found| (names.len(), found)),
            )
        };

        // What a checker reports for a file can depend on what it did before, and which other files it checks. So the
        // changed files, which are mostly all there is to lint, come before the shapes. If there are others, new checkers
        // lint all of them together.
        let has_changed: Vec<bool> = requested
            .iter()
            .map(|file| {
                file.as_ref()
                    .is_some_and(|file| state.snapshot.changed_files_set.has(file.file.path()))
            })
            .collect();
        let Some((changed_count, mut frames)) = lint_files(&has_changed)? else {
            return Ok(Outcome::Rerun);
        };

        let has_circle = |frames: &Vec<Frame>| frames.iter().any(Frame::is_about_circle);
        let circular: FxHashSet<Path> = old
            .entries
            .iter()
            .map(|(path, entry)| (path, &entry.frames))
            .chain(&frames)
            .filter(|(_, frames)| has_circle(frames))
            .map(|(path, _)| path.clone())
            .collect();
        let affected =
            affected_files(program, &self.root, &old, &state.snapshot, &facts, &circular);
        let has_moved = old.root != self.root;
        let is_reusable = |file: &Requested| {
            !affected.contains(file.file.path())
                && old.entries.get(file.file.path()).is_some_and(|entry| {
                    entry.rules == file.rules
                        && !entry.frames.iter().any(|frame| {
                            self.fixes && frame.is_rule_report()
                                || has_moved && frame.has_absolute_path()
                        })
                })
        };
        let is_reused: Vec<bool> =
            requested.iter().map(|file| file.as_ref().is_some_and(is_reusable)).collect();
        let mut linted_count = changed_count;
        if is_reused
            .iter()
            .zip(&has_changed)
            .any(|(is_reused, has_changed)| !is_reused && !has_changed)
        {
            let changed =
                requested.iter().zip(&has_changed).filter(|&(_, &has_changed)| has_changed);
            let used: Vec<P<SourceFile>> = changed
                .filter_map(|(file, _)| Some(file.as_ref()?.file))
                .chain(affected.shapes.keys().copied())
                .collect();
            program.renew_checkers(&used);
            let is_linted: Vec<bool> = is_reused.iter().map(|is_reused| !is_reused).collect();
            let Some((count, found)) = lint_files(&is_linted)? else { return Ok(Outcome::Rerun) };
            linted_count = count;
            frames = found;
        }

        let mut output = Vec::new();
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
        self.report_stats(files.len(), linted_count);

        let has_changes = affected.files.as_ref().is_none_or(|files| !files.is_empty())
            || state.snapshot.build_info_emit_pending.get();
        if self.saves && (has_changes || linted_count > 0 || self.refresh_stat_cache) {
            old.entries.retain(|path, _| !affected.contains(path));
            let linted = requested.iter().zip(&is_reused).filter(|&(_, &is_reused)| !is_reused);
            self.update_entries(
                &mut old.entries,
                linted.filter_map(|(file, _)| file.as_ref()),
                std::mem::take(&mut frames),
            );
            self.save(program, state, &facts, affected, old.parts, old.entries, recording);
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
        for &Requested { file, rules } in linted {
            let frames = frames.remove(file.path()).unwrap_or_default();
            let is_stored = !frames
                .iter()
                .any(|frame| frame.is_resolution_error() || self.fixes && frame.is_rule_report());
            if is_stored {
                entries.insert(file.path().clone(), Entry { rules, frames });
            } else {
                entries.remove(file.path());
            }
        }
    }

    /// Writes both `.tsbuildinfo` and `.lintcache` (with embedded `StatCache`). The results stand
    /// without them, so a failure is only a warning.
    fn save(
        &self,
        program: &'static Program,
        state: P<tsrs_incremental::Program>,
        facts: &ProgramFacts,
        affected: Affected,
        mut parts: FxHashMap<Path, PartHashes>,
        mut entries: FxHashMap<Path, Entry>,
        recording: Option<&StatRecordingFS<Arc<dyn FS>>>,
    ) {
        let snapshot = state.snapshot;
        update_signatures(program, &self.root, &snapshot, facts, affected, &entries, &mut parts);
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
            if declares_ambient_module(*file) {
                cache.ambient.push(index as u32);
            }
            if let Some(parts) = parts.remove(file.path()) {
                cache.parts.push((index as u32, parts));
            }
            if let Some(entry) = entries.remove(file.path()) {
                cache.entries.push((index as u32, entry));
            }
        }
        if let Some(rec) = recording
            && let Some(stat_cache) = StatCache::build_from_program(
                program,
                program.command_line().get(),
                rec,
                &build_info,
                self.clock,
                self.stat_options_hash(),
                false,
            )
        {
            cache.stat_cache = stat_cache.encode();
        }
        // The cache last: with an older one, or another run's, the hash in it does not match the build info.
        let write = |name: &FilePath, content: &[u8]| {
            let written = write_file(name, content);
            if let Err(error) = &written {
                eprintln!("tsrs-lint: could not write {}: {error}", name.display());
            }
            written.is_ok()
        };
        if write(&self.build_info_file, build_info.as_bytes()) {
            write(&self.cache_file, &cache.encode(&build_info));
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
}

/// Has `None` for a name that is not in the program, which is left to the run. Is `None` if a file is listed under two
/// names: it is linted twice, and only the run can tell which report belongs to which name.
fn requested_files(
    program: &Program,
    root: &str,
    files: &[String],
    file_configs: &BTreeMap<String, &[ConfiguredRule]>,
) -> Option<Vec<Option<Requested>>> {
    let mut listed: FxHashSet<P<SourceFile>> = FxHashSet::default();
    let mut is_listed_twice = false;
    let mut rule_hashes: FxHashMap<*const ConfiguredRule, u128> = FxHashMap::default();
    let requested = files
        .iter()
        .map(|name| {
            let file = program.get_source_file(name)?;
            // The files of one config of the payload share their rules.
            let rules = file_configs.get(name).copied().unwrap_or_default();
            let rules = *rule_hashes
                .entry(rules.as_ptr())
                .or_insert_with(|| hash_rules(program, root, rules));
            is_listed_twice |= !listed.insert(file);
            Some(Requested { file, rules })
        })
        .collect();
    (!is_listed_twice).then_some(requested)
}

/// In the order the client named them, which is that of two reports on one node.
fn hash_rules(program: &Program, root: &str, rules: &[ConfiguredRule]) -> u128 {
    hash_rules_with_case(program.use_case_sensitive_file_names(), root, rules)
}

fn hash_rules_with_case(case_sensitive: bool, root: &str, rules: &[ConfiguredRule]) -> u128 {
    let mut text = String::new();
    for rule in rules {
        let options = with_relative_paths(case_sensitive, root, &rule.options);
        text.extend(["\0", &rule.name, "\0", &json::marshal(&options).unwrap_or_default()]);
    }
    xxh3_128(text.as_bytes())
}

/// `options` with the files that they name, as `{ from: "file", path }`, relative to the tsconfig's directory. An absolute
/// path means another file of the project in another checkout.
fn with_relative_paths(case_sensitive: bool, root: &str, options: &Value) -> Value {
    match options {
        Value::Array(values) => Value::Array(
            values.iter().map(|value| with_relative_paths(case_sensitive, root, value)).collect(),
        ),
        Value::Object(object) => {
            let names_file =
                matches!(object.get("from"), Some(Value::String(from)) if from == "file");
            let mut object = object.clone();
            for (key, value) in &mut object {
                *value = match value {
                    Value::String(path) if names_file && key == "path" && !path.is_empty() => {
                        let path = tspath::get_normalized_absolute_path(path, root);
                        Value::String(relative_name_with_case(case_sensitive, root, &path))
                    }
                    _ => with_relative_paths(case_sensitive, root, value),
                };
            }
            Value::Object(object)
        }
        _ => options.clone(),
    }
}

/// Whether `options` has a `{ from: "package" }`.
fn names_package(options: &Value) -> bool {
    match options {
        Value::Array(values) => values.iter().any(names_package),
        Value::Object(object) => {
            matches!(object.get("from"), Some(Value::String(from)) if from == "package")
                || object.values().any(names_package)
        }
        _ => false,
    }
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
    /// The files with an import that their references can leave out, and the hash of where those imports lead: one that
    /// leads to no file of the program, or any of a JavaScript file ([`Self::importing_scripts`]). Also the files of a
    /// package that goes by another name than that of its directory, if a rule option names a package.
    outside: FxHashMap<P<SourceFile>, u64>,
    /// The files that others import.
    imported: FxHashSet<P<SourceFile>>,
    /// The JavaScript files that import each file. Their references leave out a `require` of a file that has ES exports,
    /// too.
    importing_scripts: FxHashMap<Path, Vec<Path>>,
    /// The files that change how files look that do not refer to them, and those files: the modules that a file augments,
    /// in order. An empty list stands for every file.
    reach: FxHashMap<Path, Vec<Path>>,
    /// The files with a `declare module "name"` that is an augmentation.
    augmented: FxHashMap<Path, Augmented>,
    /// Whether an augmentation adds an alias to a module. What is added to that name goes to another module.
    adds_alias: bool,
    ambient_modules: AmbientModules,
}

impl ProgramFacts {
    fn new(
        program: &'static Program,
        root: &str,
        request: &str,
        names_packages: bool,
    ) -> ProgramFacts {
        #[derive(Default)]
        struct OfFile {
            outside: u64,
            imported: Vec<P<SourceFile>>,
            implicit: Vec<P<SourceFile>>,
            reach: Option<Vec<Path>>,
            augmented: Option<Augmented>,
        }
        let resolve = |file: P<SourceFile>, specifier: P<Node>| {
            let module = program.get_resolved_module_from_module_specifier(file, specifier)?;
            module_file(program, module.resolved_file_name)
        };
        let ambient_modules = AmbientModules::new(program, resolve);
        let mut adds_alias = false;
        let augmentations_with_alias: FxHashSet<P<SourceFile>> = program
            .get_source_files()
            .iter()
            .flat_map(|&file| file.module_augmentations().iter().map(move |&name| (file, name)))
            .filter(|(_, name)| {
                ast::is_string_literal(*name) && name.parent().is_some_and(has_alias)
            })
            .inspect(|_| adds_alias = true)
            .filter(|(_, name)| !ambient_modules.names.contains(name.text()))
            .filter_map(|(file, name)| resolve(file, name))
            .collect();
        let of_file = |&file: &P<SourceFile>| {
            let mut of_file = OfFile::default();
            if names_packages && let Some(name) = unexpected_package_name(program, file.file_name())
            {
                of_file.outside = xxh3_64(name.as_bytes());
            }
            let augmentations = file.module_augmentations().iter().copied();
            let augmentations: Vec<_> = augmentations
                .filter(|&name| ast::is_string_literal(name))
                .map(|name| (name, resolve(file, name)))
                .collect();
            if !augmentations.is_empty() {
                of_file.augmented = Some(augmented_modules(
                    program,
                    &augmentations,
                    &augmentations_with_alias,
                    &ambient_modules,
                ));
            }
            // `export as namespace` makes a global name.
            let is_global = |node: &P<Node>| node.kind() == Kind::NamespaceExportDeclaration;
            if file.is_declaration_file() && file.statements().nodes().iter().any(is_global) {
                of_file.reach = Some(Vec::new());
            } else if let Some(augmented) = &of_file.augmented {
                let is_any = augmented.has_ambient || augmented.has_unknown;
                of_file.reach = Some(if is_any { Vec::new() } else { augmented.files.clone() });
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
                let target = module_file(program, module.resolved_file_name);
                if target.is_none() || file.is_js() {
                    let is_outside = target.is_none();
                    let target = relative_name(program, root, module.resolved_file_name);
                    let text = format!("{name}\0{mode:?}\0{is_outside}\0{target}");
                    // A sum, because the map has no order.
                    of_file.outside = of_file.outside.wrapping_add(xxh3_64(text.as_bytes()));
                }
                if let Some(target) = target {
                    // These are not in the references of the file.
                    if name == jsx_runtime || name == helpers {
                        of_file.implicit.push(target);
                    }
                    of_file.imported.push(target);
                }
            }
            (file, of_file)
        };
        // Avoid entering the shared worker pool for small/medium programs so their fast metadata pass does not
        // contend with another program's loader on `worker_pool()`.
        let files: Vec<_> = if program.single_threaded() || program.get_source_files().len() < 4096
        {
            program.get_source_files().iter().map(of_file).collect()
        } else {
            tsrs_compiler::worker_pool()
                .install(|| program.get_source_files().par_iter().map(of_file).collect())
        };

        let mut facts = ProgramFacts {
            fingerprint: 0,
            outside: FxHashMap::default(),
            imported: FxHashSet::default(),
            importing_scripts: FxHashMap::default(),
            reach: FxHashMap::default(),
            augmented: FxHashMap::default(),
            adds_alias,
            ambient_modules,
        };
        let mut implicit: FxHashSet<Path> = FxHashSet::default();
        for (file, of_file) in files {
            if of_file.outside != 0 {
                facts.outside.insert(file, of_file.outside);
            }
            if let Some(reach) = of_file.reach {
                facts.reach.insert(file.path().clone(), reach);
            }
            if let Some(augmented) = of_file.augmented {
                facts.augmented.insert(file.path().clone(), augmented);
            }
            if file.is_js() {
                for module in &of_file.imported {
                    let scripts = facts.importing_scripts.entry(module.path().clone());
                    scripts.or_default().push(file.path().clone());
                }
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

    /// The files that refer to `path`.
    fn referring_files(&self, references: &ReferenceMap, path: &Path) -> Vec<Path> {
        let mut files = references.get_referenced_by(path);
        files.extend(self.importing_scripts.get(path).into_iter().flatten().cloned());
        files
    }

    /// Whether another file can see anything of `file`.
    fn is_visible(&self, file: P<SourceFile>) -> bool {
        self.imported.contains(&file)
            || self.reach.contains_key(file.path())
            || !ast::is_external_or_common_js_module(file)
            || !file.module_augmentations().is_empty()
    }
}

fn relative_name_with_case(case_sensitive: bool, root: &str, name: &str) -> String {
    if name.starts_with("bundled:")
        || tspath::path_is_absolute(root) != tspath::path_is_absolute(name)
    {
        return name.to_owned();
    }
    tspath::get_relative_path_from_directory(
        root,
        name,
        &ComparePathsOptions {
            current_directory: root.to_owned(),
            use_case_sensitive_file_names: case_sensitive,
        },
    )
}

fn compute_fingerprint(
    request: &str,
    root: &str,
    case_sensitive: bool,
    implicit: &[Path],
    config: &ParsedCommandLine,
    fs: &dyn FS,
) -> u128 {
    let mut texts: Vec<String> =
        implicit.iter().map(|path| relative_name_with_case(case_sensitive, root, path)).collect();
    let names = std::iter::once(config.config_name().to_owned());
    texts.extend(names.chain(config.extended_source_files()).map(|name| {
        let text = fs.read_file(&name).unwrap_or_default();
        format!("{}\0{text}", relative_name_with_case(case_sensitive, root, &name))
    }));
    texts.sort_unstable();
    let mut hash = Xxh3::new();
    hash.update(request.as_bytes());
    for text in &texts {
        hash.update(&(text.len() as u64).to_le_bytes());
        hash.update(text.as_bytes());
    }
    hash.digest128()
}

/// Names from the `declare module "name"` statements in `file` that are not augmentations.
fn ambient_module_names(file: P<SourceFile>) -> impl Iterator<Item = &'static str> {
    let statements =
        (!ast::is_external_or_common_js_module(file)).then(|| file.statements().nodes());
    statements
        .into_iter()
        .flatten()
        .filter(|&&statement| ast::is_module_with_string_literal_name(statement))
        .filter_map(|statement| statement.name().map(|name| name.text()))
}

/// The ambient modules of a program.
struct AmbientModules {
    names: FxHashSet<&'static str>,
    /// The patterns in `names`, which contain a `*`.
    wildcards: Vec<Pattern>,
    /// The files that ambient modules export from.
    exported: Vec<P<SourceFile>>,
}

impl AmbientModules {
    fn new(
        program: &Program,
        resolve: impl Fn(P<SourceFile>, P<Node>) -> Option<P<SourceFile>>,
    ) -> AmbientModules {
        let mut modules = AmbientModules {
            names: FxHashSet::default(),
            wildcards: Vec::new(),
            exported: Vec::new(),
        };
        for &file in program.get_source_files() {
            let mut has_modules = false;
            for name in ambient_module_names(file) {
                has_modules = true;
                let pattern = tsrs_core::try_parse_pattern(name);
                if modules.names.insert(name) && matches!(pattern.kind, PatternKind::Wildcard(_)) {
                    modules.wildcards.push(pattern);
                }
            }
            if has_modules {
                let specifiers = file.imports().iter().filter(|&&name| is_exported_from(name));
                modules.exported.extend(specifiers.filter_map(|&name| resolve(file, name)));
            }
        }
        modules
    }

    /// Whether `specifier`, which resolves to `target`, stands for an ambient module. An exact name shadows the file, and a
    /// wildcard shadows it for imports with attributes.
    fn has(&self, specifier: P<Node>, target: Option<P<SourceFile>>) -> bool {
        let has_attributes = || {
            specifier.parent().is_some_and(|parent| match parent.kind() {
                Kind::ExportDeclaration => parent.as_export_declaration().attributes().is_some(),
                Kind::ImportDeclaration => parent.as_import_declaration().attributes().is_some(),
                _ => false,
            })
        };
        let name = specifier.text();
        self.names.contains(name)
            || self.wildcards.iter().any(|pattern| pattern.matches(name))
                && (target.is_none() || has_attributes())
    }

    /// The ambient modules that can change if the file declaring `name` moves. If two matching wildcards have the same
    /// prefix before the `*`, the one in the earlier file wins: `*.css` can shadow `*.module.css`.
    fn overlapping<'a>(&'a self, name: &'static str) -> impl Iterator<Item = &'a str> {
        let longer = name.split_once('*').into_iter().flat_map(move |(start, end)| {
            self.wildcards.iter().map(|other| other.text.as_str()).filter(move |&other| {
                other != name
                    && other.split_once('*').is_some_and(|(other_start, other_end)| {
                        start == other_start && other_end.ends_with(end)
                    })
            })
        });
        std::iter::once(name).chain(longer)
    }
}

/// Whether an ambient module can export from the module that `specifier`, in its declaration, names.
fn is_exported_from(specifier: P<Node>) -> bool {
    // The statement can give a name from an import to others: `import { A } from 'a'; export { A };`.
    let exports_import = |&statement: &P<Node>| match statement.kind() {
        Kind::ExportDeclaration | Kind::ImportEqualsDeclaration => true,
        Kind::ExportAssignment => statement.as_export_assignment().is_export_equals(),
        Kind::ModuleDeclaration => has_alias(statement),
        _ => false,
    };
    specifier.parent().is_some_and(|parent| match parent.kind() {
        Kind::ExportDeclaration | Kind::ExternalModuleReference => true,
        Kind::ImportDeclaration => {
            parent.parent().is_some_and(|block| block.statements().iter().any(exports_import))
        }
        _ => false,
    })
}

/// What the augmentations of a file add to.
#[derive(Default)]
struct Augmented {
    /// The modules that they name, and the files that those, or ambient modules, export from.
    files: Vec<Path>,
    /// Whether they add to an ambient module. Files that import one have no reference to it.
    has_ambient: bool,
    /// Whether they could add to any other file: a module that they name is not found, or an augmentation adds an alias
    /// to one of `files`.
    has_unknown: bool,
}

/// `with_alias` has the modules that an augmentation adds an alias to.
fn augmented_modules(
    program: &Program,
    augmentations: &[(P<Node>, Option<P<SourceFile>>)],
    with_alias: &FxHashSet<P<SourceFile>>,
    ambient_modules: &AmbientModules,
) -> Augmented {
    let mut augmented = Augmented::default();
    // `None` stands for all names of the module.
    let mut next: Vec<(P<SourceFile>, Option<Name>)> = Vec::new();
    for &(name, module) in augmentations {
        let is_ambient = ambient_modules.has(name, module);
        augmented.has_ambient |= is_ambient;
        let Some(module) = module.filter(|_| !is_ambient) else {
            augmented.has_unknown |= !is_ambient;
            continue;
        };
        augmented.files.push(module.path().clone());
        let body = name.parent().and_then(|block| block.as_module_declaration().body());
        for &statement in body
            .filter(|&body| ast::is_module_block(body))
            .iter()
            .flat_map(|body| body.statements())
        {
            match declared_names(statement) {
                Some(names) => next.extend(names.into_iter().map(|name| (module, Some(name)))),
                None => next.push((module, None)),
            }
        }
    }
    let mut seen: FxHashSet<(P<SourceFile>, Option<Name>)> = FxHashSet::default();
    let mut follows_ambient = false;
    loop {
        if augmented.has_ambient && !follows_ambient {
            follows_ambient = true;
            for &module in &ambient_modules.exported {
                augmented.files.push(module.path().clone());
                next.push((module, None));
            }
        }
        let Some((module, name)) = next.pop() else { break };
        augmented.has_unknown |= with_alias.contains(&module);
        if !seen.insert((module, name)) {
            continue;
        }
        for (specifier, name) in names_from_others(module, name) {
            let resolved = program.get_resolved_module_from_module_specifier(module, specifier);
            let target = resolved.and_then(|to| module_file(program, to.resolved_file_name));
            augmented.has_ambient |= ambient_modules.has(specifier, target);
            if let Some(target) = target {
                augmented.files.push(target.path().clone());
                next.push((target, name));
            }
        }
    }
    augmented.files.sort_unstable();
    augmented.files.dedup();
    augmented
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
    /// The files with a `declare module "name"` that is not an augmentation.
    ambient: FxHashSet<Path>,
    /// The hashes of what each name of a module stands for, of those that other files do not see as a whole.
    parts: FxHashMap<Path, PartHashes>,
    entries: FxHashMap<Path, Entry>,
}

impl OldState {
    fn from_stored(stored: &mut Stored, program: &'static Program) -> Option<OldState> {
        struct Reader(std::cell::RefCell<Option<BuildInfo>>);
        impl BuildInfoReader for Reader {
            fn read_build_info(&self, _: &ParsedCommandLine) -> Option<BuildInfo> {
                self.0.take()
            }
        }
        let build_info = stored.build_info.take()?;
        let cache = &stored.cache;
        if !has_valid_ids(&build_info) {
            return None;
        }
        let old = tsrs_incremental::read_build_info_program(
            program.command_line(),
            &Reader(std::cell::RefCell::new(Some(build_info))),
            &**program.host(),
        )?;
        let path = |file: u32| old.snapshot.file_order.get(file as usize).cloned();
        Some(OldState {
            program: old,
            root: cache.root.clone(),
            outside: cache
                .outside
                .iter()
                .map(|&(file, digest)| Some((path(file)?, digest)))
                .collect::<Option<_>>()?,
            reach: cache
                .reach
                .iter()
                .map(|(file, targets)| {
                    Some((path(*file)?, targets.iter().map(|&t| path(t)).collect::<Option<_>>()?))
                })
                .collect::<Option<_>>()?,
            ambient: cache.ambient.iter().map(|&f| path(f)).collect::<Option<_>>()?,
            parts: cache
                .parts
                .iter()
                .map(|(file, parts)| Some((path(*file)?, parts.clone())))
                .collect::<Option<_>>()?,
            entries: cache
                .entries
                .iter()
                .map(|(file, entry)| Some((path(*file)?, entry.clone())))
                .collect::<Option<_>>()?,
        })
    }
}

/// Whether `build_info` can be one that `Session::save` wrote: what reads it takes the ids in it as they are.
fn has_valid_ids(build_info: &BuildInfo) -> bool {
    let is_file = |id: u32| (1..=build_info.file_names.len()).contains(&(id as usize));
    let is_list = |id: u32| (1..=build_info.file_ids_list.len()).contains(&(id as usize));
    build_info.file_infos.len() <= build_info.file_names.len()
        && build_info.file_ids_list.iter().flatten().all(|&id| is_file(id))
        && build_info
            .referenced_map
            .iter()
            .all(|entry| is_file(entry.file_id) && is_list(entry.file_id_list_id))
        && build_info
            .emit_signatures
            .iter()
            .all(|signature| is_file(signature.file_id) && !signature.differs_only_in_dts_map)
        && build_info.change_file_set.is_empty()
        && build_info.semantic_diagnostics_per_file.is_empty()
        && build_info.emit_diagnostics_per_file.is_empty()
        && build_info.affected_files_pending_emit.is_empty()
}

/// Whether `file` declares an ambient module (including pattern ambient modules or top-level string-literal modules).
pub(super) fn declares_ambient_module(file: P<SourceFile>) -> bool {
    !file.ambient_module_names().is_empty()
        || !file.pattern_ambient_modules().is_empty()
        || (!ast::is_external_or_common_js_module(file)
            && file
                .statements()
                .nodes()
                .iter()
                .any(|&statement| ast::is_module_with_string_literal_name(statement)))
}

/// The state of `program`, with the changes since `old`.
fn new_state(
    program: &'static Program,
    old: Option<P<tsrs_incremental::Program>>,
) -> P<tsrs_incremental::Program> {
    let host = tsrs_incremental::create_host(Arc::clone(program.host()));
    tsrs_incremental::new_program_without_ambient_references(program, old, host)
}

/// The files that any cached entry can depend on (directly, transitively through references or JS imports,
/// or via global scope, ambient modules, or module augmentations).
fn needed_for_entries(
    program: &Program,
    snapshot: &Snapshot,
    facts: &ProgramFacts,
    entries: &FxHashMap<Path, Entry>,
) -> FxHashSet<Path> {
    let mut needed: FxHashSet<Path> = FxHashSet::default();
    let mut queue: Vec<Path> = Vec::new();
    let enqueue = |path: &Path, needed: &mut FxHashSet<Path>, queue: &mut Vec<Path>| {
        if needed.insert(path.clone()) {
            queue.push(path.clone());
        }
    };
    #[expect(clippy::iter_over_hash_type, reason = "set membership does not depend on order")]
    for path in entries.keys() {
        enqueue(path, &mut needed, &mut queue);
    }
    for &file in program.get_source_files() {
        let path = file.path();
        if declares_ambient_module(file)
            || facts.reach.get(path).is_some_and(Vec::is_empty)
            || snapshot.file_infos.load(path).is_some_and(|info| info.affects_global_scope)
        {
            enqueue(path, &mut needed, &mut queue);
        }
    }
    let mut augmented_by: FxHashMap<&Path, Vec<&Path>> = FxHashMap::default();
    #[expect(
        clippy::iter_over_hash_type,
        reason = "order of augmenters does not affect set reachability"
    )]
    for (augmenter, targets) in &facts.reach {
        for target in targets {
            augmented_by.entry(target).or_default().push(augmenter);
        }
    }
    let mut js_imports: FxHashMap<&Path, Vec<&Path>> = FxHashMap::default();
    #[expect(
        clippy::iter_over_hash_type,
        reason = "order of imports does not affect set reachability"
    )]
    for (module, scripts) in &facts.importing_scripts {
        for script in scripts {
            js_imports.entry(script).or_default().push(module);
        }
    }
    while let Some(path) = queue.pop() {
        if let Some(refs) = snapshot.referenced_map.get_references(&path) {
            for dep in refs.iter() {
                enqueue(dep, &mut needed, &mut queue);
            }
        }
        if let Some(imports) = js_imports.get(&path) {
            for dep in imports {
                enqueue(dep, &mut needed, &mut queue);
            }
        }
        if let Some(augmenters) = augmented_by.get(&path) {
            for aug in augmenters {
                enqueue(aug, &mut needed, &mut queue);
            }
        }
    }
    needed
}

/// Puts the signatures in the snapshot, and the hashes of the names in `parts`, that the next run compares with.
fn update_signatures(
    program: &'static Program,
    root: &str,
    snapshot: &Snapshot,
    facts: &ProgramFacts,
    affected: Affected,
    entries: &FxHashMap<Path, Entry>,
    parts: &mut FxHashMap<Path, PartHashes>,
) {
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
    let needed = (!outdated.is_empty() && !entries.is_empty())
        .then(|| needed_for_entries(program, snapshot, facts, entries));
    let missing: Vec<P<SourceFile>> = outdated
        .iter()
        .copied()
        .filter(|&file| {
            facts.is_visible(file)
                && !shapes.contains_key(&file)
                && needed.as_ref().is_some_and(|needed| needed.contains(file.path()))
        })
        .collect();
    shapes.extend(shape::shapes(program, root, missing));
    for file in outdated {
        if let Some(mut info) = snapshot.file_infos.load(file.path()) {
            info.signature = shapes
                .get(&file)
                .map_or_else(|| info.version.clone(), |shape| shape.signature.clone());
            snapshot.file_infos.store(file.path().clone(), info);
        }
        match shapes.get(&file).and_then(|shape| shape.parts.as_ref()) {
            Some(new) => parts.insert(file.path().clone(), new.hashes()),
            None => parts.remove(file.path()),
        };
    }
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

/// Replaces the file in one step, for the runs that read it meanwhile.
fn write_file(name: &FilePath, content: &[u8]) -> std::io::Result<()> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    if let Some(directory) = name.parent() {
        std::fs::create_dir_all(directory)?;
    }
    let mut temporary = name.as_os_str().to_owned();
    // Two programs of one request can have the same name for a moment, in a library that runs two requests.
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    temporary.push(format!(".{}-{count}.tmp", std::process::id()));
    let written =
        std::fs::write(&temporary, content).and_then(|()| std::fs::rename(&temporary, name));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

// Build cancellation: tscbuild_test.go TestBuildCancellationAcrossReferencesAndRetry and
// TestBuildStatusStopsOnCancellation, clean_test.go TestCleanCancellation, watcher_race_test.go
// TestBuildWatchSkipsReconciliationAfterCancellation, and emit_test.go TestExplainFilesStopsOnCancellation. Each wraps
// the test system's file system or output to cancel the command's context at a chosen call. (buildtask_test.go TestTimestampUpdatesStopOnCancellation builds a BuildTask by hand and is
// not ported; the timestamp update it checks is the one TestBuildStatusStopsOnCancellation also checks.)

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use rustc_hash::FxHashMap;
use tsrs_compiler::Context;
use tsrs_core::context::CancelFunc;
use tsrs_execute::build::{Options, new_orchestrator};
use tsrs_execute::tsc::{CommandLineTesting, ExitStatus, System};
use tsrs_vfs::{Entries, FS, FileInfo};

use super::mockwatch::FileChange;
use super::sys::TestSys;
use super::{Scenario, ScenarioFile, new_test_sys};

type Hook = Box<dyn Fn(&str) + Send + Sync>;

// sys.go tscDefaultLibContent, which Go's test system writes for every default library.
pub(super) const TSC_DEFAULT_LIB_CONTENT: &str = r#"/// <reference no-default-lib="true"/>
interface Boolean {}
interface Function {}
interface CallableFunction {}
interface NewableFunction {}
interface IArguments {}
interface Number { toExponential: any; }
interface Object {}
interface RegExp {}
interface String { charAt: any; }
interface Array<T> { length: number; [n: number]: T; }
interface ReadonlyArray<T> {}
interface SymbolConstructor {
    (desc?: string | number): symbol;
    for(name: string): symbol;
    readonly toStringTag: symbol;
}
declare var Symbol: SymbolConstructor;
interface Symbol {
    readonly [Symbol.toStringTag]: string;
}
declare const console: { log(msg: any): void; };
"#;
// Default libraries Go's test system writes (sys.go ensureLibPathExists), for the default and the latest targets.
const LIB_FILES: [&str; 4] = [
    "/home/src/tslibs/TS/Lib/lib.d.ts",
    "/home/src/tslibs/TS/Lib/lib.es2025.full.d.ts",
    "/home/src/tslibs/TS/Lib/lib.es2026.full.d.ts",
    "/home/src/tslibs/TS/Lib/lib.esnext.full.d.ts",
];

// The test system's file system with a hook called after each read, stat, existence check, removal and time change.
#[derive(Default)]
struct Hooks {
    read_file: Option<Hook>,
    stat: Option<Hook>,
    file_exists: Option<Box<dyn Fn(&str, bool) + Send + Sync>>,
    directory_exists: Option<Hook>,
    remove: Option<Hook>,
    chtimes: Option<Hook>,
}

struct HookFs {
    inner: Arc<dyn FS>,
    hooks: Hooks,
}

impl FS for HookFs {
    fn use_case_sensitive_file_names(&self) -> bool {
        self.inner.use_case_sensitive_file_names()
    }
    fn file_exists(&self, path: &str) -> bool {
        let exists = self.inner.file_exists(path);
        if let Some(hook) = &self.hooks.file_exists {
            hook(path, exists);
        }
        exists
    }
    fn read_file(&self, path: &str) -> Option<String> {
        let content = self.inner.read_file(path);
        if let Some(hook) = &self.hooks.read_file {
            hook(path);
        }
        content
    }
    fn write_file(&self, path: &str, data: &str) -> Result<(), String> {
        self.inner.write_file(path, data)
    }
    fn append_file(&self, path: &str, data: &str) -> Result<(), String> {
        self.inner.append_file(path, data)
    }
    fn remove(&self, path: &str) -> Result<(), String> {
        let result = self.inner.remove(path);
        if result.is_ok()
            && let Some(hook) = &self.hooks.remove
        {
            hook(path);
        }
        result
    }
    fn chtimes(&self, path: &str, a_time: SystemTime, m_time: SystemTime) -> Result<(), String> {
        if let Some(hook) = &self.hooks.chtimes {
            hook(path);
        }
        self.inner.chtimes(path, a_time, m_time)
    }
    fn directory_exists(&self, path: &str) -> bool {
        if let Some(hook) = &self.hooks.directory_exists {
            hook(path);
        }
        self.inner.directory_exists(path)
    }
    fn get_accessible_entries(&self, path: &str) -> Entries {
        self.inner.get_accessible_entries(path)
    }
    fn stat(&self, path: &str) -> Option<FileInfo> {
        let info = self.inner.stat(path);
        if let Some(hook) = &self.hooks.stat {
            hook(path);
        }
        info
    }
    fn realpath(&self, path: &str) -> String {
        self.inner.realpath(path)
    }
}

// tscbuild_test.go cancellingBuildSystem: the test system with the hooked file system, and a hook called after each
// write to its output (emit_test.go cancellingListingWriter).
struct HookSys {
    inner: &'static TestSys,
    fs: Arc<dyn FS>,
    on_write: Option<Hook>,
}

impl System for HookSys {
    fn fs(&self) -> Arc<dyn FS> {
        Arc::clone(&self.fs)
    }
    fn default_library_path(&self) -> &str {
        self.inner.default_library_path()
    }
    fn get_current_directory(&self) -> &str {
        self.inner.get_current_directory()
    }
    fn write(&self, text: &str) {
        self.inner.write(text);
        if let Some(hook) = &self.on_write {
            hook(text);
        }
    }
    fn flush(&self) {}
    fn write_output_is_tty(&self) -> bool {
        self.inner.write_output_is_tty()
    }
    fn get_environment_variable(&self, name: &str) -> Option<String> {
        self.inner.get_environment_variable(name)
    }
    fn spawn(
        &self,
        command: &[String],
        dir: &str,
        stderr: Option<Box<dyn std::io::Write + Send>>,
    ) -> Result<tsrs_execute::tsc::ReadWriteCloser, String> {
        self.inner.spawn(command, dir, stderr)
    }
    fn now(&self) -> Instant {
        self.inner.now()
    }
    fn since_start(&self) -> Duration {
        self.inner.since_start()
    }
    fn now_time(&self) -> SystemTime {
        self.inner.now_time()
    }
}

fn hook_sys(sys: &'static TestSys, hooks: Hooks) -> &'static HookSys {
    Box::leak(Box::new(HookSys {
        inner: sys,
        fs: Arc::new(HookFs { inner: sys.fs(), hooks }),
        on_write: None,
    }))
}

fn scenario(cwd: &str, files: &[(&str, &str)]) -> Scenario {
    let files =
        files.iter().copied().chain(LIB_FILES.iter().map(|&lib| (lib, TSC_DEFAULT_LIB_CONTENT)));
    Scenario {
        baseline: String::new(),
        args: Vec::new(),
        cwd: cwd.to_string(),
        env: FxHashMap::default(),
        output_is_tty: None,
        ignore_case: false,
        windows_style_root: String::new(),
        files: files
            .map(|(path, content)| ScenarioFile {
                path: path.to_string(),
                content: content.to_string(),
                symlink: String::new(),
            })
            .collect(),
        default_libs: LIB_FILES.iter().map(std::string::ToString::to_string).collect(),
        edits: Vec::new(),
        signature_job: false,
    }
}

fn args(args: &[&str]) -> Vec<String> {
    args.iter().map(std::string::ToString::to_string).collect()
}

fn cancel_once(cancel: &CancelFunc, cancelled: &AtomicBool) {
    if !cancelled.swap(true, Ordering::SeqCst) {
        cancel.call();
    }
}

// tscbuild_test.go TestBuildCancellationAcrossReferencesAndRetry: a build cancelled while it parses the configs of a
// reference chain, or while it builds the first project, writes nothing and reports nothing; the same orchestrator
// then builds everything.
#[test]
fn build_cancellation_across_references_and_retry() {
    const PROJECT: &str = "/home/src/workspaces/project";
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for (cancel_path, config_reads) in [
        ("", 0),
        ("/home/src/workspaces/project/tsconfig.json", 1),
        ("/home/src/workspaces/project/middle/tsconfig.json", 2),
        ("/home/src/workspaces/project/leaf/a.ts", 3),
    ] {
        for single_threaded in [false, true] {
            let name = format!("{cancel_path}/singleThreaded={single_threaded}");
            let sys = new_test_sys(&scenario(
                PROJECT,
                &[
                    (
                        "/home/src/workspaces/project/tsconfig.json",
                        r#"{"files":[],"references":[{"path":"./middle"}]}"#,
                    ),
                    (
                        "/home/src/workspaces/project/middle/tsconfig.json",
                        r#"{"compilerOptions":{"composite":true},"references":[{"path":"../leaf"}]}"#,
                    ),
                    (
                        "/home/src/workspaces/project/middle/b.ts",
                        r#"import { a } from "../leaf/a"; export const b = a;"#,
                    ),
                    (
                        "/home/src/workspaces/project/leaf/tsconfig.json",
                        r#"{"compilerOptions":{"composite":true}}"#,
                    ),
                    ("/home/src/workspaces/project/leaf/a.ts", "export const a = 1;"),
                ],
            ));
            let (ctx, cancel) = Context::default().with_cancel();
            let reads = Arc::new(AtomicUsize::new(0));
            let cancelled = Arc::new(AtomicBool::new(false));
            let hooked = hook_sys(sys, {
                let (reads, cancel, cancelled) =
                    (Arc::clone(&reads), cancel.clone(), Arc::clone(&cancelled));
                Hooks {
                    read_file: Some(Box::new(move |path| {
                        if path.ends_with("/tsconfig.json") {
                            reads.fetch_add(1, Ordering::SeqCst);
                        }
                        if path == cancel_path {
                            cancel_once(&cancel, &cancelled);
                        }
                    })),
                    ..Hooks::default()
                }
            });
            if cancel_path.is_empty() {
                cancel.call();
            }
            let mut build_args = args(&["--extendedDiagnostics"]);
            if single_threaded {
                build_args.push("--singleThreaded".to_string());
            }
            let host = tsrs_execute::execute::parse_config_host(hooked);
            let orchestrator = new_orchestrator(
                db,
                Options {
                    sys: tsrs_execute::tsc::SystemRef::Borrowed(hooked),
                    command: Arc::new(tsrs_tsoptions::parse_build_command_line(
                        db,
                        &build_args,
                        &host,
                    )),
                    testing: Some(sys as &'static dyn CommandLineTesting),
                },
            );
            let result = orchestrator.build_for_api(db, &ctx, "", false);
            assert_eq!(result.status, Some(ExitStatus::Cancelled), "{name}");
            assert!(result.errors.unwrap_or_default().is_empty(), "{name}");
            assert_eq!(reads.load(Ordering::SeqCst), config_reads, "{name}");
            if config_reads < 3 {
                assert!(orchestrator.order().is_empty(), "{name}");
            }
            assert!(!sys.get_output(false).contains("Total time:"), "{name}");
            let fs = hooked.fs();
            assert!(!fs.file_exists("/home/src/workspaces/project/leaf/a.js"), "{name}");
            assert!(!fs.file_exists("/home/src/workspaces/project/middle/b.js"), "{name}");

            let result = orchestrator.build_for_api(db, &Context::default(), "", false);
            assert_eq!(result.status.unwrap_or(ExitStatus::Success), ExitStatus::Success, "{name}");
            assert!(result.errors.unwrap_or_default().is_empty(), "{name}");
            assert!(fs.file_exists("/home/src/workspaces/project/leaf/a.js"), "{name}");
            assert!(fs.file_exists("/home/src/workspaces/project/middle/b.js"), "{name}");
        }
    }
}

// tscbuild_test.go TestBuildStatusStopsOnCancellation: the up-to-date check stops at the input whose time stamp
// (or text hash) it was reading when the build was cancelled, and the build updates no time stamp.
#[test]
fn build_status_stops_on_cancellation() {
    const PROJECT: &str = "/home/src/workspaces/project";
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for phase in ["stat", "hash"] {
        let sys = new_test_sys(&scenario(
            PROJECT,
            &[
                (
                    "/home/src/workspaces/project/tsconfig.json",
                    r#"{"compilerOptions":{"composite":true,"noCheck":true,"noLib":true},"files":["a.ts","b.ts","globals.d.ts"]}"#,
                ),
                ("/home/src/workspaces/project/a.ts", "export const a = 1;"),
                ("/home/src/workspaces/project/b.ts", "export const b = 2;"),
                ("/home/src/workspaces/project/globals.d.ts", TSC_DEFAULT_LIB_CONTENT),
            ],
        ));
        let build_args =
            args(&["--build", "--singleThreaded", "--verbose", "--extendedDiagnostics"]);
        let testing: &'static dyn CommandLineTesting = sys;
        let result = tsrs_execute::execute::command_line_with_testing(
            db,
            &Context::default(),
            sys,
            build_args.clone(),
            Some(testing),
        );
        assert_eq!(result.status, ExitStatus::Success, "{phase}");
        let later = sys.now_time() + Duration::from_secs(3600);
        for file in ["/home/src/workspaces/project/a.ts", "/home/src/workspaces/project/b.ts"] {
            sys.fs().chtimes(file, later, later).unwrap();
        }
        let (ctx, cancel) = Context::default().with_cancel();
        let counts = Arc::new(Mutex::new((0, 0, 0)));
        let hooked = hook_sys(sys, {
            let (stat_counts, read_counts, time_counts) =
                (Arc::clone(&counts), Arc::clone(&counts), Arc::clone(&counts));
            let (stat_cancel, read_cancel) = (cancel.clone(), cancel);
            Hooks {
                stat: Some(Box::new(move |path| {
                    if tsrs_core::tspath::file_extension_is(path, ".ts") {
                        stat_counts.lock().unwrap().0 += 1;
                        if phase == "stat" {
                            stat_cancel.call();
                        }
                    }
                })),
                read_file: Some(Box::new(move |path| {
                    if tsrs_core::tspath::file_extension_is(path, ".ts") {
                        read_counts.lock().unwrap().1 += 1;
                        if phase == "hash" {
                            read_cancel.call();
                        }
                    }
                })),
                chtimes: Some(Box::new(move |_| time_counts.lock().unwrap().2 += 1)),
                ..Hooks::default()
            }
        });
        sys.clear_output();

        let result = tsrs_execute::execute::command_line_with_testing(
            db,
            &ctx,
            hooked,
            build_args,
            Some(testing),
        );

        assert_eq!(result.status, ExitStatus::Cancelled, "{phase}");
        let (stats, reads, timestamps) = *counts.lock().unwrap();
        let output = sys.get_output(false);
        assert_eq!(stats, 1, "{phase}\n{output}");
        assert_eq!(reads, usize::from(phase == "hash"), "{phase}\n{output}");
        assert_eq!(timestamps, 0, "{phase}\n{output}");
        assert!(!output.contains("Updating output timestamps"), "{phase}\n{output}");
        assert!(!output.contains("Total time:"), "{phase}\n{output}");
    }
}

// clean_test.go TestCleanCancellation: a clean cancelled before it starts, before it removes a file, or after it
// removed one, removes nothing more and reports nothing, through `tsc -b --clean` and the API's clean entry points.
#[test]
fn clean_cancellation() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for entrypoint in ["CLI", "Clean", "CleanReferences"] {
        for phase in ["before clean", "before remove", "after remove"] {
            let name = format!("{entrypoint}/{phase}");
            let sys = new_test_sys(&scenario(
                "/project",
                &[
                    (
                        "/project/a/tsconfig.json",
                        r#"{ "compilerOptions": { "composite": true, "noLib": true, "outDir": "dist" }, "files": ["index.ts"], "references": [{ "path": "../b" }] }"#,
                    ),
                    ("/project/a/index.ts", "export const a = 1;"),
                    ("/project/a/dist/index.js", "export const a = 1;"),
                    ("/project/a/dist/index.d.ts", "export declare const a = 1;"),
                    ("/project/a/dist/tsconfig.tsbuildinfo", "{}"),
                    (
                        "/project/b/tsconfig.json",
                        r#"{ "compilerOptions": { "composite": true, "noLib": true, "outDir": "dist" }, "files": ["index.ts"] }"#,
                    ),
                    ("/project/b/index.ts", "export const b = 1;"),
                    ("/project/b/dist/index.js", "export const b = 1;"),
                    ("/project/b/dist/index.d.ts", "export declare const b = 1;"),
                    ("/project/b/dist/tsconfig.tsbuildinfo", "{}"),
                ],
            ));
            let (ctx, cancel) = Context::default().with_cancel();
            let removals = Arc::new(AtomicUsize::new(0));
            let cancel_before_remove = phase == "before remove";
            let hooked = hook_sys(sys, {
                let (exists_cancel, remove_cancel) = (cancel.clone(), cancel.clone());
                let counted = Arc::clone(&removals);
                Hooks {
                    file_exists: Some(Box::new(move |path, exists| {
                        if exists && cancel_before_remove && path.contains("/dist/") {
                            exists_cancel.call();
                        }
                    })),
                    remove: Some(Box::new(move |_| {
                        counted.fetch_add(1, Ordering::SeqCst);
                        remove_cancel.call();
                    })),
                    ..Hooks::default()
                }
            });
            if phase == "before clean" {
                cancel.call();
            }
            let clean_args = args(&["--clean", "--singleThreaded", "--extendedDiagnostics", "a"]);
            let host = tsrs_execute::execute::parse_config_host(hooked);
            let orchestrator = new_orchestrator(
                db,
                Options {
                    sys: tsrs_execute::tsc::SystemRef::Borrowed(hooked),
                    command: Arc::new(tsrs_tsoptions::parse_build_command_line(
                        db,
                        &clean_args,
                        &host,
                    )),
                    testing: None,
                },
            );
            let status = match entrypoint {
                "CLI" => {
                    let mut cli_args = args(&["--build"]);
                    cli_args.extend(clean_args);
                    tsrs_execute::execute::command_line_with_testing(
                        db, &ctx, hooked, cli_args, None,
                    )
                    .status
                }
                "Clean" => orchestrator
                    .clean_for_api(db, &ctx, "a", false)
                    .status
                    .unwrap_or(ExitStatus::Success),
                _ => orchestrator
                    .clean_for_api(db, &ctx, "a", true)
                    .status
                    .unwrap_or(ExitStatus::Success),
            };

            assert_eq!(status, ExitStatus::Cancelled, "{name}");
            assert_eq!(
                removals.load(Ordering::SeqCst),
                usize::from(phase == "after remove"),
                "{name}"
            );
            assert!(!sys.get_output(false).contains("Total time:"), "{name}");
            let fs = sys.fs();
            for file in [
                "/project/a/dist/index.js",
                "/project/a/dist/index.d.ts",
                "/project/a/dist/tsconfig.tsbuildinfo",
                "/project/b/dist/tsconfig.tsbuildinfo",
            ] {
                assert!(fs.file_exists(file), "{name}: {file}");
            }
        }
    }
}

// watcher_race_test.go TestBuildWatchSkipsReconciliationAfterCancellation: a `-b --watch` cycle cancelled while it
// reads the changed config or source file looks at no directory afterwards (the watches are not reconciled) and
// reports no status.
#[test]
fn build_watch_skips_reconciliation_after_cancellation() {
    const CONFIG: &str = "/home/src/workspaces/project/tsconfig.json";
    const SOURCE: &str = "/home/src/workspaces/project/a.ts";
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for cancel_config in [false, true] {
        let sys = new_test_sys(&scenario(
            "/home/src/workspaces/project",
            &[
                (CONFIG, r#"{"compilerOptions":{"composite":true},"files":["a.ts"]}"#),
                (SOURCE, "export const a = 1;"),
            ],
        ));
        let (ctx, cancel) = Context::default().with_cancel();
        let cancel_path: Arc<Mutex<String>> = Arc::default();
        let cancelled = Arc::new(AtomicBool::new(false));
        let post_cancel_directory_reads = Arc::new(AtomicUsize::new(0));
        let hooked = hook_sys(sys, {
            let (cancel_path, cancelled_on_read, cancelled_seen) =
                (Arc::clone(&cancel_path), Arc::clone(&cancelled), Arc::clone(&cancelled));
            let reads = Arc::clone(&post_cancel_directory_reads);
            Hooks {
                read_file: Some(Box::new(move |path| {
                    if path == *cancel_path.lock().unwrap() {
                        cancel_once(&cancel, &cancelled_on_read);
                    }
                })),
                directory_exists: Some(Box::new(move |_| {
                    if cancelled_seen.load(Ordering::SeqCst) {
                        reads.fetch_add(1, Ordering::SeqCst);
                    }
                })),
                ..Hooks::default()
            }
        });
        let testing: &'static dyn CommandLineTesting = sys;
        let result = tsrs_execute::execute::command_line_with_testing(
            db,
            &Context::default(),
            hooked,
            args(&["--build", "--watch"]),
            Some(testing),
        );
        assert_eq!(result.status, ExitStatus::Success, "cancelConfig={cancel_config}");
        let mut watcher = result.watcher.expect("a watcher");
        let changed = if cancel_config { CONFIG } else { SOURCE };
        if cancel_config {
            sys.fs()
                .write_file(
                    CONFIG,
                    r#"{"compilerOptions":{"composite":true,"strict":true},"files":["a.ts"]}"#,
                )
                .unwrap();
        } else {
            sys.fs().write_file(SOURCE, "export const a = 2;").unwrap();
        }
        *cancel_path.lock().unwrap() = changed.to_string();
        sys.mock_watch_backend
            .get()
            .unwrap()
            .send_changed_paths(&[FileChange { path: changed.to_string(), deleted: false }]);
        sys.clear_output();

        watcher.do_cycle(&ctx);

        assert!(ctx.is_canceled(), "cancelConfig={cancel_config}");
        assert_eq!(
            post_cancel_directory_reads.load(Ordering::SeqCst),
            0,
            "cancelConfig={cancel_config}"
        );
        let output = sys.get_output(false);
        assert!(
            !output.contains("Watching for file changes."),
            "cancelConfig={cancel_config}\n{output}"
        );
    }
}

// emit_test.go TestExplainFilesStopsOnCancellation: `--explainFiles` writes a line at a time and stops before the
// next line once the writer cancels the command at its first or second line, so the second file is never listed.
#[test]
fn explain_files_stops_on_cancellation() {
    const PROJECT: &str = "/home/src/workspaces/project";
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for cancel_after in [1, 2] {
        let sys = new_test_sys(&scenario(
            PROJECT,
            &[
                (
                    "/home/src/workspaces/project/tsconfig.json",
                    r#"{"compilerOptions":{"noLib":true},"files":["a.ts","b.ts"]}"#,
                ),
                ("/home/src/workspaces/project/a.ts", "export const a = 1;"),
                ("/home/src/workspaces/project/b.ts", "export const b = 2;"),
            ],
        ));
        let (ctx, cancel) = Context::default().with_cancel();
        let writes = Arc::new(AtomicUsize::new(0));
        let hooked: &'static HookSys = Box::leak(Box::new(HookSys {
            inner: sys,
            fs: sys.fs(),
            on_write: Some({
                let writes = Arc::clone(&writes);
                Box::new(move |_| {
                    if writes.fetch_add(1, Ordering::SeqCst) + 1 == cancel_after {
                        cancel.call();
                    }
                })
            }),
        }));
        sys.clear_output();

        let result = tsrs_execute::execute::command_line(
            db,
            &ctx,
            hooked,
            args(&["--listFilesOnly", "--explainFiles"]),
        );

        let output = sys.get_output(false);
        assert_eq!(result.status, ExitStatus::Cancelled, "writes={cancel_after}\n{output}");
        assert_eq!(writes.load(Ordering::SeqCst), cancel_after, "{output}");
        assert!(output.starts_with("a.ts\n"), "{output}");
        assert!(!output.contains("b.ts"), "{output}");
    }
}

// emit.go listFiles: `--listFilesOnly` and `--listEmittedFiles` write a line at a time and stop before the next line
// once the writer cancels the command at its first line, so the second file is never listed. The emitting run has
// the default libraries, so that it reports no error before its listing.
#[test]
fn list_files_stops_on_cancellation() {
    const PROJECT: &str = "/home/src/workspaces/project";
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for (flag, options, first, second) in [
        ("--listFilesOnly", r#"{"noLib":true}"#, "a.ts\n", "b.ts"),
        ("--listEmittedFiles", "{}", "a.js\n", "b.js"),
    ] {
        let config = format!(r#"{{"compilerOptions":{options},"files":["a.ts","b.ts"]}}"#);
        let sys = new_test_sys(&scenario(
            PROJECT,
            &[
                ("/home/src/workspaces/project/tsconfig.json", config.as_str()),
                ("/home/src/workspaces/project/a.ts", "export const a = 1;"),
                ("/home/src/workspaces/project/b.ts", "export const b = 2;"),
            ],
        ));
        let (ctx, cancel) = Context::default().with_cancel();
        let writes = Arc::new(AtomicUsize::new(0));
        let hooked: &'static HookSys = Box::leak(Box::new(HookSys {
            inner: sys,
            fs: sys.fs(),
            on_write: Some({
                let writes = Arc::clone(&writes);
                Box::new(move |_| {
                    writes.fetch_add(1, Ordering::SeqCst);
                    cancel.call();
                })
            }),
        }));
        sys.clear_output();

        let result = tsrs_execute::execute::command_line(db, &ctx, hooked, args(&[flag]));

        let output = sys.get_output(false);
        assert_eq!(result.status, ExitStatus::Cancelled, "{flag}\n{output}");
        assert_eq!(writes.load(Ordering::SeqCst), 1, "{flag}\n{output}");
        assert!(output.ends_with(first), "{flag}\n{output}");
        assert!(!output.contains(second), "{flag}\n{output}");
    }
}

// watchmanager.go RunLoop selects on ctx.Done(): an idle watch whose context has a deadline ends at the deadline,
// although nothing cancels the context and no file changes.
#[test]
fn idle_watch_ends_at_its_context_deadline() {
    const PROJECT: &str = "/home/src/workspaces/project";
    for watch_args in [&["--watch"][..], &["--build", "--watch"][..]] {
        let sys = new_test_sys(&scenario(
            PROJECT,
            &[
                (
                    "/home/src/workspaces/project/tsconfig.json",
                    r#"{"compilerOptions":{"noLib":true,"noCheck":true},"files":["a.ts"]}"#,
                ),
                ("/home/src/workspaces/project/a.ts", "export const a = 1;"),
            ],
        ));
        let watch_args = args(watch_args);
        let (done_tx, done) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let config_storage = tsrs_compiler::ConfigStorage::new();
            let db = &tsrs_compiler::ProgramStorage::new(&config_storage);
            let (ctx, _cancel) = Context::default().with_timeout(Duration::from_millis(300));
            let _ =
                done_tx.send(tsrs_execute::execute::command_line(db, &ctx, sys, watch_args).status);
        });
        let status = done
            .recv_timeout(Duration::from_secs(20))
            .expect("the idle watch kept waiting past its context's deadline");
        assert_eq!(status, ExitStatus::Cancelled);
    }
}

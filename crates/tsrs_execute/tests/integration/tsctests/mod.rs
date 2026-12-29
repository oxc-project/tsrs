// Port of Go's execute/tsctests runner (runner.go) for the non-watch tsc/tsbuild scenarios.
//
// The scenario tables of tsc_test.go / tscbuild_test.go are Go closures; tools/oracle/tsctests/dump.sh runs the Go
// tests once with a recorder and writes every scenario as JSON (inputs, and for every edit the file system changes it
// made). This harness replays them through `execute::command_line_with_testing` and compares the baseline with
// ts-ref/tsc/testdata/baselines/reference/<tsc|tsbuild>/<scenario>/<name>.js.
//
//   tools/oracle/tsctests/dump.sh                      # once (needs Go), writes target/tsctests-dump
//   cargo test --profile ci -p tsrs_execute --test integration tsctests::tsctests -- --exact --nocapture
//   TSCTESTS_FILTER=<substring> ...                    # only matching baselines
//
// The test fails on a failure or crash that known-failures.txt does not list, and on a listed scenario that passes.
// Without a dump it passes with a note, unless TSCTESTS_REQUIRE_DUMP is set (CI). Results:
// target/tsctests-results/{pass,fail,crash}.txt and the actual baselines of failures under
// target/tsctests-results/local/. Content-mapper scenarios run with the in-process test mappers (tsrs_contentmappertest).

mod cancellation_test;
mod mockwatch;
mod readablebuildinfo;
mod showconfig_test;
mod sys;
mod watch_shallow_test;
mod watch_test;
mod watcher_race_test;

use std::fmt::Write as _;
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, Mutex};

use rustc_hash::{FxHashMap, FxHashSet};
use tsrs_core::json::Value;
use tsrs_core::tspath;
use tsrs_vfs::FS;
use tsrs_vfs::vfstest::{self, MapFile};

use sys::{TestClock, TestSys};
use tsrs_execute::tsc::ExitStatus;

const TSC_LIB_PATH: &str = "/home/src/tslibs/TS/Lib";

#[test]
fn completed_commands_release_the_system() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    // Build mode changes the process-wide default checker count.
    if !crate::isolated::in_child("tsctests::completed_commands_release_the_system") {
        return;
    }
    for mode in ["--project", "--incremental", "--build"] {
        let fs = Arc::new(vfstest::from_map(
            [
                (
                    "/app/tsconfig.json",
                    r#"{"compilerOptions":{"noLib":true,"traceResolution":true}}"#,
                ),
                ("/app/globals.d.ts", cancellation_test::TSC_DEFAULT_LIB_CONTENT),
                ("/app/main.ts", "export { value } from './value';"),
                ("/app/value.ts", "export const value = 1;"),
            ],
            true,
        ));
        let sys = Arc::new(TestSys::new(
            Arc::clone(&fs),
            None,
            TestClock::new(),
            "/app".into(),
            TSC_LIB_PATH.into(),
            FxHashMap::default(),
            true,
        ));
        let weak = Arc::downgrade(&sys);
        let mut args = vec![mode.to_string()];
        if mode == "--project" {
            args.push(".".into());
        }
        args.extend(["--singleThreaded".into(), "--runExternalCode".into()]);
        let result = tsrs_execute::execute::command_line_shared(
            db,
            &tsrs_compiler::Context::default(),
            sys,
            args,
        );
        assert_eq!(result.status, ExitStatus::Success, "{mode}");
        assert!(fs.file_exists("/app/main.js"), "{mode}");
        assert!(weak.upgrade().is_none(), "{mode} kept the system alive after emit");
    }
}

#[test]
fn dropping_watchers_releases_their_system_and_hooks() {
    // Build mode changes the process-wide default checker count.
    if !crate::isolated::in_child("tsctests::dropping_watchers_releases_their_system_and_hooks") {
        return;
    }
    for args in [&["--watch"][..], &["--build", "--watch"]] {
        let config_storage = tsrs_compiler::ConfigStorage::new();
        let db = &tsrs_compiler::ProgramStorage::new(&config_storage);
        let sys = watch_shallow_test::new_sys(
            "/app",
            &[
                ("/app/tsconfig.json", r#"{"compilerOptions":{"traceResolution":true}}"#),
                ("/app/main.ts", "import { value } from './dep'; export { value };"),
                ("/app/dep.ts", "export const value = 1;"),
            ],
        );
        let weak = Arc::downgrade(&sys);
        let (_, watcher) = watch_shallow_test::command_line(db, &sys, args);
        let mut watcher = watcher.expect("watch mode");
        drop(sys);
        assert!(weak.upgrade().is_some());
        watcher.do_cycle(&tsrs_compiler::Context::default());
        drop(watcher);
        assert!(weak.upgrade().is_none(), "{args:?} kept the system alive");
    }
}

struct ScenarioFile {
    path: String,
    content: String,
    symlink: String,
}

struct ScenarioOp {
    op: String,
    path: String,
    content: String,
    target: String,
}

struct ScenarioEdit {
    caption: String,
    args: Option<Vec<String>>,
    expected_diff: String,
    ops: Vec<ScenarioOp>,
    fresh_ops: Vec<ScenarioOp>,
}

struct Scenario {
    baseline: String,
    args: Vec<String>,
    cwd: String,
    env: FxHashMap<String, String>,
    output_is_tty: Option<bool>,
    ignore_case: bool,
    windows_style_root: String,
    files: Vec<ScenarioFile>,
    default_libs: Vec<String>,
    edits: Vec<ScenarioEdit>,
    // tsrs-only: run the watch's signature job after each cycle (`CommandLineTesting::run_signature_job`).
    signature_job: bool,
}

fn s(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

fn strings(v: Option<&Value>) -> Option<Vec<String>> {
    match v {
        Some(Value::Array(a)) => Some(a.iter().map(|x| s(Some(x))).collect()),
        _ => None,
    }
}

fn ops(v: Option<&Value>) -> Vec<ScenarioOp> {
    match v {
        Some(Value::Array(a)) => a
            .iter()
            .map(|o| {
                let Value::Object(o) = o else { panic!("op") };
                ScenarioOp {
                    op: s(o.get("op")),
                    path: s(o.get("path")),
                    content: s(o.get("content")),
                    target: s(o.get("target")),
                }
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn load_scenario(path: &FsPath) -> Scenario {
    let text = tsrs_core::utf8::read_to_string(path).unwrap();
    let Value::Object(o) = tsrs_core::json::unmarshal(&text).unwrap() else { panic!("scenario") };
    let mut env = FxHashMap::default();
    if let Some(Value::Object(e)) = o.get("env") {
        env.extend(e.into_iter().map(|(k, v)| (k.to_string(), s(Some(v)))));
    }
    let files = match o.get("files") {
        Some(Value::Array(a)) => a
            .iter()
            .map(|f| {
                let Value::Object(f) = f else { panic!("file") };
                ScenarioFile {
                    path: s(f.get("path")),
                    content: s(f.get("content")),
                    symlink: s(f.get("symlink")),
                }
            })
            .collect(),
        _ => Vec::new(),
    };
    let edits = match o.get("edits") {
        Some(Value::Array(a)) => a
            .iter()
            .map(|e| {
                let Value::Object(e) = e else { panic!("edit") };
                ScenarioEdit {
                    caption: s(e.get("caption")),
                    args: strings(e.get("args")),
                    expected_diff: s(e.get("expectedDiff")),
                    ops: ops(e.get("ops")),
                    fresh_ops: ops(e.get("freshOps")),
                }
            })
            .collect(),
        _ => Vec::new(),
    };
    Scenario {
        baseline: s(o.get("baseline")),
        args: strings(o.get("args")).unwrap_or_default(),
        cwd: s(o.get("cwd")),
        env,
        output_is_tty: match o.get("outputIsTTY") {
            Some(Value::Bool(b)) => Some(*b),
            _ => None,
        },
        ignore_case: matches!(o.get("ignoreCase"), Some(Value::Bool(true))),
        windows_style_root: s(o.get("windowsStyleRoot")),
        files,
        default_libs: strings(o.get("defaultLibs")).unwrap_or_default(),
        edits,
        signature_job: false,
    }
}

// sys.go newTestSys: the initial file system comes from the dump (it already contains the default libraries,
// written after the test's own files like ensureLibPathExists does).
fn new_test_sys(test: &Scenario) -> Arc<TestSys> {
    let clock = TestClock::new();
    let libs: FxHashSet<String> = test.default_libs.iter().cloned().collect();
    let mut initial: Vec<(String, MapFile)> = Vec::new();
    initial.extend(test.files.iter().filter_map(|f| {
        if libs.contains(&f.path) {
            return None;
        }
        if f.symlink.is_empty() {
            Some((f.path.clone(), MapFile::from(f.content.as_str())))
        } else {
            Some((f.path.clone(), vfstest::symlink(&f.symlink)))
        }
    }));
    let clock_fn = std::sync::Arc::clone(&clock);
    let fs = Arc::new(vfstest::from_map_with_clock(
        initial,
        !test.ignore_case,
        Arc::new(move || clock_fn.now()),
    ));
    let mut lib_files: Vec<&ScenarioFile> =
        test.files.iter().filter(|f| libs.contains(&f.path)).collect();
    lib_files.sort_by(|a, b| a.path.cmp(&b.path));
    for f in lib_files {
        fs.write_file(&f.path, &f.content)
            .unwrap_or_else(|e| panic!("Failed to write default library file: {e}"));
    }
    let lib_path = if test.windows_style_root.is_empty() {
        TSC_LIB_PATH.to_string()
    } else {
        format!("{}{}", test.windows_style_root, &TSC_LIB_PATH[1..])
    };
    let cwd = if test.cwd.is_empty() {
        "/home/src/workspaces/project".to_string()
    } else {
        test.cwd.clone()
    };
    let mut sys = TestSys::new(
        fs,
        if libs.is_empty() { None } else { Some(libs) },
        clock,
        cwd,
        lib_path,
        test.env.clone(),
        test.output_is_tty.unwrap_or(true),
    );
    sys.signature_job = test.signature_job;
    let watch_fs = Arc::clone(&sys.fs);
    let backend = mockwatch::MockWatchBackend::new(
        Box::new(move |d: &str| watch_fs.directory_exists(d)),
        !test.ignore_case,
    );
    let _ = sys.mock_watch_backend.set(Arc::new(backend));
    Arc::new(sys)
}

/// tsrs-only: a write whose event the watch gets with the next edit's, as when a file is saved while a cycle runs,
/// after the cycle took its events.
pub const LATE_EVENT_WRITE: &str = "writeLateEvent";

fn apply_ops(sys: &TestSys, ops: &[ScenarioOp]) {
    let fs = sys.fs_from_file_map();
    for op in ops {
        match op.op.as_str() {
            "write" | LATE_EVENT_WRITE => fs.write_file(&op.path, &op.content).unwrap(),
            "delete" => fs.remove(&op.path).unwrap(),
            "symlink" => {
                let dir = tspath::get_directory_path(&op.path);
                let _ = sys.map_fs().mkdir_all(
                    dir.trim_start_matches('/'),
                    tsrs_vfs::FileMode::from_bits_retain(0o777),
                );
                sys.map_fs().add_symlink(&op.path, &op.target);
            }
            "touch" => {
                let now = sys.clock.now();
                fs.chtimes(&op.path, now, now).unwrap();
            }
            other => panic!("unknown op {other}"),
        }
    }
}

// runner.go executeCommand
fn execute_command<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    sys: &Arc<TestSys>,
    baseline: &mut String,
    args: &[String],
) -> Option<Box<dyn tsrs_execute::tsc::Watcher<'db> + 'db>> {
    execute_command_with_context(db, &tsrs_compiler::Context::default(), sys, baseline, args)
}

fn execute_command_with_context<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    ctx: &tsrs_compiler::Context,
    sys: &Arc<TestSys>,
    baseline: &mut String,
    args: &[String],
) -> Option<Box<dyn tsrs_execute::tsc::Watcher<'db> + 'db>> {
    writeln!(baseline, "tsc {}", args.join(" ")).unwrap();
    let result = tsrs_execute::execute::command_line_with_testing(
        db,
        ctx,
        Arc::<TestSys>::clone(sys),
        args.to_vec(),
        Some(Arc::<TestSys>::clone(sys)),
    );
    baseline.push_str(match result.status {
        ExitStatus::Success => "ExitStatus:: Success",
        ExitStatus::DiagnosticsPresentOutputsSkipped => {
            "ExitStatus:: DiagnosticsPresent_OutputsSkipped"
        }
        ExitStatus::DiagnosticsPresentOutputsGenerated => {
            "ExitStatus:: DiagnosticsPresent_OutputsGenerated"
        }
        ExitStatus::InvalidProjectOutputsSkipped => "ExitStatus:: InvalidProject_OutputsSkipped",
        ExitStatus::ProjectReferenceCycleOutputsSkipped => {
            "ExitStatus:: ProjectReferenceCycle_OutputsSkipped"
        }
        ExitStatus::NotImplemented => "ExitStatus:: NotImplemented",
        ExitStatus::Cancelled => "ExitStatus:: Cancelled",
    });
    result.watcher
}

// runner.go getDiffForIncremental
fn get_diff_for_incremental(incremental: &TestSys, non_incremental: &TestSys) -> String {
    let mut diff = String::new();
    let mut outputs: Vec<String> =
        non_incremental.fs.written_files.lock().unwrap().iter().cloned().collect();
    outputs.sort();
    for output in outputs {
        if tspath::file_extension_is(&output, tspath::EXTENSION_TS_BUILD_INFO)
            || output.ends_with(".readable.baseline.txt")
        {
            // Just check existence
            if !incremental.fs_from_file_map().file_exists(&output) {
                diff.push_str(&diff_text(
                    &format!("nonIncremental {output}"),
                    &format!("incremental {output}"),
                    "Exists",
                    "",
                ));
                diff.push('\n');
            }
        } else {
            let non_incremental_text = non_incremental
                .fs_from_file_map()
                .read_file(&output)
                .unwrap_or_else(|| panic!("Written file not found {output}"));
            let incremental_text = incremental.fs_from_file_map().read_file(&output);
            if incremental_text.as_deref() != Some(non_incremental_text.as_str()) {
                diff.push_str(&diff_text(
                    &format!("nonIncremental {output}"),
                    &format!("incremental {output}"),
                    &non_incremental_text,
                    incremental_text.as_deref().unwrap_or(""),
                ));
                diff.push('\n');
            }
        }
    }
    let incremental_output = incremental.get_output(true);
    let non_incremental_output = non_incremental.get_output(true);
    if incremental_output != non_incremental_output {
        diff.push_str(&diff_text(
            "nonIncremental.output.txt",
            "incremental.output.txt",
            &non_incremental_output,
            &incremental_output,
        ));
    }
    diff
}

// baseline.go:31 DiffText (patience diff, 3 lines of context), as in tsrs_testrunner.
fn diff_text(old_name: &str, new_name: &str, expected: &str, actual: &str) -> String {
    let diff = similar::TextDiff::configure()
        .algorithm(similar::Algorithm::Patience)
        .diff_lines(expected, actual);
    let text = diff.unified_diff().context_radius(3).header(old_name, new_name).to_string();
    // Go's patience.UnifiedDiffText writes an empty context line without its leading space, and does not end with a
    // newline.
    let text = text.strip_suffix('\n').unwrap_or(&text);
    text.split('\n').map(|line| if line == " " { "" } else { line }).collect::<Vec<_>>().join("\n")
}

// runner.go run
fn run_scenario(test: &Scenario) -> String {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let mut baseline = String::new();
    let sys = &new_test_sys(test);
    write!(
        baseline,
        "currentDirectory::{}\nuseCaseSensitiveFileNames::{}\nInput::\n",
        sys.cwd,
        sys.fs.use_case_sensitive_file_names()
    )
    .unwrap();
    sys.baseline_fs_with_diff(&mut baseline);
    let mut watcher = execute_command(db, sys, &mut baseline, &test.args);
    sys.serialize_state(&mut baseline);
    baseline_watch_state(sys, watcher.is_some(), &mut baseline);
    sys.baseline_programs(&mut baseline, "Initial build");

    let mut late_changes: Vec<mockwatch::FileChange> = Vec::new();
    for (index, edit) in test.edits.iter().enumerate() {
        sys.clear_output();
        let args = edit.args.clone().unwrap_or_else(|| test.args.clone());
        write!(baseline, "\n\nEdit [{}]:: {}\n", index, edit.caption).unwrap();
        apply_ops(sys, &edit.ops);
        let late: FxHashSet<&str> = edit
            .ops
            .iter()
            .filter(|op| op.op == LATE_EVENT_WRITE)
            .map(|op| op.path.as_str())
            .collect();
        let (deferred, mut changed_paths): (Vec<_>, Vec<_>) =
            sys.changed_paths().into_iter().partition(|change| late.contains(change.path.as_str()));
        changed_paths.extend(std::mem::replace(&mut late_changes, deferred));
        sys.baseline_fs_with_diff(&mut baseline);
        match &mut watcher {
            None => {
                execute_command(db, sys, &mut baseline, &args);
            }
            Some(watcher) => {
                sys.mock_watch_backend.get().unwrap().send_changed_paths(&changed_paths);
                watcher.do_cycle(&tsrs_compiler::Context::default());
            }
        }
        sys.serialize_state(&mut baseline);
        baseline_watch_state(sys, watcher.is_some(), &mut baseline);
        sys.baseline_programs(&mut baseline, &format!("Edit [{}]:: {}\n", index, edit.caption));

        // Compute build with all the edits
        let non_incremental_sys = &new_test_sys(test);
        apply_ops(non_incremental_sys, &edit.fresh_ops);
        tsrs_execute::execute::command_line_with_testing(
            db,
            &tsrs_compiler::Context::default(),
            Arc::<TestSys>::clone(non_incremental_sys),
            args.clone(),
            Some(Arc::<TestSys>::clone(non_incremental_sys)),
        );

        let diff = get_diff_for_incremental(sys, non_incremental_sys);
        if !diff.is_empty() {
            write!(baseline, "\n\nDiff:: {}\n",
                if edit.expected_diff.is_empty() {
                    "!!! Unexpected diff, please review and either fix or write explanation as expectedDiff !!!"
                } else {
                    &edit.expected_diff
                }).unwrap();
            baseline.push_str(&diff);
        } else if !edit.expected_diff.is_empty() {
            write!(baseline, "\n\nDiff:: {} !!! Diff not found but explanation present, please review and remove the explanation !!!\n",
                edit.expected_diff).unwrap();
        }
    }
    baseline
}

// runner.go: the watch registrations after each build of a watch scenario.
fn baseline_watch_state(sys: &TestSys, watching: bool, baseline: &mut String) {
    let backend = sys.mock_watch_backend.get().unwrap();
    if watching && backend.has_watches() {
        baseline.push_str(&backend.watch_state());
    }
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn collect(dir: &FsPath, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries {
        let p = e.unwrap().path();
        if p.is_dir() {
            collect(&p, out);
        } else if p.extension().is_some_and(|x| x == "json") {
            out.push(p);
        }
    }
}

/// Set by CI: without a dump the test fails instead of passing with nothing checked.
const REQUIRE_DUMP: &str = "TSCTESTS_REQUIRE_DUMP";
/// Set on the child process that replays one scenario: the scenario file, and where to write its baseline.
const CHILD_SCENARIO: &str = "TSCTESTS_SCENARIO";
const CHILD_ACTUAL: &str = "TSCTESTS_ACTUAL";

/// `known-failures.txt`: scenario baseline -> why it differs from Go's reference. `## <reason>` starts a group.
fn known_failures(root: &FsPath) -> Vec<(String, String)> {
    let path = root.join("crates/tsrs_execute/tests/integration/tsctests/known-failures.txt");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut reason = None;
    let mut known = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(r) = line.strip_prefix("## ") {
            reason = Some(r.to_string());
        } else if !line.is_empty() && !line.starts_with('#') {
            let reason =
                reason.clone().unwrap_or_else(|| panic!("{line}: no `## <reason>` above it"));
            known.push((line.to_string(), reason));
        }
    }
    known
}

#[test]
fn tsctests() {
    // The baselines are tsgo's output: keep Go's check history (tsrs_core::compat).
    tsrs_core::compat::use_go_history_for_tsgo_baselines();
    if let Ok(scenario) = std::env::var(CHILD_SCENARIO) {
        let test = load_scenario(FsPath::new(&scenario));
        let actual = std::thread::Builder::new()
            .stack_size(512 << 20)
            .spawn(move || run_scenario(&test))
            .unwrap()
            .join()
            .unwrap_or_else(|payload| std::panic::resume_unwind(payload));
        std::fs::write(std::env::var(CHILD_ACTUAL).unwrap(), actual).unwrap();
        return;
    }
    let root = repo_root();
    let dump = std::env::var("TSCTESTS_DUMP")
        .map_or_else(|_| root.join("target/tsctests-dump"), PathBuf::from);
    let filter = std::env::var("TSCTESTS_FILTER").unwrap_or_default();
    let mut files = Vec::new();
    collect(&dump.join("tsc"), &mut files);
    collect(&dump.join("tsbuild"), &mut files);
    collect(&dump.join("tscWatch"), &mut files);
    collect(&dump.join("tsbuildWatch"), &mut files);
    files.sort();
    if files.is_empty() {
        assert!(
            std::env::var_os(REQUIRE_DUMP).is_none(),
            "tsctests: {REQUIRE_DUMP} is set and there are no scenarios under {} (run tools/oracle/tsctests/dump.sh)",
            dump.display()
        );
        eprintln!(
            "tsctests: no scenarios under {} (run tools/oracle/tsctests/dump.sh)",
            dump.display()
        );
        return;
    }
    let scenarios: Vec<(PathBuf, Scenario)> = files
        .into_iter()
        .map(|f| {
            let s = load_scenario(&f);
            (f, s)
        })
        .filter(|(_, s)| s.baseline.contains(&filter))
        .collect();
    let results_dir = root.join("target/tsctests-results");
    let _ = std::fs::remove_dir_all(&results_dir);
    std::fs::create_dir_all(results_dir.join("actual")).unwrap();
    let results: Mutex<Vec<(String, &'static str)>> = Mutex::new(Vec::new());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let jobs = std::env::var("TSCTESTS_JOBS").ok().and_then(|j| j.parse().ok()).unwrap_or(8);
    let exe = std::env::current_exe().unwrap();
    // Each scenario runs in a process of its own: thread arenas are never freed, so the 772 scenarios in one process
    // run out of the compressed-pointer address range, and an abort or stack overflow ends only its own scenario.
    std::thread::scope(|scope| {
        for _ in 0..jobs {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((file, test)) = scenarios.get(i) else { break };
                    let actual_path = results_dir.join("actual").join(i.to_string());
                    let output = std::process::Command::new(&exe)
                        .args([
                            "tsctests::tsctests",
                            "--exact",
                            "--nocapture",
                            "--test-threads",
                            "1",
                        ])
                        .env(CHILD_SCENARIO, file)
                        .env(CHILD_ACTUAL, &actual_path)
                        .output()
                        .unwrap();
                    let reference = tsrs_core::utf8::read_to_string(
                        root.join("ts-ref/tsc/testdata/baselines/reference").join(&test.baseline),
                    )
                    .ok();
                    let class = if output.status.success() {
                        let actual = std::fs::read_to_string(&actual_path).unwrap();
                        if reference.as_deref() == Some(actual.as_str()) {
                            "pass"
                        } else {
                            let local = results_dir.join("local").join(&test.baseline);
                            std::fs::create_dir_all(local.parent().unwrap()).unwrap();
                            std::fs::write(local, actual).unwrap();
                            "fail"
                        }
                    } else {
                        let local =
                            results_dir.join("local").join(format!("{}.crash", test.baseline));
                        std::fs::create_dir_all(local.parent().unwrap()).unwrap();
                        std::fs::write(
                            local,
                            format!(
                                "{}\n{}",
                                output.status,
                                String::from_utf8_lossy(&output.stderr)
                            ),
                        )
                        .unwrap();
                        "crash"
                    };
                    results.lock().unwrap().push((test.baseline.clone(), class));
                }
            });
        }
    });
    let _ = std::fs::remove_dir_all(results_dir.join("actual"));
    let mut results = results.into_inner().unwrap();
    results.sort();
    let mut summary = String::new();
    for class in ["pass", "fail", "crash"] {
        let names: Vec<&str> =
            results.iter().filter(|r| r.1 == class).map(|r| r.0.as_str()).collect();
        std::fs::write(results_dir.join(format!("{class}.txt")), names.join("\n") + "\n").unwrap();
        for suite in ["tsc/", "tsbuild/", "tscWatch/", "tsbuildWatch/"] {
            let total = results.iter().filter(|r| r.0.starts_with(suite)).count();
            let n = names.iter().filter(|n| n.starts_with(suite)).count();
            writeln!(summary, "{suite:14}{class:6} {n:4} / {total}").unwrap();
        }
    }
    eprintln!("tsctests:\n{summary}results in {}", results_dir.display());

    let known: Vec<(String, String)> =
        known_failures(&root).into_iter().filter(|(name, _)| name.contains(&filter)).collect();
    let mut problems = Vec::new();
    let mut last_reason = "";
    for (name, reason) in &known {
        match results.iter().find(|r| &r.0 == name).map(|r| r.1) {
            Some("fail") => {
                if last_reason != reason {
                    eprintln!("tsctests: known differences: {reason}");
                    last_reason = reason;
                }
                eprintln!("  {name}");
            }
            Some("pass") => {
                problems.push(format!("{name} passes; remove it from known-failures.txt"));
            }
            Some(class) => {
                problems.push(format!("{name}: {class}, listed as a known failure ({reason})"));
            }
            None => problems.push(format!("{name} is in known-failures.txt but not in the dump")),
        }
    }
    for (name, class) in &results {
        if *class != "pass" && !known.iter().any(|(k, _)| k == name) {
            problems.push(format!("{name}: unexpected {class} (target/tsctests-results/local)"));
        }
    }
    assert!(problems.is_empty(), "tsctests:\n{}", problems.join("\n"));
}

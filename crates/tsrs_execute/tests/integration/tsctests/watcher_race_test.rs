// watcher_race_test.go: the tests that drive one watcher from one thread. Two more are ported elsewhere
// (`watch_test::watch_cycle_stops_with_cancelled_context`, `cancellation_test::build_watch_skips_reconciliation_after_cancellation`). The
// other six (TestWatcherConcurrentDoCycle, TestWatcherDoCycleWithConcurrentStateReads,
// TestWatcherConcurrentFileChangesAndDoCycle, TestWatcherRapidConfigChanges, TestWatcherConcurrentDoCycleNoChanges,
// TestWatcherAlternatingModifyAndDoCycle) call `DoCycle` on one watcher from several goroutines to find data races
// under `go test -race`; `do_cycle` takes `&mut self`, so Rust rejects such a test at compile time.

use tsrs_fswatch::EventKind;
use tsrs_vfs::FS;

use super::execute_command_with_context;
use super::watch_shallow_test::{Watch, command_line, new_sys};

const PROJECT: &str = "/home/src/workspaces/project";
const UPDATE: EventKind = EventKind::UPDATE;

fn watch<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    files: &[(&str, &str)],
    args: &[&str],
) -> Watch<'db> {
    let sys = new_sys(PROJECT, files);
    Watch { watcher: command_line(db, &sys, args).1.expect("a watcher"), sys }
}

// watcher_race_test.go:357
#[test]
fn build_watch_stops_when_context_is_cancelled() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let sys = new_sys(
        PROJECT,
        &[
            (
                "/home/src/workspaces/project/tsconfig.json",
                r#"{"compilerOptions":{"composite":true},"files":["index.ts"]}"#,
            ),
            ("/home/src/workspaces/project/index.ts", "export const x = 1;"),
        ],
    );
    let (ctx, cancel) = tsrs_compiler::Context::default().with_cancel();
    cancel.call();
    let mut baseline = String::new();
    let watcher = execute_command_with_context(
        db,
        &ctx,
        &sys,
        &mut baseline,
        &["--build".to_string(), "--watch".to_string()],
    );
    assert_eq!(baseline.lines().last(), Some("ExitStatus:: Cancelled"), "{baseline}");
    assert!(watcher.is_none());
}

// watcher_race_test.go:375
#[test]
fn watcher_starts_from_existing_build_info() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let sys = new_sys(
        PROJECT,
        &[
            ("/home/src/workspaces/project/index.ts", "export const x: number = 1;"),
            (
                "/home/src/workspaces/project/tsconfig.json",
                r#"{"compilerOptions":{"composite":true},"files":["index.ts"]}"#,
            ),
        ],
    );
    let (status, _) = command_line(db, &sys, &["-p", "tsconfig.json", "--pretty", "false"]);
    assert_eq!(status, "ExitStatus:: Success");
    assert!(
        sys.fs_from_file_map().file_exists("/home/src/workspaces/project/tsconfig.tsbuildinfo")
    );
    sys.clear_output();
    let (status, watcher) = command_line(db, &sys, &["--watch", "--noEmit", "--pretty", "false"]);
    assert_eq!(status, "ExitStatus:: Success");
    assert!(watcher.is_some());
}

// watcher_race_test.go:400
#[test]
fn watcher_rebuilds_when_jsx_import_source_pragma_changes() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let mut w = watch(
        db,
        &[
            (
                "/home/src/workspaces/project/index.tsx",
                "/** @jsxImportSource foo */\nexport const x = <div />;",
            ),
            (
                "/home/src/workspaces/project/tsconfig.json",
                r#"{
				"compilerOptions":{"jsx":"react-jsx","module":"esnext","moduleResolution":"bundler","noEmit":true},
				"files":["index.tsx"]
			}"#,
            ),
        ],
        &["--watch", "--pretty", "false"],
    );
    w.sys.clear_output();
    w.write(
        "/home/src/workspaces/project/index.tsx",
        "/** @jsxImportSource bar */\nexport const x = <div />;",
    );
    w.send(&[(UPDATE, "/home/src/workspaces/project/index.tsx")]);
    let out = w.output();
    assert!(out.contains("bar/jsx-runtime"), "expected updated JSX runtime diagnostic, got: {out}");
    assert!(
        !out.contains("foo/jsx-runtime"),
        "expected stale JSX runtime diagnostic to be gone, got: {out}"
    );
}

// watcher_race_test.go:439. Body-only edits take the fast path; an edit that changes a file's imports builds the
// program again.
#[test]
fn watcher_update_program_fast_path() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let mut w = watch(
        db,
        &[
            ("/home/src/workspaces/project/a.ts", "export const a: number = 1;"),
            (
                "/home/src/workspaces/project/b.ts",
                r#"import { a } from "./a"; export const b = a;"#,
            ),
            ("/home/src/workspaces/project/c.ts", "export const c: number = 10;"),
            ("/home/src/workspaces/project/tsconfig.json", "{}"),
        ],
        &["--watch"],
    );
    let edit_and_cycle = |w: &mut Watch, path: &str, content: &str| {
        w.sys.clear_output();
        w.write(path, content);
        w.send(&[(UPDATE, path)]);
        w.output()
    };

    let (fast, full) = (w.fast_path_builds(), w.full_builds());
    let out =
        edit_and_cycle(&mut w, "/home/src/workspaces/project/a.ts", "export const a: number = 2;");
    assert!(out.contains("Found 0 errors"), "expected 0 errors after body edit, got: {out}");
    assert_eq!(w.fast_path_builds(), fast + 1, "body-only edit should take the fast path");
    assert_eq!(w.full_builds(), full, "body-only edit should not trigger a full rebuild");

    let (fast, full) = (w.fast_path_builds(), w.full_builds());
    let out = edit_and_cycle(
        &mut w,
        "/home/src/workspaces/project/a.ts",
        r#"export const a: number = "not a number";"#,
    );
    assert!(!out.contains("Found 0 errors"), "expected errors after type error, got: {out}");
    assert_eq!(
        w.fast_path_builds(),
        fast + 1,
        "type error via body edit should still take the fast path"
    );
    assert_eq!(w.full_builds(), full, "type error via body edit should not trigger a full rebuild");

    let out =
        edit_and_cycle(&mut w, "/home/src/workspaces/project/a.ts", "export const a: number = 3;");
    assert!(out.contains("Found 0 errors"), "expected 0 errors after fix, got: {out}");

    let (fast, full) = (w.fast_path_builds(), w.full_builds());
    let out = edit_and_cycle(
        &mut w,
        "/home/src/workspaces/project/b.ts",
        r#"import { c } from "./c"; export const b = c;"#,
    );
    assert!(out.contains("Found 0 errors"), "expected 0 errors after import change, got: {out}");
    assert_eq!(
        w.full_builds(),
        full + 1,
        "changing the imported module should build the program again"
    );
    assert_eq!(
        w.fast_path_builds(),
        fast,
        "changing the imported module should not take the fast path"
    );

    let (fast, full) = (w.fast_path_builds(), w.full_builds());
    let out = edit_and_cycle(
        &mut w,
        "/home/src/workspaces/project/b.ts",
        r#"import { c } from "./c"; export const b = c + 1;"#,
    );
    assert!(out.contains("Found 0 errors"), "expected 0 errors after body edit, got: {out}");
    assert_eq!(
        w.fast_path_builds(),
        fast + 1,
        "body edit after an import change should take the fast path"
    );
    assert_eq!(
        w.full_builds(),
        full,
        "body edit after an import change should not trigger a full rebuild"
    );
}

const UNRESOLVED_DEPENDENCY: [(&str, &str); 2] = [
    (
        "/home/src/workspaces/project/index.ts",
        r#"import { dep } from "./dep"; export const x = dep;"#,
    ),
    (
        "/home/src/workspaces/project/tsconfig.json",
        r#"{
				"compilerOptions":{"noLib":true,"moduleResolution":"bundler","module":"esnext","outDir":"out"},
				"files":["index.ts"]
			}"#,
    ),
];

// watcher_race_test.go:512. An overflow builds the program again instead of taking the single-file fast path, so it
// finds a dependency created while events were dropped.
#[test]
fn watcher_overflow_forces_full_rebuild() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let mut w = watch(db, &UNRESOLVED_DEPENDENCY, &["--watch", "--pretty", "false"]);
    assert!(
        !w.exists("/home/src/workspaces/project/out/dep.js"),
        "dep.js should not exist while ./dep is unresolved"
    );
    w.write("/home/src/workspaces/project/dep.ts", "export const dep: number = 1;");
    let full = w.full_builds();
    w.sys.mock_watch_backend.get().unwrap().send_overflow();
    w.watcher.do_cycle(&tsrs_compiler::Context::default());
    assert_eq!(
        w.full_builds(),
        full + 1,
        "overflow must force a full rebuild, not the single-file fast path"
    );
    assert!(
        w.exists("/home/src/workspaces/project/out/dep.js"),
        "overflow rebuild should rediscover the created dependency and emit dep.js"
    );
}

// watcher_race_test.go:556. A source edit and a new file that a failed resolution looked for, in one cycle, build the
// program again.
#[test]
fn watcher_non_source_dependency_forces_full_rebuild() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let mut w = watch(db, &UNRESOLVED_DEPENDENCY, &["--watch", "--pretty", "false"]);
    assert!(
        !w.exists("/home/src/workspaces/project/out/dep.js"),
        "dep.js should not exist while ./dep is unresolved"
    );
    w.write(
        "/home/src/workspaces/project/index.ts",
        r#"import { dep } from "./dep"; export const x = dep + 0;"#,
    );
    w.write("/home/src/workspaces/project/dep.ts", "export const dep: number = 1;");
    let full = w.full_builds();
    w.send(&[
        (UPDATE, "/home/src/workspaces/project/index.ts"),
        (UPDATE, "/home/src/workspaces/project/dep.ts"),
    ]);
    assert_eq!(
        w.full_builds(),
        full + 1,
        "a changed non-source dependency must force a full rebuild, not the fast path"
    );
    assert!(
        w.exists("/home/src/workspaces/project/out/dep.js"),
        "full rebuild should resolve the created dependency and emit dep.js"
    );
}

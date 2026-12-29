// tsrs-only watch behavior, in scenarios whose every edit must give the outputs and diagnostics of a fresh build.
//
// `-b --watch` keeps each task's incremental program between cycles, and reparses only the changed file when one file
// of a program changed (buildtask.rs `old_watch_state`, `single_changed_file`). Each of its scenarios has an edit that
// one of the conditions of `single_changed_file` must turn into a full build. Content mappers keep transforming in
// later cycles. `--watch` ignores the events of its own outputs. The signature job, which the harness otherwise skips,
// spares the first edit of a file the recheck of its importers in both modes.

use std::sync::atomic::Ordering;

use rustc_hash::FxHashMap;
use tsrs_contentmappertest::{VERBATIM_MAPPER, package_json};
use tsrs_fswatch::{Event, EventKind};

use super::mockwatch::FileChange;
use super::{
    LATE_EVENT_WRITE, Scenario, ScenarioEdit, ScenarioFile, ScenarioOp, apply_ops, execute_command,
    execute_command_with_context, new_test_sys, run_scenario,
};

const LIB_FILE: &str = "/home/src/tslibs/TS/Lib/lib.esnext.full.d.ts";
pub(super) const LIB: &str = "/// <reference no-default-lib=\"true\"/>\ninterface Boolean {}\ninterface Function {}\ninterface CallableFunction {}\ninterface NewableFunction {}\ninterface IArguments {}\ninterface Number {}\ninterface Object {}\ninterface RegExp {}\ninterface String {}\ninterface Array<T> { length: number; [n: number]: T; }\ninterface ReadonlyArray<T> {}\n";
const ROOT: &str = "/home/src/workspaces/solution";
// --runExternalCode runs the content mappers (the in-process test mappers, under test).
const BUILD_APP: &[&str] = &["--b", "app", "-w", "--runExternalCode"];
const CORE_CONFIG: &str = r#"{ "compilerOptions": { "composite": true, "target": "esnext" } }"#;
const APP_CONFIG: &str = r#"{ "compilerOptions": { "composite": true, "target": "esnext" }, "references": [{ "path": "../core" }] }"#;

// The mapper's runtime extension is part of the program's incremental output contract. A second invocation after
// changing its manifest default or project override must discard stale build info and rewrite imports in both
// JavaScript and declarations, in the same four combinations as the Go test.
#[test]
fn content_mapper_output_extension_edit_reemits_imports() {
    let manifest = |extension: &str| {
        format!(
            r#"{{ "name": "mapper", "version": "1.0.0", "typescript": {{ "contentMapper": {{ "exec": ["verbatim-mapper"], "outputExtensions": {{ ".vue": "{extension}" }} }} }} }}"#
        )
    };
    let config = |override_extension: Option<&str>| {
        let override_field = override_extension.map_or_default(|extension| {
            format!(r#", "outputExtensions": {{ ".vue": "{extension}" }}"#)
        });
        format!(
            r#"{{
                "compilerOptions": {{ "composite": true, "module": "preserve", "rewriteRelativeImportExtensions": true, "outDir": "dist" }},
                "contentMappers": [{{ "package": "mapper", "extensions": [".vue"]{override_field} }}]
            }}"#
        )
    };
    for (mode, args) in [
        ("incremental", &["-p", "app", "--runExternalCode"][..]),
        ("build", &["--b", "app", "--runExternalCode"][..]),
    ] {
        for override_extension in [false, true] {
            let initial_config = config(override_extension.then_some(".js"));
            let edit = if override_extension {
                write("app/tsconfig.json", &config(Some(".jsx")))
            } else {
                write("app/node_modules/mapper/package.json", &manifest(".jsx"))
            };
            let baseline = run(
                &format!("content-mapper-output-extension-edit-{mode}-{override_extension}"),
                args,
                &[
                    ("app/tsconfig.json", &initial_config),
                    ("app/node_modules/mapper/package.json", &manifest(".js")),
                    ("app/app.vue", "export const app = 1;\n"),
                    ("app/main.ts", "export { app } from \"./app.vue\";\n"),
                ],
                vec![("mapper output extension changed", vec![edit])],
            );
            assert!(
                baseline.contains("\"./app.js\""),
                "{mode}/{override_extension}: initial output extension is used\n{baseline}"
            );
            assert!(
                baseline.contains("\"./app.jsx\""),
                "{mode}/{override_extension}: edited output extension is used\n{baseline}"
            );
        }
    }
}

// contentmapper_watch_test.go:151. Adding an `include` filter to a mapper with an output extension mapping makes the
// non-literal import an error and drops the runtime mapping from the rewrite helper; removing it restores both. The
// harness has only the esnext lib, hence the target.
#[test]
fn content_mapper_include_incremental_emit() {
    const CONFIG: &str = r#"{
					"compilerOptions": {
						"composite": true, "module": "preserve", "target": "esnext",
						"rewriteRelativeImportExtensions": true, "outDir": "dist"
					},
					"files": ["main.ts", "globals.d.ts"],
					"contentMappers": [{
						"package": "mapper", "extensions": [".vue"],
						"outputExtensions": {".vue": ".js"}
					}]
				}"#;
    for (mode, args) in [
        ("incremental", &["-p", "app", "--pretty", "false", "--runExternalCode"][..]),
        ("build", &["--build", "app", "--pretty", "false", "--runExternalCode"][..]),
    ] {
        for include in [r#"["**/*.vue"]"#, "[]"] {
            let name = format!("{mode}/{include}");
            let filtered = CONFIG.replacen(
                r#""extensions":"#,
                &format!(r#""include": {include}, "extensions":"#),
                1,
            );
            let baseline = run(
                &format!("content-mapper-include-incremental-emit-{mode}-{}", include.len()),
                args,
                &[
                    ("app/tsconfig.json", CONFIG),
                    (
                        "app/main.ts",
                        "export function dynamic(path: string) { return import(path); }",
                    ),
                    ("app/globals.d.ts", "interface Promise<T> {} declare const Promise: any;"),
                    (
                        "app/node_modules/mapper/package.json",
                        r#"{ "name": "mapper", "version": "1.0.0", "typescript": { "contentMapper": { "exec": ["verbatim-mapper"] } } }"#,
                    ),
                ],
                vec![
                    ("mapper include added", vec![write("app/tsconfig.json", &filtered)]),
                    ("mapper include removed", vec![write("app/tsconfig.json", CONFIG)]),
                ],
            );
            let runs: Vec<&str> = baseline
                .split(
                    "
Edit [",
                )
                .collect();
            assert_eq!(
                runs.len(),
                3,
                "{name}
{baseline}"
            );
            for (index, run, runtime_mapping) in
                [(0, runs[0], true), (1, runs[1], false), (2, runs[2], true)]
            {
                let main_js = format!("//// [{ROOT}/app/dist/main.js]");
                let text = run.split(&main_js).nth(1).map_or("", |rest| {
                    rest.split(
                        "
//// [",
                    )
                    .next()
                    .unwrap_or_default()
                });
                assert_eq!(
                    text.contains(r#"".vue": ".js""#),
                    runtime_mapping,
                    "{name} run {index}
{run}"
                );
                if runtime_mapping {
                    assert!(
                        run.contains("ExitStatus:: Success"),
                        "{name} run {index}
{run}"
                    );
                } else {
                    assert!(
                        run.contains("TS18133"),
                        "{name} run {index}
{run}"
                    );
                    assert!(
                        run.contains("ExitStatus:: DiagnosticsPresent_OutputsGenerated"),
                        "{name} run {index}
{run}"
                    );
                }
            }
        }
    }
}

// contentmapper_watch_test.go:295. Replacing the mapper package in the configuration closes its process and spawns the
// new one; removing the mapper closes that one; adding it back spawns another; cancelling the command closes the last.
#[test]
fn content_mapper_watch_lifecycle() {
    const PROJECT: &str = "/home/src/workspaces/project";
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let config_file_name = format!("{PROJECT}/tsconfig.json");
    let config = |mapper: Option<&str>| match mapper {
        Some(mapper) => format!(
            r#"{{
                "compilerOptions": {{ "composite": true }},
                "contentMappers": [{{ "package": "{mapper}", "extensions": [".vue"] }}]
            }}"#
        ),
        None => r#"{ "compilerOptions": { "composite": true } }"#.to_string(),
    };
    for args in
        [&["--watch", "--runExternalCode"][..], &["--build", "--watch", "--runExternalCode"][..]]
    {
        let test = Scenario {
            baseline: String::new(),
            args: args.iter().map(std::string::ToString::to_string).collect(),
            cwd: PROJECT.to_string(),
            env: FxHashMap::default(),
            output_is_tty: None,
            ignore_case: false,
            windows_style_root: String::new(),
            files: vec![
                file(&config_file_name, &config(Some("mapper-a"))),
                file(&format!("{PROJECT}/app.vue"), "export const app = 1;"),
                file(
                    &format!("{PROJECT}/node_modules/mapper-a/package.json"),
                    &package_json(VERBATIM_MAPPER),
                ),
                file(
                    &format!("{PROJECT}/node_modules/mapper-b/package.json"),
                    &package_json(VERBATIM_MAPPER).replacen(
                        r#""version": "1.0.0""#,
                        r#""version": "2.0.0""#,
                        1,
                    ),
                ),
                file(LIB_FILE, LIB),
            ],
            default_libs: vec![LIB_FILE.to_string()],
            edits: Vec::new(),
            signature_job: false,
        };
        let sys = &new_test_sys(&test);
        let mut baseline = String::new();
        let (ctx, cancel) = tsrs_compiler::Context::default().with_cancel();
        let mut watcher = execute_command_with_context(db, &ctx, sys, &mut baseline, &test.args)
            .expect("a watcher");
        let counts = || {
            (
                sys.content_mapper_spawns.load(Ordering::SeqCst),
                sys.content_mapper_closes.load(Ordering::SeqCst),
            )
        };
        assert_eq!(counts(), (1, 0), "{args:?}\n{baseline}");
        let mut edit_config = |content: &str| {
            let op = ScenarioOp {
                op: "write".to_string(),
                path: config_file_name.clone(),
                content: content.to_string(),
                target: String::new(),
            };
            apply_ops(sys, &[op]);
            sys.mock_watch_backend.get().unwrap().send_changed_paths(&[FileChange {
                path: config_file_name.clone(),
                deleted: false,
            }]);
            watcher.do_cycle(&ctx);
        };

        edit_config(&config(Some("mapper-b")));
        assert_eq!(counts(), (2, 1), "{args:?}: mapper-b replaces mapper-a");

        edit_config(&config(None));
        assert_eq!(counts(), (2, 2), "{args:?}: the mapper is removed");

        edit_config(&config(Some("mapper-a")));
        assert_eq!(counts(), (3, 2), "{args:?}: mapper-a is added back");

        // The host closes itself with the command's context, on another thread; Go waits for that close.
        cancel.call();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while counts().1 < 3 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(counts(), (3, 3), "{args:?}: cancelling the command closes the last mapper");
    }
}

// contentmapper_watch_test.go:570. A new file with a mapper's extension spelled in capitals rebuilds the program, on
// both a case-sensitive and a case-insensitive file system.
#[test]
fn content_mapper_watch_new_uppercase_extension() {
    const ROOT: &str = "/home/src/workspaces/project/";
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for ignore_case in [false, true] {
        let args: Vec<String> =
            ["--watch", "--runExternalCode"].iter().map(std::string::ToString::to_string).collect();
        let test = Scenario {
            baseline: String::new(),
            args: args.clone(),
            cwd: ROOT.trim_end_matches('/').to_string(),
            env: FxHashMap::default(),
            output_is_tty: None,
            ignore_case,
            windows_style_root: String::new(),
            files: vec![
                file(
                    &format!("{ROOT}tsconfig.json"),
                    r#"{
                        "compilerOptions":{"listFiles":true},
                        "contentMappers":[{"package":"mapper","extensions":[".BOX"]}]
                    }"#,
                ),
                file(&format!("{ROOT}first.ts"), "export const first = 1;"),
                file(
                    &format!("{ROOT}node_modules/mapper/package.json"),
                    &package_json(VERBATIM_MAPPER),
                ),
                file(LIB_FILE, LIB),
            ],
            default_libs: vec![LIB_FILE.to_string()],
            edits: Vec::new(),
            signature_job: false,
        };
        let sys = &new_test_sys(&test);
        let mut baseline = String::new();
        let mut watcher = execute_command(db, sys, &mut baseline, &args).expect("a watcher");
        assert!(!sys.get_output(false).contains("error TS"), "{}", sys.get_output(false));

        let path = format!("{ROOT}new.BOX");
        apply_ops(
            sys,
            &[ScenarioOp {
                op: "write".to_string(),
                path: path.clone(),
                content: "export const added = 2;".to_string(),
                target: String::new(),
            }],
        );
        sys.clear_output();
        let full_builds = |watcher: &dyn tsrs_execute::tsc::Watcher| {
            watcher.as_single_project().unwrap().full_builds()
        };
        let builds = full_builds(&*watcher);
        sys.mock_watch_backend.get().unwrap().send_events(&[Event::new(EventKind::UPDATE, &path)]);
        watcher.do_cycle(&tsrs_compiler::Context::default());
        assert_eq!(full_builds(&*watcher), builds + 1, "ignoreCase={ignore_case}");
        // The root-file set must refresh even if compiling the newly discovered file reports an error.
        assert!(sys.get_output(false).contains(&path), "{}", sys.get_output(false));
    }
}

#[test]
fn one_file_edits_build_what_a_fresh_build_does() {
    let main = |rest: &str| format!("import {{ f }} from \"../core/a\";\n{rest}");
    let other = |rest: &str| format!("import {{ x }} from \"./main\";\n{rest}");
    let baseline = run(
        "one-file-edits",
        BUILD_APP,
        &[
            ("core/tsconfig.json", CORE_CONFIG),
            ("core/a.ts", "export function f() { return 1; }\n"),
            ("app/tsconfig.json", APP_CONFIG),
            ("app/main.ts", &main("export const x = f();\n")),
            ("app/other.ts", &other("export const y: number = x;\n")),
        ],
        vec![
            ("comment", vec![write("app/main.ts", &main("export const x = f();\n// comment\n"))]),
            ("shape change", vec![write("app/main.ts", &main("export const x = String(f());\n"))]),
            ("fix", vec![write("app/other.ts", &other("export const y: string = x;\n"))]),
            ("syntax error", vec![write("app/main.ts", &main("export const x = ;\n"))]),
            ("syntax fixed", vec![write("app/main.ts", &main("export const x = f();\n"))]),
            (
                "upstream shape change",
                vec![write("core/a.ts", "export function f() { return 's'; }\n")],
            ),
            (
                "edit after the upstream build",
                vec![write("app/main.ts", &main("export const x: number = f();\n"))],
            ),
            // The upstream file is not a file of the app program, which has its declaration output instead.
            (
                "upstream and app edit",
                vec![
                    write("core/a.ts", "export function f() { return 1; }\n"),
                    write("app/main.ts", &main("export const x: number = f();\n// again\n")),
                ],
            ),
            (
                "two files",
                vec![
                    write("app/main.ts", &main("export const x = 's';\n")),
                    write("app/other.ts", &other("export const y: number = x;\n// other\n")),
                ],
            ),
            (
                "new file",
                vec![write(
                    "app/added.ts",
                    "import { y } from \"./other\";\nexport const z: boolean = y;\n",
                )],
            ),
            ("delete", vec![delete("app/added.ts")]),
        ],
    );
    assert!(baseline.contains("TS2322"), "the scenario reports type errors\n{baseline}");
}

// The app lists its files: a new file that resolves an import is not an input of the task, but its event comes in
// the same cycle as the edit of a program file.
#[test]
fn a_path_module_resolution_could_find_builds_the_program_again() {
    // An outDir keeps the declaration output of a deleted file from resolving its imports.
    let config = r#"{ "compilerOptions": { "composite": true, "target": "esnext", "outDir": "out" }, "files": ["main.ts", "other.ts"] }"#;
    let main = |rest: &str| format!("import {{ g }} from \"./gen\";\n{rest}");
    let baseline = run(
        "resolution",
        BUILD_APP,
        &[
            ("app/tsconfig.json", config),
            ("app/main.ts", &main("export const x: number = g;\n")),
            ("app/other.ts", "export const y = 1;\n"),
            ("app/node_modules/pkg/package.json", r#"{ "name": "pkg", "types": "index.d.ts" }"#),
            ("app/node_modules/pkg/index.d.ts", "export declare const p: number;\n"),
            ("app/node_modules/pkg/other.d.ts", "export declare const p: string;\n"),
        ],
        vec![
            ("comment", vec![write("app/other.ts", "export const y = 1;\n// comment\n")]),
            (
                "new module and edit",
                vec![
                    write("app/gen.ts", "export const g = 's';\n"),
                    write("app/other.ts", "export const y = 2;\n"),
                ],
            ),
            (
                "import a package",
                vec![write(
                    "app/other.ts",
                    "import { p } from \"pkg\";\nexport const y: number = p;\n",
                )],
            ),
            (
                "package.json and edit",
                vec![
                    write(
                        "app/node_modules/pkg/package.json",
                        r#"{ "name": "pkg", "types": "other.d.ts" }"#,
                    ),
                    write("app/main.ts", &main("export const x: number = g;\n// comment\n")),
                ],
            ),
            ("delete an imported file", vec![delete("app/gen.ts")]),
            ("delete a root file", vec![delete("app/other.ts")]),
        ],
    );
    assert!(baseline.contains("TS2322"), "the scenario reports type errors\n{baseline}");
}

// The upstream's changed file has an extension module resolution does not look for, and is not a file of the app
// program, whose declaration file of the upstream changes in the same cycle. Its declaration output, next to it, is not
// an input of the next cycles.
#[test]
fn an_upstream_build_builds_the_program_again() {
    let core_config = r#"{ "compilerOptions": { "composite": true, "target": "esnext" }, "contentMappers": [{ "package": "mapper", "extensions": [".vue"] }] }"#;
    let baseline = run(
        "upstream",
        BUILD_APP,
        &[
            ("core/tsconfig.json", core_config),
            (
                "core/node_modules/mapper/package.json",
                r#"{ "name": "mapper", "version": "1.0.0", "typescript": { "contentMapper": { "exec": ["verbatim-mapper"] } } }"#,
            ),
            ("core/v.vue", "export const v = 1;\n"),
            ("core/a.ts", "import { v } from \"./v.vue\";\nexport function f() { return v; }\n"),
            ("app/tsconfig.json", APP_CONFIG),
            ("app/main.ts", "import { f } from \"../core/a\";\nexport const x: number = f();\n"),
        ],
        vec![
            (
                "comment",
                vec![write(
                    "app/main.ts",
                    "import { f } from \"../core/a\";\nexport const x: number = f();\n// comment\n",
                )],
            ),
            (
                "upstream shape change and edit",
                vec![
                    write("core/v.vue", "export const v = 's';\n"),
                    write(
                        "app/main.ts",
                        "import { f } from \"../core/a\";\nexport const x: number = f();\n// again\n",
                    ),
                ],
            ),
            // The task's config is parsed again with the new file; the mapper keeps transforming.
            ("new upstream file", vec![write("core/b.ts", "export const b = 1;\n")]),
            ("mapped file edit", vec![write("core/v.vue", "export const v = 2;\n")]),
        ],
    );
    assert!(baseline.contains("TS2322"), "the scenario reports type errors\n{baseline}");
}

// Every task reads a file through one cache, so the time it was read at says only that some task has that version.
// Here a file of both projects is saved while a cycle runs: the full build of `a` reads the new version, `b` does not
// build, and the file's event comes with the next edit. That event still changes `b`.
#[test]
fn a_file_another_project_read_again_still_changes_this_one() {
    let config =
        r#"{ "compilerOptions": { "incremental": true, "target": "esnext", "noEmit": true } }"#;
    let a_main =
        |rest: &str| format!("import {{ v }} from \"../shared/f\";\nexport const y = v;\n{rest}");
    let baseline = run(
        "shared-file",
        &["--b", "a", "b", "-w"],
        &[
            ("shared/f.ts", "export const v: number = 1;\n"),
            ("a/tsconfig.json", config),
            ("a/main.ts", &a_main("")),
            ("b/tsconfig.json", config),
            ("b/main.ts", "import { v } from \"../shared/f\";\nexport const x: number = v;\n"),
        ],
        vec![
            (
                "new file in a, f saved late",
                vec![
                    write("a/added.ts", "export const z = 1;\n"),
                    write_late_event("shared/f.ts", "export const v: string = 's';\n"),
                ],
            ),
            ("edit in a", vec![write("a/main.ts", &a_main("// comment\n"))]),
        ],
    );
    assert!(baseline.contains("TS2322"), "b reports the change of f\n{baseline}");
}

// `--watch` reparses a content-mapped file in every full build. The snapshot of a full build keeps the diagnostics of
// an unchanged file from the one before, which refer to the previous build's version of the file; that version stays
// as long as they do (watcher.rs `live_files`), and a later cycle reports them.
#[test]
fn kept_diagnostics_of_a_content_mapped_file_outlive_a_full_build() {
    let config = r#"{ "compilerOptions": { "composite": true, "target": "esnext" }, "contentMappers": [{ "package": "mapper", "extensions": [".vue"] }] }"#;
    let main = |rest: &str| format!("import {{ v }} from \"./v.vue\";\n{rest}");
    let baseline = run(
        "content-mapped-diagnostics",
        &["-w", "-p", "app", "--runExternalCode"],
        &[
            ("app/tsconfig.json", config),
            (
                "app/node_modules/mapper/package.json",
                r#"{ "name": "mapper", "version": "1.0.0", "typescript": { "contentMapper": { "exec": ["verbatim-mapper"] } } }"#,
            ),
            ("app/v.vue", "export const v: number = 's';\n"),
            ("app/main.ts", &main("export const x = v;\n")),
        ],
        vec![
            ("new file", vec![write("app/b.ts", "export const b = 1;\n")]),
            ("comment", vec![write("app/main.ts", &main("export const x = v;\n// comment\n"))]),
            ("another new file", vec![write("app/c.ts", "export const c = 1;\n")]),
            ("comment again", vec![write("app/main.ts", &main("export const x = v;\n// again\n"))]),
        ],
    );
    assert!(baseline.contains("TS2322"), "the scenario reports the error of v.vue\n{baseline}");
}

// The events of the files a build wrote (outputs next to their sources, the build info) come after its report; they
// start no cycle, and the next edit is built as usual. Go drops them as files the build emitted
// (watcher.go `filterRelevantChanges`). An event of a directory the build saw starts a cycle (Go's too), and the
// scenario runner sends one for each parent of a changed file, so this test sends the events itself.
#[test]
fn the_watch_ignores_its_own_outputs() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let config = r#"{ "compilerOptions": { "composite": true, "target": "esnext" } }"#;
    let main = |rest: &str| format!("import {{ v }} from \"./v\";\n{rest}");
    let args: Vec<String> =
        ["-w", "-p", "app"].iter().map(std::string::ToString::to_string).collect();
    let test = Scenario {
        baseline: String::new(),
        args: args.clone(),
        cwd: ROOT.to_string(),
        env: FxHashMap::default(),
        output_is_tty: None,
        ignore_case: false,
        windows_style_root: String::new(),
        files: vec![
            file(&format!("{ROOT}/app/tsconfig.json"), config),
            file(&format!("{ROOT}/app/v.ts"), "export const v = 1;\n"),
            file(&format!("{ROOT}/app/main.ts"), &main("export const x: number = v;\n")),
            file(LIB_FILE, LIB),
        ],
        default_libs: vec![LIB_FILE.to_string()],
        edits: Vec::new(),
        signature_job: false,
    };
    let sys = &new_test_sys(&test);
    let mut baseline = String::new();
    let mut watcher = execute_command(db, sys, &mut baseline, &args).expect("a watcher");
    let mut cycle = |ops: &[ScenarioOp]| {
        apply_ops(sys, ops);
        sys.clear_output();
        let events: Vec<Event> =
            ops.iter().map(|op| Event::new(EventKind::UPDATE, op.path.as_str())).collect();
        sys.mock_watch_backend.get().unwrap().send_events(&events);
        watcher.do_cycle(&tsrs_compiler::Context::default());
        sys.get_output(false)
    };

    let output = cycle(&[write("app/v.ts", "export const v = 's';\n")]);
    assert!(output.contains("File change detected") && output.contains("TS2322"), "{output}");
    let output = cycle(&[
        touch("app/v.js"),
        touch("app/v.d.ts"),
        touch("app/main.js"),
        touch("app/tsconfig.tsbuildinfo"),
    ]);
    assert!(!output.contains("File change detected"), "the outputs start no cycle\n{output}");
    let output = cycle(&[write("app/v.ts", "export const v = 2;\n")]);
    assert!(
        output.contains("File change detected") && output.contains("Found 0 errors"),
        "{output}"
    );
}

// A file with JSX (`react-jsx`) or under `importHelpers` has synthetic imports, of the JSX runtime and the helpers
// module; an edit that keeps them reuses the program (`can_keep_synthetic_imports`), one that changes the runtime
// (a pragma) builds it again.
#[test]
fn edits_of_files_with_synthetic_imports_build_what_a_fresh_build_does() {
    let config = r#"{ "compilerOptions": { "composite": true, "target": "esnext", "module": "commonjs", "jsx": "react-jsx", "importHelpers": true, "experimentalDecorators": true } }"#;
    let runtime = "export declare function jsx(type: any, props: { id?: number }): void;\nexport declare function jsxs(type: any, props: any): void;\ndeclare global { namespace JSX { interface IntrinsicElements { div: { id?: number }; } } }\n";
    let view = |rest: &str| format!("export const e = <div id={{1}} />;\n{rest}");
    let decorated = |rest: &str| format!("declare function d(target: any): void;\n{rest}");
    for args in [BUILD_APP, &["-w", "-p", "app", "--runExternalCode"]] {
        let baseline = run(
            "synthetic-imports",
            args,
            &[
                ("app/tsconfig.json", config),
                ("app/view.tsx", &view("")),
                ("app/dec.ts", &decorated("export class A {}\n")),
                (
                    "app/node_modules/react/package.json",
                    r#"{ "name": "react", "types": "index.d.ts" }"#,
                ),
                ("app/node_modules/react/index.d.ts", "export {};\n"),
                ("app/node_modules/react/jsx-runtime.d.ts", runtime),
            ],
            vec![
                ("comment", vec![write("app/view.tsx", &view("// comment\n"))]),
                ("type error", vec![write("app/view.tsx", "export const e = <div id=\"s\" />;\n")]),
                ("fix", vec![write("app/view.tsx", &view("// fixed\n"))]),
                (
                    "missing runtime",
                    vec![write(
                        "app/view.tsx",
                        &format!("/** @jsxImportSource preact */\n{}", view("")),
                    )],
                ),
                ("runtime back", vec![write("app/view.tsx", &view("// back\n"))]),
                (
                    "helper without tslib",
                    vec![write("app/dec.ts", &decorated("@d\nexport class A {}\n"))],
                ),
                (
                    "helper again",
                    vec![write("app/dec.ts", &decorated("@d\nexport class A {}\n// again\n"))],
                ),
                // `-b --watch` does not see a new module of no task's inputs alone (nor without this change).
                (
                    "tslib and edit",
                    vec![
                        write(
                            "app/node_modules/tslib/package.json",
                            r#"{ "name": "tslib", "types": "tslib.d.ts" }"#,
                        ),
                        write(
                            "app/node_modules/tslib/tslib.d.ts",
                            "export declare function __decorate(decorators: any, target: any, key?: any, desc?: any): any;\n",
                        ),
                        write("app/dec.ts", &decorated("@d\nexport class A {}\n// tslib\n")),
                    ],
                ),
                (
                    "helper with tslib",
                    vec![write("app/dec.ts", &decorated("@d\nexport class A {}\n// again\n"))],
                ),
            ],
        );
        for code in ["TS2322", "TS2875", "TS2354"] {
            assert!(baseline.contains(code), "{args:?}: the scenario reports {code}\n{baseline}");
        }
    }
}

// The initial build of a project without declaration emit stores each file's version as a stand-in for its declaration
// signature, so the first edit of a file counts as a change of its declarations and rechecks the files importing it.
// The signature job (watcher.rs and orchestrator.rs `start_signature_job`) computes the real signatures after each
// cycle, in both modes; after it, a comment edit rechecks the edited file only.
#[test]
fn a_first_edit_after_the_signature_job_rechecks_only_the_edited_file() {
    let config = r#"{ "compilerOptions": { "incremental": true, "target": "esnext" } }"#;
    let files = [
        ("app/tsconfig.json", config),
        ("app/a.ts", "export function f() { return 1; }\n"),
        ("app/b.ts", "import { f } from \"./a\";\nexport const g = f();\n"),
        ("app/c.ts", "import { g } from \"./b\";\nexport const h: number = g;\n"),
        ("app/d.ts", "import { h } from \"./c\";\nexport const k = h;\n"),
        ("app/e.ts", "import { k } from \"./d\";\nexport const m: number = k;\n"),
    ];
    for (mode, args) in [("watch", &["-w", "-p", "app"][..]), ("build", &["--b", "app", "-w"][..])]
    {
        for signature_job in [true, false] {
            let name = format!("signature-job-{mode}-{signature_job}");
            let edits = vec![
                (
                    "comment",
                    vec![write("app/a.ts", "export function f() { return 1; }\n// comment\n")],
                ),
                // The cycle stores stand-in signatures for the files two imports or more away (d.ts and e.ts).
                ("shape change", vec![write("app/a.ts", "export function f() { return 's'; }\n")]),
                (
                    "comment after a cycle",
                    vec![write(
                        "app/d.ts",
                        "import { h } from \"./c\";\nexport const k = h;\n// comment\n",
                    )],
                ),
            ];
            let baseline = run_with(&name, args, &files, edits, signature_job);
            for (index, caption, edited, importer) in
                [(0, "comment", "a.ts", "b.ts"), (2, "comment after a cycle", "d.ts", "e.ts")]
            {
                let start = baseline.find(&format!("\nEdit [{index}]:: {caption}\n")).unwrap();
                let edit = &baseline[start
                    ..baseline[start + 1..]
                        .find("\nEdit [")
                        .map_or(baseline.len(), |end| start + 1 + end)];
                let checked =
                    |file: &str| edit.contains(&format!("*refresh*    {ROOT}/app/{file}\n"));
                assert!(checked(edited), "{name}: the edited file is checked\n{edit}");
                assert_eq!(
                    checked(importer),
                    !signature_job,
                    "{name}: the importer is checked only without the job\n{edit}"
                );
            }
        }
    }
}

// Runs `tsc <args>` on `files` (paths under ROOT), asserts that no edit differs from a fresh build, and returns the
// baseline. An edit that only touches files starts no cycle: its output is empty, unlike a fresh build's.
fn run(
    name: &str,
    args: &[&str],
    files: &[(&str, &str)],
    edits: Vec<(&str, Vec<ScenarioOp>)>,
) -> String {
    run_with(name, args, files, edits, false)
}

// `run`, with the watch's signature job after each cycle when `signature_job` is set.
fn run_with(
    name: &str,
    args: &[&str],
    files: &[(&str, &str)],
    edits: Vec<(&str, Vec<ScenarioOp>)>,
    signature_job: bool,
) -> String {
    let mut files: Vec<ScenarioFile> =
        files.iter().map(|(path, content)| file(&format!("{ROOT}/{path}"), content)).collect();
    files.push(file(LIB_FILE, LIB));
    let mut all_ops: Vec<ScenarioOp> = Vec::new();
    let edits = edits
        .into_iter()
        .map(|(caption, ops)| {
            // A fresh build has the files the edits wrote; a touch changes no content (and its file may be an output).
            all_ops.extend(ops.iter().filter(|op| op.op != "touch").map(clone_op));
            let expected_diff = if ops.iter().all(|op| op.op == "touch") {
                NO_CYCLE
            } else if ops.iter().any(|op| op.op == LATE_EVENT_WRITE) {
                LATE_EVENT
            } else {
                ""
            };
            ScenarioEdit {
                caption: caption.to_string(),
                args: None,
                expected_diff: expected_diff.to_string(),
                ops,
                fresh_ops: all_ops.iter().map(clone_op).collect(),
            }
        })
        .collect();
    let test = Scenario {
        baseline: format!("watch_test/{name}"),
        args: args.iter().map(std::string::ToString::to_string).collect(),
        cwd: ROOT.to_string(),
        env: FxHashMap::default(),
        output_is_tty: None,
        ignore_case: false,
        windows_style_root: String::new(),
        files,
        default_libs: vec![LIB_FILE.to_string()],
        edits,
        signature_job,
    };
    let baseline = run_scenario(&test);
    let diffs = baseline.matches("\nDiff:: ").count();
    let expected = baseline.matches(&format!("\nDiff:: {NO_CYCLE}\n")).count()
        + baseline.matches(&format!("\nDiff:: {LATE_EVENT}\n")).count();
    assert_eq!(diffs, expected, "{name}: an edit differs from a fresh build\n{baseline}");
    baseline
}

const NO_CYCLE: &str = "No cycle runs";
const LATE_EVENT: &str = "A file's event comes with the next edit";

fn file(path: &str, content: &str) -> ScenarioFile {
    ScenarioFile { path: path.to_string(), content: content.to_string(), symlink: String::new() }
}

fn write_late_event(path: &str, content: &str) -> ScenarioOp {
    ScenarioOp {
        op: LATE_EVENT_WRITE.to_string(),
        path: format!("{ROOT}/{path}"),
        content: content.to_string(),
        target: String::new(),
    }
}

fn write(path: &str, content: &str) -> ScenarioOp {
    ScenarioOp {
        op: "write".to_string(),
        path: format!("{ROOT}/{path}"),
        content: content.to_string(),
        target: String::new(),
    }
}

fn delete(path: &str) -> ScenarioOp {
    ScenarioOp {
        op: "delete".to_string(),
        path: format!("{ROOT}/{path}"),
        content: String::new(),
        target: String::new(),
    }
}

fn touch(path: &str) -> ScenarioOp {
    ScenarioOp {
        op: "touch".to_string(),
        path: format!("{ROOT}/{path}"),
        content: String::new(),
        target: String::new(),
    }
}

fn clone_op(op: &ScenarioOp) -> ScenarioOp {
    ScenarioOp {
        op: op.op.clone(),
        path: op.path.clone(),
        content: op.content.clone(),
        target: op.target.clone(),
    }
}

// watcher_race_test.go TestWatchCycleStopsWithCancelledContext: a cycle with a cancelled context builds nothing and
// writes nothing, and the next cycle builds the change.
#[test]
fn watch_cycle_stops_with_cancelled_context() {
    const PROJECT: &str = "/home/src/workspaces/project";
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for build in [false, true] {
        let args: Vec<String> = if build { &["--build", "--watch"][..] } else { &["--watch"][..] }
            .iter()
            .map(std::string::ToString::to_string)
            .collect();
        let test = Scenario {
            baseline: String::new(),
            args: args.clone(),
            cwd: PROJECT.to_string(),
            env: FxHashMap::default(),
            output_is_tty: None,
            ignore_case: false,
            windows_style_root: String::new(),
            files: vec![
                file(
                    &format!("{PROJECT}/tsconfig.json"),
                    r#"{"compilerOptions":{"composite":true,"outDir":"out"}}"#,
                ),
                file(&format!("{PROJECT}/a.ts"), "export const a = 1;"),
                file(LIB_FILE, LIB),
            ],
            default_libs: vec![LIB_FILE.to_string()],
            edits: Vec::new(),
            signature_job: false,
        };
        let sys = &new_test_sys(&test);
        let mut baseline = String::new();
        let mut watcher = execute_command(db, sys, &mut baseline, &args).expect("a watcher");
        let out = format!("{PROJECT}/out/a.js");
        let output = tsrs_vfs::FS::read_file(&*tsrs_execute::tsc::System::fs(sys.as_ref()), &out)
            .expect("the first build emits");
        apply_ops(
            sys,
            &[ScenarioOp {
                op: "write".to_string(),
                path: format!("{PROJECT}/a.ts"),
                content: "export const a = 2;".to_string(),
                target: String::new(),
            }],
        );
        sys.mock_watch_backend
            .get()
            .unwrap()
            .send_changed_paths(&[FileChange { path: format!("{PROJECT}/a.ts"), deleted: false }]);
        sys.clear_output();
        let (ctx, cancel) = tsrs_compiler::Context::default().with_cancel();
        cancel.call();
        watcher.do_cycle(&ctx);
        let after =
            tsrs_vfs::FS::read_file(&*tsrs_execute::tsc::System::fs(sys.as_ref()), &out).unwrap();
        assert_eq!(after, output, "build={build}");
        assert_eq!(sys.get_output(false), "", "build={build}");

        watcher.do_cycle(&tsrs_compiler::Context::default());
        let after =
            tsrs_vfs::FS::read_file(&*tsrs_execute::tsc::System::fs(sys.as_ref()), &out).unwrap();
        assert!(after.contains("a = 2"), "build={build}: {after}");
    }
}

// A build writes a declaration output again in the same tick as the last write of it (the clock stands still, as on a
// file system that stores whole seconds), so the file keeps its modification time. The downstream project reads the
// new declarations, as Go, which parses every file again each cycle, does. `core` reports an error, so it builds
// whatever the file times.
#[test]
fn a_declaration_output_rewritten_at_the_same_time_is_read_again() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let core = |x: &str| format!("export const x: {x};\nmissing;\n");
    let test = Scenario {
        baseline: String::new(),
        args: Vec::new(),
        cwd: ROOT.to_string(),
        env: FxHashMap::default(),
        output_is_tty: None,
        ignore_case: false,
        windows_style_root: String::new(),
        files: vec![
            file(&format!("{ROOT}/core/tsconfig.json"), CORE_CONFIG),
            file(&format!("{ROOT}/core/a.ts"), &core("number = 1")),
            file(&format!("{ROOT}/app/tsconfig.json"), APP_CONFIG),
            file(
                &format!("{ROOT}/app/main.ts"),
                "import { x } from \"../core/a\";\nexport const y: string = x;\n",
            ),
            file(LIB_FILE, LIB),
        ],
        default_libs: vec![LIB_FILE.to_string()],
        edits: Vec::new(),
        signature_job: false,
    };
    let sys = &new_test_sys(&test);
    sys.clock.freeze();
    let args: Vec<String> = ["--b", "app", "-w"].iter().map(ToString::to_string).collect();
    let mut baseline = String::new();
    let mut watcher = execute_command(db, sys, &mut baseline, &args).expect("a watcher");
    let output = sys.get_output(false);
    assert!(output.contains("TS2304") && output.contains("TS2322"), "{output}");
    let dts = format!("{ROOT}/core/a.d.ts");
    let fs = tsrs_execute::tsc::System::fs(sys.as_ref());
    let written = fs.stat(&dts).and_then(|info| info.mod_time()).expect("core emits");

    let path = format!("{ROOT}/core/a.ts");
    apply_ops(
        sys,
        &[ScenarioOp {
            op: "write".to_string(),
            path: path.clone(),
            content: core("string = \"1\""),
            target: String::new(),
        }],
    );
    sys.clear_output();
    sys.mock_watch_backend.get().unwrap().send_events(&[Event::new(EventKind::UPDATE, &path)]);
    watcher.do_cycle(&tsrs_compiler::Context::default());
    assert!(fs.read_file(&dts).unwrap().contains("x: string"), "{}", sys.get_output(false));
    assert_eq!(fs.stat(&dts).and_then(|info| info.mod_time()), Some(written));
    let output = sys.get_output(false);
    assert!(output.contains("TS2304") && !output.contains("TS2322"), "{output}");
    assert!(output.contains("Found 1 error. Watching for file changes."), "{output}");
}

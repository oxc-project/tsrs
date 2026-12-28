// watch_shallow_test.go: the tests that drive a `--watch` event by event (`SendEvents`, then `DoCycle`) rather than
// through the scenario runner, which also sends an event for each parent directory of a changed file. All 17 of the
// file's tests, then tsrs's own from `watch_same_timestamp_edit` on.

use rustc_hash::FxHashMap;
use tsrs_core::CompilerOptions;
use tsrs_core::arena::Region;
use tsrs_execute::tsc::{self, System};
use tsrs_fswatch::{Event, EventKind};
use tsrs_vfs::FS;

use super::sys::TestSys;
use super::watch_test::LIB;
use super::{Scenario, ScenarioFile, execute_command, new_test_sys};

pub(super) struct Watch<'db> {
    pub(super) sys: &'static TestSys,
    pub(super) watcher: Box<dyn tsc::Watcher<'db> + 'db>,
}

// Go `newTestSys(&tscInput{cwd, files}, false)`; it writes every default library, of which these tests need the one
// for the default target.
pub(super) fn new_sys(cwd: &str, files: &[(&str, &str)]) -> &'static TestSys {
    let lib = format!(
        "/home/src/tslibs/TS/Lib/{}",
        tsrs_tsoptions::get_default_lib_file_name(&CompilerOptions::default())
    );
    let mut scenario_files: Vec<ScenarioFile> = files
        .iter()
        .map(|(path, content)| ScenarioFile {
            path: (*path).to_string(),
            content: (*content).to_string(),
            symlink: String::new(),
        })
        .collect();
    scenario_files.push(ScenarioFile {
        path: lib.clone(),
        content: LIB.to_string(),
        symlink: String::new(),
    });
    new_test_sys(&Scenario {
        baseline: String::new(),
        args: Vec::new(),
        cwd: cwd.to_string(),
        env: FxHashMap::default(),
        output_is_tty: None,
        ignore_case: false,
        windows_style_root: String::new(),
        files: scenario_files,
        default_libs: vec![lib],
        edits: Vec::new(),
        signature_job: false,
    })
}

// Go `execute.CommandLine(ctx, sys, args, sys)`: the exit status line and the watcher, if any.
pub(super) fn command_line<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    sys: &'static TestSys,
    args: &[&str],
) -> (String, Option<Box<dyn tsc::Watcher<'db> + 'db>>) {
    let mut baseline = String::new();
    let args: Vec<String> = args.iter().map(std::string::ToString::to_string).collect();
    let watcher = execute_command(db, sys, &mut baseline, &args);
    let status = baseline.lines().last().unwrap_or_default().to_string();
    (status, watcher)
}

impl<'db> Watch<'db> {
    pub(super) fn start(db: tsrs_compiler::ProgramDb<'db>, sys: &'static TestSys) -> Watch<'db> {
        Watch { sys, watcher: command_line(db, sys, &["--watch"]).1.expect("a watcher") }
    }

    pub(super) fn new(
        db: tsrs_compiler::ProgramDb<'db>,
        cwd: &str,
        files: &[(&str, &str)],
    ) -> Watch<'db> {
        Watch::start(db, new_sys(cwd, files))
    }

    // Go's `result.Watcher.(*execute.Watcher)`.
    fn concrete(&self) -> &tsrs_execute::watcher::Watcher<'db> {
        self.watcher.as_single_project().expect("the --watch watcher")
    }

    pub(super) fn full_builds(&self) -> usize {
        self.concrete().full_builds()
    }

    pub(super) fn fast_path_builds(&self) -> usize {
        self.concrete().fast_path_builds()
    }

    fn builds(&self) -> usize {
        self.concrete().full_builds() + self.concrete().fast_path_builds()
    }

    pub(super) fn send(&mut self, events: &[(EventKind, &str)]) {
        let events: Vec<Event> =
            events.iter().map(|(kind, path)| Event::new(*kind, *path)).collect();
        self.sys.mock_watch_backend.get().unwrap().send_events(&events);
        self.watcher.do_cycle(&tsrs_compiler::Context::default());
    }

    pub(super) fn write(&self, path: &str, content: &str) {
        self.sys.fs_from_file_map().write_file(path, content).unwrap();
    }

    fn remove(&self, path: &str) {
        self.sys.fs_from_file_map().remove(path).unwrap();
    }

    pub(super) fn exists(&self, path: &str) -> bool {
        self.sys.fs_from_file_map().file_exists(path)
    }

    pub(super) fn read(&self, path: &str) -> String {
        self.sys.fs_from_file_map().read_file(path).unwrap_or_else(|| panic!("{path} exists"))
    }

    fn mod_time(&self, path: &str) -> Option<std::time::SystemTime> {
        System::fs(self.sys).stat(path)?.mod_time()
    }

    pub(super) fn output(&self) -> String {
        self.sys.get_output(false)
    }

    // Asserts that the events start no build and no compilation.
    fn expect_ignored(&mut self, events: &[(EventKind, &str)], what: &str) {
        let builds = self.builds();
        self.sys.clear_output();
        self.send(events);
        assert_eq!(self.builds(), builds, "unexpected rebuild for {what}");
        assert!(
            !self.output().contains("File change detected"),
            "unexpected compilation for {what}\n{}",
            self.output()
        );
    }
}

const UPDATE: EventKind = EventKind::UPDATE;
const DELETE: EventKind = EventKind::DELETE;

// watch_shallow_test.go:15
#[test]
fn watch_wildcard_filters_files() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for allow_js in [false, true] {
        let config = format!(
            r#"{{"compilerOptions":{{"allowJs":{allow_js},"declaration":true,"sourceMap":true,"outDir":"out","noLib":true}},"include":["**/*"]}}"#
        );
        let mut w = Watch::new(
            db,
            "/app",
            &[("/app/tsconfig.json", &config), ("/app/index.ts", "export const x = 1;")],
        );
        for name in ["index.js", "index.d.ts", "index.js.map"] {
            assert!(w.exists(&format!("/app/out/{name}")), "allowJs={allow_js}: {name}");
        }
        for path in
            ["/app/build.log", "/app/out/index.js", "/app/out/index.d.ts", "/app/out/index.js.map"]
        {
            w.write(path, "unrelated");
            w.expect_ignored(&[(UPDATE, path)], &format!("allowJs={allow_js}: {path} (update)"));
            w.remove(path);
            w.expect_ignored(&[(DELETE, path)], &format!("allowJs={allow_js}: {path} (delete)"));
        }
        if !allow_js {
            w.write("/app/unrelated.js", "const unrelated = 1;");
            w.expect_ignored(&[(UPDATE, "/app/unrelated.js")], "/app/unrelated.js (update)");
        }

        let extension = if allow_js { ".js" } else { ".ts" };
        let path = format!("/app/new{extension}");
        w.write(&path, "export const added = 2;");
        w.send(&[(UPDATE, path.as_str())]);
        assert!(w.read("/app/out/new.js").contains("added = 2"), "allowJs={allow_js}");

        w.write("/app/index.ts", "export const x = 3;");
        w.send(&[(UPDATE, "/app/index.ts")]);
        assert!(w.read("/app/out/index.js").contains("x = 3"), "allowJs={allow_js}");
    }
}

// watch_shallow_test.go:74
#[test]
fn watch_wildcard_directory_events() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let mut w = Watch::new(
        db,
        "/app",
        &[
            (
                "/app/tsconfig.json",
                r#"{"compilerOptions":{"outDir":"out","noLib":true,"listFiles":true},"include":["**/*"]}"#,
            ),
            ("/app/index.ts", "export const x = 1;"),
        ],
    );

    // Deliver only the directory event, as when a populated directory is moved into the project.
    w.write("/app/generated.log/added.ts", "export const added = 2;");
    w.send(&[(UPDATE, "/app/generated.log")]);
    assert!(w.read("/app/out/generated.log/added.js").contains("added = 2"));
    assert!(w.output().contains("/app/generated.log/added.ts"), "{}", w.output());

    w.remove("/app/generated.log/added.ts");
    w.remove("/app/generated.log");
    let builds = w.full_builds();
    w.sys.clear_output();
    w.send(&[(DELETE, "/app/generated.log")]);
    assert_eq!(w.full_builds(), builds + 1);
    assert!(
        !w.output().contains("/app/generated.log/added.ts"),
        "the removed directory's source must no longer belong to the program\n{}",
        w.output()
    );
}

// watch_shallow_test.go:104
#[test]
fn watch_wildcard_filters_same_directory_outputs() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let mut w = Watch::new(
        db,
        "/app",
        &[
            (
                "/app/tsconfig.json",
                r#"{"compilerOptions":{"allowJs":true,"declaration":true},"include":["**/*"]}"#,
            ),
            ("/app/index.ts", "export const value = 1;"),
        ],
    );
    for path in ["/app/index.js", "/app/index.d.ts"] {
        assert!(w.exists(path), "{path}");
        for kind in [UPDATE, DELETE] {
            if kind == DELETE {
                w.remove(path);
            }
            w.expect_ignored(&[(kind, path)], &format!("{path} ({kind})"));
        }
    }
}

// watch_shallow_test.go:135
#[test]
fn watch_wildcard_unwritten_declaration_is_input() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let mut w = Watch::new(
        db,
        "/app",
        &[
            (
                "/app/tsconfig.json",
                r#"{
                "compilerOptions":{"declaration":true,"declarationDir":"types","rootDir":"src","noEmitOnError":true,"listFiles":true},
                "include":["src","types"],"exclude":[]
            }"#,
            ),
            ("/app/src/a.ts", r#"export const value: number = "error";"#),
            ("/app/types/keep.txt", ""),
        ],
    );
    assert!(w.output().contains("TS2322"), "{}", w.output());
    assert!(!w.exists("/app/types/a.d.ts"));

    w.write("/app/types/a.d.ts", "declare const suppliedExternally: true;");
    w.sys.clear_output();
    let builds = w.full_builds();
    w.send(&[(UPDATE, "/app/types/a.d.ts")]);
    assert_eq!(
        w.full_builds(),
        builds + 1,
        "an unwritten potential output must be accepted as a new input"
    );
    assert!(w.output().contains("/app/types/a.d.ts"), "{}", w.output());
}

// watch_shallow_test.go:162
#[test]
fn watch_wildcard_tracks_first_fast_path_outputs() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let mut w = Watch::new(
        db,
        "/app",
        &[
            (
                "/app/tsconfig.json",
                r#"{"compilerOptions":{"allowJs":true,"declaration":true,"noEmitOnError":true},"include":["**/*"]}"#,
            ),
            ("/app/index.ts", r#"export const value: number = "error";"#),
        ],
    );
    assert!(w.output().contains("TS2322"), "{}", w.output());
    assert!(!w.exists("/app/index.js"));
    assert!(!w.exists("/app/index.d.ts"));

    w.write("/app/index.ts", "export const value: number = 2;");
    w.send(&[(UPDATE, "/app/index.ts")]);
    assert_eq!(w.concrete().fast_path_builds(), 1);
    assert!(w.read("/app/index.js").contains("value = 2"));
    assert!(w.read("/app/index.d.ts").contains("value: number"));
    for path in ["/app/index.js", "/app/index.d.ts"] {
        w.expect_ignored(&[(UPDATE, path)], path);
    }
}

// watch_shallow_test.go:193
#[test]
fn watch_wildcard_retires_removed_source_outputs() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let mut w = Watch::new(
        db,
        "/app",
        &[
            (
                "/app/tsconfig.json",
                r#"{"compilerOptions":{"composite":true,"emitDeclarationOnly":true,"listFiles":true},"include":["**/*"]}"#,
            ),
            ("/app/a.ts", "export const a = 1;"),
            ("/app/b.ts", "export const b = 2;"),
        ],
    );
    assert!(w.exists("/app/a.d.ts"));
    let b_mod_time = w.mod_time("/app/b.d.ts");

    w.remove("/app/a.ts");
    w.remove("/app/a.d.ts");
    w.sys.clear_output();
    w.send(&[(DELETE, "/app/a.ts"), (DELETE, "/app/a.d.ts")]);
    assert!(!w.output().contains("/app/a.ts"), "{}", w.output());
    assert_eq!(
        w.mod_time("/app/b.d.ts"),
        b_mod_time,
        "unchanged declarations must not be rewritten"
    );

    w.expect_ignored(
        &[(UPDATE, "/app/b.d.ts")],
        "a skipped but still active output must remain ignored",
    );

    w.write("/app/a.d.ts", "declare const suppliedExternally: true;");
    w.sys.clear_output();
    let builds = w.full_builds();
    w.send(&[(UPDATE, "/app/a.d.ts")]);
    assert_eq!(
        w.full_builds(),
        builds + 1,
        "an old output must become discoverable after its source is removed"
    );
    assert!(w.output().contains("/app/a.d.ts"), "{}", w.output());
}

// watch_shallow_test.go:235
#[test]
fn watch_wildcard_retires_reconfigured_outputs() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for (name, options) in [
        ("moved declaration directory", r#""declarationDir":"next""#),
        ("disabled emission", r#""declarationDir":"types","noEmit":true"#),
    ] {
        let config = |options: &str| {
            format!(
                r#"{{"compilerOptions":{{"declaration":true,"emitDeclarationOnly":true,"rootDir":"src","listFiles":true,{options}}},"include":["src","types"],"exclude":[]}}"#
            )
        };
        let mut w = Watch::new(
            db,
            "/app",
            &[
                ("/app/tsconfig.json", &config(r#""declarationDir":"types""#)),
                ("/app/src/a.ts", "export const a = 1;"),
            ],
        );
        assert!(w.exists("/app/types/a.d.ts"), "{name}");

        w.remove("/app/types/a.d.ts");
        w.write("/app/tsconfig.json", &config(options));
        w.send(&[(UPDATE, "/app/tsconfig.json")]);

        w.write("/app/types/a.d.ts", "declare const suppliedExternally: true;");
        w.sys.clear_output();
        let builds = w.full_builds();
        w.send(&[(UPDATE, "/app/types/a.d.ts")]);
        assert_eq!(
            w.full_builds(),
            builds + 1,
            "{name}: a retired output must become discoverable after reconfiguration"
        );
        assert!(w.output().contains("/app/types/a.d.ts"), "{name}\n{}", w.output());
    }
}

// watch_shallow_test.go:276
#[test]
fn watch_replaced_directory_mixed_update() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let mut w = Watch::new(
        db,
        "/app",
        &[
            ("/app/tsconfig.json", r#"{"compilerOptions":{"outDir":"out"},"include":["**/*"]}"#),
            ("/app/main.ts", r#"import { value } from "./lib/value"; export const main = value;"#),
            ("/app/lib/value.ts", "export const value = 1;"),
        ],
    );
    let mod_time = w.mod_time("/app/lib/value.ts").unwrap();
    w.remove("/app/lib/value.ts");
    w.remove("/app/lib");
    w.write("/app/lib/value.ts", "export const value = 2;");
    System::fs(w.sys).chtimes("/app/lib/value.ts", mod_time, mod_time).unwrap();
    w.write(
        "/app/main.ts",
        r#"import { value } from "./lib/value"; export const updated = value;"#,
    );
    let builds = w.full_builds();
    w.send(&[(UPDATE, "/app/lib"), (UPDATE, "/app/main.ts")]);
    assert!(
        w.read("/app/out/lib/value.js").contains("value = 2"),
        "replacing a directory with preserved timestamps must invalidate its cached sources"
    );
    assert_eq!(w.full_builds(), builds + 1);
}

// watch_shallow_test.go:305
#[test]
fn watch_directory_replaced_by_file() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for directory in ["lib", "lib.ts"] {
        for (roots, roots_config) in
            [("wildcard", r#""include":["**/*"]"#), ("explicit", r#""files":["main.ts"]"#)]
        {
            for mixed in [false, true] {
                let name = format!("{directory}/{roots}/mixed={mixed}");
                let source = format!("/app/{directory}/nested/value.ts");
                let main = format!(
                    r#"import {{ value }} from "./{directory}/nested/value"; export const main = value;"#
                );
                let config = format!(
                    r#"{{"compilerOptions":{{"outDir":"out","listFiles":true}},{roots_config}}}"#
                );
                let package_json = format!("/app/{directory}/nested/package.json");
                let mut w = Watch::new(
                    db,
                    "/app",
                    &[
                        ("/app/tsconfig.json", &config),
                        ("/app/main.ts", &main),
                        (source.as_str(), "export const value = 1;"),
                        (package_json.as_str(), r#"{"type":"commonjs"}"#),
                    ],
                );
                assert!(w.output().contains(&source), "{name}\n{}", w.output());
                assert!(w.output().contains("Found 0 errors"), "{name}\n{}", w.output());

                w.remove(&source);
                w.remove(&package_json);
                w.remove(&format!("/app/{directory}/nested"));
                w.remove(&format!("/app/{directory}"));
                w.write(&format!("/app/{directory}"), "export const replacement = 2;");
                let directory_path = format!("/app/{directory}");
                let mut events = vec![(UPDATE, directory_path.as_str())];
                if mixed {
                    w.write("/app/main.ts", &format!("{main}\nexport const updated = true;"));
                    events.push((UPDATE, "/app/main.ts"));
                }
                w.sys.clear_output();
                w.send(&events);
                assert!(
                    w.output().contains("TS2307"),
                    "{name}: replacing an imported directory with a file must invalidate module resolution\n{}",
                    w.output()
                );
                assert!(
                    !w.output().contains(&source),
                    "{name}: the removed directory's source must no longer belong to the program\n{}",
                    w.output()
                );
                if directory == "lib.ts" && roots == "wildcard" {
                    assert!(
                        w.output().contains("/app/lib.ts\n"),
                        "{name}: the replacement source file must be discovered\n{}",
                        w.output()
                    );
                }
            }
        }
    }
}

// watch_shallow_test.go:361
#[test]
fn watch_excluded_build_directory_events() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for exclude in ["build", "build/**", "build/**/*"] {
        let config = format!(
            r#"{{
                "compilerOptions":{{"incremental":true,"outDir":"out","tsBuildInfoFile":"./build/tsconfig.tsbuildinfo"}},
                "include":["**/*"],"exclude":["{exclude}","out"]
            }}"#
        );
        let mut w = Watch::new(
            db,
            "/app",
            &[("/app/tsconfig.json", &config), ("/app/main.ts", "export const main = 1;")],
        );
        assert!(w.exists("/app/build/tsconfig.tsbuildinfo"), "{exclude}");
        w.expect_ignored(
            &[(UPDATE, "/app/build"), (UPDATE, "/app/build/tsconfig.tsbuildinfo")],
            &format!("exclude {exclude}: the build directory"),
        );

        w.write("/app/build-other/new.ts", "export const added = 2;");
        w.send(&[(UPDATE, "/app/build-other")]);
        assert!(w.read("/app/out/build-other/new.js").contains("added = 2"), "{exclude}");
    }
}

// watch_shallow_test.go:397
#[test]
fn watch_excluded_directory_keeps_imported_dependencies() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let mut w = Watch::new(
        db,
        "/app",
        &[
            (
                "/app/tsconfig.json",
                r#"{
                "compilerOptions":{"incremental":true,"outDir":"out","tsBuildInfoFile":"./build/tsconfig.tsbuildinfo"},
                "include":["**/*"],"exclude":["build","out"]
            }"#,
            ),
            ("/app/main.ts", r#"export { value } from "./build/dependency";"#),
            ("/app/build/dependency.ts", "export const value = 1;"),
        ],
    );
    w.write("/app/build/dependency.ts", "export const value = 2;");
    w.send(&[(UPDATE, "/app/build"), (UPDATE, "/app/build/tsconfig.tsbuildinfo")]);
    assert!(w.read("/app/out/build/dependency.js").contains("value = 2"));
}

// watch_shallow_test.go:421
#[test]
fn watch_restored_declaration_output_events() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let sys = new_sys(
        "/app",
        &[
            (
                "/app/tsconfig.json",
                r#"{"compilerOptions":{"composite":true,"emitDeclarationOnly":true}}"#,
            ),
            ("/app/main.ts", "export const main = 1;"),
        ],
    );
    let (status, _) = command_line(db, sys, &[]);
    assert_eq!(status, "ExitStatus:: Success");
    let fs = System::fs(sys);
    let mod_time = fs.stat("/app/main.d.ts").and_then(|s| s.mod_time());
    assert!(sys.fs_from_file_map().file_exists("/app/tsconfig.tsbuildinfo"));
    let mut w = Watch::start(db, sys);
    assert_eq!(
        w.mod_time("/app/main.d.ts"),
        mod_time,
        "restart must skip unchanged declaration writes"
    );

    w.expect_ignored(&[(UPDATE, "/app/main.d.ts")], "the restored declaration output");
}

// watch_shallow_test.go:446
#[test]
fn watch_restored_unwritten_declaration_is_input() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let sys = new_sys(
        "/app",
        &[
            (
                "/app/tsconfig.json",
                r#"{
                "compilerOptions":{"composite":true,"noEmitOnError":true,"rootDir":"src","declarationDir":"types","listFiles":true},
                "include":["src","types"],"exclude":[]
            }"#,
            ),
            ("/app/src/a.ts", r#"export const value: number = "error";"#),
            ("/app/types/keep.txt", ""),
        ],
    );
    let (status, _) = command_line(db, sys, &[]);
    assert_eq!(status, "ExitStatus:: DiagnosticsPresent_OutputsSkipped");
    assert!(sys.fs_from_file_map().file_exists("/app/tsconfig.tsbuildinfo"));
    assert!(!sys.fs_from_file_map().file_exists("/app/types/a.d.ts"));
    let mut w = Watch::start(db, sys);

    w.write("/app/types/a.d.ts", "declare const suppliedExternally: true;");
    w.sys.clear_output();
    let builds = w.full_builds();
    w.send(&[(UPDATE, "/app/types/a.d.ts")]);
    assert_eq!(w.full_builds(), builds + 1);
    assert!(w.output().contains("/app/types/a.d.ts"), "{}", w.output());
}

// Go `shallowProjectFiles`: a project close to the file system root (a common Docker WORKDIR) that imports a file from
// a sibling directory which is not part of "include", plus a bare import whose failed lookups walk up to /node_modules.
fn shallow_project_files(compiler_options: &str) -> [(&'static str, String); 3] {
    [
        (
            "/app/tsconfig.json",
            format!(
                r#"{{"compilerOptions":{{{compiler_options}"rootDir":"..","outDir":"out","noLib":true}},"include":["*.ts"]}}"#
            ),
        ),
        (
            "/app/index.ts",
            "import { s } from \"../shared/s\";\n// @ts-ignore\nimport \"missing-package\";\nexport const x = s;"
                .to_string(),
        ),
        ("/shared/s.ts", "export const s = 1;".to_string()),
    ]
}

fn sys_of(cwd: &str, files: &[(&'static str, String)]) -> &'static TestSys {
    let files: Vec<(&str, &str)> =
        files.iter().map(|(path, content)| (*path, content.as_str())).collect();
    new_sys(cwd, &files)
}

fn is_watched(sys: &TestSys, dir: &str) -> bool {
    sys.mock_watch_backend.get().unwrap().is_watched(dir)
}

fn assert_shallow_project_watches(sys: &TestSys) {
    assert!(is_watched(sys, "/app"), "the tsconfig directory /app must be watched");
    assert!(
        is_watched(sys, "/shared"),
        "the directory of the imported program file /shared/s.ts must be watched"
    );
    // Failed lookups of "missing-package" reach /node_modules. They must not turn into a watch on /.
    assert!(!is_watched(sys, "/"), "/ must never be watched");
}

fn edit_shallow_project_files(w: &mut Watch<'_>) {
    w.write("/shared/s.ts", "export const s = 2;");
    w.send(&[(UPDATE, "/shared/s.ts")]);
    let out = w.read("/app/out/shared/s.js");
    assert!(out.contains("s = 2"), "editing /shared/s.ts must rebuild, got:\n{out}");

    w.write("/app/index.ts", r#"import { s } from "../shared/s"; export const y = s;"#);
    w.send(&[(UPDATE, "/app/index.ts")]);
    let out = w.read("/app/out/app/index.js");
    assert!(out.contains("y = "), "editing /app/index.ts must rebuild, got:\n{out}");
}

// watch_shallow_test.go:521
#[test]
fn watch_shallow_project_with_imported_file() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let mut w = Watch::start(db, sys_of("/app", &shallow_project_files("")));
    assert_shallow_project_watches(w.sys);
    edit_shallow_project_files(&mut w);
}

// watch_shallow_test.go:533
#[test]
fn build_watch_shallow_project_with_imported_file() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let sys = sys_of("/app", &shallow_project_files(r#""composite":true,"#));
    let mut w = Watch {
        sys,
        watcher: command_line(db, sys, &["--build", "--watch"]).1.expect("a watcher"),
    };
    assert_shallow_project_watches(w.sys);
    edit_shallow_project_files(&mut w);
}

// Go `shallowRootFileProjectFiles`: a project in /app whose "files" list a root file in the sibling directory /shared.
fn shallow_root_file_project_files(compiler_options: &str) -> [(&'static str, String); 3] {
    [
        (
            "/app/tsconfig.json",
            format!(
                r#"{{"compilerOptions":{{{compiler_options}"rootDir":"..","outDir":"out","noLib":true}},"files":["index.ts","../shared/root.ts"]}}"#
            ),
        ),
        ("/app/index.ts", "export const x = 1;".to_string()),
        ("/shared/root.ts", "export const r = 1;".to_string()),
    ]
}

// Go `deleteAndRecreateShallowRootFile`. While the file is missing it is not part of the program, but it is still a
// root file, so /shared must stay watched for the rebuild on recreation.
fn delete_and_recreate_shallow_root_file(w: &mut Watch<'_>) {
    assert!(
        is_watched(w.sys, "/shared"),
        "the directory of the root file /shared/root.ts must be watched"
    );

    w.remove("/shared/root.ts");
    w.send(&[(DELETE, "/shared/root.ts")]);
    assert!(
        is_watched(w.sys, "/shared"),
        "/shared must stay watched while the root file /shared/root.ts is missing"
    );
    assert!(!is_watched(w.sys, "/"), "/ must never be watched");

    w.write("/shared/root.ts", "export const r = 2;");
    w.send(&[(UPDATE, "/shared/root.ts")]);
    let out = w.read("/app/out/shared/root.js");
    assert!(out.contains("r = 2"), "recreating /shared/root.ts must rebuild, got:\n{out}");
}

// watch_shallow_test.go:576
#[test]
fn watch_shallow_project_recreated_root_file() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let mut w = Watch::start(db, sys_of("/app", &shallow_root_file_project_files("")));
    delete_and_recreate_shallow_root_file(&mut w);
}

// watch_shallow_test.go:587
#[test]
fn build_watch_shallow_project_recreated_root_file() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let sys = sys_of("/app", &shallow_root_file_project_files(r#""composite":true,"#));
    let mut w = Watch {
        sys,
        watcher: command_line(db, sys, &["--build", "--watch"]).1.expect("a watcher"),
    };
    delete_and_recreate_shallow_root_file(&mut w);
}

// tsrs's own, in the style of Go's tests above. An edit that keeps the file's modification time (a tool that preserves
// timestamps, or a file system that rounds them) still reaches the program: Go evicts the parsed file of every event of
// a file the build read and reads it again, so its error is reported, and undoing the edit clears it.
#[test]
fn watch_same_timestamp_edit() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let mut w = Watch::new(
        db,
        "/app",
        &[("/app/tsconfig.json", r#"{"files":["a.ts"]}"#), ("/app/a.ts", "let n: number = 1;")],
    );
    assert!(w.output().contains("Found 0 errors"), "{}", w.output());
    let mod_time = w.mod_time("/app/a.ts").unwrap();
    for (content, status) in [
        (r#"let n: number = "x";"#, "Found 1 error. Watching for file changes."),
        ("let n: number = 1;", "Found 0 errors. Watching for file changes."),
    ] {
        w.write("/app/a.ts", content);
        System::fs(w.sys).chtimes("/app/a.ts", mod_time, mod_time).unwrap();
        assert_eq!(w.mod_time("/app/a.ts"), Some(mod_time));
        w.sys.clear_output();
        w.send(&[(UPDATE, "/app/a.ts")]);
        let output = w.output();
        assert!(output.contains("File change detected"), "{content}\n{output}");
        assert!(output.contains(status), "{content}\n{output}");
        assert_eq!(
            output.contains("TS2322"),
            status.starts_with("Found 1 error"),
            "{content}\n{output}"
        );
    }
}

// tsrs-only: each root file that appears or goes reloads the config, with its whole list of root files. The replaced
// config lives as long as the programs that use it, not for the session. Poisoned memory is never used again, so an
// address in no region was freed.
#[test]
fn watch_frees_replaced_configs() {
    if !crate::isolated::in_child_with_env(
        "tsctests::watch_shallow_test::watch_frees_replaced_configs",
        &[("TSRS_ARENA_POISON", "1")],
    ) {
        return;
    }
    let mut w =
        Watch::new("/app", &[("/app/tsconfig.json", "{}"), ("/app/a.ts", "export const a = 1;")]);
    let config = |w: &Watch| w.concrete().config().addr();
    let program_config = |w: &Watch| w.concrete().compiler_program().command_line().addr();
    let alive = |addr: usize| Region::containing(addr).is_some();
    let add = |w: &mut Watch, path: &str| {
        let full_builds = w.full_builds();
        w.write(path, "export const x = 1;");
        w.send(&[(UPDATE, path)]);
        assert_eq!(w.full_builds(), full_builds + 1);
        assert_eq!(w.concrete().config().file_names().last().map(String::as_str), Some(path));
    };

    add(&mut w, "/app/b.ts");
    let first = config(&w);
    assert!(alive(first));

    // A new directory without sources reloads the config but keeps the root files, so the program is updated in place
    // and still uses the config of the full build.
    let fast_path_builds = w.fast_path_builds();
    w.write("/app/new/notes.txt", "");
    w.write("/app/a.ts", "export const a = 2;");
    w.send(&[(UPDATE, "/app/new"), (UPDATE, "/app/a.ts")]);
    assert_eq!(w.fast_path_builds(), fast_path_builds + 1);
    let second = config(&w);
    assert_ne!(second, first);
    assert_eq!(program_config(&w), first);
    assert!(alive(first) && alive(second));

    add(&mut w, "/app/c.ts");
    assert_eq!(program_config(&w), config(&w));
    assert!(alive(config(&w)));
    assert!(!alive(first) && !alive(second));

    // An edit of the config itself parses it again. With wildcards, the same cycle also reloads its file names, which
    // replaces the parsed config at once; with only `files`, the program uses the parsed config itself.
    let mut previous = config(&w);
    for (strict, files) in [
        (true, r#""files":["a.ts"]"#),
        (false, r#""files":["a.ts"]"#),
        (true, r#""include":["*.ts"]"#),
        (false, r#""include":["*.ts"]"#),
    ] {
        w.write(
            "/app/tsconfig.json",
            &format!(r#"{{"compilerOptions":{{"strict":{strict}}},{files}}}"#),
        );
        w.send(&[(UPDATE, "/app/tsconfig.json")]);
        assert_ne!(config(&w), previous);
        assert_eq!(program_config(&w), config(&w));
        assert!(alive(config(&w)) && !alive(previous));
        previous = config(&w);
    }
    add(&mut w, "/app/d.ts");
    assert!(!alive(previous));
}

// tsrs-only: `watch_frees_replaced_configs` for `-b --watch`, where the program of a project that is not built again
// keeps using the replaced config of a project it references.
#[test]
fn build_watch_frees_replaced_configs() {
    if !crate::isolated::in_child_with_env(
        "tsctests::watch_shallow_test::build_watch_frees_replaced_configs",
        &[("TSRS_ARENA_POISON", "1")],
    ) {
        return;
    }
    let sys = new_sys(
        "/app",
        &[
            (
                "/app/tsconfig.json",
                r#"{"compilerOptions":{"composite":true},"files":["main.ts"],"references":[{"path":"../lib"}]}"#,
            ),
            ("/app/main.ts", r#"import { a } from "../lib/a"; export const m = a;"#),
            ("/lib/tsconfig.json", r#"{"compilerOptions":{"composite":true},"include":["*.ts"]}"#),
            ("/lib/a.ts", "export const a = 1;"),
        ],
    );
    let mut w =
        Watch { sys, watcher: command_line(sys, &["--build", "--watch"]).1.expect("a watcher") };
    let project = |w: &Watch, config: &str| {
        let watcher: &dyn std::any::Any = &*w.watcher;
        let watcher: &tsrs_execute::build::orchestrator::OrchestratorWatcher =
            watcher.downcast_ref().expect("the --build --watch watcher");
        let (config, program) = watcher.project(config);
        (config.expect("a config"), program.expect("a program"))
    };
    let alive = |addr: usize| Region::containing(addr).is_some();

    let mut replaced = Vec::new();
    let mut kept_for_reference = false;
    for i in 0..6 {
        // The new file's declarations make /app build again. Removing the file changes none that are left, so /app
        // keeps its program.
        let add = i % 2 == 0;
        if add {
            w.write("/lib/x.ts", "export const x = 1;");
            w.send(&[(UPDATE, "/lib/x.ts")]);
        } else {
            w.remove("/lib/x.ts");
            w.send(&[(DELETE, "/lib/x.ts")]);
        }
        if i == 3 {
            w.write(
                "/app/main.ts",
                &format!("import {{ a }} from \"../lib/a\"; export const m = a + {i};"),
            );
            w.send(&[(UPDATE, "/app/main.ts")]);
        }
        let (lib, lib_program) = project(&w, "/lib/tsconfig.json");
        assert_eq!(lib.file_names().contains(&"/lib/x.ts".to_string()), add);
        assert_eq!(lib_program.command_line().addr(), lib.addr());
        let (_, app_program) = project(&w, "/app/tsconfig.json");
        let referenced = app_program.get_resolved_project_references()[0].expect("lib").addr();
        assert!(alive(lib.addr()));
        kept_for_reference |= referenced != lib.addr() && replaced.contains(&referenced);
        for &addr in &replaced {
            assert_eq!(alive(addr), addr == referenced, "cycle {i}");
        }
        replaced.push(lib.addr());
    }
    assert!(kept_for_reference, "the reference must have used a replaced config");

    // An edit of a config itself parses it again.
    for strict in [true, false, true] {
        let (before, before_program) = project(&w, "/lib/tsconfig.json");
        let before = before.addr();
        // The program and the resolution hosts made for it hold its compiler host.
        let host = std::sync::Arc::downgrade(before_program.host());
        let holders = host.strong_count();
        assert!(holders > 1);
        let config = format!(
            r#"{{"compilerOptions":{{"composite":true,"strict":{strict}}},"include":["*.ts"]}}"#
        );
        w.write("/lib/tsconfig.json", &config);
        w.send(&[(UPDATE, "/lib/tsconfig.json")]);
        let (lib, lib_program) = project(&w, "/lib/tsconfig.json");
        assert_ne!(lib.addr(), before);
        assert_eq!(lib_program.command_line().addr(), lib.addr());
        let (_, app_program) = project(&w, "/app/tsconfig.json");
        let referenced = app_program.get_resolved_project_references()[0].expect("lib").addr();
        assert!(alive(lib.addr()));
        assert_eq!(alive(before), before == referenced);
        // The edit replaced the build task, which frees its program.
        assert_eq!(host.strong_count(), 0, "of {holders} before the edit");
    }
}

// tsrs's own: `watch_same_timestamp_edit` for `-b --watch`. Go's build cycle reads every file again, and builds a
// project whose last build reported errors whatever the file times (buildtask.go `getUpToDateStatus`), so an edit that
// fixes the error and keeps the file's time clears it. Once the project built without errors, its outputs are newer
// than the edited file, so Go finds it up to date and does not see the next such edit, until an edit of another file
// builds the project again and reads that file too.
#[test]
fn build_watch_same_timestamp_edit() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let sys = new_sys(
        "/app",
        &[
            (
                "/app/tsconfig.json",
                r#"{"compilerOptions":{"composite":true},"files":["a.ts","b.ts"]}"#,
            ),
            ("/app/a.ts", r#"let n: number = "x";"#),
            ("/app/b.ts", "let m = 1;"),
        ],
    );
    let mut w = Watch {
        sys,
        watcher: command_line(db, sys, &["--build", "--watch"]).1.expect("a watcher"),
    };
    assert!(w.output().contains("TS2322"), "{}", w.output());
    let mod_time = w.mod_time("/app/a.ts").unwrap();
    for content in ["let n: number = 1;", r#"let n: number = "x";"#] {
        w.write("/app/a.ts", content);
        System::fs(w.sys).chtimes("/app/a.ts", mod_time, mod_time).unwrap();
        assert_eq!(w.mod_time("/app/a.ts"), Some(mod_time));
        w.sys.clear_output();
        w.send(&[(UPDATE, "/app/a.ts")]);
        let output = w.output();
        assert!(output.contains("File change detected"), "{content}\n{output}");
        assert!(
            output.contains("Found 0 errors. Watching for file changes."),
            "{content}\n{output}"
        );
        assert!(!output.contains("TS2322"), "{content}\n{output}");
    }
    w.write("/app/b.ts", "let m = 2;");
    w.sys.clear_output();
    w.send(&[(UPDATE, "/app/b.ts")]);
    let output = w.output();
    assert!(output.contains("TS2322"), "{output}");
    assert!(output.contains("Found 1 error. Watching for file changes."), "{output}");
}

// tsrs's own. A new root file no newer than the project's outputs (copied with its time kept) changes the file list
// (orchestrator.go:726) but leaves the project up to date (buildtask.go `getUpToDateStatus`), so Go builds nothing.
// Its next build, for an edit of another file, makes a new program from the new file list (buildtask.go:273) and
// reports the new file's error.
#[test]
fn build_watch_new_root_file_with_old_time() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let sys = new_sys(
        "/app",
        &[
            ("/app/tsconfig.json", r#"{"compilerOptions":{"composite":true},"include":["src"]}"#),
            ("/app/src/a.ts", "export const a = 1;"),
        ],
    );
    let mut w = Watch {
        sys,
        watcher: command_line(db, sys, &["--build", "--watch"]).1.expect("a watcher"),
    };
    assert!(w.output().contains("Found 0 errors"), "{}", w.output());
    let mod_time = w.mod_time("/app/src/a.ts").unwrap();
    w.write("/app/src/b.ts", r#"export const b: number = "x";"#);
    System::fs(w.sys).chtimes("/app/src/b.ts", mod_time, mod_time).unwrap();
    w.sys.clear_output();
    w.send(&[(UPDATE, "/app/src/b.ts")]);
    let output = w.output();
    assert!(output.contains("Found 0 errors. Watching for file changes."), "{output}");

    w.write("/app/src/a.ts", "export const a = 2;");
    w.sys.clear_output();
    w.send(&[(UPDATE, "/app/src/a.ts")]);
    let output = w.output();
    assert!(output.contains("TS2322") && output.contains("b.ts"), "{output}");
    assert!(output.contains("Found 1 error. Watching for file changes."), "{output}");
}

// tsrs's own. A package moved into a node_modules directory, with its files' times kept, has only the directory's event:
// Go finds the project up to date (orchestrator.go:735, then buildtask.go `getUpToDateStatus`) and builds nothing. Its
// next build, for an edit of the importing file, makes a new program (buildtask.go:273), which resolves the import to
// the moved package.
#[test]
fn build_watch_moved_in_package_with_old_times() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let sys = new_sys(
        "/app",
        &[
            (
                "/app/tsconfig.json",
                r#"{"compilerOptions":{"composite":true},"files":["src/a.ts"]}"#,
            ),
            ("/app/src/a.ts", r#"import { value } from "pkg"; export const n: number = value;"#),
            ("/app/node_modules/pkg/package.json", r#"{"name":"pkg","types":"index.d.ts"}"#),
            ("/app/node_modules/pkg/index.d.ts", "export declare const value: number;"),
        ],
    );
    let mut w = Watch {
        sys,
        watcher: command_line(db, sys, &["--build", "--watch"]).1.expect("a watcher"),
    };
    assert!(w.output().contains("Found 0 errors"), "{}", w.output());
    let mod_time = w.mod_time("/app/src/a.ts").unwrap();
    for (path, content) in [
        ("/app/src/node_modules/pkg/package.json", r#"{"name":"pkg","types":"index.d.ts"}"#),
        ("/app/src/node_modules/pkg/index.d.ts", "export declare const value: string;"),
    ] {
        w.write(path, content);
        System::fs(w.sys).chtimes(path, mod_time, mod_time).unwrap();
    }
    w.sys.clear_output();
    w.send(&[(UPDATE, "/app/src/node_modules")]);
    let output = w.output();
    assert!(output.contains("File change detected"), "{output}");
    assert!(output.contains("Found 0 errors. Watching for file changes."), "{output}");

    w.write(
        "/app/src/a.ts",
        r#"import { value } from "pkg"; export const n: number = value; export const k = 1;"#,
    );
    w.sys.clear_output();
    w.send(&[(UPDATE, "/app/src/a.ts")]);
    let output = w.output();
    assert!(output.contains("TS2322"), "{output}");
    assert!(output.contains("Found 1 error. Watching for file changes."), "{output}");
}

// tsrs's own. Go's directory rule (`filterRelevantChanges`) keeps the event of a new directory under a watch that the
// build did not see and the config does not exclude, even when no wildcard can match it: the cycle reports that an
// incremental compilation starts, builds the program again and finds nothing new.
#[test]
fn watch_new_unmatched_directory_starts_a_cycle() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let mut w = Watch::new(
        db,
        "/app",
        &[("/app/tsconfig.json", r#"{"files":["a.ts"]}"#), ("/app/a.ts", "export const a = 1;")],
    );
    w.write("/app/unused/notes.txt", "notes");
    let builds = w.full_builds();
    w.sys.clear_output();
    w.send(&[(UPDATE, "/app/unused")]);
    assert_eq!(w.full_builds(), builds + 1);
    let output = w.output();
    assert!(
        output.contains("File change detected. Starting incremental compilation..."),
        "{output}"
    );
    assert!(output.contains("Found 0 errors. Watching for file changes."), "{output}");
}

// tsrs-only: the `extends` cache keeps a base config that only a referenced project extends for the session, so it
// must not be freed with the program whose load parsed it. The base has an error, which each later load reads again.
#[test]
fn watch_keeps_configs_extended_by_references() {
    let mut w = Watch::new(
        "/home/src/workspaces/project",
        &[
            (
                "/home/src/workspaces/project/tsconfig.json",
                r#"{"files": ["a.ts"], "include": ["*.ts"], "references": [{"path": "./lib"}]}"#,
            ),
            ("/home/src/workspaces/project/a.ts", "export const a = 1;"),
            (
                "/home/src/workspaces/project/lib/tsconfig.json",
                r#"{"extends": "../base.json", "files": ["b.ts"]}"#,
            ),
            ("/home/src/workspaces/project/lib/b.ts", "export const b = 1;"),
            (
                "/home/src/workspaces/project/base.json",
                r#"{"compilerOptions": {"composite": true, "outDir": "./out", "target": "nope", "paths": {"x": ["./x.ts"]}}}"#,
            ),
        ],
    );
    let base = |w: &Watch| {
        let references = w.concrete().compiler_program().get_resolved_project_references();
        let lib = references[0].unwrap();
        let options = lib.compiler_options().unwrap();
        (options.out_dir.clone(), options.paths.as_ref().map(|paths| paths.len()), lib.errors.len())
    };
    let first = base(&w);
    assert_eq!(first.0, "/home/src/workspaces/project/out");
    let add_files = |w: &mut Watch, name: &str| {
        for i in 0..4 {
            let path = format!("/home/src/workspaces/project/{name}{i}.ts");
            let full_builds = w.full_builds();
            w.write(&path, "export const c = 1;");
            w.send(&[(EventKind::UPDATE, &path)]);
            assert_eq!(w.full_builds(), full_builds + 1);
            assert_eq!(base(w), first);
        }
    };
    add_files(&mut w, "c");

    // An edit of the config itself starts a new cache.
    let config = "/home/src/workspaces/project/tsconfig.json";
    let full_builds = w.full_builds();
    w.write(
        config,
        r#"{"compilerOptions": {"strict": false}, "files": ["a.ts"], "include": ["*.ts"], "references": [{"path": "./lib"}]}"#,
    );
    w.send(&[(EventKind::UPDATE, config)]);
    assert_eq!(w.full_builds(), full_builds + 1);
    assert_eq!(base(&w), first);
    add_files(&mut w, "d");
}

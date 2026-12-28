// Port of project/contentmapper_test.go: content-mapped files in the project system, through the in-process test
// mappers of tsrs_contentmappertest. TestContentMapperInferredProjectSurvivesTypingsInstall is not ported: it needs
// automatic type acquisition, which tsrs does not port.

use std::io::Write;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Once};

use tsrs_contentmapper::{Definition, Manifest, Mapper, Spawner};
use tsrs_contentmappertest as contentmappertest;
use tsrs_core::Locale;
use tsrs_core::context::{Context, with_locale};
use tsrs_core::tspath::{self, Path};
use tsrs_diagnostics as diagnostics;
use tsrs_ipc::{Closer, ReadWriteCloser};
use tsrs_lsproto as lsproto;
use tsrs_project::client::ContentMapperSelector;
use tsrs_project::parsecache::{ContentMappedParseCacheKey, new_content_mapped_parse_cache};
use tsrs_project::refcountcache::RefCountCacheOptions;
use tsrs_project::session::{ContentMapperContributions, Session, SessionOptions, new_session};
use tsrs_project::{Kind, ProgramUpdateKind};
use tsrs_vfs::bundled;

use crate::projecttestutil::{SessionUtils, TEST_TYPINGS_LOCATION, get_session_init_options};

// contentmapper_test.go:27
struct RecordingContentMapperSpawner {
    inner: Arc<dyn Spawner>,
    spawns: AtomicI32,
    closes: Arc<AtomicI32>,
}

fn recording_spawner() -> Arc<RecordingContentMapperSpawner> {
    Arc::new(RecordingContentMapperSpawner {
        inner: contentmappertest::new_spawner(),
        spawns: AtomicI32::new(0),
        closes: Arc::new(AtomicI32::new(0)),
    })
}

impl Spawner for RecordingContentMapperSpawner {
    // contentmapper_test.go:33
    fn spawn(
        &self,
        command: &[String],
        dir: &str,
        stderr: Option<Box<dyn Write + Send>>,
    ) -> Result<ReadWriteCloser, String> {
        let process = self.inner.spawn(command, dir, stderr)?;
        self.spawns.fetch_add(1, Ordering::SeqCst);
        Ok(ReadWriteCloser {
            reader: process.reader,
            writer: process.writer,
            closer: Arc::new(RecordingContentMapperProcess {
                inner: process.closer,
                closes: Arc::clone(&self.closes),
                once: Once::new(),
            }),
        })
    }
}

// contentmapper_test.go:42
struct RecordingContentMapperProcess {
    inner: Arc<dyn Closer>,
    closes: Arc<AtomicI32>,
    once: Once,
}

impl Closer for RecordingContentMapperProcess {
    // contentmapper_test.go:48
    fn close(&self) -> std::io::Result<()> {
        self.once.call_once(|| {
            self.closes.fetch_add(1, Ordering::SeqCst);
        });
        self.inner.close()
    }

    fn exit_code(&self) -> Option<i32> {
        self.inner.exit_code()
    }
}

fn ctx() -> Context {
    Context::background()
}

fn uri(s: &str) -> lsproto::DocumentUri {
    lsproto::DocumentUri(s.to_string())
}

fn session_options(current_directory: &str, run_external_code: bool) -> SessionOptions {
    SessionOptions {
        current_directory: current_directory.to_string(),
        default_library_path: bundled::lib_path(),
        typings_location: TEST_TYPINGS_LOCATION.to_string(),
        position_encoding: lsproto::PositionEncodingKind::UTF8,
        run_external_code,
        ..Default::default()
    }
}

// A session over `files` whose content mappers are served by `spawner` (Go sets `init.Spawner`).
fn new_mapper_session<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    files: &[(&str, &str)],
    options: SessionOptions,
    spawner: Arc<dyn Spawner>,
) -> (Arc<Session<'db>>, SessionUtils) {
    let (mut init, utils) = get_session_init_options(files, Some(options));
    init.spawner = Some(spawner);
    (new_session(db, &init), utils)
}

fn selector(pattern: &str, extension: &str) -> ContentMapperSelector {
    ContentMapperSelector {
        pattern: pattern.to_string(),
        extension: extension.to_string(),
        ..Default::default()
    }
}

fn file<'a>(files: &[(&str, &'a str)], name: &str) -> &'a str {
    files.iter().find(|(k, _)| *k == name).unwrap().1
}

fn whole(text: &str) -> Vec<lsproto::TextDocumentContentChangePartialOrWholeDocument> {
    vec![lsproto::TextDocumentContentChangePartialOrWholeDocument {
        whole_document: Some(lsproto::TextDocumentContentChangeWholeDocument {
            text: text.to_string(),
        }),
        ..Default::default()
    }]
}

fn changed(name: &str) -> lsproto::FileEvent {
    lsproto::FileEvent {
        uri: uri(&format!("file://{name}")),
        type_: lsproto::FileChangeType::CHANGED,
    }
}

fn extension_contribution(package_directory: &str) -> ContentMapperContributions {
    ContentMapperContributions {
        mappers: vec![Mapper {
            definition: Definition {
                package: "test.extension".to_string(),
                extensions: vec![".box".to_string()],
                ..Default::default()
            },
            manifest: Manifest {
                name: "mapper".to_string(),
                version: "1.0.0".to_string(),
                exec: vec![contentmappertest::TRANSFORMING_MAPPER.to_string()],
                compiler_options: contentmappertest::DECLARED_OPTIONS
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
                ..Default::default()
            },
            package_directory: package_directory.to_string(),
            contribution_id: "test.extension[0]".to_string(),
        }],
        extensions: vec![".box".to_string()],
    }
}

// contentmapper_test.go:53
#[test]
fn content_mapper_project_without_mapped_files() {
    tsrs_compiler::with_session(|db| {
        for has_mapper in [false, true] {
            let mut config = r#"{"compilerOptions": {"noLib": true}}"#.to_string();
            if has_mapper {
                config = r#"{
					"compilerOptions": { "noLib": true },
					"contentMappers": [ { "package": "mapper", "extensions": [".box"] } ]
				}"#
                .to_string();
            }
            let manifest = contentmappertest::package_json(contentmappertest::TRANSFORMING_MAPPER);
            let files = [
                ("/home/project/tsconfig.json", config.as_str()),
                ("/home/project/node_modules/mapper/package.json", manifest.as_str()),
                ("/home/project/main.ts", "export {};"),
            ];
            let spawner = recording_spawner();
            let (session, _) = new_mapper_session(
                db,
                &files,
                SessionOptions {
                    typings_location: String::new(),
                    ..session_options("/home/project", true)
                },
                Arc::clone(&spawner) as Arc<dyn Spawner>,
            );

            let main = uri("file:///home/project/main.ts");
            session.did_open_file(
                db,
                &ctx(),
                main.clone(),
                1,
                file(&files, "/home/project/main.ts").to_string(),
                lsproto::LanguageKind::TYPE_SCRIPT,
            );
            let language_service = session.get_language_service(db, &ctx(), &main).unwrap();
            // Access after freezing must not try to initialize using the cleared builder.
            let program = language_service.get_program();
            let mapper_project = program.content_mapper_project();
            assert_eq!(mapper_project.is_some(), has_mapper, "hasMapper={has_mapper}");
            assert_eq!(
                program.content_mapper_project().map(|p| Arc::as_ptr(&p).cast::<()>()),
                mapper_project.map(|p| Arc::as_ptr(&p).cast::<()>())
            );
            assert_eq!(spawner.spawns.load(Ordering::SeqCst), 0);
            session.close();
        }
    });
}

// contentmapper_test.go:97
#[test]
fn content_mapper_registry_only_watch_refresh() {
    tsrs_compiler::with_session(|db| {
        let manifest = contentmappertest::package_json(contentmappertest::TRANSFORMING_MAPPER);
        let files = [
            (
                "/home/project/tsconfig.json",
                r#"{
			"files": ["main.ts"], "references": [{"path": "./lib"}]
		}"#,
            ),
            ("/home/project/main.ts", "export {};"),
            (
                "/home/project/lib/tsconfig.json",
                r#"{
			"compilerOptions": {"composite": true},
			"contentMappers": [{"package": "mapper", "extensions": [".box"], "include": ["src"]}]
		}"#,
            ),
            ("/home/project/lib/src/index.ts", "export {};"),
            ("/home/project/node_modules/mapper/package.json", manifest.as_str()),
        ];
        let (session, utils) = new_mapper_session(
            db,
            &files,
            SessionOptions {
                typings_location: String::new(),
                logging_enabled: true,
                ..session_options("/home/project", true)
            },
            contentmappertest::new_spawner(),
        );
        let main = uri("file:///home/project/main.ts");
        session.did_open_file(
            db,
            &ctx(),
            main.clone(),
            1,
            "export {};".to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        session.get_language_service(db, &ctx(), &main).unwrap();
        session.wait_for_background_tasks();
        let snapshot = session.snapshot();
        let lib_config = snapshot
            .config_file_registry
            .get_config(&Path::from("/home/project/lib/tsconfig.json"))
            .expect("lib config is loaded");
        assert_eq!(lib_config.content_mapper_extensions(), [".box"]);
        assert_eq!(snapshot.content_mapper_extensions(), [".box"]);
        assert!(
            snapshot
                .project_collection
                .get_project(&tsrs_project::ID("/home/project/lib/tsconfig.json".to_string()))
                .is_none()
        );
        let before = utils.client().refresh_diagnostics_calls();
        session.did_change_watched_files(
            db,
            &ctx(),
            &[lsproto::FileEvent {
                uri: uri("file:///home/project/lib/src/new.box"),
                type_: lsproto::FileChangeType::CREATED,
            }],
        );
        session.wait_for_background_tasks();
        assert!(utils.client().refresh_diagnostics_calls() > before);
        session.close();
    });
}

// contentmapper_test.go:136
#[test]
fn content_mapper_parallel_file_loading() {
    tsrs_compiler::with_session(|db| {
        // Parallel parsing reads the mapper project identity while another file initializes it.
        const FILE_COUNT: usize = 32;
        let manifest = contentmappertest::package_json(contentmappertest::TRANSFORMING_MAPPER);
        let mut files: Vec<(String, String)> = vec![
            (
                "/home/project/tsconfig.json".to_string(),
                r#"{
			"compilerOptions": { "target": "es2020", "noLib": true },
			"contentMappers": [ { "package": "mapper", "extensions": [".box"] } ]
		}"#
                .to_string(),
            ),
            ("/home/project/node_modules/mapper/package.json".to_string(), manifest),
            ("/home/project/main.ts".to_string(), "export {};".to_string()),
        ];
        for i in 0..FILE_COUNT {
            files.push((
                format!("/home/project/file{i}.box"),
                "export const version = #{target};\n".to_string(),
            ));
        }
        let files: Vec<(&str, &str)> =
            files.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let (session, _) = new_mapper_session(
            db,
            &files,
            SessionOptions {
                typings_location: String::new(),
                ..session_options("/home/project", true)
            },
            contentmappertest::new_spawner(),
        );

        let main = uri("file:///home/project/main.ts");
        session.did_open_file(
            db,
            &ctx(),
            main.clone(),
            1,
            "export {};".to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        let language_service = session.get_language_service(db, &ctx(), &main).unwrap();
        let mapper_project = language_service.get_program().content_mapper_project();
        assert!(mapper_project.is_some());
        for i in 0..FILE_COUNT {
            let file_name = format!("/home/project/file{i}.box");
            let file = language_service.get_program().get_source_file(&file_name);
            assert!(file.is_some(), "expected {file_name} to be loaded");
            assert_eq!(
                file.unwrap().text(),
                "const __VERSION = \"1.0.0\";\nexport const version = 7;\n"
            );
        }
        session.close();
    });
}

const IN_PROJECT_CONFIG: &str = r#"{
			"compilerOptions": { "target": "es2020", "module": "esnext", "moduleResolution": "bundler", "strict": true },
			"contentMappers": [ { "package": "mapper", "extensions": [".box"] } ]
		}"#;
const IN_PROJECT_APP: &str = "export const version = #{target};\n";
const IN_PROJECT_MAIN: &str =
    "import { version } from \"./app.box\";\nexport const twice: number = version * 2;\n";

// contentmapper_test.go:148 (newSession)
fn in_project_session(
    db: tsrs_compiler::ProgramDb<'_>,
    trusted: bool,
) -> (Arc<Session<'_>>, SessionUtils) {
    let manifest = contentmappertest::package_json(contentmappertest::TRANSFORMING_MAPPER);
    let files = [
        ("/home/project/tsconfig.json", IN_PROJECT_CONFIG),
        ("/home/project/node_modules/mapper/package.json", manifest.as_str()),
        ("/home/project/app.box", IN_PROJECT_APP),
        ("/home/project/main.ts", IN_PROJECT_MAIN),
    ];
    new_mapper_session(
        db,
        &files,
        SessionOptions { logging_enabled: true, ..session_options("/home/project", trusted) },
        contentmappertest::new_spawner(),
    )
}

// contentmapper_test.go:160
#[test]
fn content_mapper_in_project_trusted_workspace_transforms_the_content_mapped_file() {
    tsrs_compiler::with_session(|db| {
        let (session, utils) = in_project_session(db, true);
        let main = uri("file:///home/project/main.ts");
        session.did_open_file(
            db,
            &ctx(),
            main.clone(),
            1,
            IN_PROJECT_MAIN.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        let ls = session.get_language_service(db, &ctx(), &main).unwrap();

        let box_file = ls.get_program().get_source_file("/home/project/app.box");
        assert!(box_file.is_some(), "expected app.box to be loaded into the program");
        // The #{target} token was substituted with the es2020 target value (7) by the content mapper.
        let text = box_file.unwrap().text();
        assert!(
            text.contains("export const version = 7;"),
            "app.box was not transformed: {text:?}"
        );

        // The config's .box mapper should have been registered for text document synchronization.
        session.wait_for_background_tasks();
        let calls = utils.client().register_content_mapper_selectors_calls();
        assert!(!calls.is_empty(), "expected RegisterContentMapperSelectors to be called");
        assert_eq!(calls.last().unwrap(), &vec![selector("**/*.box", ".box")]);
        session.close();
    });
}

// contentmapper_test.go:181
#[test]
fn content_mapper_in_project_untrusted_workspace_does_not_run_the_content_mapper() {
    tsrs_compiler::with_session(|db| {
        let (session, utils) = in_project_session(db, false);
        let main = uri("file:///home/project/main.ts");
        session.did_open_file(
            db,
            &ctx(),
            main.clone(),
            1,
            IN_PROJECT_MAIN.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        let ls = session.get_language_service(db, &ctx(), &main).unwrap();

        let program = ls.get_program();
        let mapped = program.get_source_file("/home/project/app.box").unwrap();
        assert_eq!(mapped.text(), "");
        let code =
        diagnostics::CONTENT_MAPPERS_REQUIRE_THE_RUN_EXTERNAL_CODE_COMMAND_LINE_FLAG_TO_BE_ENABLED
            .code();
        assert!(program.get_program_diagnostics().iter().any(|diagnostic| {
            diagnostic.code() == code
                && diagnostic
                    .file()
                    .is_some_and(|file| file.file_name() == "/home/project/tsconfig.json")
        }));

        // No content mapper extensions should be registered without trust.
        session.wait_for_background_tasks();
        for call in utils.client().register_content_mapper_selectors_calls() {
            assert!(
                call.is_empty(),
                "expected no content mapper selectors to be registered without trust"
            );
        }
        session.close();
    });
}

// contentmapper_test.go:202
#[test]
fn content_mapper_in_project_editing_an_open_content_mapped_file_reparses_it_through_the_mapper() {
    tsrs_compiler::with_session(|db| {
        let (session, _) = in_project_session(db, true);
        let main = uri("file:///home/project/main.ts");
        let app = uri("file:///home/project/app.box");
        session.did_open_file(
            db,
            &ctx(),
            main.clone(),
            1,
            IN_PROJECT_MAIN.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        // Open the .box with its content-mapped language id so its overlay script kind is Unknown, matching how an
        // editor opens a content-mapped file. This is what made the incremental reparse panic.
        session.did_open_file(
            db,
            &ctx(),
            app.clone(),
            1,
            IN_PROJECT_APP.to_string(),
            lsproto::LanguageKind("box".into()),
        );
        session.get_language_service(db, &ctx(), &main).unwrap();

        // Editing the open .box file drives the single-file incremental reparse path
        // (Program.UpdateProgram), which must re-run the content mapper transform rather than parse the
        // raw source text.
        session.did_change_file(
            db,
            &ctx(),
            app,
            2,
            whole("export const version = #{target};\nexport const extra = 1;\n"),
        );
        let ls = session.get_language_service(db, &ctx(), &main).unwrap();

        let box_file = ls.get_program().get_source_file("/home/project/app.box");
        assert!(box_file.is_some(), "expected app.box to be loaded");
        let text = box_file.unwrap().text();
        assert!(
            text.contains("export const version = 7;"),
            "reparsed app.box was not transformed: {text:?}"
        );
        assert!(
            text.contains("export const extra = 1;"),
            "reparsed app.box missing the edit: {text:?}"
        );
        session.close();
    });
}

// contentmapper_test.go:230
#[test]
fn content_mapper_in_project_watch_change_to_a_content_mapped_file_updates_the_program() {
    tsrs_compiler::with_session(|db| {
        let (session, utils) = in_project_session(db, true);
        let main = uri("file:///home/project/main.ts");
        session.did_open_file(
            db,
            &ctx(),
            main.clone(),
            1,
            IN_PROJECT_MAIN.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        let language_service = session.get_language_service(db, &ctx(), &main).unwrap();
        let original = language_service.get_program().get_source_file("/home/project/app.box");
        assert!(original.is_some(), "expected app.box to be loaded");

        // Wait until the configured extension set has been published; watch filtering uses the set captured
        // when the snapshot change is created.
        session.wait_for_background_tasks();
        let updated_content = "export const version = #{target};\nexport const watched = true;\n";
        utils.fs().write_file("/home/project/app.box", updated_content).unwrap();
        session.did_change_watched_files(db, &ctx(), &[changed("/home/project/app.box")]);

        let language_service = session.get_language_service(db, &ctx(), &main).unwrap();
        let updated_snapshot = session.snapshot();
        let configured_project = updated_snapshot.get_default_project(&main);
        assert!(configured_project.is_some(), "expected configured project");
        let configured_project = configured_project.unwrap();
        assert_eq!(configured_project.program_update_kind, ProgramUpdateKind::Cloned);
        assert_eq!(configured_project.program_last_update, updated_snapshot.id());
        let updated = language_service.get_program().get_source_file("/home/project/app.box");
        assert!(updated.is_some(), "expected app.box to remain loaded");
        assert!(updated != original, "expected the watched content-mapped file to be reparsed");
        let text = updated.unwrap().text();
        assert!(
            text.contains("export const version = 7;"),
            "updated app.box was not transformed: {text:?}"
        );
        assert!(
            text.contains("export const watched = true;"),
            "updated app.box missing watched change: {text:?}"
        );
        session.close();
    });
}

// contentmapper_test.go:267
#[test]
fn content_mapper_in_project_unchanged_content_mapped_file_is_reused_from_the_cache_across_a_full_rebuild()
 {
    tsrs_compiler::with_session(|db| {
        let (session, utils) = in_project_session(db, true);
        let main = uri("file:///home/project/main.ts");
        session.did_open_file(
            db,
            &ctx(),
            main.clone(),
            1,
            IN_PROJECT_MAIN.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        let ls = session.get_language_service(db, &ctx(), &main).unwrap();
        let box_file = ls.get_program().get_source_file("/home/project/app.box");
        assert!(box_file.is_some(), "expected app.box to be loaded");
        let text = box_file.unwrap().text();
        assert!(
            text.contains("export const version = 7;"),
            "app.box was not transformed: {text:?}"
        );

        // Changing a compiler option the mapper does not depend on (strict) forces a full program
        // rebuild while leaving app.box's content and the mapper's transform identity unchanged, so the
        // transformed file must be served from the parse cache rather than re-transformed.
        utils
        .fs()
        .write_file(
            "/home/project/tsconfig.json",
            r#"{
			"compilerOptions": { "target": "es2020", "module": "esnext", "moduleResolution": "bundler", "strict": false },
			"contentMappers": [ { "package": "mapper", "extensions": [".box"] } ]
		}"#,
        )
        .unwrap();
        session.did_change_watched_files(db, &ctx(), &[changed("/home/project/tsconfig.json")]);

        let ls = session.get_language_service(db, &ctx(), &main).unwrap();
        let rebuilt_box = ls.get_program().get_source_file("/home/project/app.box");
        assert!(
            rebuilt_box == box_file,
            "expected the unchanged content-mapped file to be reused from the parse cache, not re-transformed"
        );
        session.close();
    });
}

// contentmapper_test.go:298
struct PackageMustBeInWorkspaceCase {
    name: &'static str,
    project_directory: &'static str,
    workspace_roots: &'static [&'static str],
    mapper_package: &'static str,
    mapper_path: &'static str,
    mapper_target: &'static str,
    allowed: bool,
}

// contentmapper_test.go:298
#[test]
fn content_mapper_package_must_be_in_workspace() {
    tsrs_compiler::with_session(|db| {
        let tests = [
            PackageMustBeInWorkspaceCase {
                name: "trusted workspace",
                project_directory: "/home/trusted",
                workspace_roots: &["/home/trusted"],
                mapper_package: "",
                mapper_path: "/home/trusted/node_modules/mapper/package.json",
                mapper_target: "",
                allowed: true,
            },
            PackageMustBeInWorkspaceCase {
                name: "directory mapper in workspace",
                project_directory: "/home/trusted",
                workspace_roots: &["/home/trusted"],
                mapper_package: "./mapper",
                mapper_path: "/home/trusted/mapper/package.json",
                mapper_target: "",
                allowed: true,
            },
            PackageMustBeInWorkspaceCase {
                name: "workspace directory mapper symlinked outside",
                project_directory: "/home/trusted",
                workspace_roots: &["/home/trusted"],
                mapper_package: "./mapper",
                mapper_path: "/home/trusted/mapper",
                mapper_target: "/home/outside/mapper",
                allowed: true,
            },
            PackageMustBeInWorkspaceCase {
                name: "same workspace realpath with different casing",
                project_directory: "/home/Trusted",
                workspace_roots: &["/home/trusted"],
                mapper_package: "./mapper",
                mapper_path: "/home/Trusted/mapper/package.json",
                mapper_target: "",
                allowed: true,
            },
            PackageMustBeInWorkspaceCase {
                name: "directory mapper outside workspace",
                project_directory: "/home/untrusted",
                workspace_roots: &["/home/trusted"],
                mapper_package: "./mapper",
                mapper_path: "/home/untrusted/mapper/package.json",
                mapper_target: "",
                allowed: false,
            },
            PackageMustBeInWorkspaceCase {
                name: "loose file outside workspace",
                project_directory: "/home/untrusted",
                workspace_roots: &["/home/trusted"],
                mapper_package: "",
                mapper_path: "/home/untrusted/node_modules/mapper/package.json",
                mapper_target: "",
                allowed: false,
            },
            PackageMustBeInWorkspaceCase {
                name: "no workspace",
                project_directory: "/home/project",
                workspace_roots: &[],
                mapper_package: "",
                mapper_path: "/home/project/node_modules/mapper/package.json",
                mapper_target: "",
                allowed: false,
            },
            PackageMustBeInWorkspaceCase {
                name: "second multi-root workspace",
                project_directory: "/home/second",
                workspace_roots: &["/home/first", "/home/second"],
                mapper_package: "",
                mapper_path: "/home/second/node_modules/mapper/package.json",
                mapper_target: "",
                allowed: true,
            },
            PackageMustBeInWorkspaceCase {
                name: "trusted node_modules symlinked outside",
                project_directory: "/home/trusted",
                workspace_roots: &["/home/trusted"],
                mapper_package: "",
                mapper_path: "/home/trusted/node_modules/mapper",
                mapper_target: "/home/outside/mapper",
                allowed: true,
            },
            PackageMustBeInWorkspaceCase {
                name: "untrusted node_modules symlinked inside",
                project_directory: "/home/untrusted",
                workspace_roots: &["/home/trusted"],
                mapper_package: "",
                mapper_path: "/home/untrusted/node_modules/mapper",
                mapper_target: "/home/trusted/mapper",
                allowed: false,
            },
        ];

        for test in tests {
            let name = test.name;
            let config_path = format!("{}/tsconfig.json", test.project_directory);
            let main_path = format!("{}/main.ts", test.project_directory);
            let box_path = format!("{}/app.box", test.project_directory);
            let package_json =
                contentmappertest::package_json(contentmappertest::TRANSFORMING_MAPPER);
            let mapper_package =
                if test.mapper_package.is_empty() { "mapper" } else { test.mapper_package };
            let mut files = vec![
                (
                    config_path,
                    format!(
                        r#"{{
					"compilerOptions": {{ "target": "es2020", "module": "esnext", "moduleResolution": "bundler" }},
					"contentMappers": [ {{ "package": "{mapper_package}", "extensions": [".box"] }} ]
				}}"#
                    ),
                ),
                (
                    main_path.clone(),
                    "import { version } from \"./app.box\";\nexport { version };\n".to_string(),
                ),
                (box_path.clone(), "export const version = #{target};\n".to_string()),
            ];
            if test.mapper_target.is_empty() {
                files.push((test.mapper_path.to_string(), package_json));
            } else {
                files.push((
                    test.mapper_path.to_string(),
                    format!("symlink:{}", test.mapper_target),
                ));
                files.push((format!("{}/package.json", test.mapper_target), package_json));
            }
            let files: Vec<(&str, &str)> =
                files.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();

            let workspace_roots = test
                .workspace_roots
                .iter()
                .map(|root| tspath::rooted_directory_path_from_absolute(root))
                .collect();
            let spawner = recording_spawner();
            let (session, _) = new_mapper_session(
                db,
                &files,
                SessionOptions {
                    initial_workspace_roots: Some(workspace_roots),
                    ..session_options(test.project_directory, true)
                },
                Arc::clone(&spawner) as Arc<dyn Spawner>,
            );

            let main = uri(&format!("file://{main_path}"));
            session.did_open_file(
                db,
                &ctx(),
                main.clone(),
                1,
                file(&files, &main_path).to_string(),
                lsproto::LanguageKind::TYPE_SCRIPT,
            );
            let language_service = session.get_language_service(db, &ctx(), &main).unwrap();

            let configured_project = session.snapshot().get_default_project(&main);
            assert!(configured_project.is_some(), "{name}");
            let command_line = configured_project.unwrap().command_line.unwrap();
            let expected_mapper_count = usize::from(test.allowed);
            assert_eq!(command_line.content_mappers().len(), expected_mapper_count, "{name}");
            if test.allowed {
                let box_file = language_service.get_program().get_source_file(&box_path);
                assert!(box_file.is_some(), "{name}");
                let text = box_file.unwrap().text();
                assert!(text.contains("export const version = 7;"), "{name}: {text:?}");
                assert_eq!(spawner.spawns.load(Ordering::SeqCst), 1, "{name}");
            } else {
                assert!(
                    language_service.get_program().get_source_file(&box_path).is_none(),
                    "{name}"
                );
                assert_eq!(spawner.spawns.load(Ordering::SeqCst), 0, "{name}");
                assert!(
                command_line.get_config_file_parsing_diagnostics().iter().any(|diagnostic| {
                    diagnostic.code()
                        == diagnostics::THE_CONTENT_MAPPER_PACKAGE_0_IS_OUTSIDE_THE_OPEN_WORKSPACE_AND_WILL_NOT_BE_LOADED.code()
                }),
                "{name}"
            );
            }
            session.close();
        }
    });
}

// contentmapper_test.go:297
#[test]
fn content_mapper_package_manifest_change_reloads_config() {
    tsrs_compiler::with_session(|db| {
        const PACKAGE_JSON_PATH: &str = "/home/mapper/package.json";
        let files = [
            (
                "/home/project/tsconfig.json",
                r#"{
			"compilerOptions": { "target": "es2020", "module": "esnext", "moduleResolution": "bundler" },
			"contentMappers": [{ "package": "mapper", "extensions": [".box"] }]
		}"#,
            ),
            ("/home/project/node_modules/mapper", "symlink:/home/mapper"),
            (
                PACKAGE_JSON_PATH,
                r#"{
			"name": "mapper",
			"version": "1.0.0",
			"typescript": { "contentMapper": { "exec": ["compiler-test-mapper"] } }
		}"#,
            ),
            ("/home/project/app.box", "export const version = #{target};\n"),
            ("/home/project/main.ts", "import { version } from \"./app.box\";\n"),
        ];
        let mut caps = lsproto::ResolvedClientCapabilities::default();
        caps.workspace.did_change_watched_files.relative_pattern_support = true;
        let ctx = lsproto::with_client_capabilities(&ctx(), Arc::new(caps));
        let (mut init, utils) = get_session_init_options(
            &files,
            Some(SessionOptions { watch_enabled: true, ..session_options("/home/project", true) }),
        );
        init.background_ctx = ctx.clone();
        init.spawner = Some(contentmappertest::new_spawner());
        let session = new_session(db, &init);

        let main = uri("file:///home/project/main.ts");
        session.did_open_file(
            db,
            &ctx,
            main.clone(),
            1,
            file(&files, "/home/project/main.ts").to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        session.get_language_service(db, &ctx, &main).unwrap();
        let configured_project = session.snapshot().get_default_project(&main);
        assert!(configured_project.is_some());
        let command_line = configured_project.unwrap().command_line.unwrap();
        let mappers = command_line.content_mappers();
        assert_eq!(mappers.len(), 1);
        assert_eq!(mappers[0].package_directory, "/home/mapper");
        session.wait_for_background_tasks();
        assert!(
            utils.watches_file(PACKAGE_JSON_PATH),
            "expected the invalid mapper package manifest to be watched"
        );
        assert!(
            utils.client().watch_files_calls().iter().any(|call| {
                call.watchers.iter().any(|watcher| {
                    watcher.glob_pattern.relative_pattern.as_ref().is_some_and(|relative| {
                        relative
                            .base_uri
                            .uri
                            .as_ref()
                            .is_some_and(|base| base.0 == "file:///home/mapper")
                            && relative.pattern == "**/*"
                    })
                })
            }),
            "expected an external relative-pattern watcher for the mapper package"
        );

        let fixed_manifest = contentmappertest::package_json(
            contentmappertest::TRANSFORMING_MAPPER,
        )
        .replacen(r#""version": "1.0.0""#, r#""version": "2.0.0""#, 1);
        assert!(fixed_manifest.contains(r#""version": "2.0.0""#));
        utils.fs().write_file(PACKAGE_JSON_PATH, &fixed_manifest).unwrap();
        session.did_change_watched_files(db, &ctx, &[changed(PACKAGE_JSON_PATH)]);

        let language_service = session.get_language_service(db, &ctx, &main).unwrap();
        let box_file = language_service.get_program().get_source_file("/home/project/app.box");
        assert!(box_file.is_some(), "expected app.box in the rebuilt program");
        let text = box_file.unwrap().text();
        assert!(
            text.contains("export const version = 7;"),
            "expected fixed mapper manifest to be reloaded: {text:?}"
        );
        session.close();
    });
}

// contentmapper_test.go:523
#[test]
fn relative_symlinked_content_mapper_package_manifest_change_reloads_config() {
    tsrs_compiler::with_session(|db| {
        const PACKAGE_JSON_PATH: &str = "/home/mapper/package.json";
        let files = [
            (
                "/home/project/tsconfig.json",
                r#"{
			"compilerOptions": { "target": "es2020", "module": "esnext", "moduleResolution": "bundler" },
			"contentMappers": [{ "package": "./mapper", "extensions": [".box"] }]
		}"#,
            ),
            ("/home/project/mapper", "symlink:/home/mapper"),
            (
                PACKAGE_JSON_PATH,
                r#"{
			"name": "mapper",
			"version": "1.0.0",
			"typescript": { "contentMapper": { "exec": ["compiler-test-mapper"] } }
		}"#,
            ),
            ("/home/project/app.box", "export const version = #{target};\n"),
            ("/home/project/main.ts", "import { version } from \"./app.box\";\n"),
        ];
        let mut caps = lsproto::ResolvedClientCapabilities::default();
        caps.workspace.did_change_watched_files.relative_pattern_support = true;
        let ctx = lsproto::with_client_capabilities(&ctx(), Arc::new(caps));
        let (mut init, utils) = get_session_init_options(
            &files,
            Some(SessionOptions { watch_enabled: true, ..session_options("/home/project", true) }),
        );
        init.background_ctx = ctx.clone();
        init.spawner = Some(contentmappertest::new_spawner());
        let session = new_session(db, &init);

        let main = uri("file:///home/project/main.ts");
        session.did_open_file(
            db,
            &ctx,
            main.clone(),
            1,
            file(&files, "/home/project/main.ts").to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        session.get_language_service(db, &ctx, &main).unwrap();
        let configured_project = session.snapshot().get_default_project(&main);
        assert!(configured_project.is_some());
        let command_line = configured_project.unwrap().command_line.unwrap();
        let mappers = command_line.content_mappers();
        assert_eq!(mappers.len(), 1);
        assert_eq!(mappers[0].package_directory, "/home/mapper");
        session.wait_for_background_tasks();
        assert!(
            utils.watches_file(PACKAGE_JSON_PATH),
            "expected the mapper package manifest to be watched"
        );

        let fixed_manifest =
            contentmappertest::package_json(contentmappertest::TRANSFORMING_MAPPER);
        utils.fs().write_file(PACKAGE_JSON_PATH, &fixed_manifest).unwrap();
        session.did_change_watched_files(db, &ctx, &[changed(PACKAGE_JSON_PATH)]);

        let language_service = session.get_language_service(db, &ctx, &main).unwrap();
        let box_file = language_service.get_program().get_source_file("/home/project/app.box");
        assert!(box_file.is_some(), "expected app.box in the rebuilt program");
        let text = box_file.unwrap().text();
        assert!(
            text.contains("export const version = 7;"),
            "expected fixed mapper manifest to be reloaded: {text:?}"
        );
        session.close();
    });
}

// contentmapper_test.go:368
#[test]
fn content_mapper_supplemental_file_cloned_on_edit() {
    tsrs_compiler::with_session(|db| {
        let manifest = contentmappertest::package_json(contentmappertest::SUPPLEMENTAL_MAPPER);
        let files = [
            (
                "/home/project/tsconfig.json",
                r#"{ "compilerOptions": { "strict": true }, "contentMappers": [{ "package": "mapper", "extensions": [".box"] }] }"#,
            ),
            ("/home/project/node_modules/mapper/package.json", manifest.as_str()),
            ("/home/project/app.box", "declare const supplementalValue: number;\n"),
            ("/home/project/extra.d.ts", "interface Extra {}\n"),
            ("/home/project/main.ts", "const value: number = supplementalValue;\n"),
        ];
        let (session, utils) = new_mapper_session(
            db,
            &files,
            session_options("/home/project", true),
            contentmappertest::new_spawner(),
        );

        let main = uri("file:///home/project/main.ts");
        session.did_open_file(
            db,
            &ctx(),
            main.clone(),
            1,
            file(&files, "/home/project/main.ts").to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        let language_service = session.get_language_service(db, &ctx(), &main).unwrap();
        let old_program = language_service.get_program();
        let old_canonical = old_program.get_source_file("/home/project/app.box").unwrap();
        let old_supplemental = old_canonical.supplemental_source_files();
        assert_eq!(old_supplemental.len(), 1);
        assert_eq!(old_supplemental[0].file_name(), "/home/project/app.box.0.ts");
        assert_eq!(
            old_supplemental[0].path(),
            &Path::new("/home/project/app.box.0.ts".to_string())
        );
        assert_eq!(old_supplemental[0].hash.get(), old_canonical.hash.get());
        assert_eq!(
            old_program.get_source_file_by_path(old_supplemental[0].path()),
            Some(old_supplemental[0])
        );
        assert_eq!(
            old_program.files_by_path().get(old_supplemental[0].path()),
            Some(&old_supplemental[0])
        );

        utils
            .fs()
            .write_file("/home/project/app.box", "declare const supplementalValue: string;\n")
            .unwrap();
        session.did_change_watched_files(db, &ctx(), &[changed("/home/project/app.box")]);
        let language_service = session.get_language_service(db, &ctx(), &main).unwrap();
        let updated_snapshot = session.snapshot();
        let configured_project = updated_snapshot.get_default_project(&main).unwrap();
        assert_eq!(configured_project.program_update_kind, ProgramUpdateKind::Cloned);

        let new_program = language_service.get_program();
        let new_canonical = new_program.get_source_file("/home/project/app.box").unwrap();
        let new_supplemental = new_canonical.supplemental_source_files();
        assert_eq!(new_supplemental.len(), 1);
        assert_eq!(new_supplemental[0].path(), old_supplemental[0].path());
        assert_ne!(new_canonical, old_canonical);
        assert_ne!(new_supplemental[0], old_supplemental[0]);
        assert_eq!(new_supplemental[0].hash.get(), new_canonical.hash.get());
        assert_ne!(new_supplemental[0].hash.get(), old_supplemental[0].hash.get());
        assert_eq!(
            new_program.files_by_path().get(new_supplemental[0].path()),
            Some(&new_supplemental[0])
        );
        assert!(new_supplemental[0].text().contains("supplementalValue: string"));
        let main_file = new_program.get_source_file("/home/project/main.ts");
        let diagnostics = new_program.get_semantic_diagnostics(&ctx(), main_file);
        assert!(diagnostics.iter().any(|diagnostic| diagnostic.code() == 2322));

        // Changing the supplemental file's reference graph must fall back from cloning to a full rebuild.
        utils
        .fs()
        .write_file(
            "/home/project/app.box",
            "/// <reference path=\"./extra.d.ts\" />\ndeclare const supplementalValue: string;\n",
        )
        .unwrap();
        session.did_change_watched_files(db, &ctx(), &[changed("/home/project/app.box")]);
        session.get_language_service(db, &ctx(), &main).unwrap();
        let configured_project = session.snapshot().get_default_project(&main).unwrap();
        assert_eq!(configured_project.program_update_kind, ProgramUpdateKind::SameFileNames);
        session.close();
    });
}

// contentmapper_test.go:441
#[test]
fn content_mapper_module_extension_cloned_on_unrelated_edit() {
    tsrs_compiler::with_session(|db| {
        let manifest = contentmappertest::package_json(contentmappertest::MODULE_VERBATIM_MAPPER);
        let files = [
            (
                "/home/project/tsconfig.json",
                r#"{ "compilerOptions": { "rewriteRelativeImportExtensions": true }, "contentMappers": [{ "package": "mapper", "extensions": [".box"], "outputExtensions": { ".box": ".mjs" } }] }"#,
            ),
            ("/home/project/node_modules/mapper/package.json", manifest.as_str()),
            ("/home/project/app.box", "export const value = 1;\n"),
            ("/home/project/main.ts", r#"import { value } from "./app.box"; value;"#),
        ];
        let (session, _) = new_mapper_session(
            db,
            &files,
            session_options("/home/project", true),
            contentmappertest::new_spawner(),
        );

        let main = uri("file:///home/project/main.ts");
        session.did_open_file(
            db,
            &ctx(),
            main.clone(),
            1,
            file(&files, "/home/project/main.ts").to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        let language_service = session.get_language_service(db, &ctx(), &main).unwrap();
        let mapped_file = language_service.get_program().get_source_file("/home/project/app.box");
        assert!(mapped_file.is_some());
        assert_eq!(mapped_file.unwrap().virtual_file_name(), "/home/project/app.box.mts");
        assert!(mapped_file.unwrap().parse_options().external_module_indicator_options.force);

        session.did_change_file(
            db,
            &ctx(),
            main.clone(),
            2,
            whole(r#"import { value } from "./app.box"; value + 1;"#),
        );
        let language_service = session.get_language_service(db, &ctx(), &main).unwrap();
        let configured_project = session.snapshot().get_default_project(&main).unwrap();
        assert_eq!(configured_project.program_update_kind, ProgramUpdateKind::Cloned);
        assert_eq!(
            language_service.get_program().get_source_file("/home/project/app.box"),
            mapped_file
        );
        session.close();
    });
}

// contentmapper_test.go:606
#[test]
fn content_mapper_module_format_change_rebuilds() {
    tsrs_compiler::with_session(|db| {
        let manifest = contentmappertest::package_json(contentmappertest::FORMAT_VERBATIM_MAPPER);
        let files = [
            (
                "/home/project/tsconfig.json",
                r#"{ "compilerOptions": { "module": "nodenext", "importHelpers": true, "noEmit": true, "rewriteRelativeImportExtensions": true }, "contentMappers": [{ "package": "mapper", "extensions": [".box"], "outputExtensions": { ".box": ".cjs" } }] }"#,
            ),
            ("/home/project/package.json", r#"{ "name": "project" }"#),
            ("/home/project/node_modules/mapper/package.json", manifest.as_str()),
            (
                "/home/project/node_modules/tslib/package.json",
                r#"{ "name": "tslib", "version": "1.0.0", "exports": { ".": { "import": "./tslib.d.mts", "require": "./tslib.d.ts" } } }"#,
            ),
            ("/home/project/node_modules/tslib/tslib.d.mts", "export {};\n"),
            ("/home/project/node_modules/tslib/tslib.d.ts", "export {};\n"),
            ("/home/project/app.box", "// cjs\nexport const value = 1;\n"),
            ("/home/project/main.ts", "export {};\n"),
        ];
        let (session, utils) = new_mapper_session(
            db,
            &files,
            session_options("/home/project", true),
            contentmappertest::new_spawner(),
        );

        let main = uri("file:///home/project/main.ts");
        session.did_open_file(
            db,
            &ctx(),
            main.clone(),
            1,
            file(&files, "/home/project/main.ts").to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        session.get_language_service(db, &ctx(), &main).unwrap();

        utils
            .fs()
            .write_file("/home/project/app.box", "// esm\nexport const value = 1;\n")
            .unwrap();
        session.did_change_watched_files(db, &ctx(), &[changed("/home/project/app.box")]);
        let language_service = session.get_language_service(db, &ctx(), &main).unwrap();
        assert_ne!(
            session.snapshot().get_default_project(&main).unwrap().program_update_kind,
            ProgramUpdateKind::Cloned
        );
        let program = language_service.get_program();
        let mapped_file = program.get_source_file("/home/project/app.box").unwrap();
        assert_eq!(mapped_file.text(), "// esm\nexport const value = 1;\n");
        let file_diagnostics = program.get_syntactic_diagnostics(&ctx(), Some(mapped_file));
        assert_eq!(file_diagnostics.len(), 1);
        assert_eq!(
        file_diagnostics[0].code(),
        diagnostics::THE_CONTENT_MAPPER_0_RETURNED_VIRTUAL_EXTENSION_1_WHOSE_MODULE_FORMAT_DOES_NOT_MATCH_DECLARATION_OUTPUT_2.code()
    );

        utils
            .fs()
            .write_file(
                "/home/project/tsconfig.json",
                &file(&files, "/home/project/tsconfig.json").replace(".cjs", ".mjs"),
            )
            .unwrap();
        session.did_change_watched_files(db, &ctx(), &[changed("/home/project/tsconfig.json")]);
        let language_service = session.get_language_service(db, &ctx(), &main).unwrap();
        let program = language_service.get_program();
        let mapped_file = program.get_source_file("/home/project/app.box").unwrap();
        assert_eq!(mapped_file.virtual_file_name(), "/home/project/app.box.mts");
        assert_eq!(
            program.get_source_file_meta_data(mapped_file.path()).implied_node_format,
            tsrs_core::ModuleKind::ES_NEXT
        );
        let tslib = program
            .get_resolved_module_from_module_specifier(
                mapped_file,
                program.get_import_helpers_import_specifier(mapped_file.path()).unwrap(),
            )
            .unwrap();
        assert_eq!(tslib.resolved_file_name, "/home/project/node_modules/tslib/tslib.d.mts");
        session.close();
    });
}

// contentmapper_test.go:753. A mapped file whose virtual extension disagrees with its declaration output keeps its
// module-format diagnostic across edits that clone the program, and the program keeps its transform bundle cached
// until the session closes.
#[test]
fn content_mapper_module_format_diagnostics_survive_edits() {
    tsrs_compiler::with_session(|db| {
        for mapper in [contentmappertest::VERBATIM_MAPPER, contentmappertest::SUPPLEMENTAL_MAPPER] {
            let manifest = contentmappertest::package_json(mapper);
            let files = [
                (
                    "/home/project/tsconfig.json",
                    r#"{ "compilerOptions": { "module": "nodenext", "moduleDetection": "force", "rewriteRelativeImportExtensions": true }, "contentMappers": [{ "package": "mapper", "extensions": [".box"], "outputExtensions": { ".box": ".mjs" } }] }"#,
                ),
                ("/home/project/package.json", r#"{"type":"commonjs"}"#),
                ("/home/project/node_modules/mapper/package.json", manifest.as_str()),
                ("/home/project/app.box", "export const value = 1;"),
                ("/home/project/main.ts", "export {};"),
            ];
            let mut options = session_options("/home/project", true);
            options.typings_location = String::new();
            let (mut init, utils) = get_session_init_options(&files, Some(options));
            init.spawner = Some(contentmappertest::new_spawner());
            let cache = Arc::new(new_content_mapped_parse_cache(RefCountCacheOptions::default()));
            init.content_mapped_parse_cache = Some(Arc::clone(&cache));
            let session = new_session(db, &init);
            let mut keys: Vec<ContentMappedParseCacheKey> = Vec::new();

            let main = uri("file:///home/project/main.ts");
            session.did_open_file(
                db,
                &ctx(),
                main.clone(),
                1,
                file(&files, "/home/project/main.ts").to_string(),
                lsproto::LanguageKind::TYPE_SCRIPT,
            );
            for i in 0..3 {
                if i != 0 {
                    utils
                        .fs()
                        .write_file(
                            "/home/project/app.box",
                            &format!("export const value = {};", i + 1),
                        )
                        .unwrap();
                    session.did_change_watched_files(
                        db,
                        &ctx(),
                        &[changed("/home/project/app.box")],
                    );
                }
                let language_service = session.get_language_service(db, &ctx(), &main).unwrap();
                let program = language_service.get_program();
                let file = program.get_source_file("/home/project/app.box");
                assert!(file.is_some(), "{mapper}");
                let file = file.unwrap();
                let file_diagnostics = program.get_syntactic_diagnostics(&ctx(), Some(file));
                assert_eq!(file_diagnostics.len(), 1, "{mapper}");
                assert_eq!(
                file_diagnostics[0].code(),
                diagnostics::THE_CONTENT_MAPPER_0_RETURNED_VIRTUAL_EXTENSION_1_WHOSE_MODULE_FORMAT_DOES_NOT_MATCH_DECLARATION_OUTPUT_2.code(),
                "{mapper}"
            );
                if i != 0 {
                    assert_eq!(
                        session.snapshot().get_default_project(&main).unwrap().program_update_kind,
                        ProgramUpdateKind::Cloned,
                        "{mapper}"
                    );
                }
                keys.push(ContentMappedParseCacheKey {
                    source_file_parse_options: file.content_mapper_parse_options(),
                    hash: file.hash.get(),
                });
            }
            assert!(
                cache.has(keys.last().unwrap()),
                "{mapper}: the program must retain its acquired transform bundle"
            );
            if mapper == contentmappertest::SUPPLEMENTAL_MAPPER {
                let language_service = session.get_language_service(db, &ctx(), &main).unwrap();
                assert_eq!(
                    language_service
                        .get_program()
                        .get_source_file("/home/project/app.box")
                        .unwrap()
                        .supplemental_source_files()
                        .len(),
                    1
                );
            }
            session.close();
            for key in &keys {
                assert!(
                    !cache.has(key),
                    "{mapper}: transform bundle remains cached after session disposal"
                );
            }
        }
    });
}

// contentmapper_test.go:480
#[test]
fn content_mapper_locale_change() {
    tsrs_compiler::with_session(|db| {
        let manifest = contentmappertest::package_json(contentmappertest::VERBATIM_MAPPER);
        let files = [
            (
                "/home/project/tsconfig.json",
                r#"{ "contentMappers": [ { "package": "mapper", "extensions": [".box"] } ] }"#,
            ),
            ("/home/project/node_modules/mapper/package.json", manifest.as_str()),
            ("/home/project/app.box", "export const value = 1;\n"),
            ("/home/project/main.ts", r#"import { value } from "./app.box"; value;"#),
        ];
        let spawner = recording_spawner();
        let (session, utils) = new_mapper_session(
            db,
            &files,
            session_options("/home/project", true),
            Arc::clone(&spawner) as Arc<dyn Spawner>,
        );
        utils.client().set_locale_updates_locale.store(true, Ordering::SeqCst);

        let ctx = with_locale(&ctx(), Locale::DEFAULT);
        let main = uri("file:///home/project/main.ts");
        let locale_reads = utils.client().get_locale_calls();
        session.did_open_file(
            db,
            &ctx,
            main.clone(),
            1,
            file(&files, "/home/project/main.ts").to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        session.get_language_service(db, &ctx, &main).unwrap();
        // Snapshot adoption reads the current locale for its background work; project construction should not.
        assert_eq!(utils.client().get_locale_calls(), locale_reads + 1);
        assert_eq!(spawner.spawns.load(Ordering::SeqCst), 1);

        let mut preferences = session.config();
        preferences.locale = "fr".to_string();
        session.configure(&preferences);
        assert_eq!(spawner.closes.load(Ordering::SeqCst), 1);

        session.get_language_service(db, &Context::background(), &main).unwrap();
        assert_eq!(spawner.spawns.load(Ordering::SeqCst), 2);
        session.close();
    });
}

// contentmapper_test.go:534
#[test]
fn dynamic_content_mapper_in_project() {
    tsrs_compiler::with_session(|db| {
        let manifest = contentmappertest::package_json(contentmappertest::DYNAMIC_VERBATIM_MAPPER);
        let files = [
            (
                "/home/project/tsconfig.json",
                r#"{ "contentMappers": [ { "package": "mapper", "extensions": [".box"], "options": { "mode": "project" } } ] }"#,
            ),
            ("/home/project/node_modules/mapper/package.json", manifest.as_str()),
            ("/home/project/mapper.config.json", r#"{ "version": 1 }"#),
            ("/home/project/app.box", "export const value = 1;\n"),
            ("/home/project/main.ts", r#"import { value } from "./app.box"; value;"#),
        ];
        let (session, utils) = new_mapper_session(
            db,
            &files,
            session_options("/home/project", true),
            contentmappertest::new_spawner(),
        );

        let main = uri("file:///home/project/main.ts");
        session.did_open_file(
            db,
            &ctx(),
            main.clone(),
            1,
            file(&files, "/home/project/main.ts").to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        let language_service = session.get_language_service(db, &ctx(), &main).unwrap();
        let mapped_file = language_service.get_program().get_source_file("/home/project/app.box");
        assert!(mapped_file.is_some());
        assert!(!mapped_file.unwrap().is_content_mapper_failure_stub());

        let program = language_service.get_program();
        utils.fs().write_file("/home/project/mapper.config.json", r#"{ "version": 2 }"#).unwrap();
        session.did_change_watched_files(
            db,
            &ctx(),
            &[changed("/home/project/mapper.config.json")],
        );
        let language_service = session.get_language_service(db, &ctx(), &main).unwrap();
        assert!(!std::ptr::eq(language_service.get_program(), program));
        let mapped_file = language_service.get_program().get_source_file("/home/project/app.box");
        assert!(mapped_file.is_some());
        assert!(!mapped_file.unwrap().is_content_mapper_failure_stub());
        session.close();
    });
}

// contentmapper_test.go:912
#[test]
fn dynamic_content_mapper_refreshes_for_saved_overlay() {
    tsrs_compiler::with_session(|db| {
        const SAVED_CONTENT: &str = r#"{ "version": 2 }"#;
        struct Case {
            name: &'static str,
            save: bool,
            watch: bool,
            edit_after_save: bool,
            open_after_watch: bool,
            close_after_save: bool,
        }
        let case = |name| Case {
            name,
            save: false,
            watch: false,
            edit_after_save: false,
            open_after_watch: false,
            close_after_save: false,
        };
        for test in [
            Case { save: true, ..case("save") },
            Case { watch: true, ..case("watch") },
            Case { save: true, watch: true, ..case("save and watch") },
            Case { save: true, edit_after_save: true, ..case("save then edit") },
            Case { watch: true, open_after_watch: true, ..case("watch then open") },
            Case { save: true, close_after_save: true, ..case("save then close") },
        ] {
            let name = test.name;
            let manifest =
                contentmappertest::package_json(contentmappertest::DYNAMIC_VERBATIM_MAPPER);
            let files = [
                (
                    "/home/project/tsconfig.json",
                    r#"{ "contentMappers": [{ "package": "mapper", "extensions": [".box"] }] }"#,
                ),
                ("/home/project/node_modules/mapper/package.json", manifest.as_str()),
                ("/home/project/mapper.config.json", r#"{ "version": 1 }"#),
                ("/home/project/app.box", "export const value = 1;\n"),
                ("/home/project/main.ts", r#"import { value } from "./app.box"; value;"#),
            ];
            let lifecycle = Arc::new(contentmappertest::ProjectLifecycle::default());
            let (session, utils) = new_mapper_session(
                db,
                &files,
                session_options("/home/project", true),
                contentmappertest::new_spawner_with_project_lifecycle(Arc::clone(&lifecycle)),
            );

            let main = uri("file:///home/project/main.ts");
            let config = uri("file:///home/project/mapper.config.json");
            session.did_open_file(
                db,
                &ctx(),
                main.clone(),
                1,
                file(&files, "/home/project/main.ts").to_string(),
                lsproto::LanguageKind::TYPE_SCRIPT,
            );
            if !test.open_after_watch {
                session.did_open_file(
                    db,
                    &ctx(),
                    config.clone(),
                    1,
                    file(&files, "/home/project/mapper.config.json").to_string(),
                    lsproto::LanguageKind::JSON,
                );
            }
            let mut language_service = session.get_language_service(db, &ctx(), &main).unwrap();
            let opens = lifecycle.opens.load(Ordering::SeqCst);
            let closes = lifecycle.closes.load(Ordering::SeqCst);
            assert!(opens > 0, "{name}");

            if !test.open_after_watch {
                session.did_change_file(db, &ctx(), config.clone(), 2, whole(SAVED_CONTENT));
                // Flush the edit before saving; the mapper cannot observe unsaved overlay content.
                language_service = session.get_language_service(db, &ctx(), &main).unwrap();
            }
            assert_eq!(lifecycle.opens.load(Ordering::SeqCst), opens, "{name}");
            assert_eq!(lifecycle.closes.load(Ordering::SeqCst), closes, "{name}");
            let program = language_service.get_program();

            utils.fs().write_file(&config.file_name(), SAVED_CONTENT).unwrap();
            if test.save {
                session.did_save_file(db, &ctx(), config.clone());
            }
            if test.watch {
                session.did_change_watched_files(
                    db,
                    &ctx(),
                    &[changed("/home/project/mapper.config.json")],
                );
            }
            if test.edit_after_save {
                session.did_change_file(
                    db,
                    &ctx(),
                    config.clone(),
                    3,
                    whole(r#"{ "version": 3 }"#),
                );
            }
            if test.open_after_watch {
                session.did_open_file(
                    db,
                    &ctx(),
                    config.clone(),
                    1,
                    SAVED_CONTENT.to_string(),
                    lsproto::LanguageKind::JSON,
                );
            }
            if test.close_after_save {
                session.did_close_file(db, &ctx(), config);
            }
            session.wait_for_background_tasks();
            let language_service = session.get_language_service(db, &ctx(), &main).unwrap();
            assert_eq!(lifecycle.closes.load(Ordering::SeqCst), closes + 1, "{name}");
            assert_eq!(lifecycle.opens.load(Ordering::SeqCst), opens + 1, "{name}");
            assert!(!std::ptr::eq(language_service.get_program(), program), "{name}");

            session.did_save_file(db, &ctx(), main.clone());
            session.did_change_watched_files(db, &ctx(), &[changed("/home/project/main.ts")]);
            session.wait_for_background_tasks();
            session.get_language_service(db, &ctx(), &main).unwrap();
            assert_eq!(lifecycle.opens.load(Ordering::SeqCst), opens + 1, "{name}");
            session.close();
        }
    });
}

// contentmapper_test.go:1011
#[test]
fn dynamic_content_mapper_refreshes_for_watched_overlay_alias() {
    tsrs_compiler::with_session(|db| {
        const PROJECT_DIRECTORY: &str = "/home/project/node_modules/pkg";
        const CONFIG_CONTENT: &str = r#"{ "version": 1 }"#;
        const MAIN_CONTENT: &str = r#"import { value } from "./app.box"; value;"#;
        let manifest = contentmappertest::package_json(contentmappertest::DYNAMIC_VERBATIM_MAPPER);
        let files = [
            (PROJECT_DIRECTORY, "symlink:/packages/pkg"),
            ("/home/project/node_modules/mapper/package.json", manifest.as_str()),
            (
                "/packages/pkg/tsconfig.json",
                r#"{ "compilerOptions": { "resolveJsonModule": true }, "files": ["main.ts", "mapper.config.json"], "contentMappers": [{ "package": "mapper", "extensions": [".box"] }] }"#,
            ),
            ("/packages/pkg/mapper.config.json", CONFIG_CONTENT),
            ("/packages/pkg/app.box", "export const value = 1;\n"),
            ("/packages/pkg/main.ts", MAIN_CONTENT),
        ];
        let lifecycle = Arc::new(contentmappertest::ProjectLifecycle::default());
        let (session, utils) = new_mapper_session(
            db,
            &files,
            SessionOptions {
                current_directory: PROJECT_DIRECTORY.to_string(),
                default_library_path: bundled::lib_path(),
                position_encoding: lsproto::PositionEncodingKind::UTF8,
                run_external_code: true,
                ..Default::default()
            },
            contentmappertest::new_spawner_with_project_lifecycle(Arc::clone(&lifecycle)),
        );

        let main = uri(&format!("file://{PROJECT_DIRECTORY}/main.ts"));
        let config = uri(&format!("file://{PROJECT_DIRECTORY}/mapper.config.json"));
        session.did_open_file(
            db,
            &ctx(),
            main.clone(),
            1,
            MAIN_CONTENT.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        session.get_language_service(db, &ctx(), &main).unwrap();
        session.did_open_file(
            db,
            &ctx(),
            config.clone(),
            1,
            CONFIG_CONTENT.to_string(),
            lsproto::LanguageKind::JSON,
        );
        session.get_language_service(db, &ctx(), &main).unwrap();
        let opens = lifecycle.opens.load(Ordering::SeqCst);
        let closes = lifecycle.closes.load(Ordering::SeqCst);
        assert!(opens > 0);

        session.did_change_file(db, &ctx(), config.clone(), 2, whole(r#"{ "version": 3 }"#));
        session.get_language_service(db, &ctx(), &main).unwrap();
        assert_eq!(lifecycle.opens.load(Ordering::SeqCst), opens);
        assert_eq!(lifecycle.closes.load(Ordering::SeqCst), closes);

        utils.fs().write_file("/packages/pkg/mapper.config.json", r#"{ "version": 2 }"#).unwrap();
        session.did_change_watched_files(
            db,
            &ctx(),
            &[changed("/packages/pkg/mapper.config.json")],
        );
        session.wait_for_background_tasks();
        session.get_language_service(db, &ctx(), &main).unwrap();
        assert_eq!(lifecycle.opens.load(Ordering::SeqCst), opens + 1);
        assert_eq!(lifecycle.closes.load(Ordering::SeqCst), closes + 1);
        let content = session.snapshot().read_file(&config.file_name());
        assert_eq!(content.as_deref(), Some(r#"{ "version": 3 }"#));
        session.close();
    });
}

// contentmapper_test.go:575
#[test]
fn dynamic_content_mapper_refreshes_for_mixed_watch_batches() {
    tsrs_compiler::with_session(|db| {
        let excessive_events = || {
            let mut events: Vec<lsproto::FileEvent> =
                (0..1001).map(|i| changed(&format!("/home/project/noise-{i}.ts"))).collect();
            events[0] = changed("/home/project/mapper.config.json");
            events[1] = changed("/home/project/main.ts");
            events
        };
        let event = |name: &str, type_: lsproto::FileChangeType| lsproto::FileEvent {
            uri: uri(&format!("file://{name}")),
            type_,
        };
        let cases: Vec<(&str, Vec<lsproto::FileEvent>)> = vec![
            ("excessive events", excessive_events()),
            (
                "changed files make project fully dirty before mapper deletion",
                vec![
                    changed("/home/project/main.ts"),
                    changed("/home/project/app.box"),
                    event("/home/project/mapper.config.json", lsproto::FileChangeType::DELETED),
                ],
            ),
            (
                "changed files make project fully dirty before mapper creation",
                vec![
                    changed("/home/project/main.ts"),
                    changed("/home/project/app.box"),
                    event("/home/project/mapper.config.json", lsproto::FileChangeType::CREATED),
                ],
            ),
        ];
        for (name, events) in cases {
            let manifest =
                contentmappertest::package_json(contentmappertest::DYNAMIC_VERBATIM_MAPPER);
            let files = [
                (
                    "/home/project/tsconfig.json",
                    r#"{ "contentMappers": [{ "package": "mapper", "extensions": [".box"] }] }"#,
                ),
                ("/home/project/node_modules/mapper/package.json", manifest.as_str()),
                ("/home/project/mapper.config.json", r#"{ "version": 1 }"#),
                ("/home/project/app.box", "export const value = 1;\n"),
                ("/home/project/main.ts", r#"import { value } from "./app.box"; value;"#),
            ];
            let lifecycle = Arc::new(contentmappertest::ProjectLifecycle::default());
            let (session, _) = new_mapper_session(
                db,
                &files,
                session_options("/home/project", true),
                contentmappertest::new_spawner_with_project_lifecycle(Arc::clone(&lifecycle)),
            );

            let main = uri("file:///home/project/main.ts");
            session.did_open_file(
                db,
                &ctx(),
                main.clone(),
                1,
                file(&files, "/home/project/main.ts").to_string(),
                lsproto::LanguageKind::TYPE_SCRIPT,
            );
            session.get_language_service(db, &ctx(), &main).unwrap();
            assert_eq!(lifecycle.opens.load(Ordering::SeqCst), 1, "{name}");
            assert_eq!(lifecycle.closes.load(Ordering::SeqCst), 0, "{name}");

            session.did_change_watched_files(db, &ctx(), &events);
            session.wait_for_background_tasks();
            session.get_language_service(db, &ctx(), &main).unwrap();
            assert_eq!(lifecycle.closes.load(Ordering::SeqCst), 1, "{name}");
            assert_eq!(lifecycle.opens.load(Ordering::SeqCst), 2, "{name}");
            session.close();
        }
    });
}

// contentmapper_test.go:653
#[test]
fn unused_dynamic_content_mapper_is_not_opened() {
    tsrs_compiler::with_session(|db| {
        let manifest = contentmappertest::package_json(contentmappertest::DYNAMIC_VERBATIM_MAPPER);
        let files = [
            (
                "/home/project/tsconfig.json",
                r#"{ "contentMappers": [{ "package": "mapper", "extensions": [".box"] }] }"#,
            ),
            ("/home/project/node_modules/mapper/package.json", manifest.as_str()),
            ("/home/project/main.ts", "export const value = 1;"),
        ];
        let lifecycle = Arc::new(contentmappertest::ProjectLifecycle::default());
        let (session, _) = new_mapper_session(
            db,
            &files,
            session_options("/home/project", true),
            contentmappertest::new_spawner_with_project_lifecycle(Arc::clone(&lifecycle)),
        );

        let main = uri("file:///home/project/main.ts");
        session.did_open_file(
            db,
            &ctx(),
            main.clone(),
            1,
            file(&files, "/home/project/main.ts").to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        session.get_language_service(db, &ctx(), &main).unwrap();
        assert_eq!(lifecycle.opens.load(Ordering::SeqCst), 0);
        session.close();
    });
}

// contentmapper_test.go:679
#[test]
fn content_mappers_in_parallel_project_references() {
    tsrs_compiler::with_session(|db| {
        let manifest = contentmappertest::package_json(contentmappertest::TRANSFORMING_MAPPER);
        let files = [
            (
                "/home/project/tsconfig.json",
                r#"{
			"files": ["src/index.d.ts"],
			"references": [{ "path": "./a" }, { "path": "./b" }]
		}"#,
            ),
            ("/home/project/src/index.d.ts", "export {};"),
            (
                "/home/project/a/tsconfig.json",
                r#"{
			"compilerOptions": { "composite": true },
			"files": ["../src/index.d.ts"],
			"contentMappers": [{ "package": "mapper", "extensions": [".vue"] }]
		}"#,
            ),
            (
                "/home/project/b/tsconfig.json",
                r#"{
			"compilerOptions": { "composite": true },
			"files": ["../src/index.d.ts"],
			"contentMappers": [{ "package": "mapper", "extensions": [".svelte"] }]
		}"#,
            ),
            ("/home/project/node_modules/mapper/package.json", manifest.as_str()),
        ];
        let (session, utils) = new_mapper_session(
            db,
            &files,
            session_options("/home/project", true),
            contentmappertest::new_spawner(),
        );

        let index = uri("file:///home/project/src/index.d.ts");
        session.did_open_file(
            db,
            &ctx(),
            index,
            1,
            "export {};".to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        session.wait_for_background_tasks();
        let calls = utils.client().register_content_mapper_selectors_calls();
        assert!(calls.last().is_some(), "expected content mapper selectors to be registered");
        assert_eq!(
            calls.last().unwrap(),
            &vec![selector("**/*.svelte", ".svelte"), selector("**/*.vue", ".vue")]
        );
        session.close();
    });
}

// contentmapper_test.go:720
#[test]
fn content_mapper_open_file_excluded_by_config_change() {
    tsrs_compiler::with_session(|db| {
        let manifest = contentmappertest::package_json(contentmappertest::TRANSFORMING_MAPPER);
        let files = [
            (
                "/home/project/tsconfig.json",
                r#"{
			"compilerOptions": { "target": "es2020", "module": "esnext", "moduleResolution": "bundler", "strict": true },
			"include": ["src"],
			"contentMappers": [ { "package": "mapper", "extensions": [".box"] } ]
		}"#,
            ),
            ("/home/project/node_modules/mapper/package.json", manifest.as_str()),
            ("/home/project/src/app.box", "export const version = #{target};\n"),
            ("/home/project/src/main.ts", "export const main = true;\n"),
        ];
        let (session, utils) = new_mapper_session(
            db,
            &files,
            session_options("/home/project", true),
            contentmappertest::new_spawner(),
        );

        let box_uri = uri("file:///home/project/src/app.box");
        session.set_content_mapper_contributions(
            db,
            &ctx(),
            extension_contribution("/home/project"),
            Vec::new(),
        );
        session.did_open_file(
            db,
            &ctx(),
            box_uri.clone(),
            1,
            file(&files, "/home/project/src/app.box").to_string(),
            lsproto::LanguageKind("box".into()),
        );
        let language_service = session.get_language_service(db, &ctx(), &box_uri).unwrap();
        assert!(
            language_service.get_program().get_source_file("/home/project/src/app.box").is_some()
        );

        utils
        .fs()
        .write_file(
            "/home/project/tsconfig.json",
            r#"{
		"compilerOptions": { "target": "es2020", "module": "esnext", "moduleResolution": "bundler", "strict": true },
		"include": ["src/**/*.ts"],
		"contentMappers": [ { "package": "mapper", "extensions": [".box"] } ]
	}"#,
        )
        .unwrap();
        session.did_change_watched_files(db, &ctx(), &[changed("/home/project/tsconfig.json")]);
        session.wait_for_background_tasks();

        // The background update removes app.box from the configured project, but inferred
        // project cleanup is deferred until the next file open.
        assert!(session.snapshot().get_default_project(&box_uri).is_none());
        let main = uri("file:///home/project/src/main.ts");
        session.did_open_file(
            db,
            &ctx(),
            main,
            1,
            file(&files, "/home/project/src/main.ts").to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );

        let language_service = session.get_language_service(db, &ctx(), &box_uri).unwrap();
        let default_project = session.snapshot().get_default_project(&box_uri);
        assert!(default_project.is_some(), "expected a default project for the open app.box");
        assert_eq!(default_project.unwrap().kind, Kind::Inferred);
        let box_file = language_service.get_program().get_source_file("/home/project/src/app.box");
        assert!(box_file.is_some(), "expected the open app.box in the inferred project");
        let box_file = box_file.unwrap();
        assert!(
            !box_file.content_mapper().is_empty(),
            "expected app.box to retain its content mapper"
        );
        assert!(
            !box_file.text().contains("#{target}"),
            "expected app.box to be transformed: {:?}",
            box_file.text()
        );
        session.close();
    });
}

// contentmapper_test.go:787
#[test]
fn content_mapper_removal_with_open_file() {
    tsrs_compiler::with_session(|db| {
        let manifest = contentmappertest::package_json(contentmappertest::TRANSFORMING_MAPPER);
        let files = [
            (
                "/home/project/tsconfig.json",
                r#"{
			"compilerOptions": { "target": "es2020", "module": "esnext", "moduleResolution": "bundler" },
			"contentMappers": [ { "package": "mapper", "extensions": [".box"] } ]
		}"#,
            ),
            ("/home/project/node_modules/mapper/package.json", manifest.as_str()),
            ("/home/project/app.box", "export const version = #{target};\n"),
        ];
        let spawner = recording_spawner();
        let (session, utils) = new_mapper_session(
            db,
            &files,
            session_options("/home/project", true),
            Arc::clone(&spawner) as Arc<dyn Spawner>,
        );

        let box_uri = uri("file:///home/project/app.box");
        session.did_open_file(
            db,
            &ctx(),
            box_uri.clone(),
            1,
            file(&files, "/home/project/app.box").to_string(),
            lsproto::LanguageKind("box".into()),
        );
        let language_service = session.get_language_service(db, &ctx(), &box_uri).unwrap();
        assert_ne!(
            language_service
                .get_program()
                .get_source_file("/home/project/app.box")
                .unwrap()
                .content_mapper(),
            ""
        );
        assert_eq!(spawner.spawns.load(Ordering::SeqCst), 1);
        assert_eq!(spawner.closes.load(Ordering::SeqCst), 0);
        for version in 2..=4 {
            session.did_change_file(
                db,
                &ctx(),
                box_uri.clone(),
                version,
                whole(&format!("export const version = {version};\n")),
            );
            session.get_language_service(db, &ctx(), &box_uri).unwrap();
            assert_eq!(
                spawner.spawns.load(Ordering::SeqCst),
                1,
                "snapshot clone should reuse the mapper process"
            );
            assert_eq!(
                spawner.closes.load(Ordering::SeqCst),
                0,
                "snapshot clone should preserve overlapping ownership"
            );
        }
        let release_old_snapshot = session
            .with_language_service_and_snapshot(db, &ctx(), &box_uri, |_, _| {
                Ok(Some(Box::new(|| Ok(()))))
            })
            .unwrap()
            .unwrap();

        utils
            .fs()
            .write_file(
                "/home/project/tsconfig.json",
                r#"{
		"compilerOptions": { "target": "es2020", "module": "esnext", "moduleResolution": "bundler" }
	}"#,
            )
            .unwrap();
        session.did_change_watched_files(db, &ctx(), &[changed("/home/project/tsconfig.json")]);

        let err = session.get_language_service(db, &ctx(), &box_uri).err().unwrap();
        assert!(err.message.contains("no project found"), "{}", err.message);
        assert!(
            session.snapshot().get_file("/home/project/app.box").is_some(),
            "overlay should remain until didClose"
        );
        assert!(
            session.snapshot().get_default_project(&box_uri).is_none(),
            "unsupported file should not be in a project"
        );

        session.wait_for_background_tasks();
        assert_eq!(
            spawner.closes.load(Ordering::SeqCst),
            0,
            "live old snapshot should retain the mapper process"
        );
        release_old_snapshot().unwrap();
        assert_eq!(
            spawner.closes.load(Ordering::SeqCst),
            1,
            "process should close after the final live snapshot is released"
        );
        let calls = utils.client().register_content_mapper_selectors_calls();
        assert!(!calls.is_empty(), "expected content mapper registration updates");
        assert!(
            calls.last().unwrap().is_empty(),
            "expected content mapper selectors to be unregistered"
        );

        session.did_close_file(db, &ctx(), box_uri.clone());
        let err = session.get_language_service(db, &ctx(), &box_uri).err().unwrap();
        assert!(err.message.contains("no project found"), "{}", err.message);
        session.close();
    });
}

// contentmapper_test.go:857
#[test]
fn content_mapper_process_shared_across_projects() {
    tsrs_compiler::with_session(|db| {
        let config = |extension: &str| {
            format!(
                r#"{{
			"compilerOptions": {{ "target": "es2020", "module": "esnext", "moduleResolution": "bundler" }},
			"contentMappers": [ {{ "package": "mapper", "extensions": ["{extension}"] }} ]
		}}"#
            )
        };
        let manifest = contentmappertest::package_json(contentmappertest::TRANSFORMING_MAPPER);
        let (a_config, b_config) = (config(".box"), config(".panel"));
        let files = [
            ("/home/a/tsconfig.json", a_config.as_str()),
            ("/home/a/node_modules/mapper/package.json", manifest.as_str()),
            ("/home/a/app.box", "export const a = 1;\n"),
            ("/home/b/tsconfig.json", b_config.as_str()),
            ("/home/b/node_modules/mapper/package.json", manifest.as_str()),
            ("/home/b/app.panel", "export const b = 1;\n"),
        ];
        let spawner = recording_spawner();
        let (session, utils) = new_mapper_session(
            db,
            &files,
            session_options("/home", true),
            Arc::clone(&spawner) as Arc<dyn Spawner>,
        );

        let a_uri = uri("file:///home/a/app.box");
        let b_uri = uri("file:///home/b/app.panel");
        session.did_open_file(
            db,
            &ctx(),
            a_uri.clone(),
            1,
            file(&files, "/home/a/app.box").to_string(),
            lsproto::LanguageKind("box".into()),
        );
        session.get_language_service(db, &ctx(), &a_uri).unwrap();
        session.did_open_file(
            db,
            &ctx(),
            b_uri.clone(),
            1,
            file(&files, "/home/b/app.panel").to_string(),
            lsproto::LanguageKind("panel".into()),
        );
        session.get_language_service(db, &ctx(), &b_uri).unwrap();
        assert_eq!(
            spawner.spawns.load(Ordering::SeqCst),
            1,
            "same mapper identity should share one process"
        );

        utils.fs().write_file("/home/a/tsconfig.json", "{}").unwrap();
        session.did_change_watched_files(db, &ctx(), &[changed("/home/a/tsconfig.json")]);
        let err = session.get_language_service(db, &ctx(), &a_uri).err().unwrap();
        assert!(err.message.contains("no project found"), "{}", err.message);
        assert_eq!(
            spawner.closes.load(Ordering::SeqCst),
            0,
            "second project still owns the shared process"
        );

        utils.fs().write_file("/home/b/tsconfig.json", "{}").unwrap();
        session.did_change_watched_files(db, &ctx(), &[changed("/home/b/tsconfig.json")]);
        let err = session.get_language_service(db, &ctx(), &b_uri).err().unwrap();
        assert!(err.message.contains("no project found"), "{}", err.message);
        assert_eq!(
            spawner.closes.load(Ordering::SeqCst),
            1,
            "final project owner should close the shared process"
        );
        session.close();
    });
}

// contentmapper_test.go:909
#[test]
fn content_mapper_inferred_project_uses_extension_contributions() {
    tsrs_compiler::with_session(|db| {
        let manifest = contentmappertest::package_json(contentmappertest::TRANSFORMING_MAPPER);
        let files = [
            (
                "/home/configured/tsconfig.json",
                r#"{
			"compilerOptions": { "target": "es2020", "module": "esnext", "moduleResolution": "bundler" },
			"contentMappers": [ { "package": "mapper", "extensions": [".box"] } ]
		}"#,
            ),
            ("/home/configured/node_modules/mapper/package.json", manifest.as_str()),
            ("/home/configured/main.ts", "export const main = true;\n"),
            ("/home/loose/app.box", "export const version = #{target};\n"),
        ];
        let (session, _) = new_mapper_session(
            db,
            &files,
            session_options("/home", true),
            contentmappertest::new_spawner(),
        );

        let configured = uri("file:///home/configured/main.ts");
        session.did_open_file(
            db,
            &ctx(),
            configured.clone(),
            1,
            file(&files, "/home/configured/main.ts").to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        session.get_language_service(db, &ctx(), &configured).unwrap();

        let box_uri = uri("file:///home/loose/app.box");
        session.did_open_file(
            db,
            &ctx(),
            box_uri.clone(),
            1,
            file(&files, "/home/loose/app.box").to_string(),
            lsproto::LanguageKind("box".into()),
        );
        let err = session.get_language_service(db, &ctx(), &box_uri).err().unwrap();
        assert!(
            err.message.contains("no project found"),
            "configured mapper must not leak into inferred projects: {}",
            err.message
        );
        session.set_content_mapper_contributions(
            db,
            &ctx(),
            extension_contribution("/home"),
            vec![box_uri.clone()],
        );
        let language_service = session.get_language_service(db, &ctx(), &box_uri).unwrap();
        let default_project = session.snapshot().get_default_project(&box_uri);
        assert!(default_project.is_some(), "expected a default project for the loose app.box");
        assert_eq!(default_project.unwrap().kind, Kind::Inferred);
        let box_file = language_service.get_program().get_source_file("/home/loose/app.box");
        assert!(box_file.is_some(), "expected loose app.box in the inferred project");
        let box_file = box_file.unwrap();
        assert!(
            !box_file.content_mapper().is_empty(),
            "expected loose app.box to use the extension contribution"
        );
        assert!(
            !box_file.text().contains("#{target}"),
            "expected loose app.box to be transformed: {:?}",
            box_file.text()
        );
        session.close();
    });
}

// contentmapper_test.go:1037
#[test]
fn content_mapper_created_file_adopted_by_configured_project() {
    tsrs_compiler::with_session(|db| {
        // A content-mapped file created while the server is running must be adopted by the
        // configured project: the created-file root matching has to account for the content
        // mapper extensions, otherwise the file falls into the inferred project until a full
        // project reload.
        let manifest = contentmappertest::package_json(contentmappertest::TRANSFORMING_MAPPER);
        let files = [
            (
                "/home/project/tsconfig.json",
                r#"{
			"compilerOptions": { "target": "es2020", "module": "esnext", "moduleResolution": "bundler" },
			"contentMappers": [ { "package": "mapper", "extensions": [".box"] } ]
		}"#,
            ),
            ("/home/project/node_modules/mapper/package.json", manifest.as_str()),
            ("/home/project/main.ts", "export const main = true;\n"),
        ];
        let (session, utils) = new_mapper_session(
            db,
            &files,
            session_options("/home/project", true),
            contentmappertest::new_spawner(),
        );

        let main = uri("file:///home/project/main.ts");
        session.did_open_file(
            db,
            &ctx(),
            main.clone(),
            1,
            file(&files, "/home/project/main.ts").to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        session.get_language_service(db, &ctx(), &main).unwrap();

        utils
            .fs()
            .write_file("/home/project/new.box", "export const version = #{target};\n")
            .unwrap();
        session.did_change_watched_files(
            db,
            &ctx(),
            &[lsproto::FileEvent {
                uri: uri("file:///home/project/new.box"),
                type_: lsproto::FileChangeType::CREATED,
            }],
        );
        let box_uri = uri("file:///home/project/new.box");
        session.did_open_file(
            db,
            &ctx(),
            box_uri.clone(),
            1,
            "export const version = #{target};\n".to_string(),
            lsproto::LanguageKind("box".into()),
        );
        let language_service = session.get_language_service(db, &ctx(), &box_uri).unwrap();
        let default_project = session.snapshot().get_default_project(&box_uri);
        assert!(default_project.is_some(), "expected a default project for the created new.box");
        assert_eq!(default_project.unwrap().kind, Kind::Configured);
        let box_file = language_service.get_program().get_source_file("/home/project/new.box");
        assert!(box_file.is_some(), "expected new.box in the configured project");
        assert!(
            !box_file.unwrap().text().contains("#{target}"),
            "expected new.box to be transformed: {:?}",
            box_file.unwrap().text()
        );
        session.close();
    });
}
#[test]
fn content_mapper_project_reference_supplemental() {
    tsrs_compiler::with_session(|db| {
        let manifest = contentmappertest::package_json(contentmappertest::SUPPLEMENTAL_MAPPER);
        let files: &[(&str, &str)] = &[
            (
                "/home/project/tsconfig.json",
                r#"{
            "compilerOptions": { "composite": true, "emitDeclarationOnly": true, "outDir": "dist", "module": "esnext", "moduleResolution": "bundler", "strict": true, "types": [] },
            "files": ["test.ts"], "references": [{"path": "./lib"}]
        }"#,
            ),
            (
                "/home/project/lib/tsconfig.json",
                r#"{
            "compilerOptions": { "composite": true, "emitDeclarationOnly": true, "outDir": "dist", "module": "esnext", "moduleResolution": "bundler", "strict": true, "types": [] },
            "contentMappers": [{ "package": "mapper", "extensions": [".foo"] }], "include": ["*.foo"]
        }"#,
            ),
            ("/home/project/node_modules/mapper/package.json", &manifest),
            ("/home/project/lib/greet.foo", "import './dependency.foo'; export {};"),
            ("/home/project/lib/dependency.foo", "export {};"),
            ("/home/project/test.ts", "import \"./lib/greet.foo\"; export {};"),
        ];
        let (session, _) = new_mapper_session(
            db,
            files,
            session_options("/home/project", true),
            contentmappertest::new_spawner(),
        );
        let main = uri("file:///home/project/test.ts");
        session.did_open_file(
            db,
            &ctx(),
            main.clone(),
            1,
            file(files, "/home/project/test.ts").to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        let service = session.get_language_service(db, &ctx(), &main).unwrap();
        let program = service.get_program();
        let mapped = program.get_source_file("/home/project/lib/greet.foo").unwrap();
        assert_eq!(mapped.supplemental_source_files().len(), 1);
        assert!(program.get_source_file("/home/project/lib/dependency.foo").is_some());
        assert_eq!(program.get_options_diagnostics().len(), 0);
        assert!(!program.source_file_may_be_emitted(mapped, false));
        assert!(!program.source_file_may_be_emitted(mapped.supplemental_source_files()[0], false));
        assert!(program.source_file_may_be_emitted(
            program.get_source_file("/home/project/test.ts").unwrap(),
            false
        ));
        session.close();
    });
}

#[test]
fn content_mapper_project_reference_configuration() {
    tsrs_compiler::with_session(|db| {
        let manifest = contentmappertest::package_json(contentmappertest::TRANSFORMING_MAPPER);
        let root_manifest = contentmappertest::package_json(contentmappertest::VERBATIM_MAPPER);
        for mappers in [
            "[]",
            r#"[{"package":"root-mapper","extensions":[".foo"],"include":["src"]}]"#,
            r#"[{"package":"root-mapper","extensions":[".bar"]}]"#,
            r#"[{"package":"mapper","extensions":[".foo"]}]"#,
            r#"[{"package":"root-mapper","extensions":[".foo"]}]"#,
        ] {
            let root_config = format!(
                r#"{{
            "compilerOptions": {{"target":"es2020", "module":"esnext", "moduleResolution":"bundler", "strict":true, "types":[]}},
            "contentMappers": {mappers}, "files":["main.ts"], "references":[{{"path":"./lib"}}]
        }}"#
            );
            let files: &[(&str, &str)] = &[
                ("/home/project/tsconfig.json", &root_config),
                (
                    "/home/project/lib/tsconfig.json",
                    r#"{
                "compilerOptions": {"target":"es2022", "composite":true, "outDir":"dist", "module":"esnext", "moduleResolution":"bundler", "strict":true, "types":[]},
                "contentMappers": [{"package":"mapper", "extensions":[".foo"], "include":["*.foo"]}], "include":["*.foo","*.ts"]
            }"#,
                ),
                ("/home/project/node_modules/mapper/package.json", &manifest),
                ("/home/project/node_modules/root-mapper/package.json", &root_manifest),
                (
                    "/home/project/main.ts",
                    r#"import { version } from "./lib/greet.foo"; export const result: number = version;"#,
                ),
                (
                    "/home/project/lib/greet.foo",
                    "import './ignored/hidden.foo';\nexport { version } from './helper.foo';\n",
                ),
                ("/home/project/lib/helper.foo", "export const version = #{target};\n"),
                ("/home/project/lib/ignored/hidden.foo", "export {};"),
            ];
            let (session, _) = new_mapper_session(
                db,
                files,
                session_options("/home/project", true),
                contentmappertest::new_spawner(),
            );
            let main = uri("file:///home/project/main.ts");
            session.did_open_file(
                db,
                &ctx(),
                main.clone(),
                1,
                file(files, "/home/project/main.ts").to_string(),
                lsproto::LanguageKind::TYPE_SCRIPT,
            );
            let verify = |edited| {
                let service = session.get_language_service(db, &ctx(), &main).unwrap();
                let program = service.get_program();
                let helper = program.get_source_file("/home/project/lib/helper.foo").unwrap();
                assert!(
                    helper.text().contains("export const version = 9;"),
                    "{mappers}: {}",
                    helper.text()
                );
                assert_eq!(helper.text().contains("export const edited = true;"), edited);
                assert_eq!(
                    program.get_content_mapper(helper).unwrap().definition.package,
                    "mapper"
                );
                assert_eq!(
                    program.content_mapper_extension_for_file_name(helper.file_name()),
                    ".foo"
                );
                assert!(program.get_source_file("/home/project/lib/ignored/hidden.foo").is_none());
                assert_eq!(program.get_program_diagnostics().len(), 0);
                assert_eq!(
                    program
                        .get_semantic_diagnostics(
                            &ctx(),
                            program.get_source_file("/home/project/main.ts")
                        )
                        .len(),
                    0
                );
            };
            verify(false);
            let helper = uri("file:///home/project/lib/helper.foo");
            session.did_open_file(
                db,
                &ctx(),
                helper.clone(),
                1,
                file(files, "/home/project/lib/helper.foo").to_string(),
                lsproto::LanguageKind("foo".into()),
            );
            session.did_change_file(
                db,
                &ctx(),
                helper,
                2,
                whole("export const version = #{target};\nexport const edited = true;\n"),
            );
            verify(true);
            session.close();
        }
    });
}

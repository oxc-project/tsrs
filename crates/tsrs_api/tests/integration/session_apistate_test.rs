// Port of tsc/internal/api/session_apistate_test.go: API sessions attached to a language server's project
// session (`Session::new_lsp_session`, `getCurrentLanguageServerSnapshot`). Requests go through `handle_request`, so
// the params are decoded as on the wire.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use tsrs_core::context::Context;
use tsrs_core::json::{self, Value};
use tsrs_core::tspath::Path;
use tsrs_lsproto as lsproto;
use tsrs_project::{SessionInit, SessionOptions};
use tsrs_vfs::{FS, bundled, vfstest, wrapvfs};

use tsrs_api::handler::{ApiResult, Handler, Response};
use tsrs_api::session::{Session, SessionOptions as ApiSessionOptions};

// projecttestutil.go Setup / GetSessionInitOptions (no client, ATA or watches: these tests drive the
// project session directly).
fn setup_in<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    files: &[(&str, &str)],
    current_directory: &str,
) -> (Arc<tsrs_project::Session<'db>>, Arc<dyn FS>) {
    let fs = test_fs(files);
    (new_project_session(db, Arc::clone(&fs), current_directory), fs)
}

fn test_fs(files: &[(&str, &str)]) -> Arc<dyn FS> {
    Arc::new(bundled::wrap_fs(Arc::new(vfstest::from_map(
        files.iter().map(|(k, v)| (k.to_string(), vfstest::MapFile::from(v.to_string()))),
        false, /*useCaseSensitiveFileNames*/
    ))))
}

fn new_project_session<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    fs: Arc<dyn FS>,
    current_directory: &str,
) -> Arc<tsrs_project::Session<'db>> {
    tsrs_project::new_session(
        db,
        &SessionInit {
            background_ctx: Context::background(),
            options: Arc::new(SessionOptions {
                current_directory: current_directory.to_string(),
                default_library_path: bundled::lib_path(),
                typings_location: "/home/src/Library/Caches/typescript".to_string(),
                position_encoding: lsproto::PositionEncodingKind::UTF8,
                ..Default::default()
            }),
            fs,
            client: None,
            logger: None,
            npm_executor: None,
            spawner: None,
            content_mapper_logger: None,
            parse_cache: None,
            content_mapped_parse_cache: None,
        },
    )
}

pub fn setup<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    files: &[(&str, &str)],
) -> (Arc<tsrs_project::Session<'db>>, Arc<dyn FS>) {
    setup_in(db, files, "/")
}

fn get_current(session: &Session<'_>, params: &str) -> ApiResult<Value> {
    match session.handle_request("getCurrentLanguageServerSnapshot", params.as_bytes())? {
        Response::Json(text) => Ok(json::unmarshal(&text).unwrap()),
        Response::Binary(_) => panic!("unexpected binary response"),
    }
}

fn get<'a>(v: &'a Value, path: &str) -> &'a Value {
    path.split('.').fold(v, |cur, key| match cur {
        Value::Object(o) => o.get(key).unwrap_or_else(|| panic!("missing {key} in {cur:?}")),
        Value::Array(a) => &a[key.parse::<usize>().unwrap()],
        _ => panic!("cannot index {key} in {cur:?}"),
    })
}

fn len(v: &Value) -> usize {
    match v {
        Value::Array(a) => a.len(),
        _ => panic!("not an array: {v:?}"),
    }
}

fn str_of(v: &Value) -> &str {
    match v {
        Value::String(s) => s,
        _ => panic!("not a string: {v:?}"),
    }
}

fn handle(response: &Value) -> u64 {
    match get(response, "snapshot") {
        Value::Number(n) => *n as u64,
        other => panic!("not a snapshot handle: {other:?}"),
    }
}

fn project_handle(project: &Value) -> tsrs_project::Handle {
    match get(project, "handle") {
        Value::Number(n) => tsrs_project::Handle(*n as u64),
        other => panic!("not a project handle: {other:?}"),
    }
}

fn open_projects(session: &Session<'_>) -> usize {
    session.language_server.lock().unwrap().open_state.open_projects.len()
}

fn open_files(session: &Session<'_>) -> usize {
    session.language_server.lock().unwrap().open_state.open_files.len()
}

fn configured_project<'db>(
    project_session: &tsrs_project::Session<'db>,
    config_file_name: &str,
) -> Option<tsrs_project::dirty::Shared<tsrs_project::Project<'db>>> {
    project_session
        .snapshot()
        .project_collection
        .configured_project(&Path::from(config_file_name.to_string()))
}

fn synthetic_projects(project_session: &tsrs_project::Session<'_>) -> usize {
    project_session.snapshot().project_collection.synthetic_projects().len()
}

fn file_uri(file_name: &str) -> lsproto::DocumentUri {
    tsrs_ls::lsconv::file_name_to_document_uri(file_name)
}

fn did_change_watched_file<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    project_session: &tsrs_project::Session<'db>,
    file_name: &str,
) {
    project_session.did_change_watched_files(
        db,
        &Context::background(),
        &[lsproto::FileEvent { uri: file_uri(file_name), type_: lsproto::FileChangeType::CHANGED }],
    );
}

fn create_program(file_name: &str) -> String {
    format!(
        r#"{{"changes":{{"createPrograms":[{{"rootFiles":["{file_name}"],"compilerOptions":{{"noLib":true}}}}]}}}}"#
    )
}

// session_apistate_test.go:32
#[test]
fn get_current_language_server_snapshot_adopts_changes() {
    tsrs_compiler::with_session(|db| {
        const CONFIG_FILE_NAME: &str = "/home/projects/p/tsconfig.json";
        const FILE_NAME: &str = "/home/projects/p/src/index.ts";
        let (project_session, fs) = setup(
            db,
            &[
                (CONFIG_FILE_NAME, r#"{ "compilerOptions": { "strict": true } }"#),
                (FILE_NAME, "export const x = 1;"),
            ],
        );

        let session = Session::new_lsp_session(Arc::clone(&project_session), false);
        let response = get_current(
            &session,
            &format!(r#"{{"changes":{{"openProjects":["{CONFIG_FILE_NAME}"]}}}}"#),
        )
        .unwrap();
        assert_eq!(open_projects(&session), 1);
        assert_eq!(handle(&response), project_session.snapshot().id());
        let project = project_handle(get(&response, "projects.0"));
        assert!(project.0 != 0);
        assert!(configured_project(&project_session, CONFIG_FILE_NAME).is_some());
        fs.write_file(FILE_NAME, "export const x = 2;").unwrap();
        did_change_watched_file(db, &project_session, FILE_NAME);
        let dirty =
            get_current(&session, &format!(r#"{{"baseSnapshot":{}}}"#, handle(&response))).unwrap();
        assert!(configured_project(&project_session, CONFIG_FILE_NAME).unwrap().is_dirty());

        let unchanged = get_current(
            &session,
            &format!(
                r#"{{"baseSnapshot":{},"changes":{{"openProjects":["{CONFIG_FILE_NAME}"]}}}}"#,
                handle(&dirty)
            ),
        )
        .unwrap();
        assert_eq!(get(&unchanged, "projects.0.dirty"), &Value::Bool(false));
        assert_eq!(project_handle(get(&unchanged, "projects.0")), project);
        assert_eq!(open_projects(&session), 1);

        let removed = get_current(
            &session,
            &format!(
                r#"{{"baseSnapshot":{},"changes":{{"closeProjects":["{CONFIG_FILE_NAME}"]}}}}"#,
                handle(&unchanged)
            ),
        )
        .unwrap();
        assert_eq!(len(get(&removed, "projects")), 0);
        let removed_projects = get(&removed, "changes.removedProjects");
        assert_eq!(len(removed_projects), 1);
        assert_eq!(str_of(get(removed_projects, "0")), CONFIG_FILE_NAME);
        assert_eq!(open_projects(&session), 0);
        let Err(err) = session.snapshot_data(handle(&removed)).unwrap().get_project(project) else {
            panic!("project {} found in the snapshot that removed it", project.0)
        };
        assert!(err.to_string().contains("not found"), "{err}");
        assert!(session.snapshot_data(handle(&response)).unwrap().get_project(project).is_ok());

        session.close();
        assert_eq!(open_projects(&session), 0);
        assert!(configured_project(&project_session, CONFIG_FILE_NAME).is_none());
        project_session.close();
    });
}

fn standalone_session(db: tsrs_compiler::ProgramDb<'_>) -> Arc<Session<'_>> {
    let fs: Arc<dyn FS> = Arc::new(bundled::wrap_fs(Arc::new(vfstest::from_map(
        std::iter::empty::<(String, vfstest::MapFile)>(),
        false,
    ))));
    Session::new(db, ApiSessionOptions::new("/".to_string(), bundled::lib_path(), fs, false))
}

// session_apistate_test.go:91
#[test]
fn get_current_language_server_snapshot_rejects_standalone_session() {
    tsrs_compiler::with_session(|db| {
        let session = standalone_session(db);

        let err = get_current(&session, "{}").unwrap_err();
        assert!(err.to_string().contains("requires an LSP-connected API session"), "{err}");
        session.close();
    });
}

// session_apistate_test.go:102 (Go calls toAPISnapshotRequest directly; createSnapshot reaches it first)
#[test]
fn open_project_rejects_reserved_project_id() {
    tsrs_compiler::with_session(|db| {
        let session = standalone_session(db);

        let err = session
            .handle_request("createSnapshot", br#"{"openProjects":["/dev/null/inferred"]}"#)
            .unwrap_err();
        assert!(err.to_string().contains("invalid configured project ID"), "{err}");
        session.close();
    });
}

// session_apistate_test.go:115
#[test]
fn get_current_language_server_snapshot_close_and_reopen_project() {
    tsrs_compiler::with_session(|db| {
        const CONFIG_FILE_NAME: &str = "/home/projects/p/tsconfig.json";
        let (project_session, _) = setup(db, &[(CONFIG_FILE_NAME, "{}")]);

        let session = Session::new_lsp_session(Arc::clone(&project_session), false);
        get_current(
            &session,
            &format!(r#"{{"changes":{{"openProjects":["{CONFIG_FILE_NAME}"]}}}}"#),
        )
        .unwrap();

        get_current(
        &session,
        &format!(
            r#"{{"changes":{{"closeProjects":["{CONFIG_FILE_NAME}"],"openProjects":["{CONFIG_FILE_NAME}"]}}}}"#
        ),
    )
    .unwrap();
        assert_eq!(open_projects(&session), 1);
        assert!(configured_project(&project_session, CONFIG_FILE_NAME).is_some());

        get_current(
            &session,
            &format!(r#"{{"changes":{{"closeProjects":["{CONFIG_FILE_NAME}"]}}}}"#),
        )
        .unwrap();
        assert_eq!(open_projects(&session), 0);
        session.close();
        project_session.close();
    });
}

// session_apistate_test.go:148
#[test]
fn get_current_language_server_snapshot_close_and_reopen_file() {
    tsrs_compiler::with_session(|db| {
        const FILE_NAME: &str = "/home/projects/p/index.ts";
        let (project_session, _) = setup(
            db,
            &[("/home/projects/p/tsconfig.json", "{}"), (FILE_NAME, "export const value = 1;")],
        );
        let session = Session::new_lsp_session(Arc::clone(&project_session), false);
        get_current(&session, &format!(r#"{{"changes":{{"openFiles":["{FILE_NAME}"]}}}}"#))
            .unwrap();

        get_current(
            &session,
            &format!(
                r#"{{"changes":{{"closeFiles":["{FILE_NAME}"],"openFiles":["{FILE_NAME}"]}}}}"#
            ),
        )
        .unwrap();
        assert_eq!(open_files(&session), 1);
        assert!(project_session.snapshot().get_default_project(&file_uri(FILE_NAME)).is_some());

        get_current(&session, &format!(r#"{{"changes":{{"closeFiles":["{FILE_NAME}"]}}}}"#))
            .unwrap();
        assert_eq!(open_files(&session), 0);
        session.close();
        project_session.close();
    });
}

// session_apistate_test.go:181
#[test]
fn get_current_language_server_snapshot_flushes_pending_lsp_changes() {
    tsrs_compiler::with_session(|db| {
        const FILE_NAME: &str = "/home/projects/p/index.ts";
        let (project_session, _) = setup(db, &[(FILE_NAME, "export const value: string = 1;")]);

        project_session.did_open_file(
            db,
            &Context::background(),
            file_uri(FILE_NAME),
            1,
            r#"export const value: string = "ok";"#.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );

        let session = Session::new_lsp_session(Arc::clone(&project_session), false);
        let response = get_current(&session, "{}").unwrap();
        assert_eq!(handle(&response), project_session.snapshot().id());

        let snapshot = session.snapshot_data(handle(&response)).unwrap();
        assert_eq!(
            snapshot.snapshot.get_file(FILE_NAME).unwrap().content(),
            r#"export const value: string = "ok";"#
        );
        drop(snapshot);
        session.close();
        project_session.close();
    });
}

// session_apistate_test.go:209
#[test]
fn get_current_language_server_snapshot_reports_opened_files_in_request_order() {
    tsrs_compiler::with_session(|db| {
        const CONFIGURED_FILE: &str = "/home/projects/p/index.ts";
        const INFERRED_FILE: &str = "/home/projects/loose.ts";
        let (project_session, fs) = setup(
            db,
            &[
                ("/home/projects/p/tsconfig.json", "{}"),
                (CONFIGURED_FILE, "export const configured = 1;"),
                (INFERRED_FILE, "export const inferred = 1;"),
            ],
        );
        let session = Session::new_lsp_session(Arc::clone(&project_session), false);

        let changes = format!(r#"{{"openFiles":["{INFERRED_FILE}","{CONFIGURED_FILE}"]}}"#);
        let first = get_current(&session, &format!(r#"{{"changes":{changes}}}"#)).unwrap();
        let opened = get(&first, "operation.openedFiles");
        assert_eq!(len(opened), 2);
        assert_eq!(str_of(get(opened, "0.project")), "/dev/null/inferred");
        assert_eq!(str_of(get(opened, "1.project")), "/home/projects/p/tsconfig.json");
        fs.write_file(CONFIGURED_FILE, "export const configured = 2;").unwrap();
        did_change_watched_file(db, &project_session, CONFIGURED_FILE);
        let dirty =
            get_current(&session, &format!(r#"{{"baseSnapshot":{}}}"#, handle(&first))).unwrap();
        assert!(
            configured_project(&project_session, "/home/projects/p/tsconfig.json")
                .unwrap()
                .is_dirty()
        );

        let reopened = get_current(
            &session,
            &format!(r#"{{"baseSnapshot":{},"changes":{changes}}}"#, handle(&dirty)),
        )
        .unwrap();
        assert_eq!(get(&reopened, "operation.openedFiles"), opened);
        assert!(
            !configured_project(&project_session, "/home/projects/p/tsconfig.json")
                .unwrap()
                .is_dirty()
        );
        assert_eq!(open_files(&session), 2);
        session.close();
        project_session.close();
    });
}

// session_apistate_test.go:250
#[test]
fn get_current_language_server_snapshot_creates_and_removes_programs() {
    tsrs_compiler::with_session(|db| {
        const FILE_NAME: &str = "/home/projects/p/index.ts";
        let (project_session, _) = setup(db, &[(FILE_NAME, "export const value = 1;")]);

        let session = Session::new_lsp_session(Arc::clone(&project_session), false);
        let created = get_current(&session, &create_program(FILE_NAME)).unwrap();
        assert_eq!(len(get(&created, "projects")), 1);
        assert_eq!(synthetic_projects(&project_session), 1);

        let removed = get_current(
            &session,
            r#"{"changes":{"removePrograms":["/dev/null/synthetic/1","/dev/null/synthetic/1"]}}"#,
        )
        .unwrap();
        assert_eq!(len(get(&removed, "projects")), 0);
        assert_eq!(synthetic_projects(&project_session), 0);
        session.close();
        project_session.close();
    });
}

// session_apistate_test.go:281
#[test]
fn open_file_preserves_windows_drive_letter_case() {
    tsrs_compiler::with_session(|db| {
        const FILE_NAME: &str = "D:/repo/index.ts";
        let (project_session, _) = setup_in(
            db,
            &[("D:/repo/tsconfig.json", "{}"), (FILE_NAME, "export const value = 1;")],
            "D:/repo",
        );

        let session = Session::new_lsp_session(Arc::clone(&project_session), false);
        let response =
            get_current(&session, &format!(r#"{{"changes":{{"openFiles":["{FILE_NAME}"]}}}}"#))
                .unwrap();

        let project = project_handle(get(&response, "projects.0"));
        let snapshot = session.snapshot_data(handle(&response)).unwrap();
        let program = snapshot.get_program(project).unwrap();
        assert_eq!(program.get_source_file(FILE_NAME).unwrap().file_name(), FILE_NAME);
        drop(snapshot);
        session.close();
        project_session.close();
    });
}

// session_apistate_test.go:311
#[test]
fn closing_api_session_removes_created_language_server_programs() {
    tsrs_compiler::with_session(|db| {
        const FILE_NAME: &str = "/home/projects/p/index.ts";
        let (project_session, _) = setup(db, &[(FILE_NAME, "export const value = 1;")]);

        let session = Session::new_lsp_session(Arc::clone(&project_session), false);
        get_current(&session, &create_program(FILE_NAME)).unwrap();
        assert_eq!(synthetic_projects(&project_session), 1);

        session.close();
        assert_eq!(synthetic_projects(&project_session), 0);
        project_session.close();
    });
}

// session_apistate_test.go:334
#[test]
fn language_server_program_ownership_is_isolated_by_api_session() {
    tsrs_compiler::with_session(|db| {
        const FILE_NAME: &str = "/home/projects/p/index.ts";
        let (project_session, _) = setup(db, &[(FILE_NAME, "export const value = 1;")]);

        let owner = Session::new_lsp_session(Arc::clone(&project_session), false);
        get_current(&owner, &create_program(FILE_NAME)).unwrap();

        let other = Session::new_lsp_session(Arc::clone(&project_session), false);
        get_current(&other, r#"{"changes":{"removePrograms":["/dev/null/synthetic/1"]}}"#).unwrap();
        assert_eq!(synthetic_projects(&project_session), 1);

        other.close();
        assert_eq!(synthetic_projects(&project_session), 1);
        owner.close();
        assert_eq!(synthetic_projects(&project_session), 0);
        project_session.close();
    });
}

// session_apistate_test.go:367
#[test]
fn language_server_program_reconfiguration_is_isolated_by_api_session() {
    tsrs_compiler::with_session(|db| {
        const FILE_NAME: &str = "/home/projects/p/index.ts";
        let (project_session, _) = setup(db, &[(FILE_NAME, "export const value = 1;")]);

        let owner = Session::new_lsp_session(Arc::clone(&project_session), false);
        let created = get_current(&owner, &create_program(FILE_NAME)).unwrap();
        let program_id = str_of(get(&created, "projects.0.id")).to_string();

        let other = Session::new_lsp_session(Arc::clone(&project_session), false);
        let err = get_current(
        &other,
        &format!(
            r#"{{"changes":{{"reconfigurePrograms":[{{"id":"{program_id}","rootFiles":["{FILE_NAME}"],"compilerOptions":{{"noLib":true,"strict":true}}}}]}}}}"#
        ),
    )
    .unwrap_err();
        assert!(err.to_string().contains("not owned by this API session"), "{err}");
        other.close();
        owner.close();
        project_session.close();
    });
}

// session_apistate_test.go:401
#[test]
fn opening_project_owned_by_another_api_session_ensures_program() {
    tsrs_compiler::with_session(|db| {
        const CONFIG_FILE_NAME: &str = "/home/projects/p/tsconfig.json";
        const FILE_NAME: &str = "/home/projects/p/index.ts";
        let (project_session, fs) =
            setup(db, &[(CONFIG_FILE_NAME, "{}"), (FILE_NAME, "export const value = 1;")]);
        let open_project = format!(r#"{{"changes":{{"openProjects":["{CONFIG_FILE_NAME}"]}}}}"#);

        let owner = Session::new_lsp_session(Arc::clone(&project_session), false);
        get_current(&owner, &open_project).unwrap();
        fs.write_file(FILE_NAME, "export const value = 2;").unwrap();
        did_change_watched_file(db, &project_session, FILE_NAME);
        get_current(&owner, "{}").unwrap();
        assert!(configured_project(&project_session, CONFIG_FILE_NAME).unwrap().is_dirty());

        let other = Session::new_lsp_session(Arc::clone(&project_session), false);
        let opened = get_current(&other, &open_project).unwrap();
        assert_eq!(get(&opened, "projects.0.dirty"), &Value::Bool(false));
        assert_eq!(open_projects(&other), 1);

        other.close();
        assert!(configured_project(&project_session, CONFIG_FILE_NAME).is_some());
        owner.close();
        assert!(configured_project(&project_session, CONFIG_FILE_NAME).is_none());
        project_session.close();
    });
}

// session_apistate_test.go:439
#[test]
fn failed_language_server_snapshot_open_is_not_adopted() {
    tsrs_compiler::with_session(|db| {
        let (project_session, _) = setup(db, &[("/notes.txt", "text")]);
        let session = Session::new_lsp_session(Arc::clone(&project_session), false);

        let base_snapshot = project_session.snapshot();
        let err = get_current(&session, r#"{"changes":{"openFiles":["/notes.txt"]}}"#).unwrap_err();

        assert!(err.to_string().contains("no project found for opened file"), "{err}");
        assert!(Arc::ptr_eq(&project_session.snapshot(), &base_snapshot));
        assert_eq!(open_files(&session), 0);
        session.close();
        project_session.close();
    });
}

// session_apistate_test.go:462
#[test]
fn get_current_language_server_snapshot_opening_lsp_file_ensures_configured_program() {
    tsrs_compiler::with_session(|db| {
        const CONFIG_FILE_NAME: &str = "/home/projects/p/tsconfig.json";
        const FILE_NAME: &str = "/home/projects/p/index.ts";
        let (project_session, _) =
            setup(db, &[(CONFIG_FILE_NAME, "{}"), (FILE_NAME, "export const value = 1;")]);
        let uri = file_uri(FILE_NAME);
        project_session.did_open_file(
            db,
            &Context::background(),
            uri.clone(),
            1,
            "export const value = 1;".to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );

        let session = Session::new_lsp_session(Arc::clone(&project_session), false);
        let initial = get_current(&session, "{}").unwrap();
        assert_eq!(get(&initial, "projects.0.dirty"), &Value::Bool(false));
        let project_id = str_of(get(&initial, "projects.0.id")).to_string();

        project_session.did_change_file(
            db,
            &Context::background(),
            uri,
            2,
            vec![lsproto::TextDocumentContentChangePartialOrWholeDocument {
                partial: None,
                whole_document: Some(lsproto::TextDocumentContentChangeWholeDocument {
                    text: "export const value = 2;".to_string(),
                }),
            }],
        );
        let dirty =
            get_current(&session, &format!(r#"{{"baseSnapshot":{}}}"#, handle(&initial))).unwrap();
        assert_eq!(get(&dirty, "projects.0.dirty"), &Value::Bool(true));

        let ensured = get_current(
            &session,
            &format!(
                r#"{{"baseSnapshot":{},"changes":{{"openFiles":["{FILE_NAME}"]}}}}"#,
                handle(&dirty)
            ),
        )
        .unwrap();
        assert_eq!(get(&ensured, "projects.0.dirty"), &Value::Bool(false));
        assert_eq!(str_of(get(&ensured, "operation.openedFiles.0.project")), project_id);
        session.close();
        project_session.close();
    });
}

// Not a Go test. Snapshots an LSP-attached session creates itself read the host filesystem (Go: no request file
// system, so `snapshotHost.FS()`), not the language server's unsaved overlays.
#[test]
fn created_snapshot_reads_the_host_file_system() {
    tsrs_compiler::with_session(|db| {
        const FILE_NAME: &str = "/home/projects/p/index.ts";
        let (project_session, _) = setup(
            db,
            &[("/home/projects/p/tsconfig.json", "{}"), (FILE_NAME, "export const value = 1;")],
        );
        project_session.did_open_file(
            db,
            &Context::background(),
            file_uri(FILE_NAME),
            1,
            "export const value = 2;".to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
        let session = Session::new_lsp_session(Arc::clone(&project_session), false);

        let created = session
            .handle_request(
                "createSnapshot",
                format!(r#"{{"openFiles":["{FILE_NAME}"]}}"#).as_bytes(),
            )
            .unwrap();
        let Response::Json(created) = created else { panic!("unexpected binary response") };
        let created: Value = json::unmarshal(&created).unwrap();
        let snapshot = session.snapshot_data(handle(&created)).unwrap();
        assert_eq!(
            snapshot.snapshot.get_file(FILE_NAME).unwrap().content(),
            "export const value = 1;"
        );

        let current = get_current(&session, "{}").unwrap();
        let current = session.snapshot_data(handle(&current)).unwrap();
        assert_eq!(
            current.snapshot.get_file(FILE_NAME).unwrap().content(),
            "export const value = 2;"
        );
        drop((snapshot, current));
        session.close();
        project_session.close();
    });
}

// session_apistate_test.go:500
#[test]
fn open_projects_with_circular_extends_report_circularity() {
    tsrs_compiler::with_session(|db| {
        const FIRST: &str = "/home/projects/p1/tsconfig.json";
        const SECOND: &str = "/home/projects/p2/tsconfig.json";
        let (project_session, _) = setup(
            db,
            &[
                (FIRST, r#"{ "extends": "../shared/base.json" }"#),
                (SECOND, r#"{ "extends": "../shared/base.json" }"#),
                ("/home/projects/shared/base.json", r#"{ "extends": "../p2/tsconfig.json" }"#),
                ("/home/projects/p1/a.ts", "export const a = 1;"),
                ("/home/projects/p2/b.ts", "export const b = 1;"),
            ],
        );
        let session = Session::new_lsp_session(Arc::clone(&project_session), false);
        let create = |config_file_name: &str| -> Value {
            let response = session
                .handle_request(
                    "createSnapshot",
                    format!(r#"{{"openProjects":["{config_file_name}"]}}"#).as_bytes(),
                )
                .unwrap();
            let Response::Json(response) = response else { panic!("unexpected binary response") };
            json::unmarshal(&response).unwrap()
        };

        create(FIRST);
        let response = create(SECOND);
        let Value::Array(projects) = get(&response, "projects") else {
            panic!("projects is not an array")
        };
        let project = projects
            .iter()
            .find(|project| str_of(get(project, "configFileName")) == SECOND)
            .expect("the second project is open");
        let diagnostics = session
            .handle_request(
                "getConfigFileParsingDiagnostics",
                format!(
                    r#"{{"snapshot":{},"project":{}}}"#,
                    handle(&response),
                    project_handle(project).0
                )
                .as_bytes(),
            )
            .unwrap();
        let Response::Json(diagnostics) = diagnostics else { panic!("unexpected binary response") };
        let diagnostics: Value = json::unmarshal(&diagnostics).unwrap();
        let Value::Array(diagnostics) = diagnostics else { panic!("diagnostics is not an array") };
        let codes: Vec<f64> = diagnostics
            .iter()
            .map(|diagnostic| match get(diagnostic, "code") {
                Value::Number(code) => *code,
                code => panic!("not a number: {code:?}"),
            })
            .collect();
        assert_eq!(codes, [18000.0]);
        session.close();
        project_session.close();
    });
}

// session_apistate_test.go:548
#[test]
fn get_current_language_server_snapshot_close_project_retains_project_for_open_file() {
    tsrs_compiler::with_session(|db| {
        const CONFIG_FILE_NAME: &str = "/home/projects/p/tsconfig.json";
        const FILE_NAME: &str = "/home/projects/p/index.ts";
        let (project_session, _) =
            setup(db, &[(CONFIG_FILE_NAME, "{}"), (FILE_NAME, "export const value = 1;")]);
        let session = Session::new_lsp_session(Arc::clone(&project_session), false);
        get_current(
        &session,
        &format!(
            r#"{{"changes":{{"openProjects":["{CONFIG_FILE_NAME}"],"openFiles":["{FILE_NAME}"]}}}}"#
        ),
    )
    .unwrap();

        get_current(
            &session,
            &format!(r#"{{"changes":{{"closeProjects":["{CONFIG_FILE_NAME}"]}}}}"#),
        )
        .unwrap();
        assert!(configured_project(&project_session, CONFIG_FILE_NAME).is_some());
        session.close();
        project_session.close();
    });
}

// session_apistate_test.go:575 (microsoft/TypeScript#65304)
fn open_project_in_new_snapshot(session: &Session<'_>, config_file_name: &str) -> u64 {
    open_projects_in_new_snapshot(session, &[config_file_name])
}

fn open_projects_in_new_snapshot(session: &Session<'_>, config_file_names: &[&str]) -> u64 {
    let open_projects: Vec<String> =
        config_file_names.iter().map(|name| format!(r#""{name}""#)).collect();
    let response = session
        .handle_request(
            "createSnapshot",
            format!(r#"{{"openProjects":[{}]}}"#, open_projects.join(",")).as_bytes(),
        )
        .unwrap();
    let Response::Json(response) = response else { panic!("unexpected binary response") };
    handle(&json::unmarshal(&response).unwrap())
}

fn release_snapshot(session: &Session<'_>, snapshot: u64) {
    session.handle_request("release", format!(r#"{{"snapshot":{snapshot}}}"#).as_bytes()).unwrap();
}

fn snapshot_configured_project<'db>(
    session: &Session<'db>,
    snapshot: u64,
    config_file_name: &str,
) -> tsrs_project::dirty::Shared<tsrs_project::Project<'db>> {
    session
        .snapshot_data(snapshot)
        .unwrap()
        .snapshot
        .project_collection
        .configured_project(&Path::from(config_file_name.to_string()))
        .unwrap_or_else(|| panic!("{config_file_name} is not open in snapshot {snapshot}"))
}

fn snapshot_compiler_options<'db>(
    session: &Session<'db>,
    snapshot: u64,
    config_file_name: &str,
) -> tsrs_core::P<'db, tsrs_core::CompilerOptions> {
    snapshot_configured_project(session, snapshot, config_file_name)
        .command_line
        .unwrap()
        .compiler_options()
        .unwrap()
}

// session_apistate_test.go:584 (microsoft/TypeScript#65304)
fn config_file_parsing_diagnostic_codes(
    session: &Session<'_>,
    snapshot: u64,
    config_file_name: &str,
) -> Vec<f64> {
    let project = snapshot_configured_project(session, snapshot, config_file_name).handle();
    let diagnostics = session
        .handle_request(
            "getConfigFileParsingDiagnostics",
            format!(r#"{{"snapshot":{snapshot},"project":{}}}"#, project.0).as_bytes(),
        )
        .unwrap();
    let Response::Json(diagnostics) = diagnostics else { panic!("unexpected binary response") };
    let diagnostics: Value = json::unmarshal(&diagnostics).unwrap();
    let Value::Array(diagnostics) = diagnostics else { panic!("diagnostics is not an array") };
    diagnostics
        .iter()
        .map(|diagnostic| match get(diagnostic, "code") {
            Value::Number(code) => *code,
            code => panic!("not a number: {code:?}"),
        })
        .collect()
}

// session_apistate_test.go:600 (microsoft/TypeScript#65304). `outer` extends into a circular `extends` chain whose
// closing config was parsed without the cache, so a cache hit on `a.json` used to leave the snapshot owning no entry
// for `cycle/tsconfig.json` and the snapshot clone panicked with "OwnerCache.AddOwner: entry not found".
#[test]
fn open_projects_extending_into_circular_extends_report_circularity() {
    tsrs_compiler::with_session(|db| {
        const CYCLE: &str = "/home/projects/cycle/tsconfig.json";
        const OUTER: &str = "/home/projects/outer/tsconfig.json";
        let (project_session, _) = setup(
            db,
            &[
                (CYCLE, r#"{ "extends": "./a.json", "compilerOptions": { "strict": true } }"#),
                (
                    "/home/projects/cycle/a.json",
                    r#"{ "extends": "./tsconfig.json", "compilerOptions": { "noUnusedLocals": true } }"#,
                ),
                (OUTER, r#"{ "extends": "../cycle/a.json" }"#),
                ("/home/projects/cycle/main.ts", "export const a = 1;"),
                ("/home/projects/outer/main.ts", "export const b = 1;"),
            ],
        );
        let session = Session::new_lsp_session(Arc::clone(&project_session), false);

        open_project_in_new_snapshot(&session, CYCLE);
        for _ in 0..2 {
            let snapshot = open_project_in_new_snapshot(&session, OUTER);
            assert_eq!(config_file_parsing_diagnostic_codes(&session, snapshot, OUTER), [18000.0]);
            let options = snapshot_compiler_options(&session, snapshot, OUTER);
            assert_eq!(options.strict, tsrs_core::Tristate::True);
            assert_eq!(options.no_unused_locals, tsrs_core::Tristate::True);
        }
        session.close();
        project_session.close();
    });
}

// Not a Go test: the third case of microsoft/TypeScript#64824. Disposing the snapshot that first opened `outer` releases
// the last owner of `cycle/tsconfig.json`, which the cached `cycle/a.json` still lists, so reopening `outer` used to
// panic with "OwnerCache.AddOwner: entry not found".
#[test]
fn reopen_project_extending_into_circular_extends_after_release() {
    tsrs_compiler::with_session(|db| {
        const CYCLE: &str = "/home/projects/cycle/tsconfig.json";
        const OUTER: &str = "/home/projects/outer/tsconfig.json";
        let (project_session, _) = setup(
            db,
            &[
                (CYCLE, r#"{ "extends": "./a.json" }"#),
                ("/home/projects/cycle/a.json", r#"{ "extends": "./tsconfig.json" }"#),
                (OUTER, r#"{ "extends": "../cycle/a.json" }"#),
                ("/home/projects/cycle/main.ts", "export const one = 1;"),
                ("/home/projects/outer/main.ts", "export const two = 2;"),
            ],
        );
        let session = Session::new_lsp_session(Arc::clone(&project_session), false);

        let first = open_project_in_new_snapshot(&session, OUTER);
        let cycle = open_project_in_new_snapshot(&session, CYCLE);
        assert_eq!(config_file_parsing_diagnostic_codes(&session, cycle, CYCLE), [18000.0]);
        session.handle_request("release", format!(r#"{{"snapshot":{first}}}"#).as_bytes()).unwrap();
        let reopened = open_project_in_new_snapshot(&session, OUTER);
        assert_eq!(config_file_parsing_diagnostic_codes(&session, reopened, OUTER), [18000.0]);
        session.close();
        project_session.close();
    });
}

// session_apistate_test.go:629 (microsoft/TypeScript#65304). No cycle: after `shared/a.json` switches from extending
// `b.json` to `c.json` and the only snapshot that owned `c.json` is released, a cache hit on `a.json` used to leave
// the next snapshot owning no entry for `c.json`.
#[test]
fn reopen_project_after_extends_change_uses_new_extended_config() {
    tsrs_compiler::with_session(|db| {
        const FIRST: &str = "/home/projects/p1/tsconfig.json";
        const SECOND: &str = "/home/projects/p2/tsconfig.json";
        const SHARED: &str = "/home/projects/shared/a.json";
        let (project_session, fs) = setup(
            db,
            &[
                (FIRST, r#"{ "extends": "../shared/a.json" }"#),
                (SECOND, r#"{ "extends": "../shared/a.json" }"#),
                (SHARED, r#"{ "extends": "./b.json" }"#),
                ("/home/projects/shared/b.json", r#"{ "compilerOptions": { "strict": true } }"#),
                ("/home/projects/shared/c.json", r#"{ "compilerOptions": { "strict": false } }"#),
                ("/home/projects/p1/a.ts", "export const a = 1;"),
                ("/home/projects/p2/b.ts", "export const b = 1;"),
            ],
        );
        let session = Session::new_lsp_session(Arc::clone(&project_session), false);

        open_project_in_new_snapshot(&session, FIRST);
        fs.write_file(SHARED, r#"{ "extends": "./c.json" }"#).unwrap();
        let changed = session
        .handle_request(
            "createSnapshot",
            format!(
                r#"{{"openProjects":["{SECOND}"],"fileNotifications":{{"changed":["{SHARED}"]}}}}"#
            )
            .as_bytes(),
        )
        .unwrap();
        let Response::Json(changed) = changed else { panic!("unexpected binary response") };
        let changed = handle(&json::unmarshal(&changed).unwrap());
        session
            .handle_request("release", format!(r#"{{"snapshot":{changed}}}"#).as_bytes())
            .unwrap();
        let snapshot = open_project_in_new_snapshot(&session, SECOND);
        assert_eq!(
            snapshot_compiler_options(&session, snapshot, SECOND).strict,
            tsrs_core::Tristate::False
        );
        session.close();
        project_session.close();
    });
}

// session_apistate_test.go:575 (microsoft/TypeScript#65303). Opening `p1` caches `shared/a.json` parsed with
// `base.json` on the resolution stack, which stops at `base.json` without `strict.json`; `p2` extends `a.json` from
// outside the cycle and must not get that entry.
#[test]
fn open_projects_extending_into_circular_extends_keep_extended_options() {
    tsrs_compiler::with_session(|db| {
        const FIRST: &str = "/home/projects/p1/tsconfig.json";
        const SECOND: &str = "/home/projects/p2/tsconfig.json";
        let (project_session, _) = setup(
            db,
            &[
                (FIRST, r#"{ "extends": "../shared/base.json" }"#),
                (SECOND, r#"{ "extends": "../shared/a.json" }"#),
                (
                    "/home/projects/shared/base.json",
                    r#"{ "extends": ["./a.json", "./strict.json"] }"#,
                ),
                ("/home/projects/shared/a.json", r#"{ "extends": "./base.json" }"#),
                (
                    "/home/projects/shared/strict.json",
                    r#"{ "compilerOptions": { "strict": true } }"#,
                ),
                ("/home/projects/p1/a.ts", "export const a = 1;"),
                ("/home/projects/p2/b.ts", "export const b = 1;"),
            ],
        );
        let session = Session::new_lsp_session(Arc::clone(&project_session), false);

        open_project_in_new_snapshot(&session, FIRST);
        let snapshot = open_project_in_new_snapshot(&session, SECOND);
        assert_eq!(
            snapshot_compiler_options(&session, snapshot, SECOND).strict,
            tsrs_core::Tristate::True
        );
        session.close();
        project_session.close();
    });
}

// Not a Go test. API snapshots are cloned without the session's update lock and share its extended config cache, so
// threads opening projects whose `extends` chains overlap race each snapshot's owner pass against other snapshots
// releasing the last owners of the chain, and race the reparse of a cache hit that lost part of its chain against
// other loads of the same config (microsoft/TypeScript#65304). A writer switches the shared chain between two tails
// so cached entries expire while snapshots hold them, and some snapshots open two projects that extend the same
// configs, so releasing them releases those configs twice. Every snapshot must build with the options of its whole
// chain, `outer` included (microsoft/TypeScript#65303), and once all are released no entry may be left owned.
#[test]
fn concurrent_snapshots_sharing_extended_configs_own_their_chains() {
    tsrs_compiler::with_session(|db| {
        const SHARED_B: &str = "/home/projects/shared/b.json";
        const PROJECTS: [&str; 6] = [
            "/home/projects/p0/tsconfig.json",
            "/home/projects/p1/tsconfig.json",
            "/home/projects/p2/tsconfig.json",
            "/home/projects/p3/tsconfig.json",
            "/home/projects/cycle/tsconfig.json",
            "/home/projects/outer/tsconfig.json",
        ];
        const ROOT: &str =
            r#"{ "extends": "../shared/a.json", "compilerOptions": { "noLib": true } }"#;
        let (project_session, fs) = setup(
            db,
            &[
                (PROJECTS[0], ROOT),
                (PROJECTS[1], ROOT),
                (PROJECTS[2], ROOT),
                (PROJECTS[3], ROOT),
                ("/home/projects/shared/a.json", r#"{ "extends": "./b.json" }"#),
                (SHARED_B, r#"{ "extends": "./c.json" }"#),
                ("/home/projects/shared/c.json", r#"{ "extends": "./d.json" }"#),
                ("/home/projects/shared/d.json", r#"{ "compilerOptions": { "strict": true } }"#),
                ("/home/projects/shared/e.json", r#"{ "compilerOptions": { "strict": false } }"#),
                (
                    PROJECTS[4],
                    r#"{ "extends": "./a.json", "compilerOptions": { "strict": true, "noLib": true } }"#,
                ),
                (
                    "/home/projects/cycle/a.json",
                    r#"{ "extends": "./tsconfig.json", "compilerOptions": { "noUnusedLocals": true } }"#,
                ),
                (
                    PROJECTS[5],
                    r#"{ "extends": "../cycle/a.json", "compilerOptions": { "noLib": true } }"#,
                ),
                ("/home/projects/p0/a.ts", "export const a = 0;"),
                ("/home/projects/p1/a.ts", "export const a = 1;"),
                ("/home/projects/p2/a.ts", "export const a = 2;"),
                ("/home/projects/p3/a.ts", "export const a = 3;"),
                ("/home/projects/cycle/main.ts", "export const a = 1;"),
                ("/home/projects/outer/main.ts", "export const b = 1;"),
            ],
        );
        let sessions: Vec<_> = std::iter::repeat_with(|| {
            Session::new_lsp_session(Arc::clone(&project_session), false)
        })
        .take(6)
        .collect();
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            let writer = scope.spawn(|| {
                for i in 0.. {
                    if stop.load(std::sync::atomic::Ordering::Relaxed) {
                        break;
                    }
                    let tail = if i % 2 == 0 { "./e.json" } else { "./c.json" };
                    fs.write_file(SHARED_B, &format!(r#"{{ "extends": "{tail}" }}"#)).unwrap();
                    std::thread::yield_now();
                }
            });
            #[expect(
                clippy::needless_collect,
                reason = "the workers run at once; a lazy iterator would run them in turn"
            )]
            let workers: Vec<_> = sessions
                .iter()
                .enumerate()
                .map(|(worker, session)| {
                    scope.spawn(move || {
                        for i in 0..60 {
                            let index = (worker + i) % PROJECTS.len();
                            let opened = if index < 4 && i % 3 == 0 {
                                vec![PROJECTS[index], PROJECTS[(index + 1) % 4]]
                            } else {
                                vec![PROJECTS[index]]
                            };
                            let snapshot = open_projects_in_new_snapshot(session, &opened);
                            for &config_file_name in &opened {
                                let options =
                                    snapshot_compiler_options(session, snapshot, config_file_name);
                                if config_file_name.contains("/cycle/")
                                    || config_file_name.contains("/outer/")
                                {
                                    assert_eq!(options.strict, tsrs_core::Tristate::True);
                                    assert_eq!(options.no_unused_locals, tsrs_core::Tristate::True);
                                } else {
                                    assert_ne!(options.strict, tsrs_core::Tristate::Unknown);
                                }
                            }
                            release_snapshot(session, snapshot);
                        }
                    })
                })
                .collect();
            let panicked = workers.into_iter().filter_map(|worker| worker.join().err()).count();
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            writer.join().unwrap();
            assert_eq!(panicked, 0, "{panicked} of {} workers panicked", sessions.len());
        });
        for session in &sessions {
            session.close();
        }
        assert_eq!(project_session.snapshot_host().extended_config_cache.entries.size(), 0);
        project_session.close();
    });
}

// Not a Go test. `cycle/tsconfig.json` and `cycle/a.json` extend each other, `outer` extends `a.json`, and every
// snapshot first switches `cycle/tsconfig.json` between also extending `extra.json` and not. A `cycle` snapshot parses
// `a.json` with `cycle/tsconfig.json` on the resolution stack and stops there; an `outer` snapshot parses the whole
// chain, `extra.json` included. Both parses used to hash alike, so when they reparsed the same stale entry at once and
// the `cycle` parse was stored first, the `outer` snapshot kept that entry and never released the `extra.json` its own
// parse had acquired (microsoft/TypeScript#65303 makes the two hash differently).
#[test]
fn concurrent_reparses_into_circular_extends_release_every_config() {
    tsrs_compiler::with_session(|db| {
        const CYCLE: &str = "/home/projects/cycle/tsconfig.json";
        const OUTER: &str = "/home/projects/outer/tsconfig.json";
        const CYCLE_CONFIGS: [&str; 2] = [
            r#"{ "extends": "./a.json", "compilerOptions": { "noLib": true } }"#,
            r#"{ "extends": ["./a.json", "./extra.json"], "compilerOptions": { "noLib": true } }"#,
        ];
        let (project_session, fs) = setup(
            db,
            &[
                (CYCLE, CYCLE_CONFIGS[0]),
                ("/home/projects/cycle/a.json", r#"{ "extends": "./tsconfig.json" }"#),
                ("/home/projects/cycle/extra.json", r#"{ "compilerOptions": { "strict": true } }"#),
                (
                    OUTER,
                    r#"{ "extends": "../cycle/a.json", "compilerOptions": { "noLib": true } }"#,
                ),
                ("/home/projects/cycle/main.ts", "export const a = 1;"),
                ("/home/projects/outer/main.ts", "export const b = 1;"),
            ],
        );
        let sessions: Vec<_> = std::iter::repeat_with(|| {
            Session::new_lsp_session(Arc::clone(&project_session), false)
        })
        .take(6)
        .collect();
        std::thread::scope(|scope| {
            for (worker, session) in sessions.iter().enumerate() {
                let fs = &fs;
                scope.spawn(move || {
                let config_file_name = if worker % 2 == 0 { CYCLE } else { OUTER };
                for i in 0..40 {
                    fs.write_file(CYCLE, CYCLE_CONFIGS[(worker + i) % 2]).unwrap();
                    let response = session
                        .handle_request(
                            "createSnapshot",
                            format!(
                                r#"{{"openProjects":["{config_file_name}"],"fileNotifications":{{"changed":["{CYCLE}"]}}}}"#
                            )
                            .as_bytes(),
                        )
                        .unwrap();
                    let Response::Json(response) = response else {
                        panic!("unexpected binary response")
                    };
                    release_snapshot(session, handle(&json::unmarshal(&response).unwrap()));
                }
            });
            }
        });
        for session in &sessions {
            session.close();
        }
        let leaked = project_session.snapshot_host().extended_config_cache.entries.keys();
        assert!(leaked.is_empty(), "still owned after every snapshot was released: {leaked:?}");
        project_session.close();
    });
}

// Holds the first `file_exists` call on a path ending in `suffix` after `armed` is set, once the call has its answer,
// until the test sends on `resume`: the snapshot making the call then waits at a known point of its parse while the
// test changes files and builds other snapshots.
struct Pause {
    suffix: &'static str,
    armed: AtomicBool,
    paused: Mutex<mpsc::Sender<()>>,
    resume: Mutex<mpsc::Receiver<()>>,
}

struct ResumeOnDrop(mpsc::Sender<()>);

impl Drop for ResumeOnDrop {
    fn drop(&mut self) {
        // The held snapshot may have finished or panicked already.
        let _ = self.0.send(());
    }
}

fn pausing_fs(
    files: &[(&str, &str)],
    suffix: &'static str,
) -> (Arc<dyn FS>, Arc<Pause>, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (paused, on_pause) = mpsc::channel();
    let (resume, on_resume) = mpsc::channel();
    let pause = Arc::new(Pause {
        suffix,
        armed: AtomicBool::new(false),
        paused: Mutex::new(paused),
        resume: Mutex::new(on_resume),
    });
    let inner = test_fs(files);
    let hook = Arc::clone(&pause);
    let fs = wrapvfs::wrap(
        Arc::clone(&inner),
        wrapvfs::Replacements {
            file_exists: Some(Box::new(move |path| {
                let exists = inner.file_exists(path);
                if path.ends_with(hook.suffix) && hook.armed.swap(false, Ordering::SeqCst) {
                    hook.paused.lock().unwrap().send(()).unwrap();
                    hook.resume.lock().unwrap().recv().unwrap();
                }
                exists
            })),
            ..Default::default()
        },
    );
    (Arc::new(fs), pause, on_pause, resume)
}

#[test]
fn close_rejects_a_snapshot_still_being_built() {
    tsrs_compiler::with_session(|db| {
        let (fs, pause, paused, resume) = pausing_fs(
            &[
                (
                    "/src/tsconfig.json",
                    r#"{ "extends": "../shared/base", "compilerOptions": { "noLib": true } }"#,
                ),
                ("/src/main.ts", "export const value = 1;"),
                ("/shared/base.json", "{}"),
            ],
            "/shared/base",
        );
        let project_session = new_project_session(db, fs, "/");
        let session = Session::new_lsp_session(Arc::clone(&project_session), false);
        pause.armed.store(true, Ordering::SeqCst);
        std::thread::scope(|scope| {
            let request = scope.spawn(|| {
                session
                    .handle_request("createSnapshot", br#"{"openProjects":["/src/tsconfig.json"]}"#)
            });
            let resume = ResumeOnDrop(resume);
            paused
                .recv_timeout(Duration::from_secs(15))
                .expect("snapshot did not reach config lookup");
            session.close();
            drop(resume);
            let error = request.join().unwrap().expect_err("snapshot published after close");
            assert!(error.to_string().contains("session is closed"), "{error}");
        });
        let host = project_session.snapshot_host();
        assert_eq!(host.program_counter.len(), 0);
        assert_eq!(host.parse_cache.len(), 0);
        assert_eq!(host.extended_config_cache.entries.size(), 0);
        project_session.close();
    });
}

// Not a Go test. `shared/a.json` extends `./missing` and `c.json`; `./missing` resolves to `missing.json` only while
// that file exists. A snapshot parses `a.json` without the entry's lock (microsoft/TypeScript#65302) and is held once
// it has resolved `a.json`'s `extends` and, if `missing.json` existed, acquired it: when it looks for `shared/d`, the
// extensionless name `c.json` extends. Meanwhile `missing.json` is created or deleted and another snapshot stores
// `a.json` with the other chain. The held snapshot must get back the chain its own parse acquired. With `reparse`, it
// finds `a.json` cached for another snapshot but `c.json` released, so it parses again through `parse_and_acquire`
// (microsoft/TypeScript#65304); otherwise nothing is cached and it parses through `load_and_acquire`.
fn snapshot_parsing_a_chain_another_snapshot_changes(
    missing_at_start: bool,
    reparse: bool,
    release_other_first: bool,
) {
    tsrs_compiler::with_session(|db| {
        const SHARED_A: &str = "/home/projects/shared/a.json";
        const MISSING: &str = "/home/projects/shared/missing.json";
        const A_EXTENDS: &str = r#"{ "extends": ["./missing", "./c.json"] }"#;
        const ROOT: &str =
            r#"{ "extends": "../shared/a.json", "compilerOptions": { "noLib": true } }"#;
        const PROJECTS: [&str; 4] = [
            "/home/projects/p0/tsconfig.json",
            "/home/projects/p1/tsconfig.json",
            "/home/projects/p2/tsconfig.json",
            "/home/projects/p3/tsconfig.json",
        ];
        let mut files = vec![
            (PROJECTS[0], ROOT),
            (PROJECTS[1], ROOT),
            (PROJECTS[2], ROOT),
            (PROJECTS[3], ROOT),
            ("/home/projects/p0/a.ts", "export const a = 0;"),
            ("/home/projects/p1/a.ts", "export const a = 1;"),
            ("/home/projects/p2/a.ts", "export const a = 2;"),
            ("/home/projects/p3/a.ts", "export const a = 3;"),
            (SHARED_A, if reparse { r#"{ "extends": "./b.json" }"# } else { A_EXTENDS }),
            ("/home/projects/shared/b.json", r#"{ "compilerOptions": { "strict": true } }"#),
            ("/home/projects/shared/c.json", r#"{ "extends": "./d" }"#),
            ("/home/projects/shared/d.json", r#"{ "compilerOptions": { "strict": true } }"#),
        ];
        if missing_at_start {
            files.push((MISSING, "{}"));
        }
        let (fs, pause, paused, resume) = pausing_fs(&files, "/shared/d");
        let project_session = new_project_session(db, Arc::clone(&fs), "/");
        let held_session = Session::new_lsp_session(Arc::clone(&project_session), false);
        let other_session = Session::new_lsp_session(Arc::clone(&project_session), false);

        let mut other_snapshots = Vec::new();
        if reparse {
            other_snapshots.push(open_project_in_new_snapshot(&other_session, PROJECTS[0]));
            fs.write_file(SHARED_A, A_EXTENDS).unwrap();
            let changed = open_project_in_new_snapshot(&other_session, PROJECTS[1]);
            release_snapshot(&other_session, changed);
        }
        pause.armed.store(true, Ordering::SeqCst);
        std::thread::scope(|scope| {
            let held = scope.spawn(|| open_project_in_new_snapshot(&held_session, PROJECTS[2]));
            // Resumes the held snapshot even when this thread panics first, so the scope can join it.
            let resume = ResumeOnDrop(resume);
            paused
                .recv_timeout(Duration::from_secs(60))
                .expect("the snapshot never looked for shared/d");
            if missing_at_start {
                fs.remove(MISSING).unwrap();
            } else {
                fs.write_file(MISSING, "{}").unwrap();
            }
            let other = open_project_in_new_snapshot(&other_session, PROJECTS[3]);
            if release_other_first {
                release_snapshot(&other_session, other);
            } else {
                other_snapshots.push(other);
            }
            drop(resume);
            match held.join() {
                Ok(snapshot) => release_snapshot(&held_session, snapshot),
                Err(panic) => panic!(
                    "the held snapshot panicked: {}",
                    panic
                        .downcast_ref::<String>()
                        .map(String::as_str)
                        .or_else(|| panic.downcast_ref::<&str>().copied())
                        .unwrap_or_default()
                ),
            }
        });
        for snapshot in other_snapshots {
            release_snapshot(&other_session, snapshot);
        }
        held_session.close();
        other_session.close();
        let leaked = project_session.snapshot_host().extended_config_cache.entries.keys();
        assert!(leaked.is_empty(), "still owned after every snapshot was released: {leaked:?}");
        project_session.close();
    });
}

// The other snapshot creates `missing.json`, stores `a.json` listing it and is released while the held snapshot
// reparses `a.json` without it. Returning the stored value listed `missing.json`, which the held snapshot never
// acquired, and the owner pass of its clone panicked with "OwnerCache.AddOwner: entry not found".
#[test]
fn reparse_racing_a_snapshot_that_adds_a_config_returns_its_own_chain() {
    snapshot_parsing_a_chain_another_snapshot_changes(false, true, true);
}

// The other snapshot deletes `missing.json` after the held snapshot acquired it, and stores `a.json` without it first.
// Returning the stored value left the held snapshot owning `missing.json` without listing it, so it never released it.
#[test]
fn load_racing_a_snapshot_that_drops_a_config_releases_its_own_chain() {
    snapshot_parsing_a_chain_another_snapshot_changes(true, false, false);
}

// The same through `parse_and_acquire`.
#[test]
fn reparse_racing_a_snapshot_that_drops_a_config_releases_its_own_chain() {
    snapshot_parsing_a_chain_another_snapshot_changes(true, true, false);
}

// Not a Go test. `shared/a.json` extends `./x`, which resolves to `x.json` until a file named `x` appears, and
// `y.json`. A snapshot finds `a.json` cached with `x.json` still owned by another snapshot but `y.json` released, so it
// reparses `a.json`, now to `x` and `y.json`. It used to join `x.json` before it found `y.json` released, and then
// never released it.
#[test]
fn cache_hit_that_reparses_joins_none_of_the_cached_chain() {
    tsrs_compiler::with_session(|db| {
        const SHARED_A: &str = "/home/projects/shared/a.json";
        const ROOT: &str =
            r#"{ "extends": "../shared/a.json", "compilerOptions": { "noLib": true } }"#;
        const PROJECTS: [&str; 3] = [
            "/home/projects/p0/tsconfig.json",
            "/home/projects/p1/tsconfig.json",
            "/home/projects/p2/tsconfig.json",
        ];
        const X_HOLDER: &str = "/home/projects/px/tsconfig.json";
        let (project_session, fs) = setup(
            db,
            &[
                (PROJECTS[0], ROOT),
                (PROJECTS[1], ROOT),
                (PROJECTS[2], ROOT),
                (
                    X_HOLDER,
                    r#"{ "extends": "../shared/x.json", "compilerOptions": { "noLib": true } }"#,
                ),
                ("/home/projects/p0/a.ts", "export const a = 0;"),
                ("/home/projects/p1/a.ts", "export const a = 1;"),
                ("/home/projects/p2/a.ts", "export const a = 2;"),
                ("/home/projects/px/a.ts", "export const x = 0;"),
                (SHARED_A, r#"{ "extends": "./b.json" }"#),
                ("/home/projects/shared/b.json", "{}"),
                ("/home/projects/shared/x.json", "{}"),
                ("/home/projects/shared/y.json", "{}"),
            ],
        );
        let session = Session::new_lsp_session(Arc::clone(&project_session), false);

        let anchor = open_project_in_new_snapshot(&session, PROJECTS[0]);
        fs.write_file(SHARED_A, r#"{ "extends": ["./x", "./y.json"] }"#).unwrap();
        let changed = open_project_in_new_snapshot(&session, PROJECTS[1]);
        let x_holder = open_project_in_new_snapshot(&session, X_HOLDER);
        release_snapshot(&session, changed);
        fs.write_file("/home/projects/shared/x", "{}").unwrap();
        let snapshot = open_project_in_new_snapshot(&session, PROJECTS[2]);
        for snapshot in [snapshot, x_holder, anchor] {
            release_snapshot(&session, snapshot);
        }
        session.close();
        let leaked = project_session.snapshot_host().extended_config_cache.entries.keys();
        assert!(leaked.is_empty(), "still owned after every snapshot was released: {leaked:?}");
        project_session.close();
    });
}

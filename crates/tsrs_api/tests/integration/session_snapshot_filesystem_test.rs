// Port of tsc/internal/api/session_snapshot_filesystem_test.go: snapshot filesystems (`"kind":"snapshot"`), which
// reapply another active snapshot's request filesystem. Requests go through `handle_request`, so the params are
// decoded as on the wire. Also the harness for the other snapshot-filesystem test ports.

use std::sync::Arc;

use tsrs_api::handler::{ApiResult, ErrorKind, Handler, Response};
use tsrs_api::session::{Session, SnapshotData};
use tsrs_compiler::Program;
use tsrs_core::context::Context;
use tsrs_core::json::{self, Value};
use tsrs_lsproto as lsproto;
use tsrs_project::dirty::Shared;
use tsrs_project::{ID, Project};
use tsrs_vfs::FS;

use crate::session_apistate_test::setup;

/// A language server project session (Go `projecttestutil.Setup`) with an API session attached to it.
pub struct Lsp<'db> {
    pub project_session: Arc<tsrs_project::Session<'db>>,
    pub session: Arc<Session<'db>>,
    /// The host filesystem under the language server (Go writes it through `session.FS()`).
    pub host: Arc<dyn FS>,
}

impl<'db> Lsp<'db> {
    pub fn new(db: tsrs_compiler::ProgramDb<'db>, files: &[(&str, &str)]) -> Lsp<'db> {
        let (project_session, host) = setup(db, files);
        let session = Session::new_lsp_session(Arc::clone(&project_session), false);
        Lsp { project_session, session, host }
    }

    pub fn call(&self, method: &str, params: &str) -> ApiResult<Value> {
        match self.session.handle_request(method, params.as_bytes())? {
            Response::Json(text) => Ok(json::unmarshal(&text).unwrap()),
            Response::Binary(_) => panic!("unexpected binary response"),
        }
    }

    pub fn create(&self, params: &str) -> ApiResult<Value> {
        self.call("createSnapshot", params)
    }

    pub fn update(&self, snapshot: u64, changes: &str) -> ApiResult<Value> {
        self.call("updateSnapshot", &format!(r#"{{"snapshot":{snapshot},"changes":{changes}}}"#))
    }

    pub fn current(&self, params: &str) -> ApiResult<Value> {
        self.call("getCurrentLanguageServerSnapshot", params)
    }

    pub fn release(&self, snapshot: u64) -> ApiResult<Value> {
        self.call("release", &format!(r#"{{"snapshot":{snapshot}}}"#))
    }

    pub fn snapshot(&self, snapshot: u64) -> Arc<SnapshotData<'db>> {
        self.session.snapshot_data(snapshot).unwrap()
    }

    pub fn read(&self, snapshot: u64, file_name: &str) -> Option<String> {
        self.snapshot(snapshot).snapshot.read_file(file_name)
    }

    pub fn project(&self, snapshot: u64, config_file_name: &str) -> Shared<Project<'db>> {
        self.snapshot(snapshot)
            .snapshot
            .project_collection
            .get_project(&ID(config_file_name.to_string()))
            .unwrap_or_else(|| panic!("no project {config_file_name}"))
    }

    pub fn program(&self, snapshot: u64, config_file_name: &str) -> std::sync::Arc<Program<'db>> {
        self.project(snapshot, config_file_name).get_program().unwrap()
    }

    pub fn did_open(&self, db: tsrs_compiler::ProgramDb<'db>, file_name: &str, text: &str) {
        self.project_session.did_open_file(
            db,
            &Context::background(),
            file_uri(file_name),
            1,
            text.to_string(),
            lsproto::LanguageKind::TYPE_SCRIPT,
        );
    }

    pub fn did_change(
        &self,
        db: tsrs_compiler::ProgramDb<'db>,
        file_name: &str,
        version: i32,
        text: &str,
    ) {
        self.project_session.did_change_file(
            db,
            &Context::background(),
            file_uri(file_name),
            version,
            vec![lsproto::TextDocumentContentChangePartialOrWholeDocument {
                partial: None,
                whole_document: Some(lsproto::TextDocumentContentChangeWholeDocument {
                    text: text.to_string(),
                }),
            }],
        );
    }
}

impl Drop for Lsp<'_> {
    fn drop(&mut self) {
        self.session.close();
        self.project_session.close();
    }
}

pub fn file_uri(file_name: &str) -> lsproto::DocumentUri {
    tsrs_ls::lsconv::file_name_to_document_uri(file_name)
}

pub fn get<'a>(v: &'a Value, path: &str) -> &'a Value {
    path.split('.').fold(v, |cur, key| match cur {
        Value::Object(o) => o.get(key).unwrap_or_else(|| panic!("missing {key} in {cur:?}")),
        Value::Array(a) => &a[key.parse::<usize>().unwrap()],
        _ => panic!("cannot index {key} in {cur:?}"),
    })
}

/// The snapshot handle of a snapshot response.
pub fn id(response: &Value) -> u64 {
    match get(response, "snapshot") {
        Value::Number(n) => *n as u64,
        other => panic!("not a snapshot handle: {other:?}"),
    }
}

/// A `fileSystem` reapplying `snapshot`'s request filesystem, with an optional filesystem applied on top.
pub fn snapshot_fs(snapshot: u64, file_system: Option<&str>) -> String {
    match file_system {
        Some(fs) => format!(r#"{{"kind":"snapshot","snapshot":{snapshot},"fileSystem":{fs}}}"#),
        None => format!(r#"{{"kind":"snapshot","snapshot":{snapshot}}}"#),
    }
}

#[track_caller]
pub fn assert_client_error(result: ApiResult<Value>, name: &str) {
    match result {
        Err(err) => assert_eq!(err.kind, ErrorKind::ClientError, "{name}: {err}"),
        Ok(value) => panic!("{name}: expected a client error, got {value:?}"),
    }
}

/// Go's `refCount == 1`: tsrs pins snapshots with `Arc`s instead of a count, so one release must unregister it.
#[track_caller]
pub fn assert_single_reference(lsp: &Lsp<'_>, snapshot: u64) {
    lsp.release(snapshot).unwrap();
    assert!(
        lsp.session.snapshot_data(snapshot).is_err(),
        "snapshot {snapshot} is still registered"
    );
}

// session_snapshot_filesystem_test.go TestSnapshotFileSystem
#[test]
fn snapshot_file_system() {
    tsrs_compiler::with_session(|db| {
        let lsp = Lsp::new(
            db,
            &[
                (
                    "/tsconfig.json",
                    r#"{ "compilerOptions": { "noLib": true }, "files": ["index.ts", "extra.ts"] }"#,
                ),
                ("/index.ts", "export const value = 1;"),
            ],
        );
        lsp.did_open(db, "/index.ts", "export const value = 1;");
        let original = lsp.current(r#"{"changes":{"openProjects":["/tsconfig.json"]}}"#).unwrap();
        let extras = lsp
            .update(
                id(&original),
                r#"{"fileSystem":{"kind":"layer","files":{"/extra.ts":"export const extra = true;"},
                "removedPaths":["/removed"],"symlinks":{"/alias.ts":{"target":"/index.ts"}}}}"#,
            )
            .unwrap();
        let extras = lsp
            .update(
                id(&extras),
                r#"{"fileSystem":{"kind":"layer","files":{"/second.ts":"second"}}}"#,
            )
            .unwrap();
        lsp.did_change(db, "/index.ts", 2, "export const value = 2;");
        let new_original = lsp.current("{}").unwrap();
        let target = lsp
            .update(
                id(&new_original),
                r#"{"fileSystem":{"kind":"layer","files":{
                "/extra.ts":"target extra",
                "/target.ts":"target",
                "/removed/nested.ts":"removed"
            }}}"#,
            )
            .unwrap();
        let rebased = lsp
            .update(
                id(&target),
                &format!(
                    r#"{{"fileSystem":{},"ensurePrograms":true}}"#,
                    snapshot_fs(id(&extras), None)
                ),
            )
            .unwrap();
        assert!(id(&rebased) != id(&extras) && id(&rebased) != id(&target));
        for (file_name, expected) in [
            ("/extra.ts", "export const extra = true;"),
            ("/second.ts", "second"),
            ("/target.ts", "target"),
            ("/index.ts", "export const value = 2;"),
            ("/alias.ts", "export const value = 2;"),
        ] {
            assert_eq!(lsp.read(id(&rebased), file_name).as_deref(), Some(expected), "{file_name}");
        }
        assert_eq!(lsp.read(id(&rebased), "/removed/nested.ts"), None);
        let program = lsp.program(id(&rebased), "/tsconfig.json");
        assert_eq!(
            program.get_source_file("/extra.ts").unwrap().text(),
            "export const extra = true;"
        );
        assert_eq!(program.get_source_file("/index.ts").unwrap().text(), "export const value = 2;");
        assert_eq!(lsp.read(id(&extras), "/index.ts").as_deref(), Some("export const value = 1;"));
        assert_eq!(lsp.read(id(&target), "/extra.ts").as_deref(), Some("target extra"));
    });
}

// session_snapshot_filesystem_test.go TestSnapshotFileSystemKinds
#[test]
fn snapshot_file_system_kinds() {
    tsrs_compiler::with_session(|db| {
        for source_kind in ["host", "layer", "full"] {
            for target_kind in ["host", "layer", "full"] {
                let name = format!("{source_kind}/{target_kind}");
                let lsp = Lsp::new(db, &[("/host.ts", "host")]);
                let params = |kind: &str, file: &str| {
                    if kind == "host" {
                        "{}".to_string()
                    } else {
                        format!(
                            r#"{{"fileSystem":{{"kind":"{kind}","files":{{"/{file}.ts":"{file}","/shared.ts":"{file}"}}}}}}"#
                        )
                    }
                };
                let source = id(&lsp.create(&params(source_kind, "source")).unwrap());
                let target = id(&lsp.create(&params(target_kind, "target")).unwrap());
                let rebased = id(&lsp
                    .update(target, &format!(r#"{{"fileSystem":{}}}"#, snapshot_fs(source, None)))
                    .unwrap());
                assert!(rebased != source && rebased != target, "{name}");
                lsp.release(source).unwrap();
                lsp.release(target).unwrap();
                let content = lsp.read(rebased, "/source.ts");
                assert_eq!(content.is_some(), source_kind != "host", "{name}");
                if let Some(content) = content {
                    assert_eq!(content, "source", "{name}");
                }
                let content = lsp.read(rebased, "/target.ts");
                assert_eq!(
                    content.is_some(),
                    source_kind != "full" && target_kind != "host",
                    "{name}"
                );
                if let Some(content) = content {
                    assert_eq!(content, "target", "{name}");
                }
                assert_eq!(
                    lsp.read(rebased, "/host.ts").is_some(),
                    source_kind != "full" && target_kind != "full",
                    "{name}"
                );
                let content = lsp.read(rebased, "/shared.ts");
                assert_eq!(
                    content.is_some(),
                    source_kind != "host" || target_kind != "host",
                    "{name}"
                );
                if source_kind != "host" {
                    assert_eq!(content.as_deref(), Some("source"), "{name}");
                } else if target_kind != "host" {
                    assert_eq!(content.as_deref(), Some("target"), "{name}");
                }
            }
        }
    });
}

// session_snapshot_filesystem_test.go TestSnapshotFileSystemRejectsInactiveSnapshots
#[test]
fn snapshot_file_system_rejects_inactive_snapshots() {
    tsrs_compiler::with_session(|db| {
        let lsp = Lsp::new(db, &[]);
        let change = |snapshot: u64| format!(r#"{{"fileSystem":{}}}"#, snapshot_fs(snapshot, None));
        let snapshot = id(&lsp.create("{}").unwrap());
        assert_client_error(lsp.update(snapshot, &change(999)), "unknown source");
        assert_client_error(lsp.update(999, &change(snapshot)), "unknown base");
        let rebased = id(&lsp.update(snapshot, &change(snapshot)).unwrap());
        assert_ne!(rebased, snapshot);
        // Go checks `refCount == 1` twice here; the release below unregistering the snapshot shows the same.
        lsp.release(snapshot).unwrap();
        assert_client_error(lsp.update(rebased, &change(snapshot)), "released source");
        assert_client_error(lsp.update(snapshot, &change(rebased)), "released base");
    });
}

// session_snapshot_filesystem_test.go TestCreateSnapshotWithSnapshotFileSystem
#[test]
fn create_snapshot_with_snapshot_file_system() {
    tsrs_compiler::with_session(|db| {
        for kind in ["layer", "full"] {
            let lsp = Lsp::new(db, &[("/host.ts", "host")]);
            let source = id(&lsp
                .create(
                    r#"{"fileSystem":{"kind":"layer","files":{
                    "/source.ts":"source","/shared.ts":"source","/removed/nested.ts":"removed"
                }}}"#,
                )
                .unwrap());
            let cloned = id(&lsp
                .create(&format!(r#"{{"fileSystem":{}}}"#, snapshot_fs(source, None)))
                .unwrap());
            assert_ne!(cloned, source, "{kind}");
            assert_eq!(lsp.read(cloned, "/source.ts").as_deref(), Some("source"), "{kind}");
            let nested = format!(
                r#"{{"kind":"{kind}","files":{{"/extra.ts":"extra","/shared.ts":"extra"}},
                "directories":{{"/listed":{{"files":["entry.ts"]}}}},
                "symlinks":{{"/alias.ts":{{"target":"/shared.ts"}}}},
                "removedPaths":["/removed"]}}"#
            );
            let created = id(&lsp
                .create(&format!(r#"{{"fileSystem":{}}}"#, snapshot_fs(source, Some(&nested))))
                .unwrap());
            assert_ne!(created, source, "{kind}");
            lsp.release(source).unwrap();
            for (file_name, expected) in
                [("/extra.ts", "extra"), ("/shared.ts", "extra"), ("/alias.ts", "extra")]
            {
                assert_eq!(
                    lsp.read(created, file_name).as_deref(),
                    Some(expected),
                    "{kind} {file_name}"
                );
            }
            assert_eq!(lsp.read(created, "/source.ts").is_some(), kind == "layer", "{kind}");
            assert_eq!(lsp.read(created, "/host.ts").is_some(), kind == "layer", "{kind}");
            assert_eq!(lsp.read(created, "/removed/nested.ts"), None, "{kind}");
            assert!(
                lsp.snapshot(created).snapshot.file_system().directory_exists("/listed"),
                "{kind}"
            );
        }
    });
}

// session_snapshot_filesystem_test.go TestSnapshotFileSystemRejectsInvalidDescriptors
#[test]
fn snapshot_file_system_rejects_invalid_descriptors() {
    tsrs_compiler::with_session(|db| {
        let lsp = Lsp::new(db, &[]);
        let source = id(&lsp.create("{}").unwrap());
        let released = id(&lsp.create("{}").unwrap());
        lsp.release(released).unwrap();
        for (name, file_system) in [
            ("invalid kind", r#"{"kind":"invalid"}"#.to_string()),
            ("zero snapshot", r#"{"kind":"snapshot"}"#.to_string()),
            ("unknown snapshot", snapshot_fs(999, None)),
            ("released snapshot", snapshot_fs(released, None)),
            ("snapshot on layer", format!(r#"{{"kind":"layer","snapshot":{source}}}"#)),
            (
                "nested filesystem on full",
                r#"{"kind":"full","fileSystem":{"kind":"layer"}}"#.to_string(),
            ),
            ("nested snapshot", snapshot_fs(source, Some(&snapshot_fs(source, None)))),
            ("invalid nested kind", snapshot_fs(source, Some(r#"{"kind":"invalid"}"#))),
            (
                "unnested entries",
                format!(
                    r#"{{"kind":"snapshot","snapshot":{source},"files":{{"/extra.ts":"extra"}}}}"#
                ),
            ),
        ] {
            let params = format!(r#"{{"fileSystem":{file_system}}}"#);
            assert_client_error(lsp.create(&params), name);
            assert_client_error(lsp.update(source, &params), name);
        }
        assert_single_reference(&lsp, source);
    });
}

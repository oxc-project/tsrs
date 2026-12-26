use crate::common::*;
use rustc_hash::FxHashMap;
use std::sync::{Arc, Mutex};
use tsrs_api::{Session, SessionOptions};
use tsrs_api_transport::{CallbackConfig, CallbackFs, Caller, TransportError};
use tsrs_core::json::{self, Value};
use tsrs_vfs::{FS, bundled, osvfs};

/// A client serving an in-memory tree under `root` and deferring everything else to the OS (`useOS`).
struct MemoryClient {
    root: String,
    files: FxHashMap<String, String>,
    calls: Mutex<Vec<String>>,
}

impl Caller for MemoryClient {
    fn notify(&self, _method: &str, _params: Option<&[u8]>) -> Result<(), TransportError> {
        Ok(())
    }
    fn call(&self, method: &str, params: Option<&[u8]>) -> Result<Vec<u8>, TransportError> {
        let params = std::str::from_utf8(params.unwrap_or(b"null")).unwrap().to_string();
        Ok(self.respond(method, &params).into_bytes())
    }
}

impl MemoryClient {
    fn respond(&self, method: &str, params: &str) -> String {
        self.calls.lock().unwrap().push(method.to_string());
        let path = match json::unmarshal(params).unwrap() {
            Value::String(p) => p,
            _ => String::new(),
        };
        if !path.starts_with(&self.root) {
            return r#"{"kind":"useOS"}"#.into();
        }

        match method {
            "readFile" => match self.files.get(&path) {
                Some(c) => format!("{{\"kind\":\"value\",\"value\":{}}}", quote(c)),
                None => r#"{"kind":"missing"}"#.into(),
            },
            "fileExists" => {
                format!("{{\"kind\":\"value\",\"value\":{}}}", self.files.contains_key(&path))
            }
            "directoryExists" => {
                let prefix = format!("{}/", path.trim_end_matches('/'));
                format!(
                    "{{\"kind\":\"value\",\"value\":{}}}",
                    path == self.root || self.files.keys().any(|f| f.starts_with(&prefix))
                )
            }
            "getAccessibleEntries" => {
                let prefix = format!("{}/", path.trim_end_matches('/'));
                let files: Vec<String> = self
                    .files
                    .keys()
                    .filter_map(|f| f.strip_prefix(&prefix))
                    .filter(|r| !r.contains('/'))
                    .map(quote)
                    .collect();
                format!(
                    "{{\"kind\":\"value\",\"value\":{{\"files\":[{}],\"directories\":[]}}}}",
                    files.join(",")
                )
            }
            "realpath" => r#"{"kind":"identity"}"#.into(),
            _ => r#"{"kind":"error"}"#.into(),
        }
    }
}

#[test]
fn program_reads_through_client_callbacks() {
    let dir = TempDir::new("cbfs");
    let root = format!("{}/virtual", dir.dir());
    let a = format!("{root}/a.ts");
    let b = format!("{root}/b.ts");
    let client = Arc::new(MemoryClient {
        root,
        files: FxHashMap::from_iter([
            (a.clone(), "import { b } from './b';\nexport const a: string = b;\n".to_string()),
            (b.clone(), "export const b = 42;\n".to_string()),
        ]),
        calls: Mutex::new(Vec::new()),
    });
    let callbacks: Vec<String> =
        ["readFile", "fileExists", "directoryExists", "getAccessibleEntries", "realpath"]
            .iter()
            .map(std::string::ToString::to_string)
            .collect();
    let cbfs = Arc::new(CallbackFs::new(
        Arc::new(bundled::wrap_fs(osvfs::fs())),
        &CallbackConfig::parse(&callbacks).unwrap(),
        Some(true),
    ));
    cbfs.set_connection(Arc::<MemoryClient>::clone(&client));
    let fs: Arc<dyn FS> = cbfs;
    let s = Session::new(SessionOptions {
        cwd: dir.dir(),
        default_library_path: bundled::lib_path(),
        fs,
        binary_responses: false,
        run_external_code: false,
        content_mapper_spawner: None,
    });
    let r = call(
        &s,
        "createSnapshot",
        &format!(
            "{{\"createPrograms\":[{{\"rootFiles\":[{}],\"compilerOptions\":{{\"strict\":true}}}}]}}",
            quote(&a)
        ),
    );
    let snap = json::marshal(get(&r, "snapshot")).unwrap();
    let project = project_handle(
        &s,
        num_of(get(&r, "snapshot")),
        str_of(get(&r, "operation.createdPrograms.0")),
    );
    let names = json::marshal(&call(
        &s,
        "getSourceFileNames",
        &format!("{{\"snapshot\":{snap},\"project\":{project}}}"),
    ))
    .unwrap();
    assert!(names.contains(&b), "{names}");
    let d = call(
        &s,
        "getSemanticDiagnostics",
        &format!("{{\"snapshot\":{snap},\"project\":{},\"files\":[{}]}}", project, quote(&a)),
    );
    assert_eq!(get(&d, "0.code"), &Value::Number(2322.0));
    assert!(client.calls.lock().unwrap().iter().any(|c| c == "readFile"));
    assert!(!std::path::Path::new(&a).exists());
}

#[test]
fn unknown_callbacks_are_rejected() {
    assert!(CallbackConfig::parse(&["nope"]).is_err());
}

#[test]
fn unwired_and_failing_read_file_callbacks_surface_errors_without_reading_disk() {
    struct FailingClient;
    impl Caller for FailingClient {
        fn notify(&self, _method: &str, _params: Option<&[u8]>) -> Result<(), TransportError> {
            Ok(())
        }
        fn call(&self, _method: &str, _params: Option<&[u8]>) -> Result<Vec<u8>, TransportError> {
            Err(TransportError::Protocol("readFile callback failed".to_string()))
        }
    }

    let dir = TempDir::new("cbfs-err");
    let file_path = format!("{}/secret.ts", dir.dir());
    std::fs::write(&file_path, "export const onDisk = 1;\n").unwrap();

    // Unwired CallbackFs with --callbacks=readFile must unwind rather than fall back to disk.
    let unwired = CallbackFs::new(
        Arc::new(osvfs::fs()),
        &CallbackConfig::parse(&["readFile"]).unwrap(),
        Some(true),
    );
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            unwired.read_file(&file_path)
        }))
        .is_err()
    );
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            unwired.read_file_bytes(&file_path)
        }))
        .is_err()
    );

    // --callbacks=readFile:error must unwind on both read_file and read_file_bytes.
    let err_fs = CallbackFs::new(
        Arc::new(osvfs::fs()),
        &CallbackConfig::parse(&["readFile:error"]).unwrap(),
        Some(true),
    );
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| { err_fs.read_file(&file_path) }))
            .is_err()
    );
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            err_fs.read_file_bytes(&file_path)
        }))
        .is_err()
    );

    // A transport error from the client must unwind rather than fall back to disk.
    let failing = CallbackFs::new(
        Arc::new(osvfs::fs()),
        &CallbackConfig::parse(&["readFile"]).unwrap(),
        Some(true),
    );
    failing.set_connection(Arc::new(FailingClient));
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            failing.read_file(&file_path)
        }))
        .is_err()
    );
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            failing.read_file_bytes(&file_path)
        }))
        .is_err()
    );
}

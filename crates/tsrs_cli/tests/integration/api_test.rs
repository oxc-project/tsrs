use std::io::{BufRead, BufReader, Cursor, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use tsrs_api::Session;

use tsrs_api::{Handler, Response};
use tsrs_cli::api::*;
use tsrs_core::json::{self, Value};

fn call(s: &Session, method: &str, params: &str) -> Value {
    match s.handle_request(method, params.as_bytes()) {
        Ok(Response::Json(t)) => json::unmarshal(&t).unwrap(),
        other => panic!("{method}: {other:?}"),
    }
}

fn get<'a>(v: &'a Value, key: &str) -> &'a Value {
    match v {
        Value::Object(o) => o.get(key).unwrap_or(&Value::Null),
        _ => &Value::Null,
    }
}

#[test]
fn api_flags() {
    let f = parse_api_flags(&[
        "--async".into(),
        "-cwd".into(),
        "/x".into(),
        "--callbacks=readFile,fileExists".into(),
        "--useCaseSensitiveFileNames=false".into(),
    ])
    .unwrap();
    assert!(f.is_async && !f.case_sensitive);
    assert_eq!(f.cwd, "/x");
    assert_eq!(f.callbacks, vec!["readFile", "fileExists"]);
    assert!(parse_api_flags(&["--nope".into()]).is_err());
}

#[test]
fn api_build_refreshes_cli_cached_interface_absence() {
    let dir = std::env::temp_dir().join(format!("tsrs-api-canonical-cache-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("testdata/regressions/merged-interface-check-site");
    for file in ["bases.ts", "a.ts", "b.ts", "c.ts", "d.d.ts", "tsconfig.json"] {
        std::fs::copy(fixture.join(file), dir.join(file)).unwrap();
    }
    let mut config =
        json::unmarshal(&std::fs::read_to_string(dir.join("tsconfig.json")).unwrap()).unwrap();
    let Value::Object(ref mut config_object) = config else { unreachable!() };
    let Value::Object(options) = config_object.get_mut("compilerOptions").unwrap() else {
        unreachable!()
    };
    options.insert("incremental", Value::Bool(true));
    std::fs::write(dir.join("tsconfig.json"), json::marshal(&config).unwrap()).unwrap();
    let exe = std::path::PathBuf::from(env!("CARGO_BIN_EXE_tsrs"));
    let cli = || {
        let output = std::process::Command::new(&exe)
            .args(["-p", ".", "--pretty", "false", "--fast"])
            .current_dir(&dir)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(output.stderr, [] as [u8; 0]);
        String::from_utf8(output.stdout).unwrap()
    };
    let expected_cli = cli();
    assert_eq!(expected_cli.matches("error TS2320").count(), 1);
    let info = dir.join("tsconfig.tsbuildinfo");
    let cli_info = std::fs::read_to_string(&info).unwrap();
    assert!(cli_info.contains("tsrsCanonicalCheckSignature"));
    let flags = ApiFlags {
        cwd: dir.canonicalize().unwrap().to_string_lossy().into_owned(),
        pipe_path: String::new(),
        callbacks: Vec::new(),
        case_sensitive: true,
        is_async: true,
        timing: false,
        run_external_code: false,
    };
    let (s, _) = new_api_session(&flags).unwrap();
    let r = call(&s, "createBuildOrchestrator", r#"{"rootNames":["."]}"#);
    let id = json::marshal(get(&r, "buildOrchestratorID")).unwrap();
    let build = || call(&s, "build", &format!("{{\"buildOrchestratorID\":{id}}}"));
    let migrated = build();
    assert_eq!(get(&migrated, "status"), &Value::Number(2.0));
    let Value::Array(diagnostics) = get(&migrated, "diagnostics") else { panic!("{migrated:?}") };
    assert_eq!(diagnostics.iter().filter(|d| get(d, "code") == &Value::Number(2320.0)).count(), 1);
    let api_info = std::fs::read_to_string(&info).unwrap();
    assert!(!api_info.contains("tsrsCanonicalCheckSignature"));
    for _ in 0..2 {
        assert_eq!(get(&build(), "diagnostics"), get(&migrated, "diagnostics"));
        assert_eq!(std::fs::read_to_string(&info).unwrap(), api_info);
    }
    std::fs::remove_file(&info).unwrap();
    assert_eq!(
        get(&build(), "diagnostics"),
        get(&migrated, "diagnostics"),
        "CLI cache migration must match fresh API output"
    );
    assert_eq!(std::fs::read_to_string(&info).unwrap(), api_info);
    assert_eq!(cli(), expected_cli, "API-to-CLI must refresh all ordered diagnostics");
    assert_eq!(std::fs::read_to_string(&info).unwrap(), cli_info);
    call(&s, "disposeBuildOrchestrator", &format!("{{\"buildOrchestratorID\":{id}}}"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn build_orchestrator_builds_references_and_cleans() {
    let dir = std::env::temp_dir().join(format!("tsrs-api-build-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("core")).unwrap();
    std::fs::create_dir_all(dir.join("app")).unwrap();
    let w = |p: &str, t: &str| std::fs::write(dir.join(p), t).unwrap();
    w("core/tsconfig.json", r#"{ "compilerOptions": { "composite": true, "outDir": "out" } }"#);
    w("core/index.ts", "export const one = 1;\n");
    w(
        "app/tsconfig.json",
        r#"{ "compilerOptions": { "composite": true, "outDir": "out" }, "references": [{ "path": "../core" }] }"#,
    );
    w("app/main.ts", "import { one } from '../core/index';\nexport const two: number = one + 1;\n");
    let cwd = dir.canonicalize().unwrap().to_string_lossy().into_owned();
    let flags = ApiFlags {
        cwd,
        pipe_path: String::new(),
        callbacks: Vec::new(),
        case_sensitive: true,
        is_async: true,
        timing: false,
        run_external_code: false,
    };
    let (s, _) = new_api_session(&flags).unwrap();
    let s = s;
    let r = call(&s, "createBuildOrchestrator", r#"{"rootNames":["app"]}"#);
    let id = json::marshal(get(&r, "buildOrchestratorID")).unwrap();

    let r = call(
        &s,
        "buildReferences",
        &format!("{{\"buildOrchestratorID\":{id},\"project\":\"app\"}}"),
    );
    assert_eq!(get(&r, "status"), &Value::Number(0.0), "{}", json::marshal(&r).unwrap());
    assert_eq!(get(get(&r, "statistics"), "Projects"), &Value::Number(1.0));
    assert!(dir.join("core/out/index.js").exists());
    assert!(!dir.join("app/out/main.js").exists());

    let r = call(&s, "build", &format!("{{\"buildOrchestratorID\":{id}}}"));
    assert_eq!(get(&r, "status"), &Value::Number(0.0), "{}", json::marshal(&r).unwrap());
    assert_eq!(get(get(&r, "statistics"), "Projects"), &Value::Number(2.0));
    assert!(dir.join("app/out/main.js").exists());

    // Second build: everything is up to date, unless this build names no tsrs commit and so reuses no build info.
    let r = call(&s, "build", &format!("{{\"buildOrchestratorID\":{id}}}"));
    let rebuilt = if tsrs_incremental::reuses_own_build_info() { 0.0 } else { 2.0 };
    assert_eq!(
        get(get(&r, "statistics"), "ProjectsBuilt"),
        &Value::Number(rebuilt),
        "{}",
        json::marshal(&r).unwrap()
    );

    let r = call(&s, "cleanBuild", &format!("{{\"buildOrchestratorID\":{id}}}"));
    assert_eq!(get(&r, "status"), &Value::Number(0.0));
    assert!(json::marshal(get(&r, "filesDeleted")).unwrap().contains("main.js"));
    assert!(!dir.join("app/out/main.js").exists());
    assert!(!dir.join("core/out/index.js").exists());

    // Upstream "returns build response information after clean": clean one project, rebuild it, then
    // cleanReferences of the downstream project deletes the rebuilt outputs too.
    call(&s, "build", &format!("{{\"buildOrchestratorID\":{id}}}"));
    let r =
        call(&s, "cleanBuild", &format!("{{\"buildOrchestratorID\":{id},\"project\":\"core\"}}"));
    assert!(
        json::marshal(get(&r, "filesDeleted")).unwrap().contains("index.js"),
        "{}",
        json::marshal(&r).unwrap()
    );
    let r = call(&s, "build", &format!("{{\"buildOrchestratorID\":{id},\"project\":\"core\"}}"));
    assert_eq!(
        get(get(&r, "statistics"), "ProjectsBuilt"),
        &Value::Number(1.0),
        "{}",
        json::marshal(&r).unwrap()
    );
    assert!(dir.join("core/out/index.js").exists());
    let r = call(
        &s,
        "cleanReferences",
        &format!("{{\"buildOrchestratorID\":{id},\"project\":\"app\"}}"),
    );
    assert!(
        json::marshal(get(&r, "filesDeleted")).unwrap().contains("core/out/index.js"),
        "{}",
        json::marshal(&r).unwrap()
    );

    // Upstream "cleans and rebuilds ..." tail, parity f703: after build + clean, the client recreates only one
    // output; Go's next clean reuses the cached existence answers (cachedvfs, cleared only by a build), so it
    // lists every output of the project again (index.js, index.d.ts, tsbuildinfo) and status stays 0.
    call(&s, "build", &format!("{{\"buildOrchestratorID\":{id}}}"));
    let all = |r: &Value| {
        let mut v: Vec<String> = match get(r, "filesDeleted") {
            Value::Array(a) => a
                .iter()
                .map(|f| {
                    json::marshal(f)
                        .unwrap()
                        .rsplit('/')
                        .next()
                        .unwrap()
                        .trim_end_matches('"')
                        .to_string()
                })
                .collect(),
            _ => Vec::new(),
        };
        v.sort();
        v
    };
    let r =
        call(&s, "cleanBuild", &format!("{{\"buildOrchestratorID\":{id},\"project\":\"core\"}}"));
    assert_eq!(
        all(&r),
        ["index.d.ts", "index.js", "tsconfig.tsbuildinfo"],
        "{}",
        json::marshal(&r).unwrap()
    );
    w("core/out/index.js", "export const one = 1;\n");
    let r =
        call(&s, "cleanBuild", &format!("{{\"buildOrchestratorID\":{id},\"project\":\"core\"}}"));
    assert_eq!(get(&r, "status"), &Value::Number(0.0), "{}", json::marshal(&r).unwrap());
    assert_eq!(
        all(&r),
        ["index.d.ts", "index.js", "tsconfig.tsbuildinfo"],
        "{}",
        json::marshal(&r).unwrap()
    );
    assert!(!dir.join("core/out/index.js").exists());

    // moduleResolution with no named kind (runtime 0689274 review): pinned Go builds import-free projects and
    // panics only when a module is resolved; tsrs answers a stable client error there and stays usable.
    let r = call(
        &s,
        "createBuildOrchestrator",
        r#"{"rootNames":["core"],"compilerOptions":{"moduleResolution":12345,"checkers":9223372036854775807}}"#,
    );
    let other = json::marshal(get(&r, "buildOrchestratorID")).unwrap();
    let r = call(&s, "build", &format!("{{\"buildOrchestratorID\":{other}}}"));
    assert_eq!(get(&r, "status"), &Value::Number(0.0), "{}", json::marshal(&r).unwrap());
    assert_eq!(get(get(&r, "statistics"), "ProjectsBuilt"), &Value::Number(1.0));
    assert!(dir.join("core/out/index.js").exists());
    let r = call(&s, "cleanBuild", &format!("{{\"buildOrchestratorID\":{other}}}"));
    assert!(
        json::marshal(get(&r, "filesDeleted")).unwrap().contains("index.js"),
        "{}",
        json::marshal(&r).unwrap()
    );
    assert_eq!(
        call(&s, "disposeBuildOrchestrator", &format!("{{\"buildOrchestratorID\":{other}}}")),
        Value::Bool(true)
    );
    let r = call(
        &s,
        "createBuildOrchestrator",
        r#"{"rootNames":["app"],"compilerOptions":{"moduleResolution":-1}}"#,
    );
    let other = json::marshal(get(&r, "buildOrchestratorID")).unwrap();
    let e = s
        .handle_request("build", format!("{{\"buildOrchestratorID\":{other}}}").as_bytes())
        .unwrap_err();
    assert_eq!(
        e.to_string(),
        "api: client error: unsupported moduleResolution value -1 (not a ModuleResolutionKind)"
    );
    let r = call(&s, "cleanBuild", &format!("{{\"buildOrchestratorID\":{other}}}"));
    assert_eq!(get(&r, "status"), &Value::Number(0.0), "{}", json::marshal(&r).unwrap());
    assert_eq!(
        call(&s, "disposeBuildOrchestrator", &format!("{{\"buildOrchestratorID\":{other}}}")),
        Value::Bool(true)
    );
    call(&s, "createBuildOrchestrator", r#"{"rootNames":["app"]}"#);

    // Go `*int` builders: any int64 is accepted (API builds run one builder regardless; runtime-f2-review).
    for n in ["2147483648", "-2147483649", "9223372036854775807"] {
        let r = call(
            &s,
            "createBuildOrchestrator",
            &format!(r#"{{"rootNames":["app"],"buildOptions":{{"builders":{n}}}}}"#),
        );
        let other = json::marshal(get(&r, "buildOrchestratorID")).unwrap();
        let r = call(&s, "build", &format!("{{\"buildOrchestratorID\":{other}}}"));
        assert_eq!(
            get(&r, "status"),
            &Value::Number(0.0),
            "builders {n}: {}",
            json::marshal(&r).unwrap()
        );
        call(&s, "disposeBuildOrchestrator", &format!("{{\"buildOrchestratorID\":{other}}}"));
    }

    assert_eq!(
        call(&s, "disposeBuildOrchestrator", &format!("{{\"buildOrchestratorID\":{id}}}")),
        Value::Bool(true)
    );
    assert!(
        s.handle_request("build", format!("{{\"buildOrchestratorID\":{id}}}").as_bytes()).is_err()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

struct AsyncApiClient {
    child: Child,
    stdin: Option<ChildStdin>,
    frames: Receiver<String>,
    stderr: Option<std::thread::JoinHandle<String>>,
    next_id: u64,
}

impl AsyncApiClient {
    fn start(dir: &Path, extra_args: &[&str]) -> AsyncApiClient {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tsrs"))
            .args(["--api", "--async", "--cwd"])
            .arg(dir)
            .args(extra_args)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut stderr_pipe = child.stderr.take().unwrap();
        let stderr = std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = stderr_pipe.read_to_string(&mut buf);
            buf
        });
        let (tx, frames) = channel();
        std::thread::spawn(move || {
            loop {
                let mut length = None;
                loop {
                    let mut line = String::new();
                    if stdout.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let line = line.trim_end();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(value) = line.strip_prefix("Content-Length:") {
                        length = value.trim().parse::<usize>().ok();
                    }
                }
                let Some(len) = length else {
                    return;
                };
                let mut body = vec![0u8; len];
                if stdout.read_exact(&mut body).is_err() {
                    return;
                }
                if tx.send(String::from_utf8_lossy(&body).into_owned()).is_err() {
                    return;
                }
            }
        });
        AsyncApiClient { child, stdin: Some(stdin), frames, stderr: Some(stderr), next_id: 0 }
    }

    fn write_frame(&mut self, body: &str) {
        let stdin = self.stdin.as_mut().expect("stdin already closed");
        write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
        stdin.flush().unwrap();
    }

    fn call_raw(
        &mut self,
        method: &str,
        params: Option<&str>,
        mut on_callback: impl FnMut(&str, &Value) -> Result<String, String>,
    ) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        let params = params.map_or_else(String::new, |p| format!(r#","params":{p}"#));
        let body = format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}"{params}}}"#);
        self.write_frame(&body);

        loop {
            let frame = self
                .frames
                .recv_timeout(Duration::from_secs(60))
                .unwrap_or_else(|_| panic!("no response to `{method}`"));
            let msg = json::unmarshal(&frame).unwrap_or_else(|e| panic!("bad frame {frame}: {e}"));
            if let Value::String(cb_method) = get(&msg, "method") {
                let cb_id = json::marshal(get(&msg, "id")).unwrap();
                let reply = match on_callback(cb_method, get(&msg, "params")) {
                    Ok(cb_result) => {
                        format!(r#"{{"jsonrpc":"2.0","id":{cb_id},"result":{cb_result}}}"#)
                    }
                    Err(cb_error) => {
                        format!(r#"{{"jsonrpc":"2.0","id":{cb_id},"error":{cb_error}}}"#)
                    }
                };
                self.write_frame(&reply);
                continue;
            }
            if json::marshal(get(&msg, "id")).ok().as_deref() == Some(id.to_string().as_str()) {
                return msg;
            }
        }
    }

    fn call(
        &mut self,
        method: &str,
        params: Option<&str>,
        mut on_callback: impl FnMut(&str, &Value) -> String,
    ) -> Value {
        let msg = self.call_raw(method, params, |m, p| Ok(on_callback(m, p)));
        assert_eq!(get(&msg, "error"), &Value::Null, "{method} error: {msg:?}");
        get(&msg, "result").clone()
    }

    fn close(mut self) -> (ExitStatus, String) {
        drop(self.stdin.take());
        let status = self.child.wait().unwrap();
        let stderr = self.stderr.take().and_then(|h| h.join().ok()).unwrap_or_default();
        (status, stderr)
    }
}

impl Drop for AsyncApiClient {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn first_project_options(snapshot: &Value) -> &Value {
    let Value::Array(projects) = get(snapshot, "projects") else {
        panic!("expected projects array: {snapshot:?}");
    };
    assert_eq!(projects.len(), 1, "expected 1 project: {snapshot:?}");
    get(get(&projects[0], "parsedCommandLine"), "options")
}

fn zip_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (path, contents) in files {
        writer.start_file(path, opts).unwrap();
        writer.write_all(contents).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[test]
fn api_async_callbacks_read_file_with_yarn_pnp() {
    let dir = std::env::temp_dir().join(format!("tsrs-api-pnp-cb-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".yarn/cache")).unwrap();
    let dir = dir.canonicalize().unwrap();

    let manifest = concat!(
        "const RAW_RUNTIME_STATE = '",
        r#"{"dependencyTreeRoots":[{"name":"app","reference":"workspace:."}],"enableTopLevelFallback":false,"fallbackPool":[],"fallbackExclusionList":[],"packageRegistryData":[["",[["",{"packageLocation":"./","packageDependencies":[["pkg","npm:1.0.0"]],"linkType":"SOFT"}]]],["pkg",[["npm:1.0.0",{"packageLocation":"./.yarn/cache/pkg.zip/node_modules/pkg/","packageDependencies":[],"linkType":"HARD"}]]]]}"#,
        "';\n"
    );
    std::fs::write(dir.join(".pnp.cjs"), manifest).unwrap();
    std::fs::write(
        dir.join(".yarn/cache/pkg.zip"),
        zip_bytes(&[
            ("node_modules/pkg/package.json", br#"{"name":"pkg","types":"index.d.ts"}"#),
            ("node_modules/pkg/index.d.ts", b"export declare const fromZip: string;\n"),
        ]),
    )
    .unwrap();
    std::fs::write(
        dir.join("tsconfig.json"),
        r#"{"compilerOptions":{"strict":true,"noEmit":true,"moduleResolution":"bundler"},"include":["*.ts"]}"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("index.ts"),
        "import { fromZip } from 'pkg';\nexport const ok: string = fromZip;\nexport const bad: number = fromZip;\n",
    )
    .unwrap();

    let root = dir.to_string_lossy().replace('\\', "/");
    let config_path = format!("{root}/tsconfig.json");
    let index_path = format!("{root}/index.ts");
    let rewritten = r#"{"compilerOptions":{"strict":true,"noEmit":true,"moduleResolution":"bundler","disableSourceOfProjectReferenceRedirect":true},"include":["*.ts"]}"#;
    let rewritten_json = json::marshal(&Value::String(rewritten.to_string())).unwrap();

    let mut client = AsyncApiClient::start(&dir, &["--callbacks=readFile"]);
    let init = client.call("initialize", None, |m, _| panic!("unexpected callback {m}"));
    assert_eq!(get(&init, "currentDirectory"), &Value::String(root.clone()));

    let mut read_paths = Vec::new();
    let open_params = format!(r#"{{"openProjects":["{config_path}"]}}"#);
    let snapshot = client.call("createSnapshot", Some(&open_params), |method, params| {
        assert_eq!(method, "readFile");
        let Value::String(path) = params else {
            panic!("expected string path param, got {params:?}");
        };
        read_paths.push(path.clone());
        if path.ends_with("/tsconfig.json") {
            format!(r#"{{"kind":"value","value":{rewritten_json}}}"#)
        } else {
            r#"{"kind":"useOS"}"#.to_string()
        }
    });
    assert!(
        read_paths.iter().any(|p| p.ends_with("/tsconfig.json")),
        "readFile callback was not invoked for tsconfig.json: {read_paths:?}"
    );
    let options = first_project_options(&snapshot);
    assert_eq!(
        get(options, "disableSourceOfProjectReferenceRedirect"),
        &Value::Bool(true),
        "rewritten tsconfig option missing: {snapshot:?}"
    );

    let snap_id = json::marshal(get(&snapshot, "snapshot")).unwrap();
    let project_handle = match get(&snapshot, "projects") {
        Value::Array(projects) => json::marshal(get(&projects[0], "handle")).unwrap(),
        other => panic!("expected projects array: {other:?}"),
    };
    let diag_params =
        format!(r#"{{"snapshot":{snap_id},"project":{project_handle},"files":["{index_path}"]}}"#);
    let diagnostics = client.call("getSemanticDiagnostics", Some(&diag_params), |method, _| {
        assert_eq!(method, "readFile");
        r#"{"kind":"useOS"}"#.to_string()
    });
    let Value::Array(diags) = diagnostics else {
        panic!("expected diagnostics array: {diagnostics:?}");
    };
    let codes: Vec<f64> = diags
        .iter()
        .map(|d| match get(d, "code") {
            Value::Number(n) => *n,
            other => panic!("expected numeric diagnostic code, got {other:?}"),
        })
        .collect();
    assert_eq!(codes, vec![2322.0], "expected only TS2322 from zipped PnP types: {diags:?}");

    let (status, stderr) = client.close();
    assert!(status.success(), "status={status} stderr={stderr}");
    assert!(stderr.is_empty(), "stderr={stderr}");

    // fileExists callbacks must also not fire during PnP startup before the connection is live.
    let mut file_exists_client = AsyncApiClient::start(&dir, &["--callbacks=fileExists"]);
    let init =
        file_exists_client.call("initialize", None, |m, _| panic!("unexpected callback {m}"));
    assert_eq!(get(&init, "currentDirectory"), &Value::String(root));
    let (status, stderr) = file_exists_client.close();
    assert!(status.success(), "status={status} stderr={stderr}");
    assert!(stderr.is_empty(), "stderr={stderr}");

    let _ = std::fs::remove_dir_all(&dir);
}

// The compressed-pointer range (tsrs_core reserve.rs): one 32 GiB block of address space holds the arena data of
// every open project. What a snapshot of many projects takes of it, and what a request that runs out of it does.
// The range is process-wide, so each test runs alone in its own process.
#![cfg(unix)]
use crate::common::*;
use std::fmt::Write;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use tsrs_api::{Handler, Session, SessionOptions};
use tsrs_api_transport::{CallbackConfig, CallbackFs, Caller, TransportError};
use tsrs_core::json::{self, Value};
use tsrs_core::ptr::{
    RANGE_EXHAUSTED, reserve_stats, set_range_chunks_left_for_tests, set_range_limit_for_tests,
};
use tsrs_vfs::{FS, bundled, osvfs};

const TSCONFIG: &str =
    r#"{ "compilerOptions": { "strict": true, "noEmit": true }, "include": ["*.ts"] }"#;

fn num(v: &Value) -> u64 {
    match v {
        Value::Number(n) => *n as u64,
        _ => panic!("{v:?}"),
    }
}

fn arr(v: &Value) -> &[Value] {
    match v {
        Value::Array(a) => a,
        _ => panic!("{v:?}"),
    }
}

fn codes(diagnostics: &Value) -> Vec<u64> {
    arr(diagnostics).iter().map(|d| num(get(d, "code"))).collect()
}

fn open_projects(s: &Session, configs: &[String]) -> Result<Value, String> {
    let list: Vec<String> = configs.iter().map(|c| quote(c)).collect();
    let params = format!("{{\"openProjects\":[{}]}}", list.join(","));
    match s.handle_request("createSnapshot", params.as_bytes()) {
        Ok(tsrs_api::Response::Json(text)) => Ok(json::unmarshal(&text).unwrap()),
        Ok(r) => panic!("unexpected response {r:?}"),
        Err(e) => Err(e.to_string()),
    }
}

/// The codes of the semantic diagnostics of the `index`th project of a `createSnapshot` response.
fn semantic_codes(s: &Session, snapshot: &Value, index: usize) -> Vec<u64> {
    let params = format!(
        "{{\"snapshot\":{},\"project\":{}}}",
        num(get(snapshot, "snapshot")),
        num(get(snapshot, &format!("projects.{index}.handle")))
    );
    codes(&call(s, "getSemanticDiagnostics", &params))
}

fn release(s: &Session, snapshot: &Value) {
    call(s, "release", &format!("{{\"snapshot\":{}}}", num(get(snapshot, "snapshot"))));
}

fn assert_ran_out(err: &str) {
    assert!(err.starts_with(RANGE_EXHAUSTED) && err.contains("open fewer projects"), "{err}");
}

/// Projects `p0`, `p1`, ...: `tsconfig` and `files` modules, each of `lines` declarations, in a chain of imports;
/// the last module assigns a string to a number (one error, TS2322). Returns the tsconfig paths.
fn write_projects(
    dir: &TempDir,
    projects: usize,
    files: usize,
    lines: usize,
    tsconfig: &str,
) -> Vec<String> {
    (0..projects)
        .map(|p| {
            for f in 0..files {
                let mut text = if f == 0 {
                    String::new()
                } else {
                    format!("import {{ f{p}_{prev}_0 }} from \"./m{prev}\";\n", prev = f - 1)
                };
                for l in 0..lines {
                    writeln!(
                        text,
                        "export function f{p}_{f}_{l}(a: string, b: number): number {{ return a.length + b * {l}; }}"
                    )
                    .unwrap();
                }
                if f == files - 1 {
                    text.push_str("export const wrong: number = \"text\";\n");
                }
                dir.write(&format!("p{p}/m{f}.ts"), &text);
            }
            dir.write(&format!("p{p}/tsconfig.json"), tsconfig)
        })
        .collect()
}

/// Every open project keeps the memory regions its program was built in. A region whose first chunk is larger than
/// a quarter of a slab takes a slab of its own, which counts in full against the range: with 1 MiB first chunks,
/// one per loader thread of every program, kibana's 1,610 projects ran out of the 32 GiB with 5 GiB of it used
/// (#1357). Small projects must take well under 1 MiB each.
#[test]
fn many_small_projects_in_one_snapshot_take_little_of_the_range() {
    // A fixed worker pool: what each thread takes once (its slabs, its arena) must be paid before the count.
    if !crate::isolated::in_child_with_env(
        "arena_range_test::many_small_projects_in_one_snapshot_take_little_of_the_range",
        &[("RAYON_NUM_THREADS", "4")],
    ) || reserve_stats().is_none()
    {
        return;
    }
    let dir = TempDir::new("range-small");
    let configs = write_projects(&dir, 200, 3, 5, TSCONFIG);
    let s = session(&dir.dir(), false);
    // The first 100 parse the default libraries, which the others share, and give every loader thread its slabs.
    open_projects(&s, &configs[..100]).unwrap();
    let (before, _) = reserve_stats().unwrap();
    let r = open_projects(&s, &configs[100..]).unwrap();
    assert_eq!(arr(get(&r, "projects")).len(), 100);
    let (after, _) = reserve_stats().unwrap();
    let per_project = (after - before) / 100;
    assert!(
        per_project < 1 << 20,
        "each small project took {} KiB of the range",
        per_project >> 10
    );
}

/// With `unwind_on_range_exhaustion` (`tsrs --api`), a request that runs out of the range fails with an error that
/// says what to do instead of the process aborting. Unwinding frees what the request built, so the session can
/// still open a smaller set of projects within the same limit, and files whose parse was cut short parse again.
#[test]
fn a_request_that_runs_out_of_the_range_fails_and_the_session_keeps_serving() {
    // A fixed worker pool keeps the threads' own arenas, and so what stays in use between requests, the same.
    if !crate::isolated::in_child_with_env(
        "arena_range_test::a_request_that_runs_out_of_the_range_fails_and_the_session_keeps_serving",
        &[("RAYON_NUM_THREADS", "4")],
    ) || reserve_stats().is_none()
    {
        return;
    }
    tsrs_core::ptr::unwind_on_range_exhaustion();
    let dir = TempDir::new("range-exhausted");
    let configs = write_projects(&dir, 60, 40, 100, TSCONFIG);
    let s = session(&dir.dir(), false);
    // Kept open: it holds the parsed default libraries, which the later requests share.
    let first = open_projects(&s, &configs[..1]).unwrap();
    assert_eq!(semantic_codes(&s, &first, 0), [2322]);
    // Opening and releasing the other 59 once grows the threads' arenas and the caches to what they keep, so what
    // stays in use after a failed request can be compared with what stays after a released one.
    release(&s, &open_projects(&s, &configs[1..]).unwrap());
    let (settled, high) = reserve_stats().unwrap();

    // The 59 projects took the range up to `high`; limits below it run out at different points of building them.
    // None at `high` itself, where the same chunks can fit again.
    for (round, below_mib) in [8usize, 48, 96].into_iter().enumerate() {
        set_range_limit_for_tests(Some(high - (below_mib << 20)));
        let err = open_projects(&s, &configs[1..])
            .expect_err("the projects must not fit below their own peak");
        assert_ran_out(&err);
        let (in_use, _) = reserve_stats().unwrap();
        assert!(
            in_use <= settled + (8 << 20),
            "a failed request kept {} KiB of the range ({} KiB stay after a released one)",
            in_use >> 10,
            settled >> 10
        );
        let one = open_projects(&s, &configs[1 + round..2 + round]).unwrap_or_else(|e| {
            panic!("one project after running out {below_mib} MiB below the peak: {e}")
        });
        // Checking is not built to fail midway (`range_exhaustion_unwinds`): it gets the whole range.
        set_range_limit_for_tests(None);
        assert_eq!(semantic_codes(&s, &one, 0), [2322]);
        release(&s, &one);
    }

    // All 60 fit again; a few of them, and the files whose parses were cut short, are checked.
    let all = open_projects(&s, &configs).unwrap();
    assert_eq!(arr(get(&all, "projects")).len(), 60);
    for project in (0..60).step_by(12) {
        assert_eq!(semantic_codes(&s, &all, project), [2322]);
    }
}

/// Running out of the range at any point of building a snapshot's projects, or of updating one after a file changed,
/// fails the request and leaves nothing behind. Each project's tsconfig extends a shared one that extends a root
/// config, as kibana's do, so running out can cut a config parse short. The root's `paths` patterns are invalid (two
/// `*` each), so verifying the options of each program makes thousands of diagnostics after its files are loaded; with
/// `importHelpers`, the program an update makes from the old one gives the changed file a new import of the helpers.
/// Each request runs out at its next chunk, so the requests walk through the whole build or update. After each, no
/// extended config is still owned by the snapshot that failed, and nothing the request made still refers to the
/// session's file system (a leaked program's compiler host would). What a failed request keeps of the range is the
/// previous test's.
#[test]
fn running_out_anywhere_in_a_build_leaves_nothing_behind() {
    if !crate::isolated::in_child_with_env(
        "arena_range_test::running_out_anywhere_in_a_build_leaves_nothing_behind",
        &[("RAYON_NUM_THREADS", "2")],
    ) || reserve_stats().is_none()
    {
        return;
    }
    tsrs_core::ptr::unwind_on_range_exhaustion();
    let dir = TempDir::new("range-cuts");
    let mut root = String::from(r#"{ "compilerOptions": { "strict": true, "paths": {"#);
    for i in 0..4000 {
        let comma = if i == 0 { "" } else { "," };
        write!(root, r#"{comma} "a*b*{i}": ["./c*d*{i}"]"#).unwrap();
    }
    root.push_str(" } } }");
    dir.write("base/tsconfig.root.json", &root);
    dir.write(
        "base/tsconfig.json",
        r#"{ "extends": "./tsconfig.root.json", "compilerOptions": { "noEmit": true, "importHelpers": true } }"#,
    );
    let configs = write_projects(
        &dir,
        4,
        3,
        20,
        r#"{ "extends": "../base/tsconfig.json", "include": ["*.ts"] }"#,
    );
    let library = dir.write("lib/tsconfig.json", TSCONFIG);
    dir.write("lib/a.ts", "export const a = 1;\n");

    let fs: Arc<dyn FS> = Arc::new(bundled::wrap_fs(osvfs::fs()));
    let project_session = project_session(Arc::clone(&fs), &dir.dir());
    let s = Session::new_lsp_session(Arc::clone(&project_session), false);
    let extended_configs = || project_session.snapshot_host().extended_config_cache.entries.keys();
    // Kept open: it holds the parsed default libraries, which the later requests share. It extends nothing.
    let _library = open_projects(&s, &[library]).unwrap();
    release(&s, &open_projects(&s, &configs).unwrap());
    assert_eq!(extended_configs(), Vec::<tsrs_core::tspath::Path>::new());
    let fs_references = Arc::strong_count(&fs);

    let mut cut = 0;
    let all = loop {
        set_range_chunks_left_for_tests(Some(cut));
        let opened = open_projects(&s, &configs);
        set_range_chunks_left_for_tests(None);
        let err = match opened {
            Ok(all) => break all,
            Err(err) => err,
        };
        assert_ran_out(&err);
        let owned = extended_configs();
        assert!(owned.is_empty(), "running out after {cut} chunks left {owned:?} owned");
        assert_eq!(
            Arc::strong_count(&fs),
            fs_references,
            "running out after {cut} chunks left something referring to the file system"
        );
        cut += 1;
    };
    assert!(cut >= 20, "the build took only {cut} chunks where running out unwinds");
    for project in 0..configs.len() {
        assert_eq!(semantic_codes(&s, &all, project), [2322]);
    }

    // The same for updates of `all` after an edit of one file, each to a new text.
    let changed = dir.path("p0/m1.ts");
    let original = std::fs::read_to_string(&changed).unwrap();
    let fs_references = Arc::strong_count(&fs);
    let mut cut = 0;
    let updated = loop {
        std::fs::write(&changed, format!("{original}// edit {cut}\n")).unwrap();
        let params = format!(
            "{{\"snapshot\":{},\"changes\":{{\"ensurePrograms\":true,\"fileNotifications\":{{\"changed\":[{}]}}}}}}",
            num(get(&all, "snapshot")),
            quote(&changed)
        );
        set_range_chunks_left_for_tests(Some(cut));
        let response = s.handle_request("updateSnapshot", params.as_bytes());
        set_range_chunks_left_for_tests(None);
        let err = match response {
            Ok(tsrs_api::Response::Json(text)) => break json::unmarshal(&text).unwrap(),
            Ok(r) => panic!("unexpected response {r:?}"),
            Err(err) => err.to_string(),
        };
        assert_ran_out(&err);
        assert_eq!(
            Arc::strong_count(&fs),
            fs_references,
            "running out after {cut} chunks of an update left something referring to the file system"
        );
        cut += 1;
    };
    assert!(cut >= 2, "the update took only {cut} chunks where running out unwinds");
    assert_eq!(semantic_codes(&s, &updated, 0), [2322]);
    release(&s, &updated);
    release(&s, &all);
    assert_eq!(extended_configs(), Vec::<tsrs_core::tspath::Path>::new());
}

/// A client of `tsrs --api --callbacks` (sync mode) that serves `readFile` from the disk (`useOS`) and, the first
/// time it is asked for `trigger` once `request` is set, first sends `request` to the session. The session handles it
/// on the thread that asked for the file.
struct NestingClient {
    session: OnceLock<Weak<Session>>,
    trigger: String,
    request: Mutex<Option<String>>,
    response: Mutex<Option<Result<Value, String>>>,
}

impl Caller for NestingClient {
    fn notify(&self, _method: &str, _params: Option<&[u8]>) -> Result<(), TransportError> {
        Ok(())
    }

    fn call(&self, method: &str, params: Option<&[u8]>) -> Result<Vec<u8>, TransportError> {
        let path = params.map(|p| json::unmarshal(std::str::from_utf8(p).unwrap()).unwrap());
        if method == "readFile"
            && path.as_ref().is_some_and(|p| str_of(p) == self.trigger)
            && let Some(request) = self.request.lock().unwrap().take()
        {
            let session = self.session.get().unwrap().upgrade().unwrap();
            // Counts only the chunks taken where running out unwinds: the nested request must take none of them.
            set_range_chunks_left_for_tests(Some(0));
            let response = session.handle_request("getSemanticDiagnostics", request.as_bytes());
            set_range_chunks_left_for_tests(None);
            *self.response.lock().unwrap() = Some(match response {
                Ok(tsrs_api::Response::Json(text)) => Ok(json::unmarshal(&text).unwrap()),
                Ok(r) => panic!("unexpected response {r:?}"),
                Err(e) => Err(e.to_string()),
            });
        }
        Ok(br#"{"kind":"useOS"}"#.to_vec())
    }
}

/// A request a client sends from inside a callback runs on the thread that made the callback, which can be building
/// a snapshot, where running out of the range unwinds. The nested request can check, and a checker is not built to
/// fail midway (a link store records a key before it allocates the key's slot): running out there aborts, as anywhere
/// outside a build, and must not unwind into a checker that the next request would use.
#[test]
fn a_request_from_a_callback_during_a_build_does_not_unwind() {
    if !crate::isolated::in_child_with_env(
        "arena_range_test::a_request_from_a_callback_during_a_build_does_not_unwind",
        &[("RAYON_NUM_THREADS", "4")],
    ) || reserve_stats().is_none()
    {
        return;
    }
    tsrs_core::ptr::unwind_on_range_exhaustion();
    let dir = TempDir::new("range-nested");
    let configs = write_projects(&dir, 2, 3, 20, TSCONFIG);
    let client = Arc::new(NestingClient {
        session: OnceLock::new(),
        trigger: configs[1].clone(),
        request: Mutex::new(None),
        response: Mutex::new(None),
    });
    let fs = Arc::new(CallbackFs::new(
        Arc::new(bundled::wrap_fs(osvfs::fs())),
        &CallbackConfig::parse(&["readFile".to_string()]).unwrap(),
        Some(true),
    ));
    fs.set_connection(Arc::<NestingClient>::clone(&client));
    let s = Session::new(SessionOptions {
        cwd: dir.dir(),
        default_library_path: bundled::lib_path(),
        fs,
        binary_responses: false,
        run_external_code: false,
        content_mapper_spawner: None,
    });
    assert!(client.session.set(Arc::downgrade(&s)).is_ok());
    let first = open_projects(&s, &configs[..1]).unwrap();
    // Checked for the first time inside the next build, which reads the second project's tsconfig first.
    *client.request.lock().unwrap() = Some(format!(
        "{{\"snapshot\":{},\"project\":{},\"files\":[{}]}}",
        num(get(&first, "snapshot")),
        num(get(&first, "projects.0.handle")),
        quote(&dir.path("p0/m2.ts"))
    ));
    let second = open_projects(&s, &configs[1..]).unwrap();
    assert_eq!(arr(get(&second, "projects")).len(), 1);
    let response = client.response.lock().unwrap().take().expect("the client sent no request");
    let diagnostics =
        response.unwrap_or_else(|e| panic!("the request inside the build failed: {e}"));
    assert_eq!(codes(&diagnostics), [2322]);
}

/// A language server's project session over `fs`, for an API session (`Session::new_lsp_session`) whose caches a
/// test reads.
fn project_session(fs: Arc<dyn FS>, current_directory: &str) -> Arc<tsrs_project::Session> {
    tsrs_project::new_session(&tsrs_project::SessionInit {
        background_ctx: tsrs_core::context::Context::background(),
        options: Arc::new(tsrs_project::SessionOptions {
            current_directory: current_directory.to_string(),
            default_library_path: bundled::lib_path(),
            position_encoding: tsrs_lsproto::PositionEncodingKind::UTF8,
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
    })
}

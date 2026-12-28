// Memory ownership tests. RSS is process-wide, so each test runs alone in its own process.
#![cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
use crate::common::rss::rss_kib;
use crate::common::*;
use std::fmt::Write;
use tsrs_core::json::{self, Value};

fn arr(v: &Value) -> &Vec<Value> {
    match v {
        Value::Array(a) => a,
        _ => panic!("not an array: {}", json::marshal(v).unwrap()),
    }
}

fn create_program(s: &tsrs_api::Session, roots: &[String], options: &str) -> (u64, u64) {
    let roots: Vec<String> = roots.iter().map(|r| quote(r)).collect();
    let r = call(
        s,
        "createSnapshot",
        &format!(
            "{{\"createPrograms\":[{{\"rootFiles\":[{}],\"compilerOptions\":{options}}}]}}",
            roots.join(",")
        ),
    );
    let snapshot = match get(&r, "snapshot") {
        Value::Number(n) => *n as u64,
        v => panic!("{v:?}"),
    };
    (snapshot, project_handle(s, snapshot, str_of(get(&r, "operation.createdPrograms.0"))))
}

/// Program, checker and emit allocations are owned by the snapshot's regions: creating, checking, emitting
/// and releasing snapshots repeatedly must not accumulate them.
#[test]
fn released_snapshots_free_program_and_emit_memory() {
    if !crate::isolated::in_child("memory_test::released_snapshots_free_program_and_emit_memory") {
        return;
    }
    let dir = TempDir::new("snaploop");
    let body = "export function f(a: string): number { return a.length; }\nexport class C { x = 1; m() { return this.x; } }\n".repeat(30);
    let a = dir.write("a.ts", &body);
    tsrs_compiler::with_session(|db| {
        let s = server(db, &dir.dir(), false);
        let n: usize =
            std::env::var("TSRS_API_STRESS").ok().and_then(|v| v.parse().ok()).unwrap_or(60);
        let round = |s: &tsrs_api::Session| {
            let (snap, project) = create_program(
                s,
                std::slice::from_ref(&a),
                "{\"declaration\":true,\"noLib\":true}",
            );
            let sp = format!("\"snapshot\":{snap},\"project\":{project}");
            call(s, "getSemanticDiagnostics", &format!("{{{sp}}}"));
            let out = call(s, "emitToString", &format!("{{{sp}}}"));
            assert_eq!(arr(get(&out, "outputFiles")).len(), 2);
            call(s, "release", &format!("{{\"snapshot\":{snap}}}"));
        };
        for _ in 0..5 {
            round(&s);
        }
        let before = rss_kib();
        for _ in 0..n {
            round(&s);
        }
        let grown = rss_kib().saturating_sub(before);
        eprintln!("snapshot+emit+release x{n}: rss grew {grown} KiB");
        assert!(grown < (n as u64) * 256, "rss grew {grown} KiB over {n} rounds");
    });
}

/// createSnapshot + release with the default libs (parity repro: ~3 MiB per cycle retained before the shared
/// program data of a full build was freed with its base region).
#[test]
fn create_and_release_snapshot_cycles_do_not_accumulate() {
    if !crate::isolated::in_child(
        "memory_test::create_and_release_snapshot_cycles_do_not_accumulate",
    ) {
        return;
    }
    let dir = TempDir::new("snapcycles");
    let cfg = dir.write("tsconfig.json", r#"{ "compilerOptions": { "strict": true } }"#);
    dir.write("a.ts", "export const a: number = 1;\n");
    tsrs_compiler::with_session(|db| {
        let s = server(db, &dir.dir(), false);
        let mut prev: Option<u64> = None;
        let mut cycle = |s: &tsrs_api::Session| {
            let r = call(s, "createSnapshot", &format!("{{\"openProjects\":[{}]}}", quote(&cfg)));
            let snap = match get(&r, "snapshot") {
                Value::Number(n) => *n as u64,
                _ => unreachable!(),
            };
            if let Some(p) = prev.replace(snap) {
                call(s, "release", &format!("{{\"snapshot\":{p}}}"));
            }
        };
        for _ in 0..20 {
            cycle(&s);
        }
        let before = rss_kib();
        for _ in 0..60 {
            cycle(&s);
        }
        let grown = rss_kib().saturating_sub(before);
        eprintln!("createSnapshot+release x60: rss grew {grown} KiB");
        assert!(grown < 40 * 1024, "rss grew {grown} KiB over 60 cycles");
    });
}

/// Each transpile frees its scratch region and program: repeated calls stay correct and memory stays flat.
#[test]
fn repeated_transpile_reclaims_scratch_memory() {
    if !crate::isolated::in_child("memory_test::repeated_transpile_reclaims_scratch_memory") {
        return;
    }
    let dir = TempDir::new("tmloop");
    tsrs_compiler::with_session(|db| {
        let s = server(db, &dir.dir(), false);
        let n: usize =
            std::env::var("TSRS_API_STRESS").ok().and_then(|v| v.parse().ok()).unwrap_or(300);
        let body = "export function f(a: string): number { return a.length; }\n".repeat(40);
        let req_js = format!("{{\"input\":{},\"options\":{{}}}}", quote(&body));
        let first_js = call(&s, "transpileModule", &req_js);
        let first_dts = call(&s, "transpileDeclaration", &req_js);
        for _ in 0..10 {
            call(&s, "transpileModule", &req_js);
            call(&s, "transpileDeclaration", &req_js);
        }
        let before = rss_kib();
        for _ in 0..n {
            assert_eq!(call(&s, "transpileModule", &req_js), first_js);
            assert_eq!(call(&s, "transpileDeclaration", &req_js), first_dts);
        }
        let grown = rss_kib().saturating_sub(before);
        eprintln!("transpile x{n}: rss grew {grown} KiB");
        // Before scratch regions each call retained ~530 KiB, then ~42 KiB while the compiler checker pool's
        // checkers were leaked; now ~5 KiB (allocator retention).
        assert!(grown < (n as u64) * 24, "rss grew {grown} KiB over {n} iterations");
    });
}

/// A createSnapshot whose program build unwinds (moduleResolution with no named kind reaches the module resolver's
/// `Unexpected moduleResolution` panic, answered as a client error) must release what the aborted clone took: the
/// parse-cache references of its files (codec d9be067 review: ~7.9 MiB retained per failure with changing content)
/// and the file loader's project reference mapper and hosts. A retained snapshot sharing a file stays intact.
#[test]
fn failed_program_builds_release_their_files() {
    if !crate::isolated::in_child("memory_test::failed_program_builds_release_their_files") {
        return;
    }
    let dir = TempDir::new("failedbuilds");
    let a = dir.write("a.ts", "export const a = 1;\n");
    tsrs_compiler::with_session(|db| {
        let s = server(db, &dir.dir(), false);
        let (keep, keep_project) = create_program(&s, std::slice::from_ref(&a), "{\"noLib\":true}");
        let root = format!("{}/root.ts", dir.dir());
        let body = |i: usize| {
            let mut text = format!("import {{ a }} from './a';\nexport const v{i} = a;\n");
            for k in 0..1500 {
                writeln!(text, "export declare function f{i}_{k}(x: {{ p{k}: string; q: number[] }}): Promise<Map<string, number>>;").unwrap();
            }
            text
        };
        let fail = |i: usize| {
            std::fs::write(&root, body(i)).unwrap();
            let e = call_err(
                &s,
                "createSnapshot",
                &format!(
                    r#"{{"createPrograms":[{{"rootFiles":[{}],"compilerOptions":{{"moduleResolution":-1,"noLib":true}}}}]}}"#,
                    quote(&root)
                ),
            );
            assert_eq!(
                e,
                "api: client error: unsupported moduleResolution value -1 (not a ModuleResolutionKind)"
            );
        };
        for i in 0..5 {
            fail(i);
        }
        let before = rss_kib();
        let n = 40;
        for i in 5..5 + n {
            fail(i);
        }
        let grown = rss_kib().saturating_sub(before);
        eprintln!("failed createSnapshot x{n} (changing ~150 KB root): rss grew {grown} KiB");
        assert!(grown < (n as u64) * 64, "rss grew {grown} KiB over {n} failed builds");
        // The retained snapshot's copy of a.ts (also acquired and rolled back by every failed build) is still alive.
        let sf = call(
            &s,
            "getSourceFile",
            &format!(r#"{{"snapshot":{keep},"project":{},"file":{}}}"#, keep_project, quote(&a)),
        );
        assert!(!matches!(sf, Value::Null));
        let (next, _) = create_program(&s, std::slice::from_ref(&a), "{\"noLib\":true}");
        call(&s, "release", &format!("{{\"snapshot\":{next}}}"));
    });
}

/// `resolveModuleName` creates a fresh `DefaultResolver` on every call; without a scratch region its
/// `P`-allocated resolution data, caches and result objects accumulate in the API server thread's leak
/// arena. Regressed in #655.
#[test]
fn repeated_resolve_module_name_reclaims_scratch_memory() {
    if !crate::isolated::in_child(
        "memory_test::repeated_resolve_module_name_reclaims_scratch_memory",
    ) {
        return;
    }
    let dir = TempDir::new("rmloop");
    let cwd = dir.dir();
    let src_dir = format!("{cwd}/src");
    std::fs::create_dir(&src_dir).unwrap();
    let file = dir.write("src/index.ts", "export {};\n");
    tsrs_compiler::with_session(|db| {
        let s = server(db, &cwd, false);
        let resolver = call(
            &s,
            "createModuleResolver",
            r#"{"compilerOptions":{"module":99,"moduleResolution":100}}"#,
        );
        let resolver_id = json::marshal(&resolver).unwrap();
        let req = format!(
            "{{\"resolver\":{resolver_id},\"moduleName\":\"./index.ts\",\"containingDirectory\":{}}}",
            quote(&src_dir)
        );

        // Verify correctness and warm caches.
        let r = call(&s, "resolveModuleName", &req);
        assert_eq!(str_of(get(&r, "resolvedModule.resolvedFileName")), file);
        for _ in 0..10 {
            call(&s, "resolveModuleName", &req);
        }

        let n: usize =
            std::env::var("TSRS_API_STRESS").ok().and_then(|v| v.parse().ok()).unwrap_or(300);
        let before = rss_kib();
        for _ in 0..n {
            let r = call(&s, "resolveModuleName", &req);
            assert_eq!(str_of(get(&r, "resolvedModule.resolvedFileName")), file);
        }
        let grown = rss_kib().saturating_sub(before);
        eprintln!("resolveModuleName x{n}: rss grew {grown} KiB");
        // Before the scratch region each call retained ~3.4 KiB; after the fix only allocator noise remains.
        assert!(grown < (n as u64) * 24, "rss grew {grown} KiB over {n} resolveModuleName calls");
        call(&s, "releaseModuleResolver", &format!("{{\"resolver\":{resolver_id}}}"));
    });
}

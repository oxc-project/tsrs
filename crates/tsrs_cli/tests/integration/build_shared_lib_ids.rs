// Multiple single-checker programs running concurrently in one process (`tsrs -b --checkers 1 --builders N` and
// `tsrs --lint headless`) share parsed declaration and bundled library files. Node and symbol ID assignment on those
// shared ASTs must remain atomic across threads so concurrent single-checker programs cannot overwrite each other's
// IDs and emit false or nondeterministic diagnostics.
//
// Needs 8 or more CPU cores to catch a non-atomic ID write reliably on every run (at 4 cores, roughly 6 of 8 runs
// trigger the race because fewer builders overlap while assigning shared library IDs).

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

use tsrs_core::json::{self, Value};
use tsrs_lint::protocol;

const PROJECT_COUNT: usize = 32;
const SYMBOL_COUNT: usize = 400;

fn write_shared_solution(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
    let shared = dir.join("shared");
    std::fs::create_dir_all(&shared).unwrap();
    let mut dts = String::with_capacity(SYMBOL_COUNT * 180);
    for i in 1..=SYMBOL_COUNT {
        let next = (i % SYMBOL_COUNT) + 1;
        writeln!(
            dts,
            "export interface S{i}<T = string> {{ a{i}: T; b{i}: S{next}<number>; m{i}(x: keyof S{i}): T; }}\n\
             export declare class C{i}<T> implements Pick<S{i}<T>, 'a{i}'> {{ a{i}: T; static make{i}(): C{i}<string>; }}\n\
             export declare const v{i}: {{ [K in keyof S{i}]: S{i}[K] }};"
        )
        .unwrap();
    }
    std::fs::write(shared.join("index.d.ts"), dts).unwrap();

    let mut refs = Vec::with_capacity(PROJECT_COUNT);
    for p in 1..=PROJECT_COUNT {
        let pdir = dir.join(format!("p{p}"));
        std::fs::create_dir_all(&pdir).unwrap();
        std::fs::write(
            pdir.join("tsconfig.json"),
            r#"{"compilerOptions":{"composite":true,"strict":true,"outDir":"out","target":"es2022","types":[]},"files":["a.ts"]}"#,
        )
        .unwrap();
        let mut src = String::with_capacity(SYMBOL_COUNT * 80 + 512);
        src.push_str("import * as s from '../shared/index.js';\n");
        for i in 1..=SYMBOL_COUNT {
            writeln!(
                src,
                "export const x{i}: string = s.v{i}.a{i}; export const y{i} = s.C{i}.make{i}().a{i};"
            )
            .unwrap();
        }
        src.push_str(
            "export async function useStdLib(a: Uint8Array, m: Map<string, number[]>, p: Promise<string>) {\n\
             \x20 const z = [...m.values()].flat().map(x => x.toFixed());\n\
             \x20 await p;\n\
             \x20 p.then(v => v.at(0));\n\
             \x20 const t = m.get('a')!;\n\
             \x20 return [z, a.buffer, t.length, Object.entries(t), new Intl.NumberFormat('en').format(1)];\n\
             }\n\
             export const bad: number = s.v1.a1;\n",
        );
        std::fs::write(pdir.join("a.ts"), src).unwrap();
        refs.push(format!(r#"{{"path":"./p{p}"}}"#));
    }
    std::fs::write(
        dir.join("tsconfig.json"),
        format!(r#"{{"files":[],"references":[{}]}}"#, refs.join(",")),
    )
    .unwrap();
}

fn run_build(dir: &Path, args: &[&str]) -> (Option<i32>, Vec<String>) {
    let out = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .current_dir(dir)
        .args(["-b", "--force", "--pretty", "false"])
        .args(args)
        .output()
        .expect("run tsrs -b");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.is_empty(), "unexpected stderr for {args:?}: {stderr}");
    let mut lines: Vec<String> =
        String::from_utf8_lossy(&out.stdout).lines().map(ToOwned::to_owned).collect();
    lines.sort();
    (out.status.code(), lines)
}

fn decode_lint_frames(mut bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    while bytes.len() >= 5 {
        let len = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        let kind = bytes[4];
        let body = String::from_utf8_lossy(&bytes[5..5 + len]);
        out.push(format!("{kind} {body}"));
        bytes = &bytes[5 + len..];
    }
    assert!(bytes.is_empty(), "trailing partial frame bytes: {}", bytes.len());
    out.sort();
    out
}

fn run_lint_headless(dir: &Path, payload: &str) -> Vec<String> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .current_dir(dir)
        .args(["--lint", "headless"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tsrs --lint headless");
    child.stdin.take().unwrap().write_all(payload.as_bytes()).unwrap();
    let out = child.wait_with_output().expect("wait tsrs --lint headless");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "tsrs --lint headless failed: {stderr}");
    assert!(stderr.is_empty(), "unexpected stderr from tsrs --lint headless: {stderr}");
    decode_lint_frames(&out.stdout)
}

#[test]
fn concurrent_single_checker_projects_share_declaration_ids_safely() {
    let dir =
        std::env::temp_dir().join(format!("tsrs-build-shared-lib-ids-{}", std::process::id()));
    write_shared_solution(&dir);

    let (ref_code, ref_lines) = run_build(&dir, &["--fast", "--checkers", "1", "--builders", "1"]);
    assert_eq!(ref_lines.len(), PROJECT_COUNT, "expected one TS2322 per project:\n{ref_lines:#?}");
    for run in 0..4 {
        let (code, lines) = run_build(&dir, &["--fast", "--checkers", "1", "--builders", "16"]);
        assert_eq!(code, ref_code, "exit code mismatch on parallel build run {run}");
        assert_eq!(lines, ref_lines, "diagnostic mismatch on parallel build run {run}");
    }

    let file_paths: Vec<Value> = (1..=PROJECT_COUNT)
        .map(|p| Value::String(dir.join(format!("p{p}/a.ts")).to_string_lossy().into_owned()))
        .collect();
    let rules = ["no-floating-promises", "no-deprecated", "await-thenable"]
        .map(|name| protocol::object([("name", Value::String(name.into()))]));
    let payload = json::marshal(&protocol::object([
        ("version", Value::Integer(2)),
        ("report_syntactic", Value::Bool(true)),
        ("report_semantic", Value::Bool(true)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(file_paths)),
                ("rules", Value::Array(rules.to_vec())),
            ])]),
        ),
    ]))
    .unwrap();

    let first_lint = run_lint_headless(&dir, &payload);
    // Each project has 1 floating promise (`p.then(...)`) + 1 semantic error (`bad: number = s.v1.a1`).
    assert_eq!(
        first_lint.len(),
        PROJECT_COUNT * 2,
        "unexpected lint diagnostics (run 0):\n{first_lint:#?}"
    );
    for run in 1..4 {
        let frames = run_lint_headless(&dir, &payload);
        assert_eq!(frames, first_lint, "lint diagnostic mismatch on run {run}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

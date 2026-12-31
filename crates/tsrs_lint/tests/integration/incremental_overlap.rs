// Overlapping tsconfigs, sparse partial requests, backward-cone signature pruning, and compact ambient-module
// invalidation under `--incremental`.

use std::fmt::Write as _;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use tsrs_core::json::{self, JsonMap, Value};
use tsrs_lint::protocol::object;

struct Workspace {
    directory: PathBuf,
    cache_dir: &'static str,
}

struct RunOutput {
    stdout: Vec<u8>,
    stderr: String,
}

impl Workspace {
    fn new(name: &str) -> Workspace {
        let directory = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("tsrs-lint-inc-overlap-{}", std::process::id()))
            .join(name);
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        Workspace { directory, cache_dir: ".cache/tsrs-lint" }
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.directory.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn remove(&self, rel: &str) {
        std::fs::remove_file(self.directory.join(rel)).unwrap();
    }

    fn run_with_env(
        &self,
        flags: &[&str],
        files: &[PathBuf],
        rules: &[&str],
        envs: &[(&str, &str)],
    ) -> RunOutput {
        let to_json_path = |p: &Path| Value::String(p.to_str().unwrap().replace('\\', "/"));
        let rule_objs = rules
            .iter()
            .map(|&name| object([("name", Value::String(name.into())), ("options", Value::Null)]))
            .collect();
        let payload = object([
            ("version", Value::Integer(2)),
            ("report_syntactic", Value::Bool(true)),
            ("report_semantic", Value::Bool(true)),
            ("source_overrides", Value::Object(JsonMap::default())),
            (
                "configs",
                Value::Array(vec![object([
                    ("file_paths", Value::Array(files.iter().map(|p| to_json_path(p)).collect())),
                    ("rules", Value::Array(rule_objs)),
                ])]),
            ),
        ]);
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_tsrs-lint"));
        cmd.current_dir(&self.directory)
            .env_remove("TSRS_LINT_INCREMENTAL")
            .env("TSRS_LINT_INCREMENTAL_STATS", "1")
            .arg("headless")
            .args(flags)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for &(key, value) in envs {
            cmd.env(key, value);
        }
        let mut child = cmd.spawn().unwrap();
        let input = json::marshal(&payload).unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(0), "{stderr}");
        RunOutput { stdout: output.stdout, stderr }
    }

    fn check_incremental(&self, files: &[PathBuf], rules: &[&str]) -> RunOutput {
        self.check_incremental_with_env(files, rules, &[])
    }

    fn check_incremental_with_env(
        &self,
        files: &[PathBuf],
        rules: &[&str],
        envs: &[(&str, &str)],
    ) -> RunOutput {
        let inc = self.run_with_env(
            &["--incremental", "--build-info-dir", self.cache_dir],
            files,
            rules,
            envs,
        );
        let full = self.run_with_env(&[], files, rules, envs);
        assert_eq!(
            inc.stdout, full.stdout,
            "incremental output diverged from cold full output\ninc stderr:\n{}\nfull stderr:\n{}",
            inc.stderr, full.stderr
        );
        inc
    }

    fn cache_files(&self) -> Vec<String> {
        let dir = self.directory.join(self.cache_dir);
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut names: Vec<String> =
            entries.map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }
}

fn linted_for(stderr: &str, config_suffix: &str) -> Option<usize> {
    stderr.lines().find_map(|line| {
        let rest = line.strip_prefix("tsrs-lint: linted ")?;
        if !rest.ends_with(config_suffix) {
            return None;
        }
        rest.split(' ').next()?.parse().ok()
    })
}

#[test]
fn overlapping_root_tsconfig_skips_oversized_cache_and_stays_byte_identical() {
    let ws = Workspace::new("overlapping-root");
    // Root tsconfig has no `include`, so it overlaps every file in `apps/web` and `packages/shared`,
    // while only `packages/orphan/entry.ts` falls back to it.
    ws.write(
        "tsconfig.json",
        r#"{"compilerOptions":{"strict":true,"noEmit":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]}}"#,
    );
    ws.write(
        "apps/web/tsconfig.json",
        r#"{"compilerOptions":{"strict":true,"noEmit":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]},"include":["src"]}"#,
    );
    ws.write(
        "packages/shared/tsconfig.json",
        r#"{"compilerOptions":{"strict":true,"noEmit":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]},"include":["."]}"#,
    );

    ws.write("packages/shared/index.ts", "export function sharedRun(): void {}\n");
    ws.write(
        "packages/orphan/entry.ts",
        "import { sharedRun } from '../shared/index';\nsharedRun();\n",
    );
    ws.write(
        "apps/web/src/local.ts",
        "export function localHelper(): void {\n  const x = 1;\n  void x;\n}\n",
    );
    ws.write(
        "apps/web/src/consumer.ts",
        "import { localHelper } from './local';\nimport { sharedRun } from '../../../packages/shared/index';\nlocalHelper();\nsharedRun();\n",
    );

    let mut files = vec![
        ws.directory.join("packages/shared/index.ts"),
        ws.directory.join("packages/orphan/entry.ts"),
        ws.directory.join("apps/web/src/local.ts"),
        ws.directory.join("apps/web/src/consumer.ts"),
    ];
    // Push root tsconfig past `MIN_ROOTS_TO_SKIP_CACHE` (512) with 1 requested file in root tsconfig.
    for i in 0..520 {
        let rel = format!("apps/web/src/gen/f{i}.ts");
        ws.write(&rel, &format!("export const v{i}: number = {i};\n"));
        files.push(ws.directory.join(rel));
    }
    files.sort();
    let rules = ["no-floating-promises"];

    // 1. Initial run: byte-identical, and oversized sparse root tsconfig writes no cache files.
    let first = ws.check_incremental(&files, &rules);
    assert_eq!(linted_for(&first.stderr, "/apps/web/tsconfig.json"), Some(522));
    assert_eq!(linted_for(&first.stderr, "/packages/shared/tsconfig.json"), Some(1));
    assert_eq!(linted_for(&first.stderr, "/overlapping-root/tsconfig.json"), None);
    let cache_files = ws.cache_files();
    assert!(
        cache_files
            .iter()
            .any(|f| f.starts_with("apps_web_tsconfig-") && f.ends_with(".tsbuildinfo")),
        "expected apps/web cache in {cache_files:?}"
    );
    assert!(
        cache_files
            .iter()
            .any(|f| f.starts_with("packages_shared_tsconfig-") && f.ends_with(".tsbuildinfo")),
        "expected packages/shared cache in {cache_files:?}"
    );
    assert!(
        !cache_files.iter().any(|f| f.starts_with("tsconfig-")),
        "oversized sparse root tsconfig should not create a cache: {cache_files:?}"
    );

    // 2. Unchanged re-run: child caches lint 0 files, byte-identical output.
    let unchanged = ws.check_incremental(&files, &rules);
    assert_eq!(linted_for(&unchanged.stderr, "/apps/web/tsconfig.json"), Some(0));
    assert_eq!(linted_for(&unchanged.stderr, "/packages/shared/tsconfig.json"), Some(0));

    // 3. Body edit in a file covered by BOTH `apps/web/tsconfig.json` and root `tsconfig.json`.
    ws.write(
        "apps/web/src/local.ts",
        "export function localHelper(): void {\n  const x = 2;\n  void x;\n}\n",
    );
    let body_edit = ws.check_incremental(&files, &rules);
    assert_eq!(linted_for(&body_edit.stderr, "/apps/web/tsconfig.json"), Some(1));
    assert_eq!(linted_for(&body_edit.stderr, "/packages/shared/tsconfig.json"), Some(0));

    // 4. Export return-type edit in `packages/shared/index.ts` shared across all 3 overlapping tsconfigs.
    ws.write("packages/shared/index.ts", "export async function sharedRun(): Promise<void> {}\n");
    let export_edit = ws.check_incremental(&files, &rules);
    let export_text = String::from_utf8_lossy(&export_edit.stdout);
    assert!(export_text.contains("apps/web/src/consumer.ts"), "{export_text}");
    assert!(export_text.contains("packages/orphan/entry.ts"), "{export_text}");
    assert_eq!(linted_for(&export_edit.stderr, "/apps/web/tsconfig.json"), Some(1));
    assert_eq!(linted_for(&export_edit.stderr, "/packages/shared/tsconfig.json"), Some(1));

    // 5. Diagnostic change in root-owned `packages/orphan/entry.ts`.
    ws.write(
        "packages/orphan/entry.ts",
        "import { sharedRun } from '../shared/index';\nvoid sharedRun();\n",
    );
    let root_edit = ws.check_incremental(&files, &rules);
    let root_text = String::from_utf8_lossy(&root_edit.stdout);
    assert!(!root_text.contains("packages/orphan/entry.ts"), "{root_text}");
    assert_eq!(linted_for(&root_edit.stderr, "/apps/web/tsconfig.json"), Some(0));

    // 6. Config edit in `apps/web/tsconfig.json`.
    ws.write(
        "apps/web/tsconfig.json",
        r#"{"compilerOptions":{"strict":false,"noEmit":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]},"include":["src"]}"#,
    );
    let cfg_edit = ws.check_incremental(&files, &rules);
    assert_eq!(linted_for(&cfg_edit.stderr, "/apps/web/tsconfig.json"), Some(522));
    assert_eq!(linted_for(&cfg_edit.stderr, "/packages/shared/tsconfig.json"), Some(0));
}

#[test]
fn partial_request_backward_cone_pruning_stays_sound() {
    let ws = Workspace::new("partial-cone");
    ws.write(
        "tsconfig.json",
        r#"{"compilerOptions":{"strict":true,"noEmit":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]},"include":["src"]}"#,
    );
    ws.write("src/dep.ts", "export interface Box { id: number }\nexport function dep(): void {}\n");
    ws.write(
        "src/req.ts",
        "import { dep, type Box } from './dep';\ndep();\nexport function useBox(b: Box): number { return b.id; }\n",
    );
    // Unrequested, unreachable files in the same tsconfig.
    ws.write("src/unreq_dep.ts", "export function unreqDep(): number { return 1; }\n");
    ws.write(
        "src/unreq.ts",
        "import { unreqDep } from './unreq_dep';\nexport const u = unreqDep();\n",
    );

    let requested = vec![ws.directory.join("src/req.ts")];
    let rules = ["no-floating-promises"];

    // Initial + unchanged.
    assert_eq!(
        linted_for(&ws.check_incremental(&requested, &rules).stderr, "/tsconfig.json"),
        Some(1)
    );
    assert_eq!(
        linted_for(&ws.check_incremental(&requested, &rules).stderr, "/tsconfig.json"),
        Some(0)
    );

    // Body-only edit in reachable dependency `src/dep.ts` should NOT invalidate `src/req.ts`.
    ws.write(
        "src/dep.ts",
        "export interface Box { id: number }\nexport function dep(): void { const n = 1; void n; }\n",
    );
    assert_eq!(
        linted_for(&ws.check_incremental(&requested, &rules).stderr, "/tsconfig.json"),
        Some(0)
    );

    // Return-type edit in reachable dependency `src/dep.ts` MUST invalidate `src/req.ts`.
    ws.write(
        "src/dep.ts",
        "export interface Box { id: number }\nexport async function dep(): Promise<void> {}\n",
    );
    let out = ws.check_incremental(&requested, &rules);
    assert_eq!(linted_for(&out.stderr, "/tsconfig.json"), Some(1));
    assert!(String::from_utf8_lossy(&out.stdout).contains("no-floating-promises"));

    // Editing a previously unreachable file to augment a reachable module MUST invalidate `src/req.ts`.
    ws.write(
        "src/unreq.ts",
        "import './dep';\ndeclare module './dep' { interface Box { extra(): Promise<void>; } }\n",
    );
    ws.write(
        "src/req.ts",
        "import { type Box } from './dep';\nexport function useBox(b: Box) { b.extra(); }\n",
    );
    let aug = ws.check_incremental(&requested, &rules);
    assert!(String::from_utf8_lossy(&aug.stdout).contains("no-floating-promises"));

    // Removing the augmentation from `src/unreq.ts` MUST invalidate `src/req.ts` again.
    ws.write("src/unreq.ts", "export const u = 1;\n");
    let unaug = ws.check_incremental(&requested, &rules);
    assert!(String::from_utf8_lossy(&unaug.stdout).contains("TS2339"));

    // Editing a previously unreachable file to declare a global MUST invalidate `src/req.ts`.
    ws.write("src/req.ts", "export function checkGlobal() { return globalFn(); }\n");
    let missing_global = ws.check_incremental(&requested, &rules);
    assert!(String::from_utf8_lossy(&missing_global.stdout).contains("TS2304"));
    ws.write(
        "src/unreq_dep.ts",
        "export {};\ndeclare global { function globalFn(): Promise<void>; }\n",
    );
    let with_global = ws.check_incremental(&requested, &rules);
    assert!(!String::from_utf8_lossy(&with_global.stdout).contains("TS2304"));
}

#[test]
fn ambient_modules_omit_fanout_refs_and_invalidate_on_add_edit_delete() {
    let ws = Workspace::new("ambient-compact");
    ws.write(
        "tsconfig.json",
        r#"{"compilerOptions":{"strict":true,"noEmit":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]},"include":["src"]}"#,
    );
    ws.write(
        "src/ambient.d.ts",
        "declare module 'virtual-lib' {\n  export function run(): void;\n}\n",
    );
    ws.write("src/a.ts", "import { run } from 'virtual-lib';\nrun();\n");
    ws.write("src/b.ts", "export const clean = 1;\n");
    ws.write("src/c.ts", "import style from './theme.css';\nstyle;\n");

    let files = vec![
        ws.directory.join("src/a.ts"),
        ws.directory.join("src/b.ts"),
        ws.directory.join("src/c.ts"),
    ];
    let rules = ["no-floating-promises"];

    // Initial run: byte-identical, and `src/b.ts` has no ambient-module fanout references in `.tsbuildinfo`.
    let first = ws.check_incremental(&files, &rules);
    assert!(!String::from_utf8_lossy(&first.stdout).contains("no-floating-promises"));
    let bi_name = ws
        .cache_files()
        .into_iter()
        .find(|f| f.ends_with(".tsbuildinfo"))
        .expect("expected tsbuildinfo");
    let bi_text = std::fs::read_to_string(ws.directory.join(ws.cache_dir).join(bi_name)).unwrap();
    let bi: Value = json::unmarshal(&bi_text).unwrap();
    let ref_map = match bi {
        Value::Object(map) => match map.get("referencedMap") {
            Some(Value::Array(entries)) => entries.len(),
            _ => 0,
        },
        _ => 0,
    };
    // Only `src/a.ts` actually imports `src/ambient.d.ts`; `src/b.ts`, `src/c.ts`, `src/ambient.d.ts`, and
    // default lib files do not fan out to `src/ambient.d.ts`.
    assert!(
        ref_map <= 2,
        "expected compact referencedMap without ambient fanout, got {ref_map} entries in {bi_text}"
    );

    // Unchanged re-run lints only `src/c.ts` (unresolved `./theme.css` is a resolution error, never cached).
    assert_eq!(linted_for(&ws.check_incremental(&files, &rules).stderr, "/tsconfig.json"), Some(1));

    // Edit existing ambient module (`void` -> `Promise<void>`): invalidates `src/a.ts`.
    ws.write(
        "src/ambient.d.ts",
        "declare module 'virtual-lib' {\n  export function run(): Promise<void>;\n}\n",
    );
    let edited = ws.check_incremental(&files, &rules);
    assert!(String::from_utf8_lossy(&edited.stdout).contains("no-floating-promises"));

    // Add a brand-new pattern ambient module (`*.css`): resolves `./theme.css` and invalidates `src/c.ts`.
    ws.write(
        "src/css.d.ts",
        "declare module '*.css' {\n  const value: Promise<string>;\n  export default value;\n}\n",
    );
    let added = ws.check_incremental(&files, &rules);
    assert!(String::from_utf8_lossy(&added.stdout).contains("/src/c.ts"));
    // Now all 3 files resolve cleanly and are cached: unchanged re-run lints 0 files.
    assert_eq!(linted_for(&ws.check_incremental(&files, &rules).stderr, "/tsconfig.json"), Some(0));

    // Delete both ambient module files: invalidates both `src/a.ts` and `src/c.ts`.
    ws.remove("src/css.d.ts");
    ws.remove("src/ambient.d.ts");
    let deleted = ws.check_incremental(&files, &rules);
    assert!(!String::from_utf8_lossy(&deleted.stdout).contains("no-floating-promises"));
}

#[test]
fn small_tsconfig_with_many_dts_files_still_caches() {
    let ws = Workspace::new("small-tsconfig-many-dts");
    ws.write(
        "tsconfig.json",
        r#"{"compilerOptions":{"strict":true,"noEmit":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]},"include":["src"]}"#,
    );
    ws.write("node_modules/big-pkg/package.json", r#"{"name":"big-pkg","types":"index.d.ts"}"#);
    let mut barrel = String::new();
    for i in 0..530 {
        ws.write(
            &format!("node_modules/big-pkg/m{i}.d.ts"),
            &format!("export declare const m{i}: number;\n"),
        );
        let _ = writeln!(barrel, "export * from './m{i}';");
    }
    ws.write("node_modules/big-pkg/index.d.ts", &barrel);

    ws.write("src/a.ts", "import { m0 } from 'big-pkg';\nexport const a: number = m0;\n");
    ws.write("src/b.ts", "export function b(): number { return 1; }\n");
    ws.write("src/c.ts", "export const c = 2;\n");
    ws.write("src/d.ts", "export const d = 3;\n");

    let files = vec![
        ws.directory.join("src/a.ts"),
        ws.directory.join("src/b.ts"),
        ws.directory.join("src/c.ts"),
        ws.directory.join("src/d.ts"),
    ];
    let rules = ["no-floating-promises"];

    // 4 root files, >530 loaded `.d.ts` files: requesting all 4 roots MUST still write and reuse a cache.
    let first = ws.check_incremental(&files, &rules);
    assert_eq!(linted_for(&first.stderr, "/tsconfig.json"), Some(4));
    assert_eq!(ws.cache_files().len(), 2, "expected cache files: {:?}", ws.cache_files());

    let second = ws.check_incremental(&files, &rules);
    assert_eq!(linted_for(&second.stderr, "/tsconfig.json"), Some(0));

    ws.write("src/b.ts", "export function b(): number { return 2; }\n");
    let third = ws.check_incremental(&files, &rules);
    assert_eq!(linted_for(&third.stderr, "/tsconfig.json"), Some(1));
}

#[test]
fn ambient_module_shadowing_typed_package_invalidates_augmentation_consumers() {
    let ws = Workspace::new("ambient-shadows-pkg");
    ws.write(
        "tsconfig.json",
        r#"{"compilerOptions":{"strict":true,"noEmit":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]},"include":["src"]}"#,
    );
    ws.write("node_modules/lib/package.json", r#"{"name":"lib","types":"index.d.ts"}"#);
    ws.write("node_modules/lib/index.d.ts", "export interface Api { fromPkg(): void; }\n");
    ws.write(
        "src/amb.d.ts",
        "declare module 'lib' {\n  export interface Api {\n    fromAmbient: number;\n  }\n}\ndeclare const globalApi: import('lib').Api;\n",
    );
    ws.write("src/helper.ts", "export type ExtraReturn = void;\n");
    ws.write(
        "src/aug.ts",
        "import type { ExtraReturn } from './helper';\ndeclare module 'lib' {\n  interface Api {\n    extra(): ExtraReturn;\n  }\n}\n",
    );
    // `use.ts` has no import of `'lib'`; it reaches the augmented ambient module only via `globalApi`.
    ws.write("src/use.ts", "globalApi.extra();\n");

    let files = vec![
        ws.directory.join("src/aug.ts"),
        ws.directory.join("src/helper.ts"),
        ws.directory.join("src/use.ts"),
    ];
    let rules = ["no-floating-promises"];

    let first = ws.check_incremental(&files, &rules);
    assert!(!String::from_utf8_lossy(&first.stdout).contains("no-floating-promises"));
    assert_eq!(linted_for(&ws.check_incremental(&files, &rules).stderr, "/tsconfig.json"), Some(0));

    // Direct edit to the augmentation of the shadowed ambient module MUST invalidate `src/use.ts`.
    ws.write(
        "src/aug.ts",
        "import type { ExtraReturn } from './helper';\ndeclare module 'lib' {\n  interface Api {\n    extra(): Promise<void>;\n    keep?: ExtraReturn;\n  }\n}\n",
    );
    let direct_edit = ws.check_incremental(&files, &rules);
    assert!(String::from_utf8_lossy(&direct_edit.stdout).contains("no-floating-promises"));

    // Revert to using `ExtraReturn` (`void`).
    ws.write(
        "src/aug.ts",
        "import type { ExtraReturn } from './helper';\ndeclare module 'lib' {\n  interface Api {\n    extra(): ExtraReturn;\n  }\n}\n",
    );
    let reverted = ws.check_incremental(&files, &rules);
    assert!(!String::from_utf8_lossy(&reverted.stdout).contains("no-floating-promises"));

    // Indirect edit to a type imported by the augmentation MUST also invalidate `src/use.ts`.
    ws.write("src/helper.ts", "export type ExtraReturn = Promise<void>;\n");
    let indirect_edit = ws.check_incremental(&files, &rules);
    assert!(String::from_utf8_lossy(&indirect_edit.stdout).contains("no-floating-promises"));
}

#[test]
fn sparse_partial_run_reuses_valid_cache_and_cleans_unusable_caches() {
    let ws = Workspace::new("sparse-cache-lifecycle");
    ws.write(
        "tsconfig.json",
        r#"{"compilerOptions":{"strict":true,"noEmit":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]},"include":["src"]}"#,
    );
    ws.write("src/entry.ts", "export function entry(): void {}\nentry();\n");
    let mut all_files = vec![ws.directory.join("src/entry.ts")];
    for i in 0..520 {
        let rel = format!("src/f{i}.ts");
        ws.write(&rel, &format!("export const v{i}: number = {i};\n"));
        all_files.push(ws.directory.join(rel));
    }
    let sparse = vec![ws.directory.join("src/entry.ts")];
    let rules = ["no-floating-promises"];

    // (a) Existing valid cache: sparse run reuses and updates it.
    let full_first = ws.check_incremental(&all_files, &rules);
    assert_eq!(linted_for(&full_first.stderr, "/tsconfig.json"), Some(521));
    let cache_names = ws.cache_files();
    assert_eq!(cache_names.len(), 2, "expected cache files: {cache_names:?}");

    let sparse_hit = ws.check_incremental(&sparse, &rules);
    assert_eq!(linted_for(&sparse_hit.stderr, "/tsconfig.json"), Some(0));

    ws.write("src/entry.ts", "export async function entry(): Promise<void> {}\nentry();\n");
    let sparse_edit = ws.check_incremental(&sparse, &rules);
    assert_eq!(linted_for(&sparse_edit.stderr, "/tsconfig.json"), Some(1));
    assert!(String::from_utf8_lossy(&sparse_edit.stdout).contains("no-floating-promises"));
    assert_eq!(
        linted_for(&ws.check_incremental(&sparse, &rules).stderr, "/tsconfig.json"),
        Some(0)
    );

    // Policy mismatch (`TSRS_FAST=0`) and fingerprint mismatch (different tsconfig) on a valid cache MUST leave
    // the valid cache intact so a partial run cannot destroy a full cache.
    let policy_mismatch = ws.check_incremental_with_env(&sparse, &rules, &[("TSRS_FAST", "0")]);
    assert_eq!(linted_for(&policy_mismatch.stderr, "/tsconfig.json"), Some(1));
    assert_eq!(ws.cache_files(), cache_names, "valid cache should survive policy mismatch");

    let orig_tsconfig = r#"{"compilerOptions":{"strict":true,"noEmit":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]},"include":["src"]}"#;
    ws.write(
        "tsconfig.json",
        r#"{"compilerOptions":{"strict":false,"noEmit":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]},"include":["src"]}"#,
    );
    let fp_mismatch = ws.check_incremental(&sparse, &rules);
    assert_eq!(linted_for(&fp_mismatch.stderr, "/tsconfig.json"), Some(1));
    assert_eq!(ws.cache_files(), cache_names, "valid cache should survive fingerprint mismatch");
    ws.write("tsconfig.json", orig_tsconfig);
    assert_eq!(
        linted_for(&ws.check_incremental(&sparse, &rules).stderr, "/tsconfig.json"),
        Some(0)
    );

    // (b) Old `tsrlint2` cache: sparse run deletes the unusable cache files.
    let cache_dir = ws.directory.join(ws.cache_dir);
    let lintcache_name =
        cache_names.iter().find(|n| n.ends_with(".lintcache")).expect("lintcache").clone();
    let buildinfo_name =
        cache_names.iter().find(|n| n.ends_with(".tsbuildinfo")).expect("tsbuildinfo").clone();
    let mut old_magic = std::fs::read(cache_dir.join(&lintcache_name)).unwrap();
    old_magic[..8].copy_from_slice(b"tsrlint2");
    std::fs::write(cache_dir.join(&lintcache_name), &old_magic).unwrap();

    let after_old = ws.check_incremental(&sparse, &rules);
    assert_eq!(linted_for(&after_old.stderr, "/tsconfig.json"), Some(1));
    assert!(ws.cache_files().is_empty(), "old tsrlint2 cache should be removed");
    // Subsequent sparse run skips incremental completely without re-reading anything.
    let after_clean = ws.check_incremental(&sparse, &rules);
    assert_eq!(linted_for(&after_clean.stderr, "/tsconfig.json"), None);

    // (c) Corrupt cache: sparse run deletes the unusable cache files.
    std::fs::write(cache_dir.join(&lintcache_name), b"corrupt-bytes").unwrap();
    std::fs::write(cache_dir.join(&buildinfo_name), "{not valid json").unwrap();
    let after_corrupt = ws.check_incremental(&sparse, &rules);
    assert_eq!(linted_for(&after_corrupt.stderr, "/tsconfig.json"), Some(1));
    assert!(ws.cache_files().is_empty(), "corrupt cache should be removed");
}

#[test]
fn ambient_module_transitions_and_shorthand_stay_sound() {
    let ws = Workspace::new("ambient-transitions");
    ws.write(
        "tsconfig.json",
        r#"{"compilerOptions":{"strict":true,"noEmit":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]},"include":["src"]}"#,
    );
    ws.write("src/script_amb.ts", "const scriptVal = 1;\nvoid scriptVal;\n");
    ws.write("src/use_dyn.ts", "import { go } from 'dyn-mod';\ngo();\n");
    ws.write("src/flip.d.ts", "declare module 'flip-mod' {\n  export function ping(): void;\n}\n");
    ws.write("src/use_flip.ts", "import { ping } from 'flip-mod';\nping();\n");
    ws.write("src/short.d.ts", "declare module 'short-mod';\n");
    ws.write("src/use_short.ts", "import { anything } from 'short-mod';\nanything();\n");

    let files = vec![
        ws.directory.join("src/script_amb.ts"),
        ws.directory.join("src/use_dyn.ts"),
        ws.directory.join("src/use_flip.ts"),
        ws.directory.join("src/use_short.ts"),
    ];
    let rules = ["no-floating-promises"];

    // Initial run: `use_dyn` has TS2307 (unresolved `'dyn-mod'`), `use_flip` and `use_short` resolve cleanly.
    let first = ws.check_incremental(&files, &rules);
    assert!(String::from_utf8_lossy(&first.stdout).contains("TS2307"));
    // Unchanged: only `use_dyn.ts` (resolution error, uncached) is re-linted.
    assert_eq!(linted_for(&ws.check_incremental(&files, &rules).stderr, "/tsconfig.json"), Some(1));

    // 1. `.ts` script gains `declare module 'dyn-mod'` -> resolves `use_dyn.ts` and surfaces `no-floating-promises`.
    ws.write(
        "src/script_amb.ts",
        "declare module 'dyn-mod' {\n  export function go(): Promise<void>;\n}\n",
    );
    let gained = ws.check_incremental(&files, &rules);
    let gained_out = String::from_utf8_lossy(&gained.stdout);
    assert!(!gained_out.contains("TS2307"), "{gained_out}");
    assert!(gained_out.contains("no-floating-promises"), "{gained_out}");
    assert_eq!(linted_for(&ws.check_incremental(&files, &rules).stderr, "/tsconfig.json"), Some(0));

    // 2. `.ts` script loses `declare module 'dyn-mod'` -> `use_dyn.ts` reverts to TS2307.
    ws.write("src/script_amb.ts", "const scriptVal = 1;\nvoid scriptVal;\n");
    let lost = ws.check_incremental(&files, &rules);
    assert!(String::from_utf8_lossy(&lost.stdout).contains("TS2307"));

    // 3. Ambient `.d.ts` becomes a module via `export {}` -> `flip-mod` is no longer an ambient module.
    ws.write(
        "src/flip.d.ts",
        "export {};\ndeclare module 'flip-mod' {\n  export function ping(): void;\n}\n",
    );
    let flipped = ws.check_incremental(&files, &rules);
    assert!(String::from_utf8_lossy(&flipped.stdout).contains("/src/use_flip.ts"));

    // Restore `flip.d.ts` to an ambient module.
    ws.write("src/flip.d.ts", "declare module 'flip-mod' {\n  export function ping(): void;\n}\n");
    let restored = ws.check_incremental(&files, &rules);
    assert!(!String::from_utf8_lossy(&restored.stdout).contains("/src/use_flip.ts"));

    // 4. Shorthand `declare module 'short-mod';` -> typed body -> shorthand -> deleted.
    ws.write(
        "src/short.d.ts",
        "declare module 'short-mod' {\n  export function anything(): Promise<void>;\n}\n",
    );
    let typed_short = ws.check_incremental(&files, &rules);
    assert!(String::from_utf8_lossy(&typed_short.stdout).contains("no-floating-promises"));

    ws.write("src/short.d.ts", "declare module 'short-mod';\n");
    let back_to_short = ws.check_incremental(&files, &rules);
    assert!(!String::from_utf8_lossy(&back_to_short.stdout).contains("no-floating-promises"));

    ws.remove("src/short.d.ts");
    let removed_short = ws.check_incremental(&files, &rules);
    assert!(String::from_utf8_lossy(&removed_short.stdout).contains("/src/use_short.ts"));
}

#[test]
fn pruned_file_later_imported_by_cached_entry_stays_sound() {
    let ws = Workspace::new("pruned-then-imported");
    ws.write(
        "tsconfig.json",
        r#"{"compilerOptions":{"strict":true,"noEmit":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]},"include":["src"]}"#,
    );
    ws.write("src/req.ts", "export const x = 1;\n");
    ws.write("src/dormant.ts", "export function task(): void {\n  const a = 1;\n  void a;\n}\n");

    let requested = vec![ws.directory.join("src/req.ts")];
    let rules = ["no-floating-promises"];

    // 1. Initial run: `src/dormant.ts` is unreachable from `src/req.ts`, so its shape is pruned.
    assert_eq!(
        linted_for(&ws.check_incremental(&requested, &rules).stderr, "/tsconfig.json"),
        Some(1)
    );
    assert_eq!(
        linted_for(&ws.check_incremental(&requested, &rules).stderr, "/tsconfig.json"),
        Some(0)
    );

    // 2. `src/req.ts` now imports `src/dormant.ts`: `update_signatures` backfills `dormant.ts`'s shape.
    ws.write("src/req.ts", "import { task } from './dormant';\ntask();\n");
    let imported = ws.check_incremental(&requested, &rules);
    assert_eq!(linted_for(&imported.stderr, "/tsconfig.json"), Some(1));
    assert!(!String::from_utf8_lossy(&imported.stdout).contains("no-floating-promises"));

    // 3. Body-only edit in `src/dormant.ts` MUST NOT invalidate `src/req.ts`.
    ws.write("src/dormant.ts", "export function task(): void {\n  const a = 2;\n  void a;\n}\n");
    assert_eq!(
        linted_for(&ws.check_incremental(&requested, &rules).stderr, "/tsconfig.json"),
        Some(0)
    );

    // 4. Return-type edit in `src/dormant.ts` MUST invalidate `src/req.ts`.
    ws.write("src/dormant.ts", "export async function task(): Promise<void> {}\n");
    let ret_edit = ws.check_incremental(&requested, &rules);
    assert_eq!(linted_for(&ret_edit.stderr, "/tsconfig.json"), Some(1));
    assert!(String::from_utf8_lossy(&ret_edit.stdout).contains("no-floating-promises"));

    // 5. Unchanged re-run lints 0 files.
    assert_eq!(
        linted_for(&ws.check_incremental(&requested, &rules).stderr, "/tsconfig.json"),
        Some(0)
    );
}

#[test]
fn multi_program_large_root_count_exercises_parallel_load() {
    let ws = Workspace::new("multi-program-parallel-load");
    let tsconfig = r#"{"compilerOptions":{"strict":true,"noEmit":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022"],"types":[]},"include":["src"]}"#;
    ws.write("apps/big/tsconfig.json", tsconfig);
    ws.write("apps/p1/tsconfig.json", tsconfig);
    ws.write("apps/p2/tsconfig.json", tsconfig);
    ws.write("apps/p3/tsconfig.json", tsconfig);

    ws.write("apps/big/src/shared.ts", "export function bigOp(): void {}\n");
    let mut files = vec![ws.directory.join("apps/big/src/shared.ts")];
    // 1,030 roots (>= LARGE_PROGRAM_PARALLEL_LOAD_MIN = 1024), requesting 20 files so under `--incremental` with
    // 4 programs and RAYON_NUM_THREADS=4 `apps/big` is scheduled with `checkers == 1` and
    // `allow_parallel_load == true` (while the cold comparison run keeps `allow_parallel_load == false`),
    // and `20 * 64 >= 1030` keeps incremental caching active.
    for i in 0..1029 {
        let rel = format!("apps/big/src/f{i}.ts");
        if i < 19 {
            ws.write(&rel, "import { bigOp } from './shared';\nbigOp();\n");
            files.push(ws.directory.join(rel));
        } else {
            ws.write(&rel, &format!("export const n{i}: number = {i};\n"));
        }
    }
    for pkg in ["p1", "p2", "p3"] {
        let rel = format!("apps/{pkg}/src/index.ts");
        ws.write(&rel, &format!("export const {pkg} = 1;\n"));
        files.push(ws.directory.join(rel));
    }
    files.sort();
    let rules = ["no-floating-promises"];
    let envs = [("RAYON_NUM_THREADS", "4")];

    let first = ws.check_incremental_with_env(&files, &rules, &envs);
    assert_eq!(linted_for(&first.stderr, "/apps/big/tsconfig.json"), Some(20));

    let unchanged = ws.check_incremental_with_env(&files, &rules, &envs);
    assert_eq!(linted_for(&unchanged.stderr, "/apps/big/tsconfig.json"), Some(0));
    assert_eq!(linted_for(&unchanged.stderr, "/apps/p1/tsconfig.json"), Some(0));

    ws.write("apps/big/src/shared.ts", "export async function bigOp(): Promise<void> {}\n");
    let edited = ws.check_incremental_with_env(&files, &rules, &envs);
    assert_eq!(linted_for(&edited.stderr, "/apps/big/tsconfig.json"), Some(20));
    assert_eq!(linted_for(&edited.stderr, "/apps/p1/tsconfig.json"), Some(0));
    assert!(String::from_utf8_lossy(&edited.stdout).contains("no-floating-promises"));
}

// `--incremental`: a run that reuses results must write the bytes that a full run writes, and must lint no more files
// than a change can affect.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use tsrs_core::json::{self, Value};
use tsrs_lint::engine::{self, Options};
use tsrs_lint::incremental::Settings;
use tsrs_lint::payload::{Config, ConfiguredRule, Payload};
use tsrs_lint::protocol::{self, object};

pub const CONFIG: &str = r#"{"compilerOptions":{"strict":true,"noEmit":true,"module":"esnext","moduleResolution":"bundler","target":"es2022","lib":["es2022","dom"],"types":[]},"include":["src"]}"#;

/// For [`Output::on`].
const NONE: Vec<String> = Vec::new();

pub struct Project {
    pub(crate) directory: PathBuf,
    pub(crate) rules: Vec<(&'static str, Value)>,
    /// `--build-info-dir`, relative to the project.
    build_info_directory: &'static str,
    /// One checker checks every file.
    pub(crate) has_one_checker: bool,
}

pub struct Output {
    frames: Vec<u8>,
    /// How many files of the tsconfig program were linted, or `None` without `--incremental`.
    pub(crate) linted: Option<usize>,
    /// What the run wrote to stderr.
    stats: String,
}

impl Output {
    pub(crate) fn text(&self) -> String {
        String::from_utf8_lossy(&self.frames).into_owned()
    }

    /// The diagnostics on `file`.
    pub(crate) fn on(&self, file: &str) -> Vec<String> {
        let (mut frames, mut found) = (&self.frames[..], Vec::new());
        while let Some((header, rest)) = frames.split_first_chunk::<5>() {
            let length = u32::from_le_bytes(header[..4].try_into().unwrap()) as usize;
            let frame = String::from_utf8(rest[..length].to_vec()).unwrap();
            if protocol::split_file_path(&frame).unwrap().1.ends_with(&format!("/{file}\"")) {
                found.push(frame);
            }
            frames = &rest[length..];
        }
        found
    }
}

impl Project {
    pub(crate) fn new(name: &str, rules: &[&'static str], files: &[(&str, &str)]) -> Project {
        let directory = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("tsrs-lint-incremental-{}", std::process::id()))
            .join(name);
        let _ = std::fs::remove_dir_all(&directory);
        let project = Project {
            directory,
            rules: rules.iter().map(|&rule| (rule, Value::Null)).collect(),
            build_info_directory: ".cache/check",
            has_one_checker: false,
        };
        project.write("tsconfig.json", CONFIG);
        for (file, text) in files {
            project.write(file, text);
        }
        project
    }

    pub(crate) fn write(&self, file: &str, text: &str) {
        self.write_bytes(file, text.as_bytes());
    }

    pub(crate) fn write_bytes(&self, file: &str, contents: &[u8]) {
        let path = self.directory.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    pub(crate) fn remove(&self, file: &str) {
        std::fs::remove_file(self.directory.join(file)).unwrap();
    }

    pub(crate) fn sources(&self) -> Vec<PathBuf> {
        fn add(directory: &Path, sources: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    add(&path, sources);
                } else if path.extension().is_some_and(|extension| extension != "json") {
                    sources.push(path);
                }
            }
        }
        let mut sources = Vec::new();
        add(&self.directory.join("src"), &mut sources);
        sources.sort();
        sources
    }

    fn cache_file(&self, extension: &str) -> PathBuf {
        std::fs::read_dir(self.directory.join(self.build_info_directory))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension().is_some_and(|found| found == extension))
            .unwrap()
    }

    fn copy_cache_to(&self, other: &Project) {
        for extension in ["tsbuildinfo", "lintcache"] {
            let from = self.cache_file(extension);
            let directory = other.directory.join(other.build_info_directory);
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::copy(&from, directory.join(from.file_name().unwrap())).unwrap();
        }
    }

    pub(crate) fn run_with(
        &self,
        flags: &[&str],
        sources: &[PathBuf],
        overrides: &[(&str, &str)],
    ) -> Output {
        let text = |path: &Path| Value::String(path.to_str().unwrap().replace('\\', "/"));
        let rules = self
            .rules
            .iter()
            .map(|(name, options)| {
                object([("name", Value::String((*name).into())), ("options", options.clone())])
            })
            .collect();
        let overrides = overrides.iter().map(|(file, source)| {
            let Value::String(path) = text(&self.directory.join(file)) else { unreachable!() };
            (path, Value::String((*source).into()))
        });
        let payload = object([
            ("version", Value::Integer(2)),
            ("report_syntactic", Value::Bool(true)),
            ("report_semantic", Value::Bool(true)),
            ("source_overrides", Value::Object(overrides.collect())),
            (
                "configs",
                Value::Array(vec![object([
                    ("file_paths", Value::Array(sources.iter().map(|path| text(path)).collect())),
                    ("rules", Value::Array(rules)),
                ])]),
            ),
        ]);
        let mut child = Command::new(env!("CARGO_BIN_EXE_tsrs-lint"))
            .current_dir(&self.directory)
            .env_remove("TSRS_LINT_INCREMENTAL")
            .env("TSRS_LINT_INCREMENTAL_STATS", "1")
            .envs(self.has_one_checker.then_some(("RAYON_NUM_THREADS", "1")))
            .arg("headless")
            .args(flags)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let input = json::marshal(&payload).unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        let stats = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(0), "{stats}");
        let linted = stats.lines().find_map(|line| {
            line.strip_prefix("tsrs-lint: linted ")?.split(' ').next()?.parse().ok()
        });
        Output { frames: output.stdout, linted, stats }
    }

    /// An incremental run of all files with `flags`, checked against a full run.
    fn lint_with(&self, flags: &[&str]) -> Output {
        let incremental: Vec<&str> =
            ["--incremental", "--build-info-dir", self.build_info_directory]
                .into_iter()
                .chain(flags.iter().copied())
                .collect();
        let sources = self.sources();
        let output = self.run_with(&incremental, &sources, &[]);
        let full = self.run_with(flags, &sources, &[]);
        assert_eq!(full.linted, None);
        assert_eq!(output.text(), full.text(), "an incremental run and a full run differ");
        output
    }

    pub(crate) fn lint(&self) -> Output {
        self.lint_with(&[])
    }

    fn linted(&self) -> usize {
        self.lint().linted.unwrap()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }
}

/// `a` uses `foo` of `b`, and `c` and `d` have nothing to do with either.
fn floating_promise_project(name: &str) -> Project {
    Project::new(
        name,
        &["no-floating-promises", "no-deprecated"],
        &[
            ("src/a.ts", "import { foo } from './b';\nfoo();\n"),
            ("src/b.ts", "export function foo(): void {\n  console.log(1);\n}\n"),
            ("src/c.ts", "export const c = Promise.resolve(1);\nc;\n"),
            ("src/d.ts", "const d: string = 1;\nexport default d;\n"),
        ],
    )
}

#[test]
fn an_unchanged_project_lints_no_file() {
    let project = floating_promise_project("unchanged");
    let first = project.lint();
    assert_eq!(first.linted, Some(4));
    assert!(first.text().contains("no-floating-promises") && first.text().contains("TS2322"));
    assert_eq!(project.linted(), 0);
    // Content decides, not the time of a change.
    project.write("src/a.ts", "import { foo } from './b';\nfoo();\n");
    assert_eq!(project.linted(), 0);
}

#[test]
fn an_edit_that_no_other_file_sees_lints_one_file() {
    let project = floating_promise_project("body-edit");
    project.lint();
    project
        .write("src/b.ts", "export function foo(): void {\n  void 0;\n  Promise.resolve();\n}\n");
    let output = project.lint();
    assert_eq!(output.linted, Some(1));
    assert!(output.text().contains("/src/b.ts"));
    assert_eq!(project.linted(), 0);
    // The signature of an inferred type is known after the first run too.
    project.write("src/b.ts", "export function foo() {\n  console.log(1);\n}\n");
    assert_eq!(project.linted(), 1);
}

#[test]
fn a_changed_return_type_is_linted_in_the_files_that_use_it() {
    let project = floating_promise_project("return-type");
    let before = project.lint();
    assert!(!before.text().contains("/src/a.ts"));
    project
        .write("src/b.ts", "export async function foo(): Promise<void> {\n  console.log(1);\n}\n");
    let after = project.lint();
    assert_eq!(after.linted, Some(2));
    assert!(after.text().contains("/src/a.ts"));
    project.write("src/b.ts", "export function foo(): void {\n  console.log(1);\n}\n");
    assert_eq!(project.lint().text(), before.text());
}

#[test]
fn a_change_is_followed_through_files_whose_own_declarations_stay_the_same() {
    let project = Project::new(
        "indirect",
        &["no-floating-promises"],
        &[
            ("src/a.ts", "import { service } from './barrel';\nservice.run();\n"),
            ("src/barrel.ts", "export * from './service';\n"),
            (
                "src/service.ts",
                "import { Base } from './base';\nexport class Service extends Base {}\nexport const service = new Service();\n",
            ),
            ("src/base.ts", "export class Base {\n  run(): void {}\n}\n"),
            ("src/other.ts", "export {};\n"),
        ],
    );
    assert_eq!(project.linted(), 5);
    project.write("src/base.ts", "export class Base {\n  async run(): Promise<void> {}\n}\n");
    let output = project.lint();
    assert_eq!(output.linted, Some(4));
    assert!(output.text().contains("/src/a.ts"));
}

#[test]
fn a_change_of_the_rules_lints_the_files_they_apply_to() {
    let mut project = floating_promise_project("rules");
    project.write("src/e.ts", "import { foo } from './b';\nvoid Promise.resolve(foo);\n");
    project.lint();
    project.rules[0].1 = object([("ignoreVoid", Value::Bool(false))]);
    let output = project.lint();
    assert_eq!(output.linted, Some(5));
    assert!(output.text().contains("/src/e.ts"));
    project.rules.push(("await-thenable", Value::Null));
    assert_eq!(project.linted(), 5);
    project.rules.truncate(1);
    assert_eq!(project.linted(), 5);
}

#[test]
fn reports_come_in_the_order_of_the_rules() {
    let mut project = Project::new(
        "rule-order",
        &["no-confusing-void-expression", "no-meaningless-void-operator"],
        &[(
            "src/a.ts",
            "declare function f(): void;\nexport const a = void f();\nconsole.log(f());\n",
        )],
    );
    project.rules.push(("strict-void-return", Value::Null));
    project.rules.push(("no-floating-promises", Value::Null));
    let first = project.lint();
    project.rules.reverse();
    // `lint` compares the bytes with those of a full run.
    assert_eq!(project.lint().linted, Some(1));
    project.rules.reverse();
    assert_eq!(project.lint().text(), first.text());
}

#[test]
fn a_file_listed_under_two_names_is_reported_twice() {
    let project = floating_promise_project("two-names");
    let mut sources = project.sources();
    sources.push(project.directory.join("src/./c.ts"));
    sources.push(project.directory.join("src/./d.ts"));
    let flags = ["--incremental", "--build-info-dir", ".cache/check"];
    let full = project.run_with(&[], &sources, &[]);
    assert_eq!(full.on("src/c.ts").len(), 2);
    for run in 0..3 {
        let output = project.run_with(&flags, &sources, &[]);
        assert_eq!(output.text(), full.text(), "run {run}");
    }
}

#[test]
fn a_deleted_file_is_followed_from_its_old_references() {
    let project = Project::new(
        "deleted",
        &["no-floating-promises", "no-unsafe-assignment"],
        &[
            // `b.ts` has the same declarations with and without `c.ts`, but another type in `a.ts`.
            ("src/a.ts", "import { value } from './b';\nvalue;\nexport const a = value;\n"),
            ("src/b.ts", "import type { C } from './c';\nexport declare const value: C;\n"),
            ("src/c.ts", "export type C = Promise<number>;\n"),
            ("src/d.ts", "export {};\n"),
        ],
    );
    assert!(project.lint().text().contains("/src/a.ts"));
    project.remove("src/c.ts");
    let output = project.lint();
    assert_eq!(output.linted, Some(2));
    assert!(!output.text().contains("no-floating-promises"));
    project.write("src/c/index.ts", "export type C = Promise<string>;\n");
    assert_eq!(project.linted(), 3);
}

#[test]
fn a_removed_augmentation_is_followed_from_its_old_references() {
    let project = Project::new(
        "augmentation",
        &["no-floating-promises"],
        &[
            ("src/a.ts", "import { make } from './b';\nmake().extra();\n"),
            (
                "src/b.ts",
                "import { Box } from './box';\nexport function make(): Box { return new Box(); }\n",
            ),
            ("src/box.ts", "export class Box {}\nnew Box().extra();\n"),
            (
                "src/patch.ts",
                "export {};\ndeclare module './box' {\n  interface Box { extra(): Promise<void> }\n}\n",
            ),
        ],
    );
    assert!(project.lint().text().contains("no-floating-promises"));
    project.write("src/patch.ts", "export {};\n");
    let output = project.lint();
    for file in ["src/a.ts", "src/box.ts"] {
        assert!(output.on(file).iter().any(|error| error.contains("TS2339")), "{file}");
    }
}

/// Rules and the checker look at declarations in ways that a `.d.ts` does not show.
#[test]
fn a_signature_covers_what_declaration_files_hide() {
    let config = |option: &str| CONFIG.replace("\"strict\"", &format!("{option},\"strict\""));
    let cases: [(&str, &'static str, String, &str, &str, &str); 9] = [
        (
            "private-member",
            "no-floating-promises",
            CONFIG.into(),
            "import { Service } from './b';\nnew Service()['run']();\n",
            "export class Service {\n  private run() {}\n}\n",
            "export class Service {\n  private async run() {}\n}\n",
        ),
        (
            "private-member-type",
            "no-floating-promises",
            CONFIG.into(),
            "import { Service } from './b';\nnew Service()['job'].run();\n",
            "interface Job { run(): void }\nexport class Service {\n  private job: Job = null!;\n}\n",
            "interface Job { run(): Promise<void> }\nexport class Service {\n  private job: Job = null!;\n}\n",
        ),
        (
            "function-member",
            "unbound-method",
            CONFIG.into(),
            "import { api } from './b';\nexport const { load } = api;\n",
            "export const api = { load: () => 1 };\n",
            "export const api = { load: function () { return 1; } };\n",
        ),
        (
            "annotated-variable",
            "no-floating-promises",
            CONFIG.into(),
            "import { api } from './b';\nexport function f(): number {\n  api.fail();\n}\n",
            "class Api { fail(): never { throw 1; } }\nexport const api = new Api();\n",
            "class Api { fail(): never { throw 1; } }\nexport const api: Api = new Api();\n",
        ),
        (
            "annotated-never",
            "no-floating-promises",
            CONFIG.into(),
            "import { fail } from './b';\nexport function f(): number {\n  fail();\n}\n",
            "declare const stop: () => never;\nexport function fail() { return stop(); }\n",
            "declare const stop: () => never;\nexport function fail(): never { return stop(); }\n",
        ),
        (
            "removed-comments",
            "no-deprecated",
            config("\"removeComments\":true"),
            "import { old } from './b';\nold();\n",
            "/** Fine. */\nexport function old() {}\n",
            "/** @deprecated Use another. */\nexport function old() {}\n",
        ),
        (
            "stripped-internal",
            "no-floating-promises",
            config("\"stripInternal\":true"),
            "import { run } from './b';\nrun();\n",
            "/** @internal */\nexport function run() {}\n",
            "/** @internal */\nexport async function run() {}\n",
        ),
        (
            "error-type",
            "no-unsafe-assignment",
            CONFIG.into(),
            "import { value } from './b';\nexport const a: string = value;\n",
            "declare const any: any;\nexport const value = any;\n",
            "declare const any: any;\nexport const value = missing;\n",
        ),
        (
            "too-long-type",
            "no-floating-promises",
            CONFIG.into(),
            "import { nested } from './b';\nnested.a.a.a.a.a.a.a.a.a.a.a.a.a.end();\n",
            "function wrap<T>(value: T) { return { a: value }; }\nexport const nested = wrap(wrap(wrap(wrap(wrap(wrap(wrap(wrap(wrap(wrap(wrap(wrap(wrap({ end() {} })))))))))))));\n",
            "function wrap<T>(value: T) { return { a: value }; }\nexport const nested = wrap(wrap(wrap(wrap(wrap(wrap(wrap(wrap(wrap(wrap(wrap(wrap(wrap({ async end() {} })))))))))))));\n",
        ),
    ];
    for (name, rule, config, a, before, after) in cases {
        let project = Project::new(
            name,
            &[rule],
            &[("tsconfig.json", &config), ("src/a.ts", a), ("src/b.ts", before)],
        );
        let first = project.lint();
        project.write("src/b.ts", after);
        // `lint` compares with a full run. The case proves something only if the edit changes what is found in `a.ts`.
        assert_ne!(first.on("src/a.ts"), project.lint().on("src/a.ts"), "{name}");
        // And back, from the signature that the second run stored.
        project.write("src/b.ts", before);
        assert_eq!(project.lint().text(), first.text(), "{name}");
    }
}

#[test]
fn a_change_stops_at_a_file_that_does_not_show_it() {
    let project = Project::new(
        "stops",
        &["no-floating-promises"],
        &[
            ("src/a.ts", "import { b } from './b';\nb();\n"),
            ("src/b.ts", "import { c } from './c';\nexport function b(): void {\n  c();\n}\n"),
            ("src/c.ts", "export function c(): void {}\n"),
        ],
    );
    project.lint();
    project.write("src/c.ts", "export async function c(): Promise<void> {}\n");
    let output = project.lint();
    assert_eq!(output.linted, Some(2));
    assert_ne!(output.on("src/b.ts"), NONE);
}

/// `a.ts` sees what changes in `c.ts` through `b.ts`, which has the same text and shows it in different ways.
#[test]
fn a_change_is_followed_through_each_way_to_show_it() {
    let pages = |member: &str| {
        format!(
            "interface Page {{ {member} }}\nexport function pages(): Page {{ return null!; }}\n"
        )
    };
    let cases: [(&str, &'static str, &str, &str, String, String); 7] = [
        (
            "spread-comment",
            "no-deprecated",
            "import { all } from './b';\nall.run();\n",
            "import { c } from './c';\nexport const all = { ...c };\n",
            "export const c = {\n  /** Fine. */\n  run() {},\n};\n".into(),
            "export const c = {\n  /** @deprecated Use another. */\n  run() {},\n};\n".into(),
        ),
        (
            "spread-function",
            "unbound-method",
            "import { all } from './b';\nexport const { load } = all;\n",
            "import { c } from './c';\nexport const all = { ...c };\n",
            "export const c = { load: () => 1 };\n".into(),
            "export const c = { load: function () { return 1; } };\n".into(),
        ),
        (
            "signature-comment",
            "no-deprecated",
            "import { run } from './b';\nrun();\n",
            "import { c } from './c';\nexport const run = c.run;\n",
            "export const c = {\n  /** Fine. */\n  run(): void {},\n};\n".into(),
            "export const c = {\n  /** @deprecated Use another. */\n  run(): void {},\n};\n".into(),
        ),
        (
            "name-that-cannot-be-written",
            "no-floating-promises",
            "import { service } from './b';\nservice.list().next();\n",
            "import { pages } from './c';\nexport const service = { list: () => pages() };\n",
            pages("next(): void"),
            pages("next(): Promise<void>"),
        ),
        (
            "name-from-a-module-that-is-not-imported",
            "no-floating-promises",
            "import { job } from './b';\njob.run();\n",
            "import { make } from './make';\nexport const job = make();\n",
            "export class Job { run(): void {} }\n".into(),
            "export class Job { async run(): Promise<void> {} }\n".into(),
        ),
        (
            "re-export",
            "no-floating-promises",
            "import { run } from './b';\nrun();\n",
            "export { run } from './c';\n",
            "export function run(): void {}\n".into(),
            "export async function run(): Promise<void> {}\n".into(),
        ),
        (
            "import-type",
            "no-floating-promises",
            "import { job } from './b';\njob.run();\n",
            "export declare const job: import('./c').Job;\n",
            "export interface Job { run(): void }\n".into(),
            "export interface Job { run(): Promise<void> }\n".into(),
        ),
    ];
    let make = "import { Job } from './c';\nexport function make(): Job { return null!; }\n";
    for (name, rule, a, b, before, after) in cases {
        let project = Project::new(
            name,
            &[rule],
            &[
                ("src/a.ts", a),
                ("src/b.ts", b),
                ("src/c.ts", &before),
                ("src/make.ts", if b.contains("./make") { make } else { "export {};\n" }),
                ("src/other.ts", "export {};\n"),
            ],
        );
        let first = project.lint();
        project.write("src/c.ts", &after);
        assert_ne!(first.on("src/a.ts"), project.lint().on("src/a.ts"), "{name}");
        project.write("src/c.ts", &before);
        assert_eq!(project.lint().text(), first.text(), "{name}");
        // An edit that nothing shows stays in its file, in a file with declaration errors too.
        for file in ["src/b.ts", "src/c.ts"] {
            let text = std::fs::read_to_string(project.directory.join(file)).unwrap();
            project.write(file, &format!("// A comment.\n{text}"));
            assert_eq!(project.linted(), 1, "{name}, {file}");
        }
    }
}

#[test]
fn two_types_with_the_same_name_that_cannot_be_written_differ() {
    let module = |result: &str| {
        format!(
            "interface Page {{ next(): {result} }}\nexport function pages(): Page {{ return null!; }}\n"
        )
    };
    let service = |module: &str| {
        format!(
            "import * as c from './c';\nimport * as d from './d';\nexport const used = [c.pages, d.pages].length;\nexport const list = () => {module}.pages();\n"
        )
    };
    let project = Project::new(
        "same-name",
        &["no-floating-promises"],
        &[
            ("src/a.ts", "import { list } from './b';\nlist().next();\n"),
            ("src/b.ts", &service("c")),
            ("src/c.ts", &module("void")),
            ("src/d.ts", &module("Promise<void>")),
        ],
    );
    assert_eq!(project.lint().on("src/a.ts"), NONE);
    project.write("src/b.ts", &service("d"));
    assert_ne!(project.lint().on("src/a.ts"), NONE);
}

#[test]
fn global_declarations_are_followed_by_the_names_in_them() {
    let global = |block: &str| {
        format!(
            "import type {{ Job }} from './job';\nimport {{ other }} from './other';\ninterface Local {{ job: Job }}\nexport const shown = other;\ndeclare global {{\n  {block}\n}}\n"
        )
    };
    let project = Project::new(
        "global-names",
        &["no-floating-promises"],
        &[
            ("src/a.ts", "job.job.run();\nexport {};\n"),
            ("src/b.ts", "export {};\n"),
            ("src/global.ts", &global("var job: Local;")),
            ("src/job.ts", "export interface Job { run(): void }\n"),
            ("src/other.ts", "export const other: number = 1;\n"),
            (
                "src/uses.ts",
                "import { shown } from './global';\nexport const uses: number = shown;\n",
            ),
        ],
    );
    assert_eq!(project.lint().on("src/a.ts"), NONE);
    project.write("src/job.ts", "export interface Job { run(): Promise<void> }\n");
    let output = project.lint();
    assert_eq!(output.linted, Some(6));
    assert_ne!(output.on("src/a.ts"), NONE);
    // This one changes what the file exports, but not the global variable.
    project.write("src/other.ts", "export const other: string = '';\n");
    let output = project.lint();
    assert_eq!(output.linted, Some(3));
    assert_ne!(output.on("src/uses.ts"), NONE);
    project.write("src/global.ts", &global("var job: number;"));
    assert_eq!(project.linted(), 6);
}

#[test]
fn an_augmentation_is_followed_by_the_names_in_it() {
    let project = Project::new(
        "augmentation-names",
        &["no-floating-promises"],
        &[
            ("src/a.ts", "import { box } from './box';\nbox.extra();\n"),
            (
                "src/box.ts",
                "export interface Box { size: number }\nexport declare const box: Box;\nbox.extra();\n",
            ),
            (
                "src/patch.ts",
                "import type { Extra } from './extra';\nimport { other } from './other';\nexport const shown = other;\ndeclare module './box' {\n  interface Box { extra: Extra }\n}\n",
            ),
            ("src/extra.ts", "export type Extra = () => void;\n"),
            ("src/other.ts", "export const other: number = 1;\n"),
        ],
    );
    let first = project.lint();
    assert_eq!(first.on("src/a.ts"), NONE);
    project.write("src/extra.ts", "export type Extra = () => Promise<void>;\n");
    let output = project.lint();
    assert_ne!(output.on("src/a.ts"), NONE);
    assert_ne!(output.on("src/box.ts"), first.on("src/box.ts"));
    // This one changes what the file exports, but not the box. `a.ts` refers to the file, too.
    project.write("src/other.ts", "export const other: string = '';\n");
    assert_eq!(project.linted(), 3);
}

#[test]
fn a_global_name_of_a_module_reaches_files_without_an_import() {
    let library = |end: &str| {
        format!(
            "import {{ Job }} from './job';\nexport as namespace Library;\nexport interface Runner {{ job: Job{end} }}\n"
        )
    };
    let job = |result: &str| format!("export interface Job {{ run(): {result} }}\n");
    let project = Project::new(
        "umd",
        &["no-floating-promises"],
        &[
            (
                "src/a.ts",
                "export function start(runner: Library.Runner) {\n  runner.job.run();\n}\n",
            ),
            ("src/library.d.ts", &library("")),
            ("src/job.ts", &job("void")),
        ],
    );
    assert_eq!(project.lint().on("src/a.ts"), NONE);
    project.write("src/job.ts", &job("Promise<void>"));
    assert_ne!(project.lint().on("src/a.ts"), NONE);
    project.write("src/library.d.ts", &library(" | undefined"));
    assert!(project.lint().text().contains("TS18048"));
}

#[test]
fn a_deleted_ambient_module_is_followed_from_its_old_references() {
    let project = Project::new(
        "ambient",
        &["no-floating-promises"],
        &[
            (
                "src/a.ts",
                "import type { Job } from './b';\nexport function start(job: Job) {\n  job.run();\n}\n",
            ),
            // Its declarations are the same without the library.
            ("src/b.ts", "export type { Job } from 'library';\n"),
            (
                "src/library.d.ts",
                "declare module 'library' {\n  export interface Job { run(): Promise<void> }\n}\n",
            ),
        ],
    );
    assert_ne!(project.lint().on("src/a.ts"), NONE);
    project.remove("src/library.d.ts");
    assert_eq!(project.lint().on("src/a.ts"), NONE);
}

/// An augmentation follows `export from` to the module that declares the name.
#[test]
fn an_augmentation_is_followed_into_an_ambient_module() {
    let augmentation = |result: &str| {
        format!(
            "import './api';\ndeclare module './api' {{\n  interface Api {{ extra(): {result} }}\n}}\n"
        )
    };
    for (name, library, from, exported) in [
        ("star", "'library'", "'library'", "*"),
        ("named", "'library'", "'library'", "{ Api }"),
        ("wildcard", "'virtual:*'", "'virtual:api'", "*"),
        // With attributes, a wildcard wins over the file.
        ("attributes", "'./*' with { type: 'x' }", "'./use' with { type: 'x' }", "*"),
    ] {
        let project = Project::new(
            &format!("augmented-ambient-{name}"),
            &["no-floating-promises"],
            &[
                (
                    "src/library.d.ts",
                    &format!(
                        "declare module {library} {{\n  export interface Api {{ id: number }}\n}}\n"
                    ),
                ),
                ("src/api.ts", &format!("export {exported} from {from};\n")),
                ("src/augmentation.ts", &augmentation("void")),
                (
                    "src/use.ts",
                    &format!(
                        "import type {{ Api }} from {from};\nexport const run = (api: Api) => {{\n  api.extra();\n}};\n"
                    ),
                ),
            ],
        );
        assert_eq!(project.lint().on("src/use.ts"), NONE, "{name}");
        project.write("src/augmentation.ts", &augmentation("Promise<void>"));
        assert_ne!(project.lint().on("src/use.ts"), NONE, "{name}");
    }
}

/// If two files declare overloads of one function, those of the later file come first.
#[test]
fn the_order_of_the_files_that_declare_a_module_counts() {
    let ambient = |name: &str, result: &str| {
        format!("declare module '{name}' {{\n  export function run(): {result};\n}}\n")
    };
    let augmentation = |name: &str, result: &str| {
        format!(
            "import '{name}';\ndeclare module '{name}' {{\n  interface Api {{ run(): {result} }}\n}}\n"
        )
    };
    let names_augmentation = |name: &str, result: &str| {
        format!(
            "import '{name}';\ndeclare module '{name}' {{\n  namespace Names {{\n    interface Api {{ run(): {result} }}\n  }}\n}}\n"
        )
    };
    let use_function = |name: &str| format!("import {{ run }} from '{name}';\nrun();\n");
    let use_method = |name: &str| {
        format!(
            "import type {{ Api }} from '{name}';\nexport const start = (api: Api) => {{\n  api.run();\n}};\n"
        )
    };
    let interface = "export interface Api { id: number }\n";
    let (promise, void) = ("Promise<void>", "void");
    let cases = [
        (
            "ambient",
            "b.d.ts",
            vec![
                ("src/a.d.ts", ambient("library", promise)),
                ("src/b.d.ts", ambient("library", void)),
                ("src/use.ts", use_function("library")),
            ],
        ),
        (
            "wildcard",
            "b.d.ts",
            vec![
                ("src/a.d.ts", ambient("virtual:*", promise)),
                ("src/b.d.ts", ambient("virtual:*", void)),
                ("src/use.ts", use_function("virtual:library")),
            ],
        ),
        (
            "augmentation",
            "b.ts",
            vec![
                ("src/a.ts", augmentation("./module", promise)),
                ("src/b.ts", augmentation("./module", void)),
                ("src/module.ts", interface.to_owned()),
                ("src/use.ts", use_method("./module")),
            ],
        ),
        (
            "augmented-export",
            "b.ts",
            vec![
                ("src/a.ts", augmentation("./index", promise)),
                ("src/b.ts", augmentation("./module", void)),
                ("src/index.ts", "export * from './module';\n".to_owned()),
                ("src/module.ts", interface.to_owned()),
                ("src/use.ts", use_method("./module")),
            ],
        ),
        (
            "augmented-ambient",
            "b.ts",
            vec![
                ("src/a.ts", augmentation("library", promise)),
                ("src/b.ts", augmentation("library", void)),
                ("src/library.d.ts", format!("declare module 'library' {{\n  {interface}}}\n")),
                ("src/use.ts", use_method("library")),
            ],
        ),
        (
            "augmented-export-of-ambient",
            "b.ts",
            vec![
                ("src/a.ts", augmentation("node:library", promise)),
                ("src/b.ts", augmentation("library", void)),
                (
                    "src/library.d.ts",
                    format!(
                        "declare module 'library' {{\n  {interface}}}\ndeclare module 'node:library' {{\n  export * from 'library';\n}}\n"
                    ),
                ),
                ("src/use.ts", use_method("library")),
            ],
        ),
        (
            "augmented-export-of-package",
            "b.ts",
            vec![
                ("node_modules/package/index.d.ts", interface.to_owned()),
                ("src/a.ts", augmentation("library", promise)),
                ("src/b.ts", augmentation("package", void)),
                (
                    "src/library.d.ts",
                    "declare module 'library' {\n  export * from 'package';\n}\n".to_owned(),
                ),
                ("src/use.ts", use_method("package")),
            ],
        ),
        (
            "augmented-export-of-import",
            "b.ts",
            vec![
                ("node_modules/package/index.d.ts", interface.to_owned()),
                ("src/a.ts", augmentation("library", promise)),
                ("src/b.ts", augmentation("package", void)),
                (
                    "src/library.d.ts",
                    "declare module 'library' {\n  import * as all from 'package';\n  export = all;\n}\n".to_owned(),
                ),
                ("src/use.ts", use_method("package")),
            ],
        ),
        (
            "augmented-wildcard",
            "b.ts",
            vec![
                ("src/a.ts", augmentation("virtual:library", promise)),
                ("src/b.ts", augmentation("virtual:library", void)),
                ("src/library.d.ts", format!("declare module 'virtual:*' {{\n  {interface}}}\n")),
                ("src/use.ts", use_method("virtual:library")),
            ],
        ),
        // `0bridge` gives an interface of `module` another name in `index`, and `a` adds to that.
        (
            "augmented-alias",
            "b.ts",
            vec![
                (
                    "src/0bridge.ts",
                    "import './index';\nimport * as module from './module';\ndeclare module './index' {\n  namespace Names {\n    export import Api = module.Names.Api;\n  }\n}\n"
                        .to_owned(),
                ),
                ("src/a.ts", names_augmentation("./index", promise)),
                ("src/b.ts", names_augmentation("./module", void)),
                ("src/index.ts", "export namespace Names {}\n".to_owned()),
                ("src/module.ts", format!("export namespace Names {{\n  {interface}}}\n")),
                (
                    "src/use.ts",
                    "import type { Names } from './module';\nexport const start = (api: Names.Api) => {\n  api.run();\n};\n"
                        .to_owned(),
                ),
            ],
        ),
        // `a` also affects every file through `export as namespace`.
        (
            "augmentation-with-global-name",
            "b.ts",
            vec![
                (
                    "src/a.d.ts",
                    format!("export as namespace Library;\n{}", augmentation("./module", promise)),
                ),
                ("src/b.ts", augmentation("./module", void)),
                ("src/module.ts", interface.to_owned()),
                ("src/use.ts", use_method("./module")),
            ],
        ),
        // If two wildcards match, the earlier one wins. `use` refers to both files in either order.
        (
            "overlapping-wildcards",
            "b.d.ts",
            vec![
                ("src/a.d.ts", ambient("virtual:*", void)),
                (
                    "src/b.d.ts",
                    format!("{}{}", ambient("virtual:*.css", promise), ambient("other", void)),
                ),
                (
                    "src/use.ts",
                    format!(
                        "import 'other';\nimport 'virtual:b';\n{}",
                        use_function("virtual:a.css")
                    ),
                ),
            ],
        ),
    ];
    for (name, second, files) in cases {
        let files: Vec<(&str, &str)> =
            files.iter().map(|(file, text)| (*file, text.as_str())).collect();
        let project = Project::new(&format!("order-{name}"), &["no-floating-promises"], &files);
        project.write("src/0.ts", "export {};\n");
        assert_eq!(project.lint().on("src/use.ts"), NONE, "{name}");
        project.write("src/0.ts", &format!("/// <reference path=\"{second}\" />\nexport {{}};\n"));
        assert_ne!(project.lint().on("src/use.ts"), NONE, "{name}");
    }
}

/// Loading files earlier in the same relative order does not change the modules that they add to.
#[test]
fn files_that_stay_in_order_are_not_followed() {
    let project = Project::new(
        "same-order",
        &["no-floating-promises"],
        &[
            ("src/0.ts", "export {};\n"),
            (
                "src/a.ts",
                "import './module';\ndeclare module './module' {\n  interface Api { a(): void }\n}\n",
            ),
            (
                "src/b.ts",
                "import './module';\ndeclare module './module' {\n  interface Api { b(): void }\n}\n",
            ),
            ("src/first.d.ts", "declare module 'library' {\n  export function run(): void;\n}\n"),
            ("src/module.ts", "export interface Api { id: number }\n"),
            ("src/second.d.ts", "declare module 'library' {\n  export function stop(): void;\n}\n"),
            (
                "src/use.ts",
                "import { run } from 'library';\nimport type { Api } from './module';\nexport const start = (api: Api) => {\n  api.a();\n  run();\n};\n",
            ),
        ],
    );
    project.lint();
    project.write("src/0.ts", "import './use';\nexport {};\n");
    // That file, and the three that declare the interface. `use.ts` is not linted.
    assert_eq!(project.linted(), 4);
}

/// A change stays small if a wildcard matches the name of a file, or if an ambient module only uses a package.
#[test]
fn an_ambient_module_that_an_augmentation_does_not_reach_does_not_count() {
    let augmentation = |name: &str, result: &str| {
        format!(
            "import '{name}';\ndeclare module '{name}' {{\n  interface Api {{ extra(): {result} }}\n}}\n"
        )
    };
    let project = Project::new(
        "ambient-not-reached",
        &["no-floating-promises"],
        &[
            ("node_modules/package/index.d.ts", "export interface Api { id: number }\n"),
            ("src/0.ts", "export {};\n"),
            ("src/a.ts", &augmentation("./module", "void")),
            ("src/b.ts", &augmentation("environment", "void")),
            ("src/c.ts", &augmentation("package", "void")),
            ("src/index.ts", "export * from './module';\n"),
            ("src/d.ts", &augmentation("./index", "void")),
            (
                "src/library.d.ts",
                "declare module '*';\ndeclare module '*.svg' {\n  import type { Api } from 'package';\n  export const api: Api;\n}\ndeclare module 'environment' {\n  export interface Api { id: number }\n}\n",
            ),
            ("src/module.ts", "export interface Api { id: number }\n"),
            ("src/unrelated.ts", "export const unrelated = 1;\n"),
        ],
    );
    let all = project.linted();
    project.write("src/d.ts", &augmentation("./index", "number"));
    assert!(project.linted() < all);
    project.write("src/0.ts", "import './c';\nexport {};\n");
    assert!(project.linted() < all);
}

/// Declaration files often augment packages that are not installed.
#[test]
fn the_order_of_augmentations_of_missing_packages_does_not_count() {
    let augmentation = |name: &str| {
        format!("export {{}};\ndeclare module '{name}' {{\n  interface Api {{ id: number }}\n}}\n")
    };
    let project = Project::new(
        "missing-packages",
        &["no-floating-promises"],
        &[
            ("src/0.ts", "export {};\n"),
            ("src/a.d.ts", &augmentation("missing-a")),
            ("src/b.d.ts", &augmentation("missing-b")),
            ("src/c.ts", "export const c = 1;\n"),
        ],
    );
    project.lint();
    project.write("src/0.ts", "/// <reference path=\"b.d.ts\" />\nexport {};\n");
    // That file, and the two that declare an interface. `c.ts` is not linted.
    assert_eq!(project.linted(), 3);
}

#[test]
fn a_file_that_nothing_imports_has_no_old_signature() {
    let (before, after) = ("export function b(): void {}\n", "export async function b() {}\n");
    let project = Project::new(
        "unseen",
        &["no-floating-promises"],
        &[("src/a.ts", "export {};\n"), ("src/b.ts", before)],
    );
    project.write("src/a.ts", "import { b } from './b';\nb();\n");
    project.lint();
    // The signature of `b.ts` is not computed while nothing imports it, and must not stay the one from before.
    project.write("src/a.ts", "export {};\n");
    project.lint();
    project.write("src/b.ts", after);
    project.lint();
    project.write("src/a.ts", "import { b } from './b';\nb();\n");
    assert_ne!(project.lint().on("src/a.ts"), NONE);
    project.write("src/b.ts", before);
    assert_eq!(project.lint().on("src/a.ts"), NONE);
}

#[test]
fn an_edit_that_reaches_a_large_part_of_the_project_lints_all_of_it() {
    let count = 300;
    let names: Vec<String> = (0..count).map(|index| format!("src/file{index}.ts")).collect();
    let mut files: Vec<(&str, &str)> = names
        .iter()
        .map(|name| {
            (name.as_str(), "export { hub } from './hub';\nimport { hub } from './hub';\nhub();\n")
        })
        .collect();
    files.push(("src/hub.ts", "export function hub(): void {}\n"));
    files.push(("src/other.ts", "export {};\n"));
    let project = Project::new("far-reaching", &["no-floating-promises"], &files);
    project.lint();
    project.write("src/hub.ts", "export function hub(): void {\n  void 0;\n}\n");
    assert_eq!(project.linted(), 1);
    project.write("src/hub.ts", "export async function hub() {}\n");
    assert_eq!(project.linted(), count + 2);
}

/// The package of an import that leads to no file of the program does not show in anything that is hashed.
#[test]
fn a_change_of_a_package_without_types_is_noticed() {
    let project = Project::new(
        "outside",
        &["no-floating-promises"],
        &[
            ("src/a.ts", "import { value } from 'library';\nexport const a = value;\n"),
            ("src/b.ts", "export {};\n"),
            ("node_modules/library/package.json", r#"{"name":"library","version":"1.0.0"}"#),
            ("node_modules/library/index.js", "exports.value = 1;\n"),
        ],
    );
    assert!(project.lint().text().contains("Try `npm i"));
    project.write("node_modules/library/package.json", r#"{"name":"library"}"#);
    let output = project.lint();
    assert!(output.text().contains("TS7016") && !output.text().contains("Try `npm i"));

    project.write("tsconfig.json", &CONFIG.replace("\"strict\":true", "\"strict\":false"));
    assert!(!project.lint().text().contains("library"));
    assert_eq!(project.linted(), 0);
    project.remove("node_modules/library/index.js");
    assert!(project.lint().text().contains("TS2307"));
}

/// As for `a_change_of_a_package_without_types_is_noticed`: these errors come from what is not in the program.
#[test]
fn a_file_with_an_import_error_is_always_linted() {
    let project = Project::new(
        "import-errors",
        &["no-floating-promises"],
        &[("src/a.ts", "import 'library';\n"), ("src/b.ts", "export {};\n")],
    );
    project.write(
        "tsconfig.json",
        &CONFIG.replace("\"strict\"", "\"noUncheckedSideEffectImports\":true,\"strict\""),
    );
    assert!(project.lint().text().contains("TS2882"));
    assert_eq!(project.linted(), 1);

    project.write("src/a.ts", "import { lib } from '../lib/index';\nlib();\n");
    project.write("lib/index.ts", "export function lib(): void {}\n");
    project.write(
        "lib/tsconfig.json",
        r#"{"compilerOptions":{"composite":true,"outDir":"out","types":[]},"include":["*.ts"]}"#,
    );
    project.write(
        "tsconfig.json",
        &CONFIG
            .replace("\"strict\"", "\"disableSourceOfProjectReferenceRedirect\":true,\"strict\"")
            .replace("\"include\"", "\"references\":[{\"path\":\"./lib\"}],\"include\""),
    );
    let output = project.lint();
    assert!(output.text().contains("TS6305"), "{}", output.text());
    assert_eq!(project.linted(), 1);
}

/// A content mapper's reports depend on more than the files of the program.
#[test]
fn a_project_that_references_one_with_content_mappers_is_linted_in_full() {
    let has_node = Command::new("node").arg("--version").output();
    if !has_node.is_ok_and(|output| output.status.success()) {
        return;
    }
    let project = floating_promise_project("mapped-reference");
    let testdata =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/contentmapper/lint-mapper");
    for file in ["package.json", "mapper.mjs"] {
        let text = std::fs::read_to_string(testdata.join(file)).unwrap();
        project.write(&format!("lib/node_modules/lint-mapper/{file}"), &text);
    }
    project.write("lib/index.ts", "export function lib(): void {}\n");
    project.write("lib/mapped.cmp", "export function mapped(): void {}\n");
    project.write(
        "lib/tsconfig.json",
        r#"{"compilerOptions":{"composite":true,"module":"esnext","outDir":"out","types":[]},"contentMappers":[{"package":"lint-mapper","extensions":[".cmp"]}],"include":["."]}"#,
    );
    project.write("src/e.ts", "import { lib } from '../lib';\nlib();\n");
    project.write(
        "tsconfig.json",
        &CONFIG.replace("\"include\"", "\"references\":[{\"path\":\"./lib\"}],\"include\""),
    );
    assert_eq!(project.lint().linted, Some(5));
    assert_eq!(project.lint().linted, Some(0));
    for _ in 0..2 {
        assert_eq!(project.lint_with(&["--runExternalCode"]).linted, None);
    }
}

/// A run that meets such an error while it reuses results starts over.
#[test]
fn a_run_that_starts_over_counts_each_rule_once() {
    let project = floating_promise_project("timings");
    project.write("tsconfig.json", &CONFIG.replace("[\"es2022\",\"dom\"]", "[\"es5\"]"));
    assert_eq!(project.linted(), 4);
    project.write("src/b.ts", "export function* foo() {\n  yield 1;\n}\n");
    let calls = |flags: &[&str]| {
        let output = project.run_with(flags, &project.sources(), &[]).text();
        assert!(output.contains("TS2318"), "{output}");
        let mut calls: Vec<String> = output
            .split("\"rule_name\":")
            .skip(1)
            .map(|rule| {
                let (name, rest) = rule.split_once(',').unwrap();
                let (_, calls) = rest.split_once("\"calls\":").unwrap();
                format!("{name} {}", calls.split('}').next().unwrap())
            })
            .collect();
        calls.sort();
        calls
    };
    let full = calls(&["--debug", "timings"]);
    assert_eq!(full.len(), 2);
    let flags = ["--incremental", "--build-info-dir", ".cache/check", "--debug", "timings"];
    assert_eq!(calls(&flags), full);
}

#[test]
fn a_configuration_change_lints_every_file() {
    let project = floating_promise_project("config");
    project.write("base.json", r#"{"compilerOptions":{"strict":false}}"#);
    project.write("tsconfig.json", r#"{"extends":"./base.json","include":["src"]}"#);
    assert_eq!(project.linted(), 4);
    assert_eq!(project.linted(), 0);
    project.write("base.json", r#"{"compilerOptions":{"strict":true}}"#);
    assert_eq!(project.linted(), 4);
}

#[test]
fn a_restored_cache_works_in_another_directory() {
    let files = [
        (
            "src/a.ts",
            "import { foo } from './b';\nfoo();\nimport * as b from './b';\nexport const n: number = b;\n",
        ),
        ("src/b.ts", "export async function foo() {}\n"),
        ("src/c.ts", "Promise.resolve(1);\nexport {};\n"),
    ];
    let first = Project::new("restore", &["no-floating-promises"], &files);
    // The type error of `a.ts` has the absolute path of `b.ts` in its message.
    assert!(first.lint().on("src/a.ts").iter().any(|error| error.contains("import(")));
    let second = Project::new("restored/to/another/depth", &["no-floating-promises"], &files);
    first.copy_cache_to(&second);
    // Only the file with the path in a message: `lint` compares it with a full run here.
    assert_eq!(second.linted(), 1);
    assert_eq!(second.linted(), 0);
    // The files that changed since the cache was made are linted.
    let third = Project::new("restored-and-edited", &["no-floating-promises"], &files);
    third.write("src/c.ts", "void Promise.resolve(1);\nexport {};\n");
    first.copy_cache_to(&third);
    assert_eq!(third.linted(), 2);
}

/// Such an error is reported in the first file that declares the interface.
#[test]
fn an_error_of_an_interface_of_an_ambient_module_moves_to_another_file() {
    let part = |base: &str| {
        format!(
            "declare module 'library' {{\n  interface One {{ id: string }}\n  interface Two {{ id: number }}\n  interface Both {base}{{}}\n}}\n"
        )
    };
    let project = Project::new(
        "ambient-interfaces",
        &["no-floating-promises"],
        &[
            ("src/0.ts", "export {};\n"),
            ("src/a.d.ts", "declare module 'library' {\n  interface Both extends One, Two {}\n}\n"),
            ("src/b.d.ts", &part("")),
        ],
    );
    let first = project.lint();
    assert_ne!(first.on("src/a.d.ts"), NONE);
    project.write("src/0.ts", "/// <reference path=\"b.d.ts\" />\nexport {};\n");
    assert_ne!(project.lint().on("src/b.d.ts"), first.on("src/b.d.ts"));
    project.write("src/0.ts", "export {};\n");
    assert_eq!(project.lint().text(), first.text());
    // The file that changed is not the one that has the error.
    project.write("src/b.d.ts", &format!("{}// A comment.\n", part("")));
    assert_eq!(project.lint().text(), first.text());
}

/// The signatures are computed after linting, from trees that a run frees as soon as it has linted them.
#[test]
fn a_library_that_frees_leaf_files_keeps_those_of_an_incremental_run() {
    // Poisoned arenas: a read of a freed tree crashes or changes the frames.
    if !crate::isolated::in_child(
        "incremental::a_library_that_frees_leaf_files_keeps_those_of_an_incremental_run",
        &[("TSRS_ARENA_POISON", "1")],
    ) {
        return;
    }
    let project = floating_promise_project("leaf-files");
    let leaf =
        "import { foo } from './b';\nexport async function run() { foo(); }\nPromise.resolve(1);\n";
    project.write("src/e.test.ts", leaf);
    project.write("src/f.test.ts", leaf);
    let cwd = project.directory.to_str().unwrap().replace('\\', "/");
    std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(move || {
            tsrs_compiler::enable_file_regions(
                tsrs_compiler::LeafSettings {
                    mode: tsrs_compiler::LeafMode::Free,
                    stats: false,
                    every_file: false,
                },
                &cwd,
            );
            let payload = Payload {
                configs: vec![Config {
                    file_paths: project
                        .sources()
                        .iter()
                        .map(|path| path.to_str().unwrap().replace('\\', "/"))
                        .collect(),
                    rules: vec![ConfiguredRule {
                        name: "no-floating-promises".into(),
                        ..Default::default()
                    }],
                }],
                report_semantic: true,
                ..Default::default()
            };
            let run = |settings| {
                let mut output = Vec::new();
                engine::run_incremental(&payload, Options::default(), &cwd, settings, &mut output)
                    .unwrap();
                output
            };
            let settings = || Settings::new(true, Some(".cache/check".into()), &cwd);
            let full = run(None);
            assert_eq!([run(settings()), run(settings())], [full.clone(), full]);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A rule option can name a file by its absolute path, which means another file of the project after a move.
#[test]
fn a_rule_option_with_an_absolute_path_does_not_move_with_the_cache() {
    let files = [
        ("src/a.ts", "import { fire } from './safe';\nfire();\n"),
        ("src/safe.ts", "export async function fire() {}\n"),
    ];
    let project = |name: &str| Project::new(name, &["no-floating-promises"], &files);
    let options = |path: &Path| {
        let path = path.join("src/safe.ts").to_str().unwrap().replace('\\', "/");
        json::unmarshal(&format!(
            r#"{{"allowForKnownSafeCalls":[{{"from":"file","path":{},"name":"fire"}}]}}"#,
            json::marshal(&Value::String(path)).unwrap()
        ))
        .unwrap()
    };
    let mut first = project("option-path");
    first.rules[0].1 = options(&first.directory);
    assert_eq!(first.lint().on("src/a.ts"), NONE);
    // With the option as it was, the file it names is not in the new directory.
    let mut second = project("option-path-moved");
    second.rules[0].1 = first.rules[0].1.clone();
    first.copy_cache_to(&second);
    assert_ne!(second.lint().on("src/a.ts"), NONE);
    // With the option that names the file in its new place, the results still hold.
    let mut third = project("option-path-moved-with-it");
    third.rules[0].1 = options(&third.directory);
    first.copy_cache_to(&third);
    assert_eq!(third.linted(), 0);
}

/// A file with a valid checksum can still say anything, and must not end the run.
#[test]
fn a_cache_with_impossible_numbers_is_not_used() {
    let project = floating_promise_project("impossible");
    project.lint();
    let (cache_file, build_info_file) =
        (project.cache_file("lintcache"), project.cache_file("tsbuildinfo"));
    let cache = std::fs::read(&cache_file).unwrap();
    let build_info = std::fs::read_to_string(&build_info_file).unwrap();
    let hash = |bytes: &[u8]| xxhash_rust::xxh3::xxh3_64(bytes).to_le_bytes();
    let write = |mut cache: Vec<u8>, build_info: &str| {
        cache[16..32]
            .copy_from_slice(&xxhash_rust::xxh3::xxh3_128(build_info.as_bytes()).to_le_bytes());
        let checksum = hash(&cache[16..]);
        cache[8..16].copy_from_slice(&checksum);
        std::fs::write(&cache_file, cache).unwrap();
        std::fs::write(&build_info_file, build_info).unwrap();
    };
    write(cache.clone(), &build_info);
    assert_eq!(project.linted(), 0, "the checksums are right");

    // The numbers start after the hashes and the length and text of the directory, which is shorter than 128 bytes or
    // has a length of two bytes.
    let length = usize::from(cache[48] & 0x7f)
        + if cache[48] < 0x80 { 0 } else { usize::from(cache[49]) << 7 };
    let start = 48 + if cache[48] < 0x80 { 1 } else { 2 } + length;
    let largest = [0xff, 0xff, 0xff, 0xff, 0x0f];
    let numbers: [&[u8]; 8] = [
        // Two files after the last one there can be.
        &[&[2][..], &largest, &[0; 8], &largest, &[0; 8]].concat(),
        // Two numbers that take more than 64 bits, and one that takes more than 32.
        &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f],
        &[&[0x80; 10][..], &[0], &cache[start + 1..]].concat(),
        &[1, 0xff, 0xff, 0xff, 0xff, 0x7f, 0, 0, 0, 0, 0, 0, 0, 0],
        // A module that is not there, and results of a file that is not there.
        &[&[0, 1, 0, 1][..], &largest, &[0, 0, 0, 0]].concat(),
        &[&[0, 0, 0, 0, 1][..], &[0; 16], &[1], &largest, &[0, 0]].concat(),
        // Ambient modules and names in a file that is not there.
        &[&[0, 0, 1][..], &largest, &[0, 0, 0]].concat(),
        &[&[0, 0, 0, 1][..], &largest, &[0, 0, 0]].concat(),
    ];
    for (case, numbers) in numbers.iter().enumerate() {
        write([&cache[..start], numbers].concat(), &build_info);
        let output = project.lint();
        assert_eq!(output.linted, Some(4), "case {case}");
        assert!(!output.stats.contains("panicked"), "case {case}: {}", output.stats);
    }

    let replacements = [
        (
            "\"fileInfos\":[",
            "\"fileInfos\":[\"0\",\"0\",\"0\",\"0\",\"0\",\"0\",\"0\",\"0\",".repeat(20),
        ),
        ("\"fileIdsList\":[[", "\"fileIdsList\":[[999999,".to_owned()),
        ("\"fileIdsList\":[[", "\"fileIdsList\":[[0,".to_owned()),
        ("\"referencedMap\":[[", "\"referencedMap\":[[999999,1],[".to_owned()),
        ("\"referencedMap\":[[", "\"referencedMap\":[[1,999999],[".to_owned()),
        ("\"referencedMap\":[[", "\"referencedMap\":[[0,0],[".to_owned()),
        ("\"fileInfos\":", "\"emitSignatures\":[[1,[]]],\"fileInfos\":".to_owned()),
        ("\"fileInfos\":", "\"changeFileSet\":[999999],\"fileInfos\":".to_owned()),
        ("\"fileInfos\":", "\"semanticDiagnosticsPerFile\":[999999],\"fileInfos\":".to_owned()),
        ("\"fileInfos\":", "\"affectedFilesPendingEmit\":[999999],\"fileInfos\":".to_owned()),
    ];
    for (from, to) in replacements {
        assert!(build_info.contains(from), "{from} in {build_info}");
        write(cache.clone(), &build_info.replacen(from, &to, 1));
        let output = project.lint();
        assert_eq!(output.linted, Some(4), "{to:.60}");
        assert!(!output.stats.contains("panicked"), "{to:.60}: {}", output.stats);
    }
}

/// Another file can be in the way of the cache, or the directory can be read-only.
#[test]
fn a_cache_that_cannot_be_written_leaves_nothing_behind() {
    let project = floating_promise_project("unwritable");
    project.lint();
    let build_info = project.cache_file("tsbuildinfo");
    let directory = project.directory.join(".cache/check");
    std::fs::remove_file(&build_info).unwrap();
    std::fs::create_dir_all(build_info.join("in-the-way")).unwrap();
    let output = project.lint();
    assert_eq!(output.linted, Some(4));
    assert!(output.stats.contains(".tsbuildinfo: "), "{}", output.stats);
    let left: Vec<_> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.contains("tmp"))
        .collect();
    assert_eq!(left, NONE);
}

#[test]
fn a_damaged_cache_is_not_used() {
    let project = floating_promise_project("damaged");
    project.lint();
    let cache = std::fs::read(project.cache_file("lintcache")).unwrap();
    let build_info = std::fs::read(project.cache_file("tsbuildinfo")).unwrap();
    for length in [0, 7, 20, cache.len() / 2, cache.len() - 1] {
        std::fs::write(project.cache_file("lintcache"), &cache[..length]).unwrap();
        assert_eq!(project.linted(), 4, "the first {length} bytes");
    }
    for at in (0..cache.len()).step_by(cache.len() / 9) {
        let mut damaged = cache.clone();
        damaged[at] ^= 0x10;
        std::fs::write(project.cache_file("lintcache"), damaged).unwrap();
        assert_eq!(project.linted(), 4, "byte {at}");
    }
    // One file of the pair from another run.
    project.write("src/c.ts", "export {};\n");
    project.lint();
    std::fs::write(project.cache_file("tsbuildinfo"), &build_info).unwrap();
    assert_eq!(project.linted(), 4);
    std::fs::write(project.cache_file("lintcache"), &cache).unwrap();
    assert_eq!(project.linted(), 4);
    std::fs::write(project.cache_file("tsbuildinfo"), "{}").unwrap();
    assert_eq!(project.linted(), 4);
    std::fs::remove_file(project.cache_file("tsbuildinfo")).unwrap();
    assert_eq!(project.linted(), 4);
    assert_eq!(project.linted(), 0);
}

#[test]
fn a_fix_run_reports_the_edits() {
    let project = Project::new(
        "fix",
        &["no-unnecessary-type-assertion"],
        &[
            ("src/a.ts", "const a: string = 'a';\nexport const b = a as string;\n"),
            ("src/c.ts", "export {};\n"),
        ],
    );
    assert!(!project.lint().text().contains("\"fixes\""));
    let fixed = project.lint_with(&["--fix"]);
    assert_eq!(fixed.linted, Some(1));
    assert!(fixed.text().contains("\"fixes\""));
    assert_eq!(project.lint_with(&["--fix"]).linted, Some(1));
    assert!(!project.lint().text().contains("\"fixes\""));
}

#[test]
fn a_run_with_an_error_without_a_location_stores_nothing() {
    let project = floating_promise_project("global-error");
    project
        .write("tsconfig.json", &CONFIG.replace("\"lib\":[\"es2022\",\"dom\"]", "\"noLib\":true"));
    let output = project.lint();
    assert!(output.text().contains("TS2318"), "{}", output.text());
    assert_eq!(output.linted, Some(4));
    assert_eq!(project.linted(), 4);
}

#[test]
fn unsaved_text_and_partial_requests_leave_the_other_results() {
    let project = floating_promise_project("editor");
    project.lint();
    let flags = ["--incremental", "--build-info-dir", ".cache/check"];
    let unsaved = [("src/b.ts", "export async function foo(): Promise<void> {}\n")];
    let output = project.run_with(&flags, &project.sources(), &unsaved);
    assert_eq!(output.linted, Some(2));
    assert_eq!(output.text(), project.run_with(&[], &project.sources(), &unsaved).text());
    assert_eq!(project.linted(), 0);
    // A request for one file keeps what is known about the others that the edit does not affect.
    project.write("src/b.ts", unsaved[0].1);
    let one = [project.directory.join("src/b.ts")];
    assert_eq!(project.run_with(&flags, &one, &[]).linted, Some(1));
    assert_eq!(project.linted(), 1);
}

#[test]
fn a_composite_project_with_references_reports_declaration_errors() {
    let project = floating_promise_project("composite");
    project.write(
        "lib/tsconfig.json",
        r#"{"compilerOptions":{"composite":true,"outDir":"out","types":[]},"include":["*.ts"]}"#,
    );
    project.write("lib/index.ts", "export function lib(): void {}\n");
    project.write(
        "tsconfig.json",
        &CONFIG
            .replace("\"noEmit\":true", "\"composite\":true,\"outDir\":\"out\"")
            .replace("\"include\"", "\"references\":[{\"path\":\"./lib\"}],\"include\""),
    );
    project.write("src/e.ts", "import { lib } from '../lib';\nlib();\nexport default class { private x = 1; static y = class { private z = 1; }; }\n");
    assert!(project.lint().text().contains("TS4094"));
    assert_eq!(project.linted(), 0);
    project.write("lib/index.ts", "export async function lib(): Promise<void> {}\n");
    let output = project.lint();
    assert_eq!(output.linted, Some(1));
    assert!(output.text().contains("no-floating-promises"));
}

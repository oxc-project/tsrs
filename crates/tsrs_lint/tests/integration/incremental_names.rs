// `--incremental` follows a change by the names that files import. `Project::lint` compares every incremental run with a
// full run. The counts tell that an edit does not reach more files than it has to.

use crate::incremental::{CONFIG, Project};

/// `before`, `after` and the number of files that this edit lints again.
type Edit<'a> = (&'a str, &'a str, usize);

/// Makes each edit in `src/b.ts` and takes it back.
fn reaches(name: &str, rule: &'static str, files: &[(&str, &str)], before: &str, edits: &[Edit]) {
    let project = Project::new(name, &[rule], files);
    project.write("src/b.ts", before);
    let first = project.lint();
    for &(from, to, linted) in edits {
        assert!(before.contains(from), "{from}");
        project.write("src/b.ts", &before.replacen(from, to, 1));
        assert_eq!(project.lint().linted, Some(linted), "{to}");
        project.write("src/b.ts", before);
        assert_eq!(project.lint().text(), first.text(), "{to}, and back");
    }
}

const TWO: &str = "export const one = () => 1;\nexport const two = () => 1;\n";

#[test]
fn a_change_of_a_name_reaches_the_files_that_import_it() {
    reaches(
        "imports",
        "no-floating-promises",
        &[
            ("src/one.ts", "import { one } from './b';\none();\n"),
            ("src/two.ts", "import { two as it } from './b';\nit();\n"),
            ("src/type.ts", "export declare const one: typeof import('./b').one;\none();\n"),
            ("src/effect.ts", "import './b';\n"),
        ],
        TWO,
        &[
            ("two = () => 1", "two = async () => 1", 2),
            ("one = () => 1", "one = async () => 1", 3),
            ("export const two", "export const three = 1;\nexport const two", 1),
            ("export const two", "const two", 2),
        ],
    );
}

#[test]
fn a_change_of_a_name_reaches_the_files_that_take_the_whole_module() {
    reaches(
        "whole",
        "no-floating-promises",
        &[
            ("src/star.ts", "import * as b from './b';\nb.two();\n"),
            (
                "src/dynamic.ts",
                "export const run = async () => { (await import('./b')).two(); };\n",
            ),
            ("src/type.ts", "export declare const b: typeof import('./b');\nb.two();\n"),
            ("src/import.ts", "import b = require('./b');\nb.two();\n"),
            ("src/reexport.ts", "export * as b from './b';\n"),
            ("src/uses.ts", "import { b } from './reexport';\nb.two();\n"),
            ("src/one.ts", "import { one } from './b';\none();\n"),
        ],
        TWO,
        &[
            ("two = () => 1", "two = async () => 1", 7),
            ("export const two", "export const three = 1;\nexport const two", 7),
        ],
    );
}

#[test]
fn a_change_of_a_name_goes_through_the_modules_that_export_it_again() {
    reaches(
        "barrels",
        "no-floating-promises",
        &[
            ("src/barrel.ts", "export * from './b';\nexport { two as second } from './b';\n"),
            (
                "src/outer.ts",
                "import { one } from './barrel';\nexport * from './barrel';\nexport { one as first };\n",
            ),
            ("src/one.ts", "import { one } from './outer';\none();\n"),
            ("src/first.ts", "import { first } from './outer';\nfirst();\n"),
            ("src/two.ts", "import { two } from './outer';\ntwo();\n"),
            ("src/second.ts", "import { second } from './outer';\nsecond();\n"),
        ],
        TWO,
        &[
            // The file, both barrels, and the two files that import the name.
            ("two = () => 1", "two = async () => 1", 5),
            ("one = () => 1", "one = async () => 1", 5),
            ("export const two", "export const three = 1;\nexport const two", 3),
        ],
    );
}

/// The first `export *` with a name decides what it is, and a default export is not part of one.
#[test]
fn a_new_name_can_hide_that_of_another_module() {
    let project = Project::new(
        "conflict",
        &["no-floating-promises"],
        &[
            ("src/a.ts", "import { one } from './barrel';\none();\n"),
            ("src/default.ts", "import it from './barrel';\nit();\n"),
            ("src/barrel.ts", "export * from './c';\nexport * from './b';\n"),
            ("src/b.ts", "export const one = async () => 1;\n"),
            ("src/c.ts", "export const other = 1;\n"),
        ],
    );
    let first = project.lint();
    project.write("src/c.ts", "export const other = 1;\nexport const one = 1;\n");
    let second = project.lint();
    assert_ne!(first.on("src/a.ts"), second.on("src/a.ts"));
    project.write("src/c.ts", "export const other = 1;\nexport default () => 1;\n");
    // The file, the barrel, and the file with an error about its import.
    assert_eq!(project.lint().linted, Some(4));
}

#[test]
fn a_change_goes_through_the_other_names_of_the_module() {
    reaches(
        "inside",
        "no-floating-promises",
        &[
            ("src/one.ts", "import { One } from './b';\nnew One().run();\n"),
            ("src/two.ts", "import { two } from './b';\ntwo.run();\n"),
            ("src/three.ts", "import { three } from './b';\nthree();\n"),
        ],
        "class Base { run(): Result { return null!; } }\ntype Result = void;\nexport class One extends Base {}\nconst made = new One();\nexport { made as two };\nexport const three = () => 1;\n",
        &[
            ("Result = void", "Result = Promise<void>", 3),
            ("three = () => 1", "three = async () => 1", 2),
            // Now `Result` is a global name, which is an error in this file.
            ("type Result = void;\n", "", 3),
            ("class One extends Base {}", "class One { run() {} }", 3),
        ],
    );
}

/// The text of `one` is the same, but its type is another one.
#[test]
fn a_new_declaration_can_take_the_place_of_a_global_one() {
    reaches(
        "shadow",
        "no-floating-promises",
        &[
            ("src/one.ts", "import { one } from './b';\none.text().toFixed();\n"),
            ("src/two.ts", "import { two } from './b';\nvoid two;\n"),
        ],
        "export declare const one: Response;\nexport const two = 1;\n",
        &[("export const two", "interface Response { text(): number }\nexport const two", 2)],
    );
}

/// The declaration text has the marks of a type once, and only its number where it is printed again.
#[test]
fn a_type_that_another_name_has_too_is_followed() {
    reaches(
        "repeated",
        "no-deprecated",
        &[
            ("src/one.ts", "import { one } from './b';\none.run();\n"),
            ("src/two.ts", "import { two } from './b';\ntwo.run();\n"),
            ("src/three.ts", "import { three } from './b';\nvoid three;\n"),
        ],
        "const make = () => ({\n  run() {},\n});\nexport const one = make();\nexport const two = make();\nexport const three = 1;\n",
        &[
            ("  run() {}", "  /** @deprecated */\n  run() {}", 3),
            (
                "export const three",
                "export const four = { a: make(), b: 1 };\nexport const three",
                1,
            ),
        ],
    );
}

#[test]
fn a_name_with_two_meanings_is_followed_by_both() {
    reaches(
        "merged",
        "no-floating-promises",
        &[
            ("src/value.ts", "import { One } from './b';\nOne.run();\n"),
            (
                "src/type.ts",
                "import type { One } from './b';\nexport const run = (one: One) => { one.run(); };\n",
            ),
            ("src/two.ts", "import { two } from './b';\nvoid two;\n"),
        ],
        "export interface One { run(): void }\nexport const One = { run() {} };\nexport const two = 1;\n",
        &[("run(): void", "run(): Promise<void>", 3), ("{ run() {} }", "{ async run() {} }", 3)],
    );
}

#[test]
fn a_module_with_an_export_assignment_is_followed_as_a_whole() {
    let project = Project::new(
        "export-assignment",
        &["no-floating-promises"],
        &[
            ("src/a.ts", "import { one } from './b';\none();\n"),
            ("src/b.ts", "const api = { one() {}, two() {} };\nexport = api;\n"),
        ],
    );
    let config =
        CONFIG.replace("\"esnext\"", "\"nodenext\"").replace("\"bundler\"", "\"nodenext\"");
    project.write("tsconfig.json", &config);
    let first = project.lint();
    project.write("src/b.ts", "const api = { async one() {}, two() {} };\nexport = api;\n");
    assert_ne!(first.on("src/a.ts"), project.lint().on("src/a.ts"));
}

/// The message names another export that is like the one the file asks for, or tells that the name is not exported.
#[test]
fn an_error_about_a_missing_name_depends_on_the_others() {
    let project = Project::new(
        "missing-name",
        &["no-floating-promises"],
        &[
            ("src/a.ts", "import { service } from './b';\nservice();\n"),
            ("src/b.ts", "export const other = 1;\n"),
        ],
    );
    let messages = [
        ("export const other = 1;\n", "TS2305"),
        ("export const other = 1;\nexport const services = 1;\n", "TS2724"),
        ("export const other = 1;\nconst service = 1;\nvoid service;\n", "TS2459"),
    ];
    for (text, code) in messages {
        project.write("src/b.ts", text);
        let output = project.lint();
        assert!(output.on("src/a.ts").iter().any(|error| error.contains(code)), "{code}");
    }
}

/// The members of a union without names are in the order of their declarations, which messages show.
#[test]
fn the_order_of_declarations_can_be_seen() {
    let a = "declare const on: boolean;\nexport const made: number = on ? one() : two();\n";
    let (one, two) =
        ("export const one = () => ({ a: 1 });\n", "export const two = () => ({ b: 1 });\n");
    let same_file = Project::new(
        "order-in-file",
        &["no-floating-promises"],
        &[
            ("src/a.ts", &format!("import {{ one, two }} from './b';\n{a}")),
            ("src/b.ts", &format!("{one}{two}")),
        ],
    );
    let first = same_file.lint();
    same_file.write("src/b.ts", &format!("{two}{one}"));
    assert_ne!(first.on("src/a.ts"), same_file.lint().on("src/a.ts"));

    // The names are in the same order at the start of both, and one is declared twice in the last.
    let exported = "export { one, two };\n";
    let hidden = [one, two].map(|text| text.replace("export ", ""));
    let twice = "export interface One { a: { a: 1 } }\n";
    let again = "export interface One { c: { c: 1 } }\n";
    let between = "export interface Two { b: { b: 1 } }\n";
    let cases = [
        (
            a.to_owned(),
            format!("{exported}{}{}", hidden[0], hidden[1]),
            format!("{exported}{}{}", hidden[1], hidden[0]),
        ),
        (
            "declare const it: one['c'] | two['b'];\nexport const made: number = it;\n".to_owned(),
            format!("{twice}{between}{again}export type {{ One as one, Two as two }};\n"),
            format!("{twice}{again}{between}export type {{ One as one, Two as two }};\n"),
        ),
    ];
    for (index, (uses, before, after)) in cases.iter().enumerate() {
        let project = Project::new(
            &format!("order-of-names-{index}"),
            &["no-floating-promises"],
            &[
                ("src/a.ts", &format!("import {{ one, two }} from './b';\n{uses}")),
                ("src/b.ts", before),
            ],
        );
        let first = project.lint();
        project.write("src/b.ts", after);
        assert_ne!(first.on("src/a.ts"), project.lint().on("src/a.ts"), "{index}");
    }

    // An alias hides that there is a union, but not which of its types comes first.
    let alias = "type Made = ReturnType<typeof one> | ReturnType<typeof two>;\ndeclare const it: Made;\nexport const made: number = it;\n";
    for (name, uses) in [("order-of-files", a), ("order-behind-an-alias", alias)] {
        let imports = "import { one } from './b';\nimport { two } from './c';\n";
        let project = Project::new(
            name,
            &["no-floating-promises"],
            &[
                ("src/0.ts", "export {};\n"),
                ("src/a.ts", &format!("{imports}{uses}")),
                ("src/b.ts", one),
                ("src/c.ts", two),
            ],
        );
        let first = project.lint();
        project.write("src/0.ts", "import './c';\n");
        assert_ne!(first.on("src/a.ts"), project.lint().on("src/a.ts"), "{name}");
    }
}

#[test]
fn a_deleted_file_reaches_the_files_that_imported_it() {
    let project = Project::new(
        "deleted",
        &["no-floating-promises"],
        &[
            ("src/a.ts", "import { gone } from './gone';\nexport const a = gone;\n"),
            ("src/uses.ts", "import { a } from './a';\na();\n"),
            ("src/b.ts", "export const b = 1;\n"),
            ("src/c.ts", "import { b } from './b';\nvoid b;\n"),
            ("src/gone.ts", "export const gone = async () => 1;\n"),
            ("src/a.test.ts", "import { a } from './a';\nvoid a;\n"),
        ],
    );
    let first = project.lint();
    project.remove("src/a.test.ts");
    assert_eq!(project.lint().linted, Some(0));
    project.remove("src/gone.ts");
    let output = project.lint();
    assert_eq!(output.linted, Some(2));
    assert_ne!(first.on("src/uses.ts"), output.on("src/uses.ts"));
    project.write("src/gone.ts", "export const gone = async () => 1;\n");
    assert_eq!(project.lint().on("src/uses.ts"), first.on("src/uses.ts"));
}

/// What these files declare reaches others without an import of them.
#[test]
fn a_deleted_file_with_declarations_for_others_reaches_them() {
    let cases = [
        ("a script", "const made = Promise.resolve(1);\n", "made;\nexport {};\n"),
        (
            "a global block",
            "export {};\ndeclare global { var made: Promise<void>; }\n",
            "made;\nexport {};\n",
        ),
        (
            "an augmentation",
            "export {};\ndeclare module './b' { interface B { run(): Promise<void> } }\n",
            "import type { B } from './b';\nexport const run = (b: B) => { b.run(); };\n",
        ),
        (
            "an ambient module",
            "declare module 'library' { export function run(): Promise<void>; }\n",
            "import { run } from 'library';\nrun();\n",
        ),
        (
            "one of two declarations of an ambient module",
            "declare module 'both' { interface Job { run(): Promise<void> } }\n",
            "import type { Job } from 'both';\nexport const run = (job: Job) => { job.run(); };\n",
        ),
    ];
    for (name, gone, a) in cases {
        let project = Project::new(
            "deleted-declarations",
            &["no-floating-promises"],
            &[
                ("src/a.ts", a),
                ("src/b.ts", "export interface B { b: number }\n"),
                (
                    "src/both.d.ts",
                    "declare module 'both' { export interface Job { id: number } }\n",
                ),
                ("src/gone.d.ts", gone),
            ],
        );
        let gone_file = if name == "a script" { "src/gone.ts" } else { "src/gone.d.ts" };
        if gone_file != "src/gone.d.ts" {
            project.remove("src/gone.d.ts");
            project.write(gone_file, gone);
        }
        let first = project.lint();
        assert!(first.text().contains("no-floating-promises"), "{name}: {}", first.text());
        project.remove(gone_file);
        assert_ne!(first.on("src/a.ts"), project.lint().on("src/a.ts"), "{name}");
        project.write(gone_file, gone);
        assert_eq!(first.on("src/a.ts"), project.lint().on("src/a.ts"), "{name}, and back");
    }
}

/// The file adds to another module and to the global names, but this edit does not change what it adds.
#[test]
fn an_export_next_to_an_augmentation_reaches_only_its_importers() {
    let b = |block: &str| {
        format!(
            "{TWO}type Size = number;\ndeclare module './box' {{ interface Box {{ size: Size }} }}\n{block}"
        )
    };
    let files = [
        ("src/box.ts", "export interface Box { a: 1 }\n"),
        (
            "src/uses.ts",
            "import type { Box } from './box';\nexport const size = (box: Box) => { box.size.toFixed(); };\n",
        ),
        ("src/one.ts", "import { one } from './b';\none();\n"),
    ];
    let text = b("declare global { var all: number; }\n");
    reaches(
        "next-to-augmentation",
        "no-floating-promises",
        &files,
        &text,
        &[
            // `box.ts` is one of the two files that declare the interface.
            ("two = () => 1", "two = async () => 1", 2),
            ("one = () => 1", "one = async () => 1", 3),
            ("all: number", "all: string", 4),
        ],
    );
    let text = b("");
    reaches(
        "augmentation-of-a-name",
        "no-floating-promises",
        &files,
        &text,
        &[("Size = number", "Size = string", 4), ("two = () => 1", "two = async () => 1", 2)],
    );
}

/// `src/a.ts` sees what changes in `src/c.ts` through `src/b.ts`, in ways that a name alone does not show.
#[test]
fn a_change_goes_through_a_module_that_is_used_as_a_whole() {
    let before = "export interface Job { run(): void }\nexport const other = 1;\n";
    let after = "export interface Job { run(): Promise<void> }\nexport const other = 1;\n";
    let cases = [
        ("import-equals", "import c = require('./c');\nexport declare const job: c.Job;\n"),
        ("namespace", "import * as c from './c';\nexport declare const job: c.Job;\n"),
        ("type-of-import", "export declare const job: import('./c').Job;\n"),
        (
            "alias",
            "import * as c from './c';\nimport Job = c.Job;\nexport declare const job: Job;\n",
        ),
        (
            "nested",
            "import * as c from './c';\ndeclare namespace N { export import d = c; }\nexport declare const job: N.d.Job;\n",
        ),
        (
            "generic",
            "import type { Job } from './c';\ntype Of<K extends keyof All> = All[K];\ninterface All { job: Job }\nexport declare const job: Of<'job'>;\n",
        ),
    ];
    for (name, b) in cases {
        let project = Project::new(
            &format!("whole-{name}"),
            &["no-floating-promises"],
            &[
                ("src/a.ts", "import { job } from './b';\njob.run();\n"),
                ("src/b.ts", b),
                ("src/c.ts", before),
            ],
        );
        let first = project.lint();
        project.write("src/c.ts", after);
        assert_ne!(first.on("src/a.ts"), project.lint().on("src/a.ts"), "{name}");
        project.write("src/c.ts", before);
        assert_eq!(first.text(), project.lint().text(), "{name}, and back");
    }
}

/// `service.ts` shows `Job` as one of `outer.ts`, which it does not import, and which leads to it over more files.
#[test]
fn a_module_that_looks_different_late_is_followed() {
    let job = |result: &str| format!("export interface Job {{ run(): {result} }}\n");
    let project = Project::new(
        "late",
        &["no-floating-promises"],
        &[
            ("src/a.ts", "import { job } from './service';\njob.run();\n"),
            (
                "src/service.ts",
                "import { make } from './make';\nexport const job = make();\nexport declare const all: import('./outer').Job[];\n",
            ),
            ("src/b.ts", "import { all } from './service';\nall[0]!.run();\n"),
            (
                "src/make.ts",
                "import type { Job } from './job';\nexport function make(): Job { return null!; }\n",
            ),
            ("src/outer.ts", "export * from './middle';\n"),
            ("src/middle.ts", "export * from './inner';\n"),
            ("src/inner.ts", "export * from './job';\n"),
            ("src/job.ts", &job("void")),
        ],
    );
    let first = project.lint();
    project.write("src/job.ts", &job("Promise<void>"));
    let output = project.lint();
    assert_ne!(first.on("src/a.ts"), output.on("src/a.ts"));
    assert_ne!(first.on("src/b.ts"), output.on("src/b.ts"));
}

/// An ES module of Node imports the whole of a `CommonJS` module as its default export.
#[test]
fn a_default_import_can_stand_for_the_whole_module() {
    let project = Project::new(
        "node-default",
        &["no-floating-promises"],
        &[
            ("src/a.mts", "import b from './b.cjs';\nb.one();\n"),
            ("src/c.mts", "import { b } from './through.mjs';\nb.one();\n"),
            ("src/through.mts", "export { default as b } from './b.cjs';\n"),
            ("src/b.cts", TWO),
        ],
    );
    let config =
        CONFIG.replace("\"esnext\"", "\"nodenext\"").replace("\"bundler\"", "\"nodenext\"");
    project.write("tsconfig.json", &config);
    let first = project.lint();
    project.write("src/b.cts", &TWO.replace("one = () =>", "one = async () =>"));
    let output = project.lint();
    assert_ne!(first.on("src/a.mts"), output.on("src/a.mts"));
    assert_ne!(first.on("src/c.mts"), output.on("src/c.mts"));
}

#[test]
fn names_are_found_however_they_are_written() {
    // With a mark on the letter, with an escape, and in quotes.
    let cases = [
        ("mark", "type e\u{301}t = void;\nexport const one = (): e\u{301}t => {};\n"),
        ("escape", "type \\u0062ad = void;\nexport const one = (): bad => {};\n"),
        ("escape-2", "type bad = void;\nexport const one = (): \\u{62}ad => {};\n"),
        ("quotes", "type bad = void;\nconst it = (): bad => {};\nexport { it as 'one two' };\n"),
    ];
    for (name, before) in cases {
        let imported = if name == "quotes" { "'one two' as one" } else { "one" };
        let project = Project::new(
            &format!("written-{name}"),
            &["no-floating-promises"],
            &[
                ("src/a.ts", &format!("import {{ {imported} }} from './b';\none();\n")),
                ("src/b.ts", before),
            ],
        );
        let first = project.lint();
        project.write("src/b.ts", &before.replacen("= void", "= Promise<void>", 1));
        assert_ne!(first.on("src/a.ts"), project.lint().on("src/a.ts"), "{name}");
    }
}

/// `src/patch.ts` adds to the interface of `src/c.ts` as long as `src/b.ts` exports that.
#[test]
fn an_augmentation_goes_through_the_modules_that_export_a_name_again() {
    let project = Project::new(
        "augmented-barrel",
        &["no-floating-promises"],
        &[
            (
                "src/a.ts",
                "import type { C } from './c';\nexport const run = (c: C) => { c.run(); };\n",
            ),
            ("src/b.ts", "export * from './middle';\n"),
            ("src/middle.ts", "export * from './c';\n"),
            ("src/c.ts", "export interface C { c: number }\n"),
            (
                "src/patch.ts",
                "import type { Result } from './result';\nimport './b';\ndeclare module './b' {\n  interface C { run(): Result }\n}\n",
            ),
            ("src/result.ts", "export type Result = void;\n"),
        ],
    );
    let first = project.lint();
    project.write("src/result.ts", "export type Result = Promise<void>;\n");
    assert_ne!(first.on("src/a.ts"), project.lint().on("src/a.ts"));
    project.write("src/result.ts", "export type Result = void;\n");
    assert_eq!(first.on("src/a.ts"), project.lint().on("src/a.ts"));
    project.write("src/middle.ts", "export {};\n");
    assert_ne!(first.on("src/a.ts"), project.lint().on("src/a.ts"));
    project.write("src/middle.ts", "export * from './c';\n");
    assert_eq!(first.on("src/a.ts"), project.lint().on("src/a.ts"));
}

/// `src/patch.ts` names `src/b.ts`, which has the interface from `src/c.ts`: it adds to the one there.
#[test]
fn an_augmentation_adds_to_the_module_that_a_name_comes_from() {
    let modules = [
        ("export { C } from './c';\n", "interface C { run(): Promise<void> }"),
        ("export { C as D } from './c';\n", "interface D { run(): Promise<void> }"),
        ("export { C as D } from './middle';\n", "interface D { run(): Promise<void> }"),
        ("import { C } from './c';\nexport { C as D };\n", "interface D { run(): Promise<void> }"),
        (
            "import c = require('./middle');\nexport import D = c.C;\n",
            "interface D { run(): Promise<void> }",
        ),
        (
            "import * as c from './c';\nexport { c as all };\n",
            "namespace all { interface C { run(): Promise<void> } }",
        ),
        ("export * as all from './c';\n", "namespace all { interface C { run(): Promise<void> } }"),
    ];
    for (i, (b, block)) in modules.into_iter().enumerate() {
        let empty = "import './b';\ndeclare module './b' {}\n";
        let project = Project::new(
            &format!("augmented-name-{i}"),
            &["no-floating-promises"],
            &[
                (
                    "src/a.ts",
                    "import type { C } from './c';\nexport const run = (c: C) => { c.run(); };\n",
                ),
                ("src/b.ts", b),
                ("src/middle.ts", "export { C } from './c';\n"),
                ("src/c.ts", "export interface C { c: number }\nexport const other = 1;\n"),
                ("src/other.ts", "import { other } from './b';\nvoid other;\n"),
                ("src/patch.ts", empty),
            ],
        );
        let first = project.lint();
        project.write("src/patch.ts", &empty.replace("{}", &format!("{{ {block} }}")));
        assert_ne!(first.on("src/a.ts"), project.lint().on("src/a.ts"), "{b}");
        project.write("src/patch.ts", empty);
        assert_eq!(first.text(), project.lint().text(), "{b}, and back");
    }
}

/// `Two` has another type because `Base` leads back to it now, which its declaration does not show.
#[test]
fn a_file_with_a_circle_is_followed_as_a_whole() {
    let b = |heritage: &str| {
        format!(
            "type Constructor<T> = new () => T;\ndeclare function mix<T>(base: Constructor<object>, make: (base: Constructor<Base>) => T): T;\nexport class Base{heritage} {{}}\nexport class Two extends mix(Base, (base) => class extends base {{ size = 0; }}) {{}}\n"
        )
    };
    let project = Project::new(
        "circle",
        &["no-floating-promises"],
        &[
            (
                "src/a.ts",
                "import { Two } from './b';\nexport const size: number = new Two().size;\n",
            ),
            ("src/b.ts", &b("")),
        ],
    );
    assert_eq!(project.lint().text(), "");
    project.write("src/b.ts", &b(" extends Two"));
    assert_eq!(project.lint().linted, Some(2));
}

/// No name of the file is imported, but it has to be a module.
#[test]
fn an_import_of_nothing_sees_whether_a_file_is_a_module() {
    let project = Project::new(
        "import-nothing",
        &["no-floating-promises"],
        &[
            ("src/a.ts", "import {} from './b';\n"),
            ("src/effect.ts", "import './b';\n"),
            ("src/b.ts", "export const b = 1;\n"),
        ],
    );
    assert_eq!(project.lint().text(), "");
    project.write("src/b.ts", "\n");
    let output = project.lint();
    assert!(output.on("src/a.ts").iter().any(|error| error.contains("TS2306")));
}

#[test]
fn an_implementation_that_counts_as_an_overload_is_seen() {
    // (the file, a file with other declarations, a file that uses them, the edit)
    let cases = [
        // An overload in another file.
        (
            "export function run() { return 1; }\n",
            "export {};\ndeclare module './b' { export function run(name: string): any; }\n",
            "import { run } from './b';\nrun();\n",
            ("function run", "async function run"),
        ),
        (
            "export class A { run() { return 1; } }\n",
            "export {};\ndeclare module './b' { interface A { run(name: string): any; } }\n",
            "import { A } from './b';\nnew A().run();\n",
            ("run()", "async run()"),
        ),
        // Its error is about the parameters that it does not show.
        (
            "export function run(name: string): any;\nexport function run(name: any) {}\n",
            "export {};\ndeclare module './b' { export function run(name: number): any; }\n",
            "import { run } from './b';\nrun(1);\n",
            ("name: any", "name: string"),
        ),
        // The same function in two scripts.
        (
            "function run() { return 1; }\n",
            "function run() { return 2; }\n",
            "run();\n",
            ("function run", "async function run"),
        ),
        // Something between the overloads and the implementation.
        (
            "export function run(name: string): any;\nexport const other = 1;\nexport function run() { return 1; }\n",
            "export {};\n",
            "import { run } from './b';\nrun();\n",
            ("function run()", "async function run()"),
        ),
        (
            "export function run(name: string): any;\nexport function run() { return 1; }\nexport const other = 1;\n",
            "export {};\n",
            "import { run } from './b';\nrun();\n",
            ("export function run()", "export const more = 1;\nexport async function run()"),
        ),
    ];
    for (i, (file, more, uses, (from, to))) in cases.into_iter().enumerate() {
        let project = Project::new(
            &format!("implementation-{i}"),
            &["no-floating-promises"],
            &[("src/b.ts", file), ("src/more.ts", more), ("src/uses.ts", uses)],
        );
        let first = project.lint();
        project.write("src/b.ts", &file.replacen(from, to, 1));
        let second = project.lint();
        assert_ne!(first.text(), second.text(), "{i}");
        assert_eq!(project.lint().linted, Some(0), "{i}");
        project.write("src/b.ts", file);
        assert_eq!(project.lint().text(), first.text(), "{i}, and back");
    }
}

#[test]
fn a_module_with_two_global_blocks_has_its_other_names() {
    reaches(
        "two-global-blocks",
        "no-floating-promises",
        &[
            ("src/one.ts", "import { one } from './b';\none();\n"),
            ("src/two.ts", "import { two } from './b';\ntwo();\n"),
        ],
        "declare global { interface A { a: 1 } }\nexport const one = () => 1;\ndeclare global { interface A { b: 1 } }\nexport const two = () => 1;\n",
        &[("two = () => 1", "two = async () => 1", 2), ("{ b: 1 }", "{ b: 2 }", 3)],
    );
}

#[test]
fn a_property_that_an_object_has_twice_is_seen() {
    reaches(
        "property-twice",
        "no-floating-promises",
        &[("src/uses.ts", "import { one } from './b';\none.a;\none.a();\n")],
        "export const one = { a: () => 1, a: () => 2 };\n",
        &[("() => 2", "async () => 2", 2), ("() => 2", "missing", 2), ("() => 2", "2", 2)],
    );
}

#[test]
fn a_var_inside_another_statement_is_seen() {
    let promise = ("() => 1", "async () => 1", 2);
    let uses = [("src/uses.ts", "import { run } from './b';\nrun();\n")];
    let modules = [
        "if (Math.random()) {\n  var run = () => 1;\n}\nexport { run };\n",
        "for (var { run } = { run: () => 1 }; ; ) break;\nexport { run };\n",
        "try {\n  var [run] = [() => 1] as const;\n} finally {}\nexport { run };\n",
    ];
    for (i, file) in modules.into_iter().enumerate() {
        reaches(&format!("var-{i}"), "no-floating-promises", &uses, file, &[promise]);
    }
    // In a script, and with a type that names it.
    reaches(
        "var-script",
        "no-floating-promises",
        &[("src/uses.ts", "run();\n")],
        "if (Math.random()) {\n  var run = () => 1;\n}\n",
        &[promise],
    );
    reaches(
        "var-type",
        "no-floating-promises",
        &[(
            "src/uses.ts",
            "import type { Run } from './b';\nexport declare const run: Run;\nrun();\n",
        )],
        "if (Math.random()) {\n  var run = () => 1;\n}\nexport type Run = typeof run;\n",
        &[promise],
    );
}

#[test]
fn a_deleted_file_without_statements_reaches_the_files_that_imported_it() {
    let imports = [
        "import './empty';\n",
        "import {} from './empty';\n",
        "import * as empty from './empty';\nvoid empty;\n",
        "import { one } from './empty';\nvoid one;\n",
        "export * from './empty';\n",
        "export declare const empty: typeof import('./empty');\n",
        "void import('./empty');\n",
        "/// <reference path=\"./empty.ts\" />\nexport {};\n",
    ];
    for (i, import) in imports.into_iter().enumerate() {
        for text in ["", "// Nothing.\n", "declare module 'other' {}\n", "export {};\n"] {
            let project = Project::new(
                &format!("deleted-empty-{i}"),
                &["no-floating-promises"],
                &[("src/uses.ts", import), ("src/one.ts", "void 1;\n"), ("src/empty.ts", text)],
            );
            project.write(
                "tsconfig.json",
                &CONFIG.replace("\"types\"", "\"noUncheckedSideEffectImports\":true,\"types\""),
            );
            let first = project.lint();
            project.remove("src/empty.ts");
            project.lint();
            project.write("src/empty.ts", text);
            assert_eq!(project.lint().text(), first.text(), "{import} {text}");
            // The import leads to another file without it.
            project.write("src/empty/index.ts", text);
            project.lint();
            project.remove("src/empty.ts");
            project.lint();
            project.write("src/empty.ts", text);
            project.lint();
        }
    }
}

#[test]
fn a_modifier_that_a_member_cannot_have_is_seen() {
    reaches(
        "modifier",
        "no-floating-promises",
        &[("src/uses.ts", "import { run } from './b';\nrun.missing;\n")],
        "export declare const run: <T extends { a: 1 }>(it: T) => { b: T };\n",
        &[("{ a: 1 }", "{ async a: 1 }", 2), ("{ a: 1 }", "{ readonly a: 1 }", 2)],
    );
}

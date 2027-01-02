// `--incremental`: what a rule or the checker reads from a declaration in another file, which no declaration file shows.
// Each case edits a file and expects another result in `src/a.ts`, which stays the same. `Project::lint` compares every
// incremental run with a full run.

use tsrs_core::json;

use crate::incremental::Project;

/// Lints `before`, then `after` and `before` again, with `files` next to them.
fn sees(name: &str, rule: &'static str, options: &str, files: &[(&str, &str)], edits: &[Edit]) {
    let mut project = Project::new(name, &[rule], files);
    if !options.is_empty() {
        project.rules[0].1 = json::unmarshal(options).unwrap();
    }
    for &(file, before, _) in edits {
        project.write(file, before);
    }
    let first = project.lint();
    for &(file, _, after) in edits {
        project.write(file, after);
    }
    let second = project.lint();
    assert_ne!(first.on("src/a.ts"), second.on("src/a.ts"), "the edit changes nothing in a.ts");
    for &(file, before, _) in edits {
        project.write(file, before);
    }
    assert_eq!(project.lint().text(), first.text());
}

/// A file, its text before the edit and its text after it.
type Edit<'a> = (&'a str, &'a str, &'a str);

macro_rules! cases {
    ($($name:ident: $rule:literal $options:literal, $files:expr, $edits:expr;)*) => {
        $(
            #[test]
            fn $name() {
                sees(stringify!($name), $rule, $options, &$files, &$edits);
            }
        )*
    };
}

cases! {
    a_tag_moves_to_a_member_of_the_same_name: "no-deprecated" "",
        [("src/a.ts", "import { b } from './b';\nb.run();\n")],
        [(
            "src/b.ts",
            "export const a = {\n  /** @deprecated */\n  run() {} };\nexport const b = { run() {} };\n",
            "export const a = { run() {} };\nexport const b = {\n  /** @deprecated */\n  run() {} };\n",
        )];
    a_tag_moves_between_the_members_of_a_function_result: "no-deprecated" "",
        [("src/a.ts", "import { make } from './b';\nmake().y.run();\n")],
        [(
            "src/b.ts",
            "export function make() {\n  const x = {\n  /** @deprecated */\n  run() {} };\n  const y = { run() {} };\n  return { x, y };\n}\n",
            "export function make() {\n  const x = {\n  /** @deprecated */\n  run() {} };\n  const y = { run() {} };\n  return { x: y, y: x };\n}\n",
        )];
    another_comment_stands_between_a_tag_and_its_member: "no-deprecated" "",
        [("src/a.ts", "import { b } from './b';\nb.run();\n")],
        [(
            "src/b.ts",
            "export const b = {\n  /** @deprecated */\n  // One of the two.\n  stop() {},\n  // The other one.\n  run() {},\n};\n",
            "export const b = {\n  // The other one.\n  stop() {},\n  /** @deprecated */\n  // One of the two.\n  run() {},\n};\n",
        )];
    a_tag_stops_the_inheritance_of_tags: "no-deprecated" "",
        [("src/a.ts", "import { b } from './b';\nb.run();\n")],
        [(
            "src/b.ts",
            "interface Base {\n  /** @deprecated */\n  run(): void }\nexport const b = new (class implements Base {\n  /** Runs. */\n  run() {} })();\n",
            "interface Base {\n  /** @deprecated */\n  run(): void }\nexport const b = new (class implements Base {\n  /** @remarks Runs. */\n  run() {} })();\n",
        )];
    a_tag_of_an_unexported_base_is_inherited: "no-deprecated" "",
        [("src/a.ts", "import { b } from './b';\nb.run();\n")],
        [(
            "src/b.ts",
            "interface Base { run(): void }\nexport const b = new (class implements Base { run() {} })();\n",
            "interface Base {\n  /** @deprecated */\n  run(): void }\nexport const b = new (class implements Base { run() {} })();\n",
        )];
    a_tag_in_an_annotation_inside_a_function: "no-deprecated" "",
        [("src/a.ts", "import { make } from './b';\nmake().job.run();\n")],
        [(
            "src/b.ts",
            "export function make() {\n  return { job: null! as { run(): void } };\n}\n",
            "export function make() {\n  return { job: null! as {\n  /** @deprecated */\n  run(): void } };\n}\n",
        )];
    a_tag_on_an_export_specifier: "no-deprecated" "",
        [("src/a.ts", "import { run } from './b';\nrun();\n")],
        [(
            "src/b.ts",
            "function run() {}\nexport { run };\n",
            "function run() {}\nexport { /** @deprecated */ run };\n",
        )];
    a_function_expression_moves_to_a_member_of_the_same_name: "unbound-method" "",
        [("src/a.ts", "import { a2 } from './b';\nexport const { load } = a2;\n")],
        [(
            "src/b.ts",
            "export const a1 = { load: function () { return 1; } };\nexport const a2 = { load: () => 1 };\n",
            "export const a1 = { load: () => 1 };\nexport const a2 = { load: function () { return 1; } };\n",
        )];
    a_function_expression_moves_between_unexported_objects: "unbound-method" "",
        [("src/a.ts", "import { api } from './b';\nexport const { load } = api.second;\n")],
        [(
            "src/b.ts",
            "const x = { load: function () { return 1; } };\nconst y = { load: () => 1 };\nexport const api = { first: x, second: y };\n",
            "const x = { load: function () { return 1; } };\nconst y = { load: () => 1 };\nexport const api = { first: y, second: x };\n",
        )];
    a_type_that_is_printed_again_is_another_one: "unbound-method" "",
        [("src/a.ts", "import { api } from './b';\nexport const { load } = api.third;\n")],
        [(
            "src/b.ts",
            "const x = { load: function () { return 1; } };\nconst y = { load: () => 1 };\nexport const api = { first: x, second: y, third: x };\n",
            "const x = { load: function () { return 1; } };\nconst y = { load: () => 1 };\nexport const api = { first: x, second: y, third: y };\n",
        )];
    a_nested_type_that_is_printed_again_is_another_one: "unbound-method" "",
        [("src/a.ts", "import { api } from './b';\nexport const { load } = api.third.in;\n")],
        [(
            "src/b.ts",
            "const x = { in: { load: function () { return 1; } } };\nconst y = { in: { load: () => 1 } };\nexport const api = { first: x, second: y, third: x };\n",
            "const x = { in: { load: function () { return 1; } } };\nconst y = { in: { load: () => 1 } };\nexport const api = { first: x, second: y, third: y };\n",
        )];
    a_tag_moves_between_annotations_inside_a_function: "no-deprecated" "",
        [("src/a.ts", "import { make } from './b';\nmake().two.run();\n")],
        [(
            "src/b.ts",
            "export function make() {\n  return {\n    one: null! as {\n      /** @deprecated */\n      run(): void;\n    },\n    two: null! as { run(): void },\n  };\n}\n",
            "export function make() {\n  return {\n    one: null! as { run(): void },\n    two: null! as {\n      /** @deprecated */\n      run(): void;\n    },\n  };\n}\n",
        )];
    a_tag_on_a_default_export: "no-deprecated" "",
        [("src/a.ts", "import run from './b';\nrun();\n")],
        [(
            "src/b.ts",
            "const run = () => {};\nexport default run;\n",
            "const run = () => {};\n/** @deprecated */\nexport default run;\n",
        )];
    a_this_parameter_of_an_alias_of_void: "unbound-method" "",
        [("src/a.ts", "import { b } from './b';\nexport const { load } = b;\n")],
        [(
            "src/b.ts",
            "type Nothing = void;\nexport const b = { load(this: Nothing) { return 1; } };\n",
            "type Nothing = void;\nexport const b = { load(this: void) { return 1; } };\n",
        )];
    a_variable_inside_a_function: "no-floating-promises" "",
        [("src/a.ts", "import { make } from './b';\nmake().run();\n")],
        [(
            "src/b.ts",
            "export function make() {\n  const job = { run(): void {} };\n  type Job = typeof job;\n  return null! as Job;\n}\n",
            "export function make() {\n  const job = { async run(): Promise<void> {} };\n  type Job = typeof job;\n  return null! as Job;\n}\n",
        )];
    a_never_annotation_in_a_function_result: "no-floating-promises" "",
        [(
            "src/a.ts",
            "import { make } from './b';\nconst api: ReturnType<typeof make> = make();\nexport function f(): number {\n  api.fail();\n}\n",
        )],
        [(
            "src/b.ts",
            "declare const stop: () => never;\nexport const make = () => ({ fail() { return stop(); } });\n",
            "declare const stop: () => never;\nexport const make = () => ({ fail(): never { return stop(); } });\n",
        )];
    an_annotation_moves_to_a_member_of_the_same_name: "no-floating-promises" "",
        [(
            "src/a.ts",
            "import { two } from './b';\nexport function f(): number {\n  two.api.fail();\n}\n",
        )],
        [(
            "src/b.ts",
            "class Api { fail(): never { throw 1; } }\nclass One { api: Api = new Api(); }\nclass Two { api = new Api(); }\nexport const one: One = new One();\nexport const two: Two = new Two();\n",
            "class Api { fail(): never { throw 1; } }\nclass One { api = new Api(); }\nclass Two { api: Api = new Api(); }\nexport const one: One = new One();\nexport const two: Two = new Two();\n",
        )];
    the_text_of_a_parameter: "prefer-includes" "",
        [("src/a.ts", "import { list } from './b';\nexport const has = list.indexOf(1) !== -1;\n")],
        [(
            "src/b.ts",
            "export class List {\n  indexOf(x: number, from = 0): number { return x + from; }\n  includes(x: number, from?: number): boolean { return x === from; }\n}\nexport const list = new List();\n",
            "export class List {\n  indexOf(x: number, from?: number): number { return x + from!; }\n  includes(x: number, from?: number): boolean { return x === from; }\n}\nexport const list = new List();\n",
        )];
    a_function_expression_with_an_annotation: "unbound-method" "",
        [("src/a.ts", "import { Api } from './b';\nexport const { load } = new Api();\n")],
        [(
            "src/b.ts",
            "export class Api { load: () => number = () => 1; }\n",
            "export class Api { load: () => number = function () { return 1; }; }\n",
        )];
    a_this_parameter_of_a_function_expression: "unbound-method" "",
        [("src/a.ts", "import { Api } from './b';\nexport const { load } = new Api();\n")],
        [(
            "src/b.ts",
            "type Nothing = void;\nexport class Api { load: () => number = function (this: Nothing) { return 1; }; }\n",
            "type Nothing = void;\nexport class Api { load: () => number = function (this: void) { return 1; }; }\n",
        )];
    the_default_value_of_a_parameter: "prefer-includes" "",
        [("src/a.ts", "import { list } from './b';\nexport const has = list.indexOf(1) !== -1;\n")],
        [(
            "src/b.ts",
            "export class List {\n  indexOf(x: number, from = 0): number { return x + from; }\n  includes(x: number, from = 1): boolean { return x === from; }\n}\nexport const list = new List();\n",
            "export class List {\n  indexOf(x: number, from = 0): number { return x + from; }\n  includes(x: number, from = 0): boolean { return x === from; }\n}\nexport const list = new List();\n",
        )];
    a_rest_parameter: "no-useless-default-assignment" "",
        [("src/a.ts", "import { b } from './b';\nexport const run: typeof b.run = (size = 1) => { void size; };\n")],
        [(
            "src/b.ts",
            "interface Runner { run(size: number): void }\nexport const b = { run(...size) { void size; } } satisfies Runner;\n",
            "interface Runner { run(size: number): void }\nexport const b = { run(size) { void size; } } satisfies Runner;\n",
        )];
    the_name_of_an_interface: "no-base-to-string" "",
        [("src/a.ts", "import { b } from './b';\nexport const text = String(b);\n")],
        [(
            "src/b.ts",
            "interface Text { toString(): string }\nexport const b = { ...(null! as Text) };\n",
            "interface Object { toString(): string }\nexport const b = { ...(null! as Object) };\n",
        )];
    a_private_member_of_a_class_expression: "no-deprecated" "",
        [("src/a.ts", "import { b } from './b';\nb.run();\n")],
        [(
            "src/b.ts",
            "export const b = new (class { run() {} })();\n",
            "export const b = new (class { private run() {} })();\n",
        )];
    a_static_tag_of_an_unexported_base: "no-deprecated" "",
        [("src/a.ts", "import { Child } from './b';\nChild.run();\n")],
        [(
            "src/b.ts",
            "class Base { static run() {} }\nexport const Child = class extends Base { static run() {} };\n",
            "class Base {\n  /** @deprecated */\n  static run() {} }\nexport const Child = class extends Base { static run() {} };\n",
        )];
    an_alias_of_never_inside_a_function: "no-floating-promises" "",
        [("src/a.ts", "import { make } from './b';\nconst api: ReturnType<typeof make> = make();\nexport function f(): number {\n  api.fail();\n}\n")],
        [(
            "src/b.ts",
            "declare const stop: () => never;\nexport function make() {\n  type Nothing = never;\n  const nothing: Nothing[] = [];\n  return { nothing, fail() { return stop(); } };\n}\n",
            "declare const stop: () => never;\nexport function make() {\n  type Nothing = never;\n  const nothing: Nothing[] = [];\n  return { nothing, fail(): Nothing { return stop(); } };\n}\n",
        )];
    a_tag_on_a_default_export_of_an_expression: "no-deprecated" "",
        [("src/a.ts", "import run from './b';\nrun();\n")],
        [(
            "src/b.ts",
            "export default () => {};\n",
            "/** @deprecated */\nexport default () => {};\n",
        )];
    an_empty_class_instance_becomes_an_object: "no-misused-spread" "",
        [("src/a.ts", "import { b } from './b';\nexport const copy = { ...b };\n")],
        [(
            "src/b.ts",
            "const empty = {};\nexport const b = empty;\n",
            "const empty = new (class {})();\nexport const b = empty;\n",
        )];
    a_method_of_a_class_is_not_spread: "no-floating-promises" "",
        [("src/a.ts", "import { b } from './b';\nexport const copy: { run(): void } = { ...b };\n")],
        [(
            "src/b.ts",
            "export const b = { run() {} };\n",
            "export const b = new (class { run() {} })();\n",
        )];
    a_member_is_spread_from_another_file: "no-floating-promises"
        r#"{"allowForKnownSafeCalls":[{"from":"file","path":"src/c1.ts","name":"run"}]}"#,
        [
            ("src/a.ts", "import { api } from './b';\napi.run();\n"),
            ("src/c1.ts", "export const c1 = { run(): Promise<void> { return Promise.resolve(); } };\n"),
            ("src/c2.ts", "export const c2 = { run(): Promise<void> { return Promise.resolve(); } };\n"),
        ],
        [(
            "src/b.ts",
            "import { c1 } from './c1';\nexport const api = { ...c1 };\n",
            "import { c2 } from './c2';\nexport const api = { ...c2 };\n",
        )];
    a_tag_of_the_base_of_a_spread_member: "no-deprecated" "",
        [
            ("src/a.ts", "import { b } from './b';\nb.run();\n"),
            ("src/b.ts", "import { c } from './c';\nexport const b = { ...c };\n"),
            (
                "src/c.ts",
                "import type { Base } from './base';\nclass C implements Base { run = () => {}; }\nexport const c = new C();\n",
            ),
        ],
        [(
            "src/base.ts",
            "export interface Base { run: () => void }\n",
            "export interface Base {\n  /** @deprecated */\n  run: () => void }\n",
        )];
    a_tag_of_the_base_of_a_class_expression: "no-deprecated" "",
        [
            ("src/a.ts", "import { child } from './child';\nchild.run();\n"),
            (
                "src/child.ts",
                "import type { Base } from './base';\nexport const child = new (class implements Base { run(): void {} })();\n",
            ),
        ],
        [(
            "src/base.ts",
            "export interface Base { run(): void }\n",
            "export interface Base {\n  /** @deprecated */\n  run(): void }\n",
        )];
    a_tag_of_the_base_of_a_class_expression_type: "no-deprecated" "",
        [
            ("src/a.ts", "import { Child } from './child';\nnew Child().run();\n"),
            (
                "src/child.ts",
                "import type { Middle } from './middle';\nexport const Child = class implements Middle { run(): void {} };\n",
            ),
            (
                "src/middle.ts",
                "import type { Base } from './base';\nexport interface Middle extends Base {}\n",
            ),
        ],
        [(
            "src/base.ts",
            "export interface Base { run(): void }\n",
            "export interface Base {\n  /** @deprecated */\n  run(): void }\n",
        )];
    a_tag_of_the_base_of_a_function_from_a_method: "no-deprecated" "",
        [
            ("src/a.ts", "import { run } from './b';\nrun();\n"),
            (
                "src/b.ts",
                "import type { Base } from './base';\nclass Impl implements Base { run(this: void) {} }\nexport const run = new Impl().run;\n",
            ),
        ],
        [(
            "src/base.ts",
            "export interface Base { run(): void }\n",
            "export interface Base {\n  /** @deprecated */\n  run(): void }\n",
        )];
    a_class_inside_a_function: "no-floating-promises" "",
        [("src/a.ts", "import { make } from './b';\nmake().run();\n")],
        [(
            "src/b.ts",
            "export function make() {\n  class Job { run(): void {} }\n  return new Job();\n}\n",
            "export function make() {\n  class Job { async run(): Promise<void> {} }\n  return new Job();\n}\n",
        )];
    an_enum_inside_a_function: "no-unsafe-enum-comparison" "",
        [("src/a.ts", "import { make } from './b';\nexport const same = make() === 'x';\n")],
        [(
            "src/b.ts",
            "export function make() {\n  enum Kind { A = 1, B = 2 }\n  return Kind.A as Kind;\n}\n",
            "export function make() {\n  enum Kind { A = 'x', B = 'y' }\n  return Kind.A as Kind;\n}\n",
        )];
    a_constant_expression_that_an_enum_uses: "no-floating-promises" "",
        [(
            "src/a.ts",
            "import { size } from './b';\nenum Size { Large = size }\nexport const large: Size.Large = 3;\n",
        )],
        [("src/b.ts", "export const size = 1 + 1;\n", "export const size = 1 + 2;\n")];
    a_constant_expression_through_another_file: "no-floating-promises" "",
        [
            (
                "src/a.ts",
                "import { size } from './b';\nenum Size { Large = size }\nexport const large: Size.Large = 3;\n",
            ),
            ("src/b.ts", "import { unit } from './c';\nexport const size = unit + 1;\n"),
        ],
        [("src/c.ts", "export const unit = 1;\n", "export const unit = 2;\n")];
    a_literal_in_the_type_of_a_constant: "no-floating-promises" "",
        [("src/a.ts", "import { mode } from './b';\nexport const a: 'a' | 'b' = mode;\n")],
        [(
            "src/b.ts",
            "declare const on: boolean;\nexport const mode = on ? 'a' : 'b';\n",
            "declare const on: boolean;\nexport const mode = on ? 'a' : 'c';\n",
        )];
    a_constant_whose_literals_do_not_widen: "no-floating-promises" "",
        [("src/a.ts", "import { mode } from './b';\nlet a = mode;\na = 'c' as string;\nexport { a };\n")],
        [(
            "src/b.ts",
            "declare const on: boolean;\nexport const mode = on ? 'a' : 'b';\n",
            "declare const on: boolean;\nexport const mode = on ? ('a' as const) : ('b' as const);\n",
        )];
    an_enum_member_in_the_type_of_a_constant: "no-floating-promises" "",
        [("src/a.ts", "import { kind, Kind } from './b';\nexport const a: Kind.A | Kind.B = kind;\n")],
        [(
            "src/b.ts",
            "declare const on: boolean;\nexport enum Kind { A, B, C }\nexport const kind = on ? Kind.A : Kind.B;\n",
            "declare const on: boolean;\nexport enum Kind { A, B, C }\nexport const kind = on ? Kind.A : Kind.C;\n",
        )];
    a_member_of_a_function_without_a_body: "no-floating-promises" "",
        [("src/a.ts", "import { run } from './b';\nexport const a: number = run.size;\n")],
        [(
            "src/b.ts",
            "export declare function run(): void;\nrun.size = 1;\n",
            "export declare function run(): void;\nrun.size = '1';\n",
        )];
    a_member_of_a_function_that_is_not_an_identifier: "no-floating-promises" "",
        [("src/a.ts", "import { run } from './b';\nexport const a: number = run['a-b'];\n")],
        [(
            "src/b.ts",
            "export function run() {}\nrun.size = 1;\nrun['a-b'] = 1;\n",
            "export function run() {}\nrun.size = 1;\nrun['a-b'] = '1';\n",
        )];
    a_namespace_that_is_not_a_value: "no-floating-promises" "",
        [("src/a.ts", "import * as b from './b';\nexport const a = b.N;\n")],
        [(
            "src/b.ts",
            "export namespace N {\n  export interface I {}\n  const x = 1;\n}\n",
            "export namespace N {\n  export interface I {}\n}\n",
        )];
    an_optional_parameter_with_a_default: "no-floating-promises" "",
        [("src/a.ts", "import { run } from './b';\nrun.missing;\n")],
        [(
            "src/b.ts",
            "export function run(x: number = 1) { void x; }\n",
            "export function run(x?: number = 1) { void x; }\n",
        )];
    an_overload_that_is_not_exported: "no-floating-promises" "",
        [("src/a.ts", "import { run } from './b';\nrun.missing;\n")],
        [(
            "src/b.ts",
            "export function run(): void;\nvoid 0;\nexport function run(): string { return ''; }\n",
            "export function run(): void;\nvoid 0;\nfunction run(): string { return ''; }\n",
        )];
    a_declaration_after_a_syntax_error: "no-unsafe-class-instance-assignment" "",
        [("src/a.ts", "import B from './b';\nexport const a: B = { c: B };\n")],
        [(
            "src/b.ts",
            "export class C { static B: number; }}\nnamespace C {\n  export interface B { c: number }\n}\nexport default C.B;\n",
            "export class C { static B: number; }}\nnamespace C {\n  export interface B extends C { c: number }\n}\nexport default C.B;\n",
        )];
    an_export_with_a_label: "no-floating-promises" "",
        [("src/a.ts", "import * as b from './b';\nexport const a = b.name;\n")],
        [(
            "src/b.ts",
            "export const other = 1;\nlabel:\nexport const name = '';\n",
            "export const other = 1;\nlabel:\nconst name = '';\n",
        )];
    a_default_export_that_is_a_type_too: "no-floating-promises" "",
        [("src/a.ts", "import B from './b';\nexport const a: B = { c: 1 };\n")],
        [(
            "src/b.ts",
            "class C { static B = 1; }\nnamespace C {\n  export interface B { c: number }\n}\nexport default C.B;\n",
            "class C { static B = 1; }\nnamespace C {\n  export interface B { c: string }\n}\nexport default C.B;\n",
        )];
    a_member_with_a_computed_name_in_error: "no-floating-promises" "",
        [("src/a.ts", "import { b } from './b';\nexport const a: number = b[0]!();\n")],
        [(
            "src/b.ts",
            "export declare const b: { [missing](): number };\n",
            "export declare const b: { [missing](): string };\n",
        )];
    a_member_with_a_computed_name_in_error_that_a_string_has: "no-floating-promises" "",
        [("src/a.ts", "import { b } from './b';\nexport const a: number = b[0]!();\n")],
        [(
            "src/b.ts",
            "export const c = \"[missing]\";\nexport declare const b: { [missing](): number };\n",
            "export const c = \"[missing]\";\nexport declare const b: { [missing](): string };\n",
        )];
    the_space_before_a_parameter: "prefer-includes" "",
        [("src/a.ts", "import { list } from './b';\nexport const has = list.indexOf(1) !== -1;\n")],
        [(
            "src/b.ts",
            "export class List {\n  indexOf(x: number, from = 0): number { return x + from; }\n  includes(x: number,  from = 0): boolean { return x === from; }\n}\nexport const list = new List();\n",
            "export class List {\n  indexOf(x: number, from = 0): number { return x + from; }\n  includes(x: number, from = 0): boolean { return x === from; }\n}\nexport const list = new List();\n",
        )];
    a_method_with_a_name_in_quotes: "prefer-includes" "",
        [("src/a.ts", "import { list } from './b';\nexport const has = list.indexOf(1) !== -1;\n")],
        [(
            "src/b.ts",
            "export class List {\n  'indexOf'(x: number, from = 0): number { return x + from; }\n  'includes'(x: number, from = 1): boolean { return x === from; }\n}\nexport const list = new List();\n",
            "export class List {\n  'indexOf'(x: number, from = 0): number { return x + from; }\n  'includes'(x: number, from = 0): boolean { return x === from; }\n}\nexport const list = new List();\n",
        )];
    a_method_with_a_name_in_brackets: "prefer-includes" "",
        [("src/a.ts", "import { list } from './b';\nexport const has = list.indexOf(1) !== -1;\n")],
        [(
            "src/b.ts",
            "export class List {\n  ['indexOf'](x: number, from = 0): number { return x + from; }\n  ['includes'](x: number, from = 1): boolean { return x === from; }\n}\nexport const list = new List();\n",
            "export class List {\n  ['indexOf'](x: number, from = 0): number { return x + from; }\n  ['includes'](x: number, from = 0): boolean { return x === from; }\n}\nexport const list = new List();\n",
        )];
    a_member_of_a_declared_function_with_a_namespace: "no-floating-promises" "",
        [("src/a.ts", "import { run } from './b';\nexport const a: number = run.size;\n")],
        [(
            "src/b.ts",
            "export declare function run(): void;\nexport namespace run { export const x = 1; }\nrun.size = 1;\n",
            "export declare function run(): void;\nexport namespace run { export const x = 1; }\nrun.size = '1';\n",
        )];
    a_member_of_a_declared_function_next_to_a_namespace_of_its_name: "no-floating-promises" "",
        [("src/a.ts", "import { run } from './b';\nexport const a: number = run.size;\n")],
        [(
            "src/b.ts",
            "export declare function run(): void;\nexport namespace other { export namespace run { export const x = 1; } }\nrun.size = 1;\n",
            "export declare function run(): void;\nexport namespace other { export namespace run { export const x = 1; } }\nrun.size = '1';\n",
        )];
    a_member_of_a_declared_function_inside_a_namespace: "no-floating-promises" "",
        [("src/a.ts", "import { N } from './b';\nexport const a: number = N.run.size;\n")],
        [(
            "src/b.ts",
            "export namespace N {\n  export declare function run(): void;\n  export namespace run { export const x = 1; }\n  run.size = 1;\n}\n",
            "export namespace N {\n  export declare function run(): void;\n  export namespace run { export const x = 1; }\n  run.size = '1';\n}\n",
        )];
    a_member_of_an_unexported_function_with_an_exported_namespace: "no-floating-promises" "",
        [("src/a.ts", "import { run } from './b';\nexport const a: number = run.size;\n")],
        [(
            "src/b.ts",
            "export function run(): void;\nfunction run() {}\nexport namespace run { export const x = 1; }\nrun.size = 1;\n",
            "export function run(): void;\nfunction run() {}\nexport namespace run { export const x = 1; }\nrun.size = '1';\n",
        )];
    the_value_of_a_global_constant_with_an_annotation: "prefer-find" "",
        [("src/a.ts", "export const first = [1, 2, 3].filter(x => x > 1)[IDX];\n")],
        [(
            "src/b.ts",
            "const IDX: number = 1;\n",
            "const IDX: number = 0;\n",
        )];
    the_value_of_a_global_constant_with_an_assertion: "prefer-find" "",
        [("src/a.ts", "export const first = [1, 2, 3].filter(x => x > 1)[IDX];\n")],
        [(
            "src/b.ts",
            "const IDX = 1 as number;\n",
            "const IDX = 0 as number;\n",
        )];
    the_value_of_a_constant_of_a_global_namespace: "prefer-find" "",
        [("src/a.ts", "namespace N { export const first = [1, 2, 3].filter(x => x > 1)[IDX]; }\n")],
        [(
            "src/b.ts",
            "namespace N { export const IDX: number = 1; }\n",
            "namespace N { export const IDX: number = 0; }\n",
        )];
    the_value_of_an_unexported_constant_of_a_global_namespace: "prefer-find" "",
        [("src/a.ts", "namespace N { export const first = [1, 2, 3].filter(x => x > 1)[IDX]; }\n")],
        [(
            "src/b.ts",
            "namespace N {\n  const start = 1;\n  export const IDX: number = start;\n}\n",
            "namespace N {\n  const start = 0;\n  export const IDX: number = start;\n}\n",
        )];
    the_value_of_a_constant_that_a_module_adds: "prefer-find" "",
        [("src/a.ts", "export const first = [1, 2, 3].filter(x => x > 1)[IDX];\n")],
        [(
            "src/b.ts",
            "export {};\ndeclare global { const IDX: number = 1; }\n",
            "export {};\ndeclare global { const IDX: number = 0; }\n",
        )];
    an_initializer_of_a_global_variable: "no-unnecessary-type-assertion" "",
        [("src/a.ts", "export const y = x!;\n")],
        [(
            "src/b.ts",
            "let x: string;\n",
            "let x: string = '';\n",
        )];
    an_initializer_of_a_variable_of_a_global_namespace: "no-unnecessary-type-assertion" "",
        [("src/a.ts", "namespace N { export const y = x!; }\n")],
        [(
            "src/b.ts",
            "namespace N { export let x: string; }\n",
            "namespace N { export let x: string = ''; }\n",
        )];
    the_name_in_a_package_file: "no-floating-promises"
        r#"{"allowForKnownSafeCalls":[{"from":"package","package":"library","name":"fire"}]}"#,
        [
            ("src/a.ts", "import { fire } from 'library';\nfire();\n"),
            ("node_modules/library/index.d.ts", "export declare function fire(): Promise<void>;\n"),
        ],
        [(
            "node_modules/library/package.json",
            r#"{"name":"library","types":"index.d.ts"}"#,
            r#"{"name":"another","types":"index.d.ts"}"#,
        )];
    the_name_in_a_nested_package_file: "no-floating-promises"
        r#"{"allowForKnownSafeCalls":[{"from":"package","package":"library","name":"fire"}]}"#,
        [
            ("src/a.ts", "import { fire } from './b';\nfire();\n"),
            ("src/b.ts", "export { fire } from 'library';\n"),
            ("node_modules/library/dist/index.d.ts", "export declare function fire(): Promise<void>;\n"),
            ("node_modules/library/package.json", r#"{"name":"library","types":"dist/index.d.ts"}"#),
        ],
        [("node_modules/library/dist/package.json", "{}", r#"{"name":"another"}"#)];
}

/// `edit` changes only what `src/b.ts` keeps to itself.
#[test]
fn an_edit_that_no_other_file_can_see_stays_in_its_file() {
    let before = "/** Loads. */\nexport function load(id: string, { size = 1 }: { size?: number } = {}) {\n  const local = { run() {} };\n  return { id, size, local: 1, run: () => local.run() };\n}\nclass Hidden { #run() { return 1; } }\nclass Unseen { run() { return new Hidden(); } }\nconst limit = 10;\nexport const api = { limit, name: 'one', stop() { return Hidden.name + Unseen.name; } };\nload.size = 1;\nload['text'] = '';\nObject.create(null).size = 1;\n";
    let edits = [
        ("{ size = 1 }", "{ size = 2 }"),
        ("local = { run() {} }", "local = {\n  /** @deprecated */\n  run() {} }"),
        ("#run() { return 1; }", "#walk(): number { return 2; }"),
        ("class Unseen { run() {", "class Unseen { walk(this: Unseen) {"),
        ("limit = 10", "limit = 20"),
        ("name: 'one'", "name: 'two'"),
        ("return { id, size", "void 0;\n  return { id, size"),
        ("stop() {", "stop(): string {"),
        ("Object.create(null).size = 1", "Object.create(null).size = () => 1"),
    ];
    let project = Project::new(
        "unseen-edits",
        &["no-deprecated"],
        &[
            ("src/a.ts", "import { api, load } from './b';\nload('').run();\napi.stop();\n"),
            ("src/b.ts", before),
        ],
    );
    project.lint();
    for (from, to) in edits {
        assert!(before.contains(from), "{from}");
        project.write("src/b.ts", &before.replace(from, to));
        assert_eq!(project.lint().linted, Some(1), "{to}");
        project.write("src/b.ts", before);
        assert_eq!(project.lint().linted, Some(1), "{to}, and back");
    }
}

/// Every file can refer to a script, so an edit that they can see lints all of them.
#[test]
fn an_edit_inside_a_function_of_a_script_stays_in_its_file() {
    let before = "const limit: number = 1;\nconst make = () => 1;\nconst made: number = make();\n";
    let project = Project::new(
        "script",
        &["prefer-find"],
        &[("src/a.ts", "export const a = limit + made;\n"), ("src/b.ts", before)],
    );
    project.lint();
    for (from, to, linted) in [("=> 1", "=> 2", 1), ("make()", "make() + 1", 1), ("= 1", "= 2", 2)]
    {
        assert!(before.contains(from), "{from}");
        project.write("src/b.ts", &before.replacen(from, to, 1));
        assert_eq!(project.lint().linted, Some(linted), "{to}");
        project.write("src/b.ts", before);
        project.lint();
    }
}

/// What no rule or check looks at in another file today, or where it falls back to the text of the file.
#[test]
fn an_edit_of_a_declaration_reaches_the_files_that_refer_to_it() {
    let isolated = crate::incremental::CONFIG
        .replace("\"strict\"", "\"declaration\":true,\"isolatedDeclarations\":true,\"strict\"");
    let cases = [
        ("a definite variable", None, "export let x: number;\n", "export let x!: number;\n"),
        ("an initializer", None, "export let x: number;\n", "export let x: number = 1;\n"),
        ("a declared variable", None, "export let x: number;\n", "export declare let x: number;\n"),
        (
            "a declaration in error",
            Some(&isolated),
            "const make = () => 1;\nexport const x = make();\n",
            "const make = () => 1 + 1;\nexport const x = make();\n",
        ),
    ];
    for (name, config, before, after) in cases {
        let files = [("src/a.ts", "import { x } from './b';\nvoid x;\n"), ("src/b.ts", before)];
        let project = Project::new("reaches", &["no-deprecated"], &files);
        if let Some(config) = config {
            project.write("tsconfig.json", config);
        }
        project.lint();
        project.write("src/b.ts", after);
        assert_eq!(project.lint().linted, Some(2), "{name}");
    }
}

/// The references that `tsc --incremental` keeps of a file leave these out.
#[test]
fn a_required_file_with_es_exports_is_followed() {
    let config = crate::incremental::CONFIG.replace("\"strict\"", "\"allowJs\":true,\"strict\"");
    let project = Project::new(
        "scripts",
        &["no-deprecated"],
        &[
            ("tsconfig.json", &config),
            ("src/a.js", "const Thing = require('./b').Thing;\nmodule.exports = { Thing };\n"),
            ("src/b.js", "export class Thing {}\nmodule.exports = { Thing };\n"),
        ],
    );
    let first = project.lint();
    project.write(
        "src/b.js",
        "/** @deprecated */\nexport class Thing {}\nmodule.exports = { Thing };\n",
    );
    assert_ne!(first.on("src/a.js"), project.lint().on("src/a.js"));
}

/// What the checker says of these files depends on whether it has printed their declarations before.
#[test]
fn a_file_is_checked_as_in_a_full_run() {
    let texts = [
        "export async function run(a = await): never<void> {}\n",
        "export let { [b]: b } = {};\n",
        "export enum E {\n  a = 1,\n  b = E['c'] + 1,\n}\n",
        "export class Base extends Derived {}\nexport class Derived extends (0 as unknown as new () => Base) {}\n",
    ];
    for text in texts {
        let project = Project::new("order", &["no-deprecated"], &[("src/a.ts", "import './b';\n")]);
        project.write("src/b.ts", text);
        let first = project.lint();
        assert_ne!(first.text(), "");
        project.write("src/b.ts", &format!("{text}// Another line.\n"));
        project.lint();
        // The other files can depend on this one now, so its declarations are printed before it is linted.
        project.write(
            "src/b.ts",
            &format!("{text}declare global {{ interface Array<T> {{ x: T }} }}\n"),
        );
        assert_eq!(project.lint().linted, Some(2));
        project.write(
            "src/b.ts",
            &format!("{text}declare global {{ interface Array<T> {{ y: T }} }}\n"),
        );
        assert_eq!(project.lint().linted, Some(2));
    }
}

/// The error about `made` is on its declaration, but a checker only finds it at a use in another file.
#[test]
fn an_error_that_another_file_leads_to_is_found_again() {
    let script = "/** Nothing. */\nvar made;\n";
    let uses = ("src/a.ts", "export const run = () => made;\n");
    let mut project = Project::new("error-elsewhere", &["no-deprecated"], &[uses]);
    project.has_one_checker = true;
    project.write("src/b.ts", script);
    let first = project.lint();
    assert_eq!(first.on("src/b.ts").len(), 1, "{}", first.text());
    project.remove("src/b.ts");
    project.lint();
    project.write("src/b.ts", script);
    assert_eq!(project.lint().text(), first.text());
}

/// TypeScript cannot print the declarations of `src/b.ts`, and a run without `--incremental` does not have to.
#[test]
fn a_member_of_the_global_name_of_a_module_is_linted() {
    let project = Project::new(
        "global-name",
        &["no-deprecated"],
        &[
            (
                "src/a.d.ts",
                "declare function a(): void;\nexport default a;\nexport as namespace a;\n",
            ),
            ("src/b.ts", "declare function a(): void;\na.size = 1;\n"),
        ],
    );
    project.lint();
    project.write("src/b.ts", "declare function a(): void;\na.size = 2;\n");
    project.lint();
}

/// A checker does not report the error of `src/a.ts` if it has checked `src/b.ts` before.
#[test]
fn an_error_in_a_file_that_imports_the_changed_one_stays() {
    let b = "import { api } from './a';\nexport type Id = number;\nexport const x = api.all.missing.simple;\n";
    let mut project = Project::new(
        "import-cycle",
        &["no-deprecated"],
        &[
            (
                "src/a.ts",
                "import type { Id } from './b';\nexport const api = {\n  all: {\n    one: {\n      run: (id: Id) => api.all.missing.run(id),\n    },\n  },\n};\n",
            ),
            ("src/b.ts", b),
        ],
    );
    project.has_one_checker = true;
    let first = project.lint();
    assert!(first.on("src/a.ts").iter().any(|error| error.contains("TS2339")));
    project.write("src/b.ts", &format!("{b}export function inner() {{ return 1; }}\n"));
    assert_eq!(project.lint().on("src/a.ts"), first.on("src/a.ts"));
}

// Content-mapped files (testdata/contentmapper/lint-mapper): a rule report moves to the original file when both its
// ends map into the original text, and is dropped when it is on code that the mapper generated. Without
// `--runExternalCode`, the TS18068 error of a tsconfig with `contentMappers` does not stop its program. Needs `node`.

use std::path::{Path, PathBuf};
use std::process::Command;

use tsrs_core::json::Value;
use tsrs_lint::protocol::{self, MessageType};

use super::headless::run;

const A_CMP: &str = "// ünïcödé: UTF-8 and UTF-16 offsets differ\nasync function load(): Promise<void> {}\nload();\n//!on load\n";
const B_CMP: &str =
    "export const x = 1;\n//!supplemental\nasync function later(): Promise<void> {}\nlater();\n";
const INDEX_TS: &str = "async function f(): Promise<void> {}\nf();\n";
const WITH_MAPPER: &str = r#"{"compilerOptions":{"strict":true,"noEmit":true,"module":"esnext","target":"es2022","types":[]},"contentMappers":[{"package":"lint-mapper","extensions":[".cmp"]}],"include":["src"]}"#;
const WITHOUT_MAPPER: &str = r#"{"compilerOptions":{"strict":true,"noEmit":true,"module":"esnext","target":"es2022","types":[]},"include":["src"]}"#;

fn has_node() -> bool {
    Command::new("node").arg("--version").output().is_ok_and(|output| output.status.success())
}

fn project(name: &str, tsconfig: &str) -> PathBuf {
    project_with_files(
        name,
        tsconfig,
        &[("src/a.cmp", A_CMP), ("src/b.cmp", B_CMP), ("src/index.ts", INDEX_TS)],
    )
}

fn project_with_files(name: &str, tsconfig: &str, files: &[(&str, &str)]) -> PathBuf {
    let base = std::env::current_dir().unwrap().join("target/lint-content-mapper").join(name);
    let _ = std::fs::remove_dir_all(&base);
    let mapper = base.join("node_modules/lint-mapper");
    std::fs::create_dir_all(&mapper).unwrap();
    std::fs::create_dir_all(base.join("src/child")).unwrap();
    let testdata =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/contentmapper/lint-mapper");
    for file in ["package.json", "mapper.mjs"] {
        std::fs::copy(testdata.join(file), mapper.join(file)).unwrap();
    }
    std::fs::write(base.join("tsconfig.json"), tsconfig).unwrap();
    for (file, text) in files {
        std::fs::write(base.join(file), text).unwrap();
    }
    base
}

fn payload(base: &Path, report_semantic: bool, report_notices: bool) -> Value {
    payload_for_files(
        base,
        &["src/a.cmp", "src/b.cmp", "src/index.ts"],
        report_semantic,
        report_notices,
    )
}

fn payload_for_files(
    base: &Path,
    files: &[&str],
    report_semantic: bool,
    report_notices: bool,
) -> Value {
    payload_for_rules(
        base,
        files,
        &["no-floating-promises", "no-misused-promises"],
        report_semantic,
        report_notices,
    )
}

fn payload_for_rules(
    base: &Path,
    files: &[&str],
    rules: &[&str],
    report_semantic: bool,
    report_notices: bool,
) -> Value {
    let files: Vec<Value> = files
        .iter()
        .map(|file| Value::String(base.join(file).to_string_lossy().into_owned()))
        .collect();
    let rules: Vec<Value> = rules
        .iter()
        .map(|rule| protocol::object([("name", Value::String((*rule).into()))]))
        .collect();
    protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(files)),
                ("rules", Value::Array(rules)),
            ])]),
        ),
        ("report_semantic", Value::Bool(report_semantic)),
        ("report_notices", Value::Bool(report_notices)),
    ])
}

fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    let Value::Object(object) = value else { panic!("not an object: {value:?}") };
    object.get(key).unwrap_or(&Value::Null)
}

fn string(value: &Value) -> &str {
    if let Value::String(s) = value { s } else { "" }
}

fn number(value: &Value) -> u32 {
    match value {
        Value::Integer(n) => u32::try_from(*n).unwrap(),
        Value::Number(n) => *n as u32,
        _ => panic!("not a number: {value:?}"),
    }
}

/// One line per frame: the file, the rule or message id, the original text of the range, and the number of labels,
/// fixes and suggestions.
fn describe(base: &Path, frames: &[(u8, Value)]) -> Vec<String> {
    frames
        .iter()
        .map(|(kind, value)| {
            if *kind == MessageType::Notice as u8 {
                return format!(
                    "notice {} {} {:?}",
                    string(field(value, "id")),
                    string(field(value, "tsconfig"))
                        .strip_prefix(&*base.to_string_lossy())
                        .unwrap(),
                    field(value, "extensions")
                );
            }
            assert_eq!(*kind, MessageType::Diagnostic as u8, "{value:?}");
            let path = string(field(value, "file_path"));
            let text = std::fs::read_to_string(path).unwrap();
            let range = field(value, "range");
            let excerpt = if *range == Value::Null {
                "<no range>".to_owned()
            } else {
                format!(
                    "{:?}",
                    &text[number(field(range, "pos")) as usize
                        ..number(field(range, "end")) as usize]
                )
            };
            let rule = field(value, "rule");
            let id = if *rule == Value::Null {
                string(field(field(value, "message"), "id"))
            } else {
                string(rule)
            };
            let count = |key| match field(value, key) {
                Value::Array(items) => items.len(),
                _ => 0,
            };
            format!(
                "{} {id} {excerpt} labels={} fixes={} suggestions={}",
                path.strip_prefix(&*base.to_string_lossy()).unwrap(),
                count("labeled_ranges"),
                count("fixes"),
                count("suggestions")
            )
        })
        .collect()
}

#[test]
fn rule_reports_move_to_the_original_file_or_are_dropped() {
    if !has_node() {
        return;
    }
    let base = project("reports", WITH_MAPPER);
    let (status, frames) =
        run(&payload(&base, false, true), &["--runExternalCode", "--fix", "--fix-suggestions"]);
    assert_eq!(status, 0, "{frames:?}");
    // Not reported: `__gen();` in the synthesized prefix, and the arrow function in `__on(() => load());`, which is
    // inside the atom that maps to `load` in `//!on load`.
    assert_eq!(
        describe(&base, &frames),
        [
            "/src/a.cmp no-floating-promises \"load()\" labels=1 fixes=0 suggestions=0",
            "/src/b.cmp no-floating-promises \"later()\" labels=1 fixes=0 suggestions=0",
            "/src/index.ts no-floating-promises \"f()\" labels=1 fixes=0 suggestions=2",
        ]
    );
}

#[test]
fn type_errors_without_an_original_location_are_grouped_at_the_start_of_the_file() {
    if !has_node() {
        return;
    }
    let base = project("type-errors", WITH_MAPPER);
    let (status, frames) = run(&payload(&base, true, true), &["--runExternalCode"]);
    assert_eq!(status, 0, "{frames:?}");
    let described = describe(&base, &frames);
    for file in ["/src/a.cmp", "/src/b.cmp"] {
        assert!(
            described.contains(&format!("{file} TS2882 \"\" labels=0 fixes=0 suggestions=0")),
            "{described:#?}"
        );
    }
    let grouped = frames
        .iter()
        .find(|(_, value)| string(field(field(value, "message"), "id")) == "TS2882")
        .unwrap();
    let help = string(field(field(&grouped.1, "message"), "help"));
    assert!(help.contains("code generated by the content mapper 'lint-mapper@1.0.0'"), "{help}");
    assert!(help.contains("Generated code: `import \"./missing-generated-module\";`"), "{help}");
}

#[test]
fn without_run_external_code_the_program_runs_without_its_mappers() {
    if !has_node() {
        return;
    }
    let base = project("no-flag", WITH_MAPPER);
    for report_notices in [true, false] {
        let (status, frames) = run(&payload(&base, false, report_notices), &[]);
        assert_eq!(status, 0, "{frames:?}");
        let mut expected = vec![
            "/src/index.ts no-floating-promises \"f()\" labels=1 fixes=0 suggestions=0".to_owned(),
        ];
        if report_notices {
            expected.insert(
                0,
                "notice content-mappers-require-run-external-code /tsconfig.json Array([String(\".cmp\")])"
                    .to_owned(),
            );
        }
        assert_eq!(describe(&base, &frames), expected);
    }
}

#[test]
fn files_that_no_mapper_transforms_are_skipped() {
    if !has_node() {
        return;
    }
    let base = project("no-mapper", WITHOUT_MAPPER);
    let (status, frames) = run(&payload(&base, true, true), &["--runExternalCode"]);
    assert_eq!(status, 0, "{frames:?}");
    assert_eq!(
        describe(&base, &frames),
        ["/src/index.ts no-floating-promises \"f()\" labels=1 fixes=0 suggestions=0"]
    );
}

#[test]
fn a_failed_content_mapper_is_reported_and_its_program_is_not_linted() {
    if !has_node() {
        return;
    }
    // Five failed transforms disable the mapper (TS18070). `tsc` reports no type errors after this, and which files
    // were mapped depends on the order of loading, so the program is not linted, also not `index.ts`.
    let broken = "export const x = 1;\n//!invalid-mapping\n";
    let mut files = vec![("src/a.cmp", A_CMP), ("src/index.ts", INDEX_TS)];
    let names = ["src/b1.cmp", "src/b2.cmp", "src/b3.cmp", "src/b4.cmp", "src/b5.cmp"];
    files.extend(names.iter().map(|name| (*name, broken)));
    let base = project_with_files("failed-mapper", WITH_MAPPER, &files);
    let mut paths = vec!["src/a.cmp", "src/index.ts"];
    paths.extend(names);
    let (status, frames) =
        run(&payload_for_files(&base, &paths, false, true), &["--runExternalCode"]);
    assert_eq!(status, 0, "{frames:?}");
    assert_eq!(
        describe(&base, &frames),
        ["/tsconfig.json tsconfig-error <no range> labels=0 fixes=0 suggestions=0"]
    );
    let help = string(field(field(&frames[0].1, "message"), "help"));
    assert_eq!(help, "The content mapper 'lint-mapper' failed 5 times and will not be used.");
}

#[test]
fn a_rule_report_on_generated_code_between_two_mappings_is_dropped() {
    if !has_node() {
        return;
    }
    // `$gen` becomes the synthesized `__gen()`, which no mapping covers. The report on `__gen()` starts where one
    // mapping ends and ends where the next one starts, so both of its ends map, but it covers only generated code.
    // The Vue mapper does this for `useTemplateRef("box")`: a generated `{} as any` replaces `"box"`, and
    // `no-unsafe-type-assertion` reported it at `"box"`. A report that also covers mapped code is kept.
    let base = project_with_files(
        "generated-gap",
        WITH_MAPPER,
        &[("src/c.cmp", "export {};\n$gen;\n$gen.then(() => {});\n")],
    );
    let (status, frames) =
        run(&payload_for_files(&base, &["src/c.cmp"], false, true), &["--runExternalCode"]);
    assert_eq!(status, 0, "{frames:?}");
    assert_eq!(
        describe(&base, &frames),
        ["/src/c.cmp no-floating-promises \"$gen.then(() => {})\" labels=1 fixes=0 suggestions=0"]
    );
}

#[test]
fn a_rule_report_that_starts_in_an_ignore_directive_is_dropped() {
    if !has_node() {
        return;
    }
    // The compiler drops type errors that start in the virtual range of a mapper's Ignore directive, and tsrs-lint
    // drops rule reports there too. `//!call load` and `//!ignored-call load` give the same mapped statement
    // `load();`, and only the second one has an Ignore directive, as the Vue mapper marks the generated slot
    // destructuring of a component: `unbound-method` reported it on the `<` of each component tag. A user directive
    // (`//!ignore-next-line`, like `@vue-ignore`) also drops the rule reports on the next line.
    let base = project_with_files(
        "ignore-directives",
        WITH_MAPPER,
        &[(
            "src/d.cmp",
            "async function load(): Promise<void> {}\n//!call load\n//!ignored-call load\n//!ignore-next-line\nload();\nload();\n",
        )],
    );
    let (status, frames) =
        run(&payload_for_files(&base, &["src/d.cmp"], false, true), &["--runExternalCode"]);
    assert_eq!(status, 0, "{frames:?}");
    assert_eq!(
        describe(&base, &frames),
        [
            "/src/d.cmp no-floating-promises \"load()\" labels=1 fixes=0 suggestions=0",
            "/src/d.cmp no-floating-promises \"load\" labels=1 fixes=0 suggestions=0",
        ]
    );
}

#[test]
fn a_rule_skips_a_throw_that_the_mapper_wrote() {
    if !has_node() {
        return;
    }
    // `$return` becomes the synthesized `throw`, which no mapping covers, as astro2tsx turns each top-level `return`
    // of the frontmatter into `throw`. The thrown expression is still the user's text, so the report on it maps into
    // the original file: `only-throw-error` reported `{ status: 404 }` and `log()`. For `$return;` the mapper writes
    // `throw undefined`, and the report on the statement mapped to `$return;` through the end of the mapping before
    // it. The verdict of the rule depends on a `throw` keyword that the user did not write, so the rule asks
    // `RuleContext::is_first_token_mapper_written`. The same holds for `no-confusing-void-expression` on `log()`: the
    // "other expression" that uses the void value is the `throw` that the mapper wrote. A `throw` that the user wrote
    // is still reported.
    let base = project_with_files(
        "mapper-written-throw",
        WITH_MAPPER,
        &[(
            "src/e.cmp",
            "declare const id: string | undefined;\nfunction log(): void {}\nif (!id) {\n  $return { status: 404 };\n}\nif (id === 'skip') {\n  $return;\n}\nif (id === 'log') {\n  $return log();\n}\nexport function user(): never {\n  throw 'a string';\n}\n",
        )],
    );
    let payload = payload_for_rules(
        &base,
        &["src/e.cmp"],
        &["only-throw-error", "no-confusing-void-expression"],
        false,
        true,
    );
    let (status, frames) = run(&payload, &["--runExternalCode"]);
    assert_eq!(status, 0, "{frames:?}");
    assert_eq!(
        describe(&base, &frames),
        ["/src/e.cmp only-throw-error \"'a string'\" labels=0 fixes=0 suggestions=0"]
    );
}

#[test]
fn a_rule_skips_a_return_that_the_mapper_wrote() {
    if !has_node() {
        return;
    }
    // `//!handler second()` becomes `__on(() => { return (second()); });`. `second()` is mapped verbatim, and the code
    // around it is mapped as two atoms to `handler`, as the Vue mapper wraps the inline handler of
    // `@click="select(item)"` and maps the wrapper to the tag name. `no-confusing-void-expression` reported the user's
    // `second()` as a returned void expression, but the user wrote no `return`. The keyword is inside an atom, not in
    // a gap between the mappings: text inside an atom is also text that the mapper wrote. A `return` that the user
    // wrote is still reported.
    let base = project_with_files(
        "mapper-written-return",
        WITH_MAPPER,
        &[(
            "src/f.cmp",
            "function first(): void {}\nfunction second(): void {}\nexport function user(): void {\n  return first();\n}\n//!handler second()\n",
        )],
    );
    let payload =
        payload_for_rules(&base, &["src/f.cmp"], &["no-confusing-void-expression"], false, true);
    let (status, frames) = run(&payload, &["--runExternalCode"]);
    assert_eq!(status, 0, "{frames:?}");
    assert_eq!(
        describe(&base, &frames),
        ["/src/f.cmp no-confusing-void-expression \"first()\" labels=0 fixes=0 suggestions=0"]
    );
}

#[test]
fn a_rule_skips_a_logical_operator_that_the_mapper_wrote() {
    if !has_node() {
        return;
    }
    // `//!tags || Comp` becomes `void (Comp || Comp);`, with both `Comp`s mapped verbatim and the `||` in no mapping, as
    // the Vue mapper writes `<Comp>text</Comp>` as one reference for each tag, joined by `||`. `Comp` is an object, so
    // `no-unnecessary-condition` and `strict-boolean-expressions` reported the left `Comp` as always truthy, at the
    // user's tag name, but the user wrote no condition. The verdict depends on the `||`, so the rules ask
    // `RuleContext::is_first_token_mapper_written` for the operator. The same holds for a `&&` that the mapper wrote.
    // A `||` that the user wrote is still reported.
    let base = project_with_files(
        "mapper-written-logical-operator",
        WITH_MAPPER,
        &[(
            "src/g.cmp",
            "const Comp = { name: 'Comp' };\nconst user = { a: 1 };\nexport const both = user || 'x';\n//!tags || Comp\n//!tags && Comp\n",
        )],
    );
    let payload = payload_for_rules(
        &base,
        &["src/g.cmp"],
        &["no-unnecessary-condition", "strict-boolean-expressions"],
        false,
        true,
    );
    let (status, frames) = run(&payload, &["--runExternalCode"]);
    assert_eq!(status, 0, "{frames:?}");
    assert_eq!(
        describe(&base, &frames),
        [
            "/src/g.cmp no-unnecessary-condition \"user\" labels=0 fixes=0 suggestions=0",
            "/src/g.cmp strict-boolean-expressions \"user\" labels=0 fixes=0 suggestions=0",
        ]
    );
}

#[test]
fn unbound_method_skips_a_reference_that_goes_into_a_call_that_the_mapper_wrote() {
    if !has_node() {
        return;
    }
    // `//!outlet box.open` becomes `__on(box.open);`, with `box.` mapped as one atom to `box.open`, `open` mapped
    // verbatim, and `__on(` in no mapping, as the Vue mapper writes `<slot name="open" />` as
    // `__VLS_asFunctionalSlot(__VLS_slots.open)`. `unbound-method` reported the method reference at the user's slot
    // name, but the user wrote only the name: the mapper wrote the call and the object. A reference is still reported
    // if the user wrote the callee (`keep(box.close)`, and `$ctx.keep($ctx.open)`, where the mapper wrote only the
    // object), or the object (`//!pass box.toggle` becomes `__on(box.toggle);`, as svelte2tsx writes
    // `<Child on:toggle={box.toggle} />` as a call of `$on` that it wrote).
    let base = project_with_files(
        "mapper-written-call",
        WITH_MAPPER,
        &[(
            "src/g.cmp",
            "declare const box: { open(): void; close(): void; toggle(): void };\ndeclare const __ctx: { keep(cb: () => void): void; open(): void };\ndeclare function keep(cb: () => void): void;\nkeep(box.close);\n$ctx.keep($ctx.open);\n//!outlet box.open\n//!pass box.toggle\n",
        )],
    );
    let payload = payload_for_rules(&base, &["src/g.cmp"], &["unbound-method"], false, true);
    let (status, frames) = run(&payload, &["--runExternalCode"]);
    assert_eq!(status, 0, "{frames:?}");
    assert_eq!(
        describe(&base, &frames),
        [
            "/src/g.cmp unbound-method \"box.close\" labels=1 fixes=0 suggestions=0",
            "/src/g.cmp unbound-method \"open\" labels=1 fixes=0 suggestions=0",
            "/src/g.cmp unbound-method \"box.toggle\" labels=1 fixes=0 suggestions=0",
        ]
    );
}

#[test]
fn unbound_method_skips_a_binding_pattern_that_the_mapper_wrote() {
    if !has_node() {
        return;
    }
    // `//!take show` becomes `const { show: __take0 } = __slots;`, with only `show` mapped verbatim, as the Vue mapper
    // writes `<template #show>` in a parent component. `unbound-method` reported the slot name, but the user wrote no
    // destructuring: the mapper wrote the `{` and the local name. A binding that the user wrote is still reported:
    // a pattern inside code that the mapper wrote (`//!params { item, open }` becomes
    // `const [{ item, open }] = __params;`, as the Vue mapper copies the slot props pattern of
    // `<template #row="{ item, open }">`), and a local name after a `{` that the mapper wrote (`//!let ping` becomes
    // `const {ping,} = __slots;`, as svelte2tsx writes `<Child let:ping>`).
    let base = project_with_files(
        "mapper-written-pattern",
        WITH_MAPPER,
        &[(
            "src/g.cmp",
            "declare const __slots: { show(): void; hide(): void; ping(): void };\ndeclare const __params: [{ item: string; open(): void }];\nconst { hide } = __slots;\n//!take show\n//!params { item, open }\n//!let ping\n",
        )],
    );
    let payload = payload_for_rules(&base, &["src/g.cmp"], &["unbound-method"], false, true);
    let (status, frames) = run(&payload, &["--runExternalCode"]);
    assert_eq!(status, 0, "{frames:?}");
    assert_eq!(
        describe(&base, &frames),
        [
            "/src/g.cmp unbound-method \"hide\" labels=0 fixes=0 suggestions=0",
            "/src/g.cmp unbound-method \"open\" labels=0 fixes=0 suggestions=0",
            "/src/g.cmp unbound-method \"ping\" labels=0 fixes=0 suggestions=0",
        ]
    );
}

#[test]
fn two_copies_of_the_same_original_text_give_one_report() {
    if !has_node() {
        return;
    }
    // `//!twice box['mode']` becomes the two statements `box['mode'];`, both mapped verbatim to `box['mode']`, as the
    // Vue mapper copies the value of `v-model="form.flags['mode']"` on a component to a read and a write, and also
    // repeats it in the supplemental output when `//!supplemental` is present. `dot-notation` reports each copy, and
    // all copies move to the same original range: only the first is kept. Reports at different original ranges are all
    // kept.
    let base = project_with_files(
        "two-copies",
        WITH_MAPPER,
        &[(
            "src/g.cmp",
            "declare const box: { mode: number; size: number };\nbox['size'];\n//!twice box['mode']\n//!supplemental\ndeclare const box: { mode: number };\n",
        )],
    );
    let payload = payload_for_rules(&base, &["src/g.cmp"], &["dot-notation"], false, true);
    let (status, frames) = run(&payload, &["--runExternalCode"]);
    assert_eq!(status, 0, "{frames:?}");
    assert_eq!(
        describe(&base, &frames),
        [
            "/src/g.cmp dot-notation \"'size'\" labels=0 fixes=0 suggestions=0",
            "/src/g.cmp dot-notation \"'mode'\" labels=0 fixes=0 suggestions=0",
        ]
    );
}

#[test]
fn dot_notation_skips_brackets_that_the_mapper_wrote() {
    if !has_node() {
        return;
    }
    // `//!slot` becomes `__slots['default'];`, mapped as atoms to `slot`, as the Vue mapper writes the default slot of
    // `<slot />` and maps it to the tag. `dot-notation` reported `'default'` at the tag, but the user wrote no
    // brackets. A key in brackets that the user wrote is still reported, also when the mapper changed its spelling
    // (`'$camel(on-close)'` becomes `'onClose'`).
    let base = project_with_files(
        "mapper-written-key",
        WITH_MAPPER,
        &[(
            "src/h.cmp",
            "declare const __slots: { default: () => void; header: () => void; onClose: () => void };\n__slots['header'];\n__slots['$camel(on-close)'];\n//!slot\n",
        )],
    );
    let payload = payload_for_rules(&base, &["src/h.cmp"], &["dot-notation"], false, true);
    let (status, frames) = run(&payload, &["--runExternalCode"]);
    assert_eq!(status, 0, "{frames:?}");
    assert_eq!(
        describe(&base, &frames),
        [
            "/src/h.cmp dot-notation \"'header'\" labels=0 fixes=0 suggestions=0",
            "/src/h.cmp dot-notation \"'$camel(on-close)'\" labels=0 fixes=0 suggestions=0",
        ]
    );
}

#[test]
fn no_unsafe_member_access_skips_a_property_access_that_the_mapper_added() {
    if !has_node() {
        return;
    }
    // `member$value` becomes `member.value`, with `value` mapped as an atom to `member`, as the Vue mapper reads a ref
    // in a template. For `member.foo` on an `any` ref, the rule reported the `.value` at `member`, and not `.foo`,
    // because it reports only the first unsafe access of a chain. The added access is not reported now, and the user's
    // next access is checked as the first one. After an unsafe access that the user wrote (`.x`), the chain stays
    // unsafe across an added access. A name that the mapper wrote for other original text is the user's access
    // (`$camel(on-close)` becomes `onClose`), so it is still reported.
    let base = project_with_files(
        "mapper-added-access",
        WITH_MAPPER,
        &[(
            "src/i.cmp",
            "declare const anyValue: any;\nconst member = anyValue;\nmember$value.foo;\nmember$value;\nanyValue.bar;\nanyValue.x$value.y;\nanyValue.$camel(on-close);\n",
        )],
    );
    let payload =
        payload_for_rules(&base, &["src/i.cmp"], &["no-unsafe-member-access"], false, true);
    let (status, frames) = run(&payload, &["--runExternalCode"]);
    assert_eq!(status, 0, "{frames:?}");
    assert_eq!(
        describe(&base, &frames),
        [
            "/src/i.cmp no-unsafe-member-access \"foo\" labels=0 fixes=0 suggestions=0",
            "/src/i.cmp no-unsafe-member-access \"bar\" labels=0 fixes=0 suggestions=0",
            "/src/i.cmp no-unsafe-member-access \"x\" labels=0 fixes=0 suggestions=0",
            "/src/i.cmp no-unsafe-member-access \"on-close\" labels=0 fixes=0 suggestions=0",
        ]
    );
}

#[test]
fn messages_show_the_text_that_the_user_wrote() {
    if !has_node() {
        return;
    }
    // `$ctx.k` becomes `__ctx.k`, with `__ctx.` an atom that maps to `k` and `k` verbatim, as the Vue mapper writes
    // `__VLS_ctx.k` for `k` in a template. The messages named `__ctx.k`, which the user did not write. If the verbatim
    // text is not all of the user's text, the message keeps the linted text: `user.$camel(nick-name)` becomes
    // `user.nickName`, and its verbatim text `user.` would name a different expression.
    let base = project_with_files(
        "message-text",
        WITH_MAPPER,
        &[(
            "src/j.cmp",
            "declare const __ctx: { k: any; name: string; obj: { a: number } };\ndeclare const anyValue: any;\ndeclare const record: Record<string, number>;\ndeclare const user: { nickName: string };\nrecord[$ctx.k];\nanyValue[$ctx.name];\nString($ctx.obj);\nanyValue[user.$camel(nick-name)];\n",
        )],
    );
    let payload = payload_for_rules(
        &base,
        &["src/j.cmp"],
        &["no-unsafe-member-access", "no-base-to-string"],
        false,
        true,
    );
    let (status, frames) = run(&payload, &["--runExternalCode"]);
    assert_eq!(status, 0, "{frames:?}");
    let messages: Vec<_> = frames
        .iter()
        .map(|(_, value)| string(field(field(value, "message"), "description")))
        .collect();
    assert_eq!(
        messages,
        [
            "Computed name [k] resolves to an `any` value.",
            "Unsafe member access [name] on an `any` value.",
            "'obj' will use Object's default stringification format ('[object Object]') when stringified.",
            "Unsafe member access [user.nickName] on an `any` value.",
        ]
    );
}

#[test]
fn messages_show_the_name_of_a_binding_that_the_mapper_wrote_with_value() {
    if !has_node() {
        return;
    }
    // `//!unref note` makes the mapper write `note.value` as one atom for `note`, as `@vue/content-mapper`
    // 4.0.0-alpha.5 does. The declarations are in a `.d.ts` file, so that the mapper does not rewrite them. In
    // `key('R&amp;D')`, the atom `&D')` does not start with its original text `&amp`, so the message keeps the linted
    // text. The atom ends at `)`, so that all of it is in the reported range and the spelling check decides the
    // message.
    let base = project_with_files(
        "message-text-value",
        WITH_MAPPER,
        &[
            (
                "src/v.d.ts",
                "declare const note: { value: any };\ndeclare const list: { value: Record<string, number> };\ndeclare const kind: string;\ndeclare const offset: number;\ndeclare const anyValue: any;\ndeclare const record: Record<string, number>;\ndeclare function key(s: string): any;\n",
            ),
            (
                "src/v.cmp",
                "//!unref note\n//!unref list\nrecord[note.visibility];\nanyValue[kind as keyof typeof list];\nrecord[offset + note.visibility];\nrecord[key('R&amp;D')];\n",
            ),
        ],
    );
    let payload =
        payload_for_rules(&base, &["src/v.cmp"], &["no-unsafe-member-access"], false, true);
    let (status, frames) = run(&payload, &["--runExternalCode"]);
    assert_eq!(status, 0, "{frames:?}");
    let messages: Vec<_> = frames
        .iter()
        .map(|(_, value)| string(field(field(value, "message"), "description")))
        .collect();
    assert_eq!(
        messages,
        [
            "Computed name [note.visibility] resolves to an `any` value.",
            "Unsafe member access .visibility on an `any` value.",
            "Unsafe member access [kind as keyof typeof list] on an `any` value.",
            "Computed name [offset + note.visibility] resolves to an `any` value.",
            "Unsafe member access .visibility on an `any` value.",
            "Computed name [key('R&D')] resolves to an `any` value.",
        ]
    );
}

#[test]
fn without_run_external_code_a_mapped_file_in_files_does_not_stop_its_program() {
    if !has_node() {
        return;
    }
    // Without its content mappers, the compiler reports TS6054 (unsupported extension) for a file of a mapper
    // extension that `files` lists. That error stopped the whole program, so `index.ts` lost its report. Now the file
    // is skipped, as a file that `include` matches.
    let tsconfig = r#"{"compilerOptions":{"strict":true,"noEmit":true,"module":"esnext","target":"es2022","types":[]},"contentMappers":[{"package":"lint-mapper","extensions":[".cmp"]}],"files":["src/a.cmp","src/index.ts"]}"#;
    let base = project_with_files(
        "mapped-file-in-files",
        tsconfig,
        &[("src/a.cmp", A_CMP), ("src/index.ts", INDEX_TS)],
    );
    let (status, frames) =
        run(&payload_for_files(&base, &["src/a.cmp", "src/index.ts"], false, true), &[]);
    assert_eq!(status, 0, "{frames:?}");
    assert_eq!(
        describe(&base, &frames),
        [
            "notice content-mappers-require-run-external-code /tsconfig.json Array([String(\".cmp\")])",
            "/src/index.ts no-floating-promises \"f()\" labels=1 fixes=0 suggestions=0",
        ]
    );
}

#[test]
fn a_supplemental_output_is_type_checked_once_across_programs() {
    if !has_node() {
        return;
    }
    // `src/child/tsconfig.json` sorts before `tsconfig.json`, so its program runs first. It imports `b.cmp`, which
    // the root program owns. The whole-program pass of the child program skipped `b.cmp` but checked its
    // supplemental output, and the root program checked that output again: the type error was reported twice.
    let child = r#"{"compilerOptions":{"strict":true,"noEmit":true,"module":"esnext","target":"es2022","types":[]},"contentMappers":[{"package":"lint-mapper","extensions":[".cmp"]}],"include":["."]}"#;
    let root = r#"{"compilerOptions":{"strict":true,"noEmit":true,"module":"esnext","target":"es2022","types":[]},"contentMappers":[{"package":"lint-mapper","extensions":[".cmp"]}],"files":["src/b.cmp"]}"#;
    let base = project_with_files(
        "supplemental-once",
        root,
        &[
            ("src/b.cmp", "export const x = 1;\n//!supplemental\nexport const y: string = 1;\n"),
            ("src/child/tsconfig.json", child),
            ("src/child/index.ts", "import { x } from \"../b.cmp\";\nexport const z = x;\n"),
        ],
    );
    let (status, frames) = run(
        &payload_for_files(&base, &["src/b.cmp", "src/child/index.ts"], true, true),
        &["--runExternalCode"],
    );
    assert_eq!(status, 0, "{frames:?}");
    assert_eq!(
        describe(&base, &frames),
        [
            "/src/b.cmp TS2882 \"\" labels=0 fixes=0 suggestions=0",
            "/src/b.cmp TS2322 \"y\" labels=0 fixes=0 suggestions=0",
        ]
    );
}

#[test]
fn a_report_on_the_whole_file_is_kept() {
    if !has_node() {
        return;
    }
    // A rule reports `0..0` for the whole file: `strict-boolean-expressions` without `strictNullChecks`, and
    // `consistent-type-exports` for several type exports, with a label on each. Offset 0 of the virtual text is
    // generated code, so both reports were dropped. An Ignore directive at offset 0 does not drop them either. The
    // supplemental output runs the same rules, and equal reports on the whole file without labels are emitted only once
    // across the outputs of one file.
    let tsconfig = WITH_MAPPER.replace(r#""strict":true"#, r#""strict":false"#);
    let text = "//!ignore-prefix\ntype A = 1;\ntype B = 2;\nconst v = 3;\nexport { A, B, v };\n//!supplemental\nexport {};\n";
    let base = project_with_files("whole-file", &tsconfig, &[("src/f.cmp", text)]);
    let payload = payload_for_rules(
        &base,
        &["src/f.cmp"],
        &["consistent-type-exports", "strict-boolean-expressions"],
        false,
        true,
    );
    let (status, frames) = run(&payload, &["--runExternalCode"]);
    assert_eq!(status, 0, "{frames:?}");
    assert_eq!(
        describe(&base, &frames),
        [
            "/src/f.cmp strict-boolean-expressions \"\" labels=0 fixes=0 suggestions=0",
            "/src/f.cmp consistent-type-exports \"\" labels=2 fixes=0 suggestions=0",
        ]
    );
    let report = &frames[1].1;
    let range = field(report, "range");
    assert_eq!((number(field(range, "pos")), number(field(range, "end"))), (0, 0));
    let Value::Array(labels) = field(report, "labeled_ranges") else { panic!("{report:?}") };
    let labels: Vec<_> = labels
        .iter()
        .map(|label| {
            let range = field(label, "range");
            &text[number(field(range, "pos")) as usize..number(field(range, "end")) as usize]
        })
        .collect();
    assert_eq!(labels, ["A", "B"]);
}

#[test]
fn a_failed_transform_is_reported_when_only_rules_run() {
    if !has_node() {
        return;
    }
    // The error of a failed transform is a syntactic diagnostic of its empty placeholder. Without `--type-check`,
    // oxlint asks for no syntactic diagnostics, so the file got no report and no error.
    let base = project_with_files(
        "failed-transform-rules-only",
        WITH_MAPPER,
        &[("src/a.cmp", A_CMP), ("src/broken.cmp", "export const x = 1;\n//!invalid-mapping\n")],
    );
    let (status, frames) = run(
        &payload_for_files(&base, &["src/a.cmp", "src/broken.cmp"], false, true),
        &["--runExternalCode"],
    );
    assert_eq!(status, 0, "{frames:?}");
    assert_eq!(
        describe(&base, &frames),
        [
            "/src/a.cmp no-floating-promises \"load()\" labels=1 fixes=0 suggestions=0",
            "/src/broken.cmp TS18069 \"\" labels=0 fixes=0 suggestions=0",
        ]
    );
}

#[test]
fn unused_generated_declarations_are_not_reported_with_no_unused_locals() {
    if !has_node() {
        return;
    }
    // The test mapper prepends unused helper functions (`__gen`, `__on`) without an original location. As `tsc` does
    // in `filter_and_sort_diagnostics`, `noUnusedLocals` drops unmapped `reports_unnecessary` diagnostics instead of
    // grouping them at the start of the file, while still reporting unused declarations that the user wrote.
    let tsconfig =
        WITH_MAPPER.replace(r#""strict":true"#, r#""strict":true,"noUnusedLocals":true"#);
    let base = project_with_files(
        "no-unused-locals",
        &tsconfig,
        &[
            ("src/missing-generated-module.ts", "export {};\n"),
            ("src/unused.cmp", "const unused = 1;\nexport const used = 2;\n"),
        ],
    );
    let (status, frames) =
        run(&payload_for_files(&base, &["src/unused.cmp"], true, false), &["--runExternalCode"]);
    assert_eq!(status, 0, "{frames:?}");
    assert_eq!(
        describe(&base, &frames),
        ["/src/unused.cmp TS6133 \"unused\" labels=0 fixes=0 suggestions=0"]
    );
}

#[test]
fn an_incomplete_element_access_does_not_panic() {
    if !has_node() {
        return;
    }
    // In `bag[ ]`, the missing index expression ends before the space, while the next token `]` starts after it.
    let base = project_with_files(
        "incomplete-element-access",
        WITH_MAPPER,
        &[("src/incomplete.cmp", "declare const bag: any;\nbag[ ];\n")],
    );
    let payload = payload_for_rules(
        &base,
        &["src/incomplete.cmp"],
        &["no-unsafe-member-access"],
        false,
        true,
    );
    let (status, frames) = run(&payload, &["--runExternalCode"]);
    assert_eq!(status, 0, "{frames:?}");
    assert_eq!(
        describe(&base, &frames),
        [
            "/src/incomplete.cmp no-unsafe-member-access \"\" labels=0 fixes=0 suggestions=0",
            "/src/incomplete.cmp no-unsafe-member-access \"\" labels=0 fixes=0 suggestions=0",
        ]
    );
}

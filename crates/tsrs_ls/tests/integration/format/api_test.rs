use tsrs_ls::format::api::*;

use tsrs_ast::{Kind, Node, NodeFactoryHooks, is_statement, new_node_factory};
use tsrs_core::{LanguageVariant, P, ScriptKind, TextChange, Tristate};

use crate::astnav::tokens_test::{parse_for_test, repo_root};
use tsrs_ls::lsutil::{
    EditorSettings, FormatCodeSettings, IndentStyle, SemicolonPreference,
    get_default_format_code_settings,
};

// api_test.go:19
pub fn apply_bulk_edits(text: &str, edits: &[TextChange]) -> String {
    let mut b = String::with_capacity(text.len());
    let mut last_end = 0usize;
    for e in edits {
        let start = e.text_range.pos().expect_source("format edits have source positions") as usize;
        if start != last_end {
            b.push_str(&text[last_end..start]);
        }
        b.push_str(&e.new_text);

        last_end = e.text_range.end().expect_source("format edits have source positions") as usize;
    }
    b.push_str(&text[last_end..]);

    b
}

pub fn settings(
    tab_size: i32,
    indent_size: i32,
    base_indent_size: i32,
    convert_tabs_to_spaces: Tristate,
    customize: impl FnOnce(&mut FormatCodeSettings),
) -> FormatCodeSettings {
    let mut s = FormatCodeSettings {
        editor_settings: EditorSettings {
            tab_size,
            indent_size,
            base_indent_size,
            new_line_character: "\n".to_string(),
            convert_tabs_to_spaces,
            indent_style: IndentStyle::Smart,
            trim_trailing_whitespace: Tristate::True,
        },
        ..Default::default()
    };
    customize(&mut s);
    s
}

// api_test.go:37
#[test]
fn test_format_checker_ts() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let ctx = with_format_code_settings(
        &FormatContext::default(),
        settings(4, 4, 4, Tristate::True, |s| {
            s.insert_space_before_type_annotation = Tristate::True;
        }),
        "\n",
    );
    let file_path = repo_root().join("ts-ref/tsc/testdata/fixtures/compiler/checker.ts");
    let text = std::fs::read_to_string(file_path).unwrap();
    let source_file = parse_for_test(db, "/checker.ts", &text, ScriptKind::TS);
    let edits = format_document(&ctx, source_file);
    let new_text = apply_bulk_edits(&text, &edits);
    assert_ne!(new_text, "");
    assert_ne!(text, new_text);
}

fn visit_for_kind<'db>(
    node: P<'db, Node<'db>>,
    kind: Kind,
    fragment: &mut Option<P<'db, Node<'db>>>,
) -> bool {
    if node.kind() == kind {
        *fragment = Some(node);
        return true;
    }
    node.for_each_child(&mut |child| visit_for_kind(child, kind, fragment))
}

// api_test.go:69
#[test]
fn test_format_printed_fragment() {
    struct Case {
        name: &'static str,
        text: &'static str,
        kind: Kind,
        want: &'static str,
        semicolons: SemicolonPreference,
    }
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    #[expect(
        clippy::literal_string_with_formatting_args,
        reason = "The TypeScript source texts contain object type literals such as `{x:number}`."
    )]
    let cases = [
        Case {
            name: "class member",
            text: "class C { method(x:number){return x;} }",
            kind: Kind::MethodDeclaration,
            want: "method(x: number) { return x; }",
            semicolons: SemicolonPreference::Ignore,
        },
        Case {
            name: "case clause",
            text: "switch (x) { case 1: break; }",
            kind: Kind::CaseClause,
            want: "case 1: break;",
            semicolons: SemicolonPreference::Ignore,
        },
        Case {
            name: "type",
            text: "type T = {x:number};",
            kind: Kind::TypeLiteral,
            want: "{\n    x: number;\n}",
            semicolons: SemicolonPreference::Ignore,
        },
        Case {
            name: "import specifier",
            text: r#"import {x as y} from "m";"#,
            kind: Kind::ImportSpecifier,
            want: "x as y",
            semicolons: SemicolonPreference::Ignore,
        },
        Case {
            name: "trailing line comment",
            text: r#"import { x } from "m"; // comment"#,
            kind: Kind::ImportDeclaration,
            want: r#"import { x } from "m" // comment"#,
            semicolons: SemicolonPreference::Remove,
        },
        Case {
            name: "trailing block comment",
            text: r#"import { x } from "m"; /* comment */"#,
            kind: Kind::ImportDeclaration,
            want: r#"import { x } from "m" /* comment */"#,
            semicolons: SemicolonPreference::Remove,
        },
        Case {
            name: "multiline else branches",
            text: "function f() {\nif (a)\none();\nelse if (b)\ntwo();\nelse // comment\nthree();\n}",
            kind: Kind::FunctionDeclaration,
            want: "function f() {\n    if (a) one();\n    else if (b) two();\n    else // comment\n        three();\n}",
            semicolons: SemicolonPreference::Ignore,
        },
        Case {
            name: "else block trivia",
            text: "class C { method() {\nif (a) {\none();\n} else /* comment */ {\ntwo();\n}\n} }",
            kind: Kind::MethodDeclaration,
            want: "method() {\n    if (a) {\n        one();\n    } else /* comment */ {\n        two();\n    }\n}",
            semicolons: SemicolonPreference::Ignore,
        },
    ];
    for tt in cases {
        let source = parse_for_test(db, "/main.ts", tt.text, ScriptKind::TS);
        assert!(source.diagnostics().is_empty(), "{}: unexpected parse diagnostics", tt.name);
        let mut fragment = None;
        source.as_node().for_each_child(&mut |child| visit_for_kind(child, tt.kind, &mut fragment));
        let fragment = fragment.unwrap_or_else(|| panic!("{}: no {:?} node", tt.name, tt.kind));
        let factory = new_node_factory(db, NodeFactoryHooks::default());
        let (text, positioned) =
            tsrs_printer::print_and_position_node(&factory, fragment, Some(source), "\n", 4, None);
        let file = tsrs_printer::create_synthetic_source_file(
            &factory,
            &text,
            source.parse_options().clone(),
        );
        // A source-file context must remain a valid AST for ordinary consumers.
        file.as_node().for_each_child(&mut |child| {
            assert!(
                is_statement(child) || child.kind() == Kind::EndOfFile,
                "{}: invalid source-file child: {:?}",
                tt.name,
                child.kind()
            );
            false
        });
        let mut options = get_default_format_code_settings();
        options.semicolons = tt.semicolons;
        let ctx = with_format_code_settings(&FormatContext::default(), options, "\n");
        let edits =
            format_node_given_indentation(&ctx, positioned, file, LanguageVariant::Standard, 0, 0);
        assert_eq!(apply_bulk_edits(&text, &edits), tt.want, "{}", tt.name);
    }
}

// tsrs-only: a huge tab size (a client's `tabSize: 1e9`) indents by MAX_INDENT_SIZE columns per level instead of
// building gigabyte indentation strings.
#[test]
fn huge_indent_sizes_are_clamped() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let ctx = with_format_code_settings(
        &FormatContext::default(),
        settings(1_000_000_000, 1_000_000_000, 0, Tristate::True, |_| {}),
        "\n",
    );
    let text = "function f() {\nif(a) {\nb();\n}\n}\n";
    let source_file = parse_for_test(db, "/a.ts", text, ScriptKind::TS);
    let new_text = apply_bulk_edits(text, &format_document(&ctx, source_file));
    let pad = |level: usize| " ".repeat(level * MAX_INDENT_SIZE as usize);
    assert_eq!(
        new_text,
        format!("function f() {{\n{}if(a) {{\n{}b();\n{}}}\n}}\n", pad(1), pad(2), pad(1))
    );
}

// tsrs-only: a selection from a comment to inside the first token after more comments trims each line once. Go (and
// TypeScript) trimmed the lines after the first comment twice, sending the same delete edits twice.
#[test]
fn selection_trims_trailing_whitespace_once() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let ctx = with_format_code_settings(
        &FormatContext::default(),
        settings(4, 4, 0, Tristate::True, |_| {}),
        "\n",
    );
    let text = "/* a\n*/  \n\n \t\n// b\ndeclare module \"x\" { }\n";
    let source_file = parse_for_test(db, "/a.d.ts", text, ScriptKind::TS);
    let start = text.find("*/").unwrap() as u32;
    let end = text.find("declare").unwrap() as u32 + 4;
    let edits = format_selection(&ctx, source_file, start, end);
    let ranges: Vec<(u32, u32)> = edits.iter().map(|e| (e.pos(), e.end())).collect();
    let after_comment = text.find("*/").unwrap() as u32 + 2;
    let blank = text.find(" \t").unwrap() as u32;
    assert_eq!(ranges, vec![(after_comment, after_comment + 2), (blank, blank + 2)]);
    assert_eq!(apply_bulk_edits(text, &edits), "/* a\n*/\n\n\n// b\ndeclare module \"x\" { }\n");
}

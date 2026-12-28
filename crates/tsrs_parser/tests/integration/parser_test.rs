use tsrs_ast::NodeHandle as _;
use tsrs_ast::{Kind, NodeFlags, SourceFile, SourceFileParseOptions, SubtreeFacts};
use tsrs_core::{P, ScriptKind, get_script_kind_from_file_name, tspath};

use tsrs_parser::parse_source_file;

fn parse<'db>(db: tsrs_ast::Db<'db>, source: &str) -> P<'db, SourceFile<'db>> {
    parse_source_file(
        db,
        SourceFileParseOptions { file_name: "/a.ts".to_string(), ..Default::default() },
        source,
        ScriptKind::TS,
    )
}

#[test]
fn source_and_escaped_identifiers_keep_their_spans_and_context() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let source = r"async function f() { /*lead*/ f; \u0066  ; }";
    let file = parse(db, source);
    assert_eq!(file.diagnostics(), []);
    let function = file.statements().nodes()[0];
    let statements = function.body().unwrap().as_block().statements.nodes();
    assert_eq!(statements.len(), 2);
    for (&statement, expected) in statements.iter().zip([" /*lead*/ f", r" \u0066"]) {
        let name = statement.as_expression_statement().expression;
        assert_eq!(name.as_identifier().text(), "f");
        assert_eq!(name.parent(), Some(statement));
        assert!(name.flags().contains(NodeFlags::AwaitContext));
        let pos = name.loc().source_pos().unwrap() as usize;
        let end = name.loc().source_end().unwrap() as usize;
        assert_eq!(&source[pos..end], expected);
    }
}

#[test]
fn jsdoc_parameter_tag_has_type_annotation_node() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let file = parse(db, "/** @param {{ value: number }} options */\nfunction take(options) {}");
    let function = file.statements().nodes()[0];
    let jsdoc = function.jsdoc(Some(file.get()));
    let tags = jsdoc[0].as_jsdoc().tags().unwrap();
    let parameter = tags.nodes()[0];
    assert_eq!(parameter.kind(), Kind::JSDocParameterTag);
    assert!(parameter.type_node().is_some());
    assert_eq!(tsrs_ast::get_type_annotation_node(parameter), parameter.type_node());
}

#[test]
fn test_jsdoc_augments_heritage() {
    let db = &tsrs_ast::FileStorage::new(8192);

    for (name, expression, tag_name, augments) in [
        ("identifier", "A", "A", true),
        ("dotted name", "ns.A", "ns.A", true),
        ("call", "A.extend()", "A", true),
        ("mixin", "mixin(A)", "A", true),
        ("element access", "ns[\"A\"]", "A", true),
        ("conditional", "(cond ? A : A)", "A", true),
        ("parenthesized name", "(A)", "A", true),
        ("null", "null", "A", false),
        ("mismatched identifier", "A", "Other", false),
        ("mismatched dotted name", "ns.A", "ns.Other", false),
    ] {
        let source =
            format!("/** @extends {{{tag_name}<string>}} */\nclass B extends {expression} {{}}");
        let file = parse_source_file(
            db,
            SourceFileParseOptions { file_name: "/index.js".to_string(), ..Default::default() },
            &source,
            ScriptKind::JS,
        );
        assert!(file.diagnostics().is_empty(), "{name}: {:?}", file.diagnostics());
        let statements = file.statements().nodes();
        assert_eq!(statements.len(), 1, "{name}");
        let class = statements[0];
        assert_eq!(class.kind(), Kind::ClassDeclaration, "{name}");

        let base_type = tsrs_ast::get_class_extends_heritage_element(class).unwrap();
        let base = base_type.as_expression_with_type_arguments();
        assert_eq!(tsrs_scanner::get_text_of_node(base.expression), expression, "{name}");

        let jsdocs = class.jsdoc(Some(file.get()));
        assert_eq!(jsdocs.len(), 1, "{name}");
        let tags = jsdocs[0].as_jsdoc().tags().unwrap();
        assert_eq!(tags.nodes().len(), 1, "{name}");
        let tag = tags.nodes()[0];
        assert_eq!(tag.kind(), Kind::JSDocAugmentsTag, "{name}");
        let source_type_arguments = tag.class_name().type_arguments();
        assert_eq!(source_type_arguments.len(), 1, "{name}");
        let source_argument = source_type_arguments[0];

        let type_arguments = base.type_arguments.get();
        if augments {
            let type_arguments = type_arguments.unwrap();
            assert_eq!(type_arguments.nodes().len(), 1, "{name}");
            let argument = type_arguments.nodes()[0];
            assert_eq!(argument.kind(), Kind::StringKeyword, "{name}");
            assert!(argument.flags().contains(NodeFlags::Reparsed), "{name}");
            assert_eq!(argument.parent(), Some(base_type), "{name}");
            assert_eq!(tsrs_scanner::get_text_of_node(argument), "string", "{name}");
            assert_eq!(
                tsrs_ast::get_reparsed_node_for_node(source_argument),
                Some(argument),
                "{name}"
            );
        } else {
            assert!(type_arguments.is_none(), "{name}");
            assert_eq!(
                tsrs_ast::get_reparsed_node_for_node(source_argument),
                Some(source_argument),
                "{name}",
            );
        }
    }
}

#[test]
fn test_parse_static_source_phase_import() {
    let db = &tsrs_ast::FileStorage::new(8192);

    for (source, phase, binding) in [
        ("import source a from './a.wasm';", Kind::SourceKeyword, "a"),
        ("import source from from './a.js';", Kind::SourceKeyword, "from"),
        ("import source from './a.js';", Kind::Unknown, "source"),
        ("import s\\u006furce from './a.js';", Kind::Unknown, "source"),
    ] {
        let file = parse(db, source);
        assert!(file.diagnostics().is_empty(), "{source}");
        let statements = file.statements().nodes();
        assert_eq!(statements.len(), 1, "{source}");
        let import = statements[0].as_import_declaration();
        assert_eq!(tsrs_ast::is_source_phase_import(statements[0]), phase == Kind::SourceKeyword);
        let clause_node = import.import_clause().unwrap();
        let clause = clause_node.as_import_clause();
        assert_eq!(clause.phase_modifier(), phase, "{source}");
        assert_eq!(clause.name().unwrap().text(), binding, "{source}");
    }
}

#[test]
fn test_parse_invalid_static_source_phase_import_shape() {
    let db = &tsrs_ast::FileStorage::new(8192);

    for (source, has_name, has_named_bindings) in [
        ("import source './a.js';", false, false),
        ("import source * as a from './a.js';", false, true),
        ("import source { a } from './a.js';", false, true),
        ("import source a, { b } from './a.js';", true, true),
    ] {
        let file = parse(db, source);
        assert!(file.diagnostics().is_empty(), "{source}");
        let import = file.statements().nodes()[0].as_import_declaration();
        let clause_node = import.import_clause().unwrap();
        let clause = clause_node.as_import_clause();
        assert_eq!(clause.phase_modifier(), Kind::SourceKeyword, "{source}");
        assert_eq!(clause.name().is_some(), has_name, "{source}");
        assert_eq!(clause.named_bindings().is_some(), has_named_bindings, "{source}");
    }
}

#[test]
fn test_parse_source_as_import_equals_binding() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let file = parse(db, "import source = require('./a.js');");
    assert_eq!(file.diagnostics().len(), 0);
    let statement = file.statements().nodes()[0];
    assert_eq!(statement.kind(), Kind::ImportEqualsDeclaration);
    assert_eq!(statement.name().unwrap().text(), "source");
}

#[test]
fn test_parse_dynamic_source_phase_import() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let file = parse(db, "import.source('./a.wasm', { with: { type: 'webassembly' } });");
    assert_eq!(file.diagnostics().len(), 0);
    let statement = file.statements().nodes()[0];
    let call = statement.as_expression_statement().expression();
    assert!(tsrs_ast::is_import_call(call));
    assert!(tsrs_ast::is_source_phase_import_call(call));
    assert!(tsrs_ast::is_source_phase_import(call));
    assert!(call.subtree_facts().contains(SubtreeFacts::ContainsDynamicImport));
    assert!(file.as_node().flags().contains(NodeFlags::PossiblyContainsDynamicImport));
    assert!(!file.as_node().flags().contains(NodeFlags::PossiblyContainsImportMeta));
    assert!(file.external_module_indicator.get().is_none());
}

// parser_test.go: TestParseEscapedDynamicImportPhase
#[test]
fn test_parse_escaped_dynamic_import_phase() {
    let db = &tsrs_ast::FileStorage::new(8192);

    for (source, phase_name) in [
        ("import.d\\u0065fer(\"./a.js\");", "defer"),
        ("import.s\\u006furce(\"./a.wasm\");", "source"),
    ] {
        let file = parse(db, source);
        assert_eq!(file.diagnostics().len(), 1, "{phase_name}");
        assert_eq!(
            file.diagnostics()[0].code(),
            tsrs_diagnostics::KEYWORDS_CANNOT_CONTAIN_ESCAPE_CHARACTERS.code(),
            "{phase_name}"
        );
        assert_eq!(file.statements().nodes().len(), 1, "{phase_name}");

        let statement = file.statements().nodes()[0];
        assert!(tsrs_ast::is_expression_statement(statement), "{phase_name}");

        let call = statement.as_expression_statement().expression();
        assert!(tsrs_ast::is_call_expression(call), "{phase_name}");
        assert!(tsrs_ast::is_import_call(call), "{phase_name}");

        let meta_property = call.expression().unwrap();
        assert!(tsrs_ast::is_meta_property(meta_property), "{phase_name}");
        assert_eq!(meta_property.text(), phase_name);
        assert!(file.as_node().flags().contains(NodeFlags::PossiblyContainsDynamicImport));
        assert!(!file.as_node().flags().contains(NodeFlags::PossiblyContainsImportMeta));
    }
}

// parser_test.go: TestJSDocInlineLinksInOptionalTypePositions
#[test]
fn test_jsdoc_inline_links_in_optional_type_positions() {
    let db = &tsrs_ast::FileStorage::new(8192);

    for tag in ["throws", "returns", "param value"] {
        for (name, kind) in [
            ("link", Kind::JSDocLink),
            ("linkcode", Kind::JSDocLinkCode),
            ("linkplain", Kind::JSDocLinkPlain),
        ] {
            let file = parse_source_file(
                db,
                SourceFileParseOptions {
                    file_name: "/index.ts".to_string(),
                    path: tspath::Path::from("/index.ts"),
                    ..Default::default()
                },
                &format!("/** @{tag} {{@{name} C}} */\nfunction f(value) {{}}"),
                ScriptKind::TS,
            );
            let jsdocs = file.statements().nodes()[0].jsdoc(Some(file.get()));
            assert_eq!(jsdocs.len(), 1, "{tag}/{name}");
            let tags = jsdocs[0].as_jsdoc().tags().unwrap().nodes();
            assert_eq!(tags.len(), 1, "{tag}/{name}");
            assert!(tags[0].type_expression().is_none(), "{tag}/{name}");
            let comments = tags[0].comment_list();
            assert!(comments.is_some(), "{tag}/{name}");
            let links: Vec<_> = comments
                .unwrap()
                .nodes()
                .iter()
                .copied()
                .filter(|&node| tsrs_ast::is_jsdoc_link_like(node))
                .collect();
            assert_eq!(links.len(), 1, "{tag}/{name}");
            assert_eq!(links[0].kind(), kind, "{tag}/{name}");
        }
    }
}

// parser_test.go: TestJSDocTypesInOptionalTypePositions
#[test]
fn test_jsdoc_types_in_optional_type_positions() {
    let db = &tsrs_ast::FileStorage::new(8192);

    for tag in ["throws", "returns", "param value"] {
        let file = parse_source_file(
            db,
            SourceFileParseOptions {
                file_name: "/index.ts".to_string(),
                path: tspath::Path::from("/index.ts"),
                ..Default::default()
            },
            &format!("/** @{tag} {{C}} description */\nfunction f(value) {{}}"),
            ScriptKind::TS,
        );
        let jsdocs = file.statements().nodes()[0].jsdoc(Some(file.get()));
        assert_eq!(jsdocs.len(), 1, "{tag}");
        let tags = jsdocs[0].as_jsdoc().tags().unwrap().nodes();
        assert_eq!(tags.len(), 1, "{tag}");
        let type_expression = tags[0].type_expression();
        assert!(type_expression.is_some(), "{tag}");
        assert_eq!(
            tsrs_scanner::get_text_of_node(type_expression.unwrap().type_node().unwrap()),
            "C",
            "{tag}"
        );
    }
}

// parser_test.go: TestCommonJSModuleIndicator
#[test]
fn test_common_js_module_indicator() {
    let db = &tsrs_ast::FileStorage::new(8192);

    for (file_name, source, expected) in [
        ("/a.js", r#"const x = require("x");"#, true),
        ("/a.js", "module.exports = {};", true),
        ("/a.js", "exports.x = 1;", true),
        ("/a.js", "module.exports.x = 1;", true),
        ("/a.js", r#"Object.defineProperty(exports, "x", { value: 1 });"#, true),
        ("/a.js", "function f() { exports.x = 1; }", true),
        ("/a.js", "var x = 1; foo(x);", false),
        ("/a.js", r#"/** @type {{ [require("x")]: number }} */ var x;"#, true),
        ("/a.js", r#"/** @param {number} [x=require("x")] */ function f(x) {}"#, false),
        (
            "/a.js",
            "/**\n * @type {{ [require('x')]: () => void }}\n * @type {() => void}\n */\nfunction f() {}",
            false,
        ),
        (
            "/a.js",
            "/**\n * @type {{ [require('x')]: number }}\n * @type {number}\n */\nthis.x = 1;",
            false,
        ),
        (
            "/a.js",
            "/**\n * @template {{ [require('x')]: number }} T\n * @typedef\n */\nfunction f() {}",
            false,
        ),
        ("/a.js", "exports.x = 1; export {};", false),
        ("/a.js", r#"export const y = require("x");"#, false),
        ("/a.js", "/** @satisfies {any} */ module.exports = exports;", true),
        ("/a.js", "await / import.meta / 1;\nawait / require('x') / 1;", false),
        ("/a.js", "await / 1 ; export {}; / ; require('x');", true),
        ("/a.cjs", "exports.x = 1;", true),
        ("/a.cjs", "await / 1 ; export {}; / ; require('x');", true),
        ("/a.mjs", r#"await /require("x")/;"#, false),
        ("/a.ts", r#"exports.x = 1; const y = require("x");"#, false),
    ] {
        let mut opts = SourceFileParseOptions {
            file_name: file_name.to_string(),
            path: tspath::Path::from(file_name),
            ..Default::default()
        };
        opts.external_module_indicator_options.force = tspath::file_extension_is_one_of(
            file_name,
            &[tspath::EXTENSION_CJS, tspath::EXTENSION_MJS],
        );
        let file = parse_source_file(db, opts, source, get_script_kind_from_file_name(file_name));
        assert_eq!(file.common_js_module_indicator().is_some(), expected, "{file_name} {source}");
    }
}

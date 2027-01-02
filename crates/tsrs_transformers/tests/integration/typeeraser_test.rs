// The JSDoc cases of typeeraser_test.go: erasing the types the JS reparser attaches from JSDoc must leave every
// required child in place and print the file unchanged.

use std::rc::Rc;

use tsrs_ast::{SourceFile, SourceFileParseOptions};
use tsrs_core::tspath::Path;
use tsrs_core::{
    CompilerOptions, ModuleKind, NewLineKind, P, ScriptKind, get_script_kind_from_file_name,
};
use tsrs_printer as printer;
use tsrs_transformers::chain::TransformOptions;
use tsrs_transformers::resolver::ReferenceResolverRef;
use tsrs_transformers::tstransforms;

fn parse(file_name: &str, text: &str, script_kind: ScriptKind) -> P<SourceFile> {
    tsrs_parser::parse_source_file(
        SourceFileParseOptions {
            file_name: file_name.to_string(),
            path: Path::new(file_name.to_string()),
            external_module_indicator_options:
                tsrs_ast::parseoptions::ExternalModuleIndicatorOptions::default(),
        },
        text,
        script_kind,
    )
}

fn parse_js(text: &str) -> P<SourceFile> {
    let file = parse("/main.js", text, ScriptKind::JS);
    assert!(file.diagnostics().is_empty(), "parse diagnostics in {text:?}");
    file
}

fn erase_types(file: P<SourceFile>) -> P<SourceFile> {
    let compiler_options = P::new(CompilerOptions::default());
    let opts = TransformOptions {
        context: printer::new_emit_context(),
        compiler_options,
        resolver: ReferenceResolverRef::Plain(tsrs_binder::new_reference_resolver(
            compiler_options,
            tsrs_binder::ReferenceResolverHooks::<()>::default(),
        )),
        emit_resolver: None,
        get_emit_module_format_of_file: Rc::new(|_| ModuleKind::NONE),
        content_mapper_extension_rewrites: Vec::new(),
        content_mapper_extension_for_file_name: None,
        use_case_sensitive_file_names: true,
    };
    tstransforms::new_type_eraser_transformer(&opts).unwrap().transform_source_file(file)
}

// Go emittestutil.CheckEmit: prints with LF newlines, trims the trailing newline, and checks that the output reparses
// without diagnostics.
fn check_emit(name: &str, file: P<SourceFile>, expected: &str) {
    let mut p = printer::new_printer(
        printer::PrinterOptions { new_line: NewLineKind::LF, ..Default::default() },
        printer::PrintHandlers::default(),
        None,
    );
    let text = p.emit_source_file(file);
    assert_eq!(text.strip_suffix('\n').unwrap_or(&text), expected, "{name}");
    let reparsed = parse("/main.ts", &text, get_script_kind_from_file_name("/main.ts"));
    assert!(reparsed.diagnostics().is_empty(), "{name}: error on reparse of {text:?}");
}

#[test]
fn type_eraser_jsdoc_export_assignment() {
    for type_text in [r#"import("./a").Foo"#, r#"typeof import("./a")"#] {
        let text = format!("/** @type {{{type_text}}} */\nexport default foo;");
        let file = parse_js(&text);
        assert!(file.statements.nodes()[0].as_export_assignment().type_().is_some(), "{type_text}");
        let transformed = erase_types(file);
        assert!(
            transformed.statements.nodes()[0].as_export_assignment().type_().is_none(),
            "{type_text}"
        );
        check_emit(type_text, transformed, &text);
    }
}

#[test]
fn type_eraser_jsdoc_wrapped_types() {
    for (name, input) in [
        ("nullable property", "const obj = {\n    /** @type {?number} */\n    p: null\n};"),
        (
            "non-nullable shorthand",
            "const p = 1;\nconst obj = {\n    /** @type {!number} */\n    p\n};",
        ),
        ("optional assignment", "const obj = {};\n/** @type {number=} */\nobj.p = null;"),
        ("variadic property", "const obj = {\n    /** @type {...number} */\n    p: []\n};"),
    ] {
        check_emit(name, erase_types(parse_js(input)), input);
    }
}

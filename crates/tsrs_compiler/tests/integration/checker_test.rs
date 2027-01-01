// checker_test.go (the getTypeAtLocation tests; the checker crate cannot build a program in its own tests).

use std::sync::Arc;

use tsrs_ast as ast;
use tsrs_core::P;
use tsrs_tsoptions::{self as tsoptions, ParseConfigHost};
use tsrs_vfs::{FS, bundled, vfstest};

use tsrs_compiler::{Context, ProgramOptions, new_compiler_host, new_program};

struct ParseConfigHostImpl {
    fs: Arc<dyn FS>,
}

impl ParseConfigHost for ParseConfigHostImpl {
    fn fs(&self) -> &dyn FS {
        &*self.fs
    }
    fn get_current_directory(&self) -> &'static str {
        "/"
    }
}

// checker_test.go:123 TestGetTypeAtLocationOfTypeReferenceName
#[test]
fn get_type_at_location_of_type_reference_name() {
    let files = [
        (
            "/foo.ts",
            "interface Foo { a: number }
declare namespace NS { interface Bar { b: string } }
export declare let x: Foo;
export declare let y: NS.Bar;
export declare class C implements NS.Bar { b: string }",
        ),
        (
            "/tsconfig.json",
            r#"
				{
					"compilerOptions": { "strict": true, "noEmit": true },
					"files": ["foo.ts"]
				}
			"#,
        ),
    ];
    let fs: Arc<dyn FS> = Arc::new(bundled::wrap_fs(Arc::new(vfstest::from_map(
        files.iter().map(|&(k, v)| (k, v)),
        false,
    ))));

    let host = new_compiler_host("/", Arc::clone(&fs), &bundled::lib_path(), None, None, None);
    let config_host: &'static ParseConfigHostImpl = Box::leak(Box::new(ParseConfigHostImpl { fs }));
    let (parsed, errors) = tsoptions::get_parsed_command_line_of_config_file(
        "/tsconfig.json",
        None,
        None,
        config_host,
        None,
    );
    assert_eq!(errors.len(), 0, "Expected no errors in parsed command line");

    let program =
        new_program(&Context::default(), ProgramOptions::new(P::new(parsed.unwrap()), host))
            .unwrap();
    program.bind_source_files();
    let ctx = Context::default();
    let mut c = program.get_type_checker(&ctx);
    let file = program.get_source_file("/foo.ts").unwrap();
    let variable_type_at = |index: usize| -> P<ast::Node> {
        file.statements().nodes()[index]
            .as_variable_statement()
            .declaration_list
            .as_variable_declaration_list()
            .declarations
            .nodes()[0]
            .type_node()
            .unwrap()
    };

    let foo_reference = variable_type_at(2);
    let foo_type = c.get_type_at_location(foo_reference);
    assert_eq!(c.type_to_string_exported(foo_type), "Foo");

    let bar_reference = variable_type_at(3);
    let bar_type = c.get_type_at_location(bar_reference);
    assert!(!tsrs_checker::utilities::is_type_any(Some(bar_type)));

    let implements_name = ast::get_heritage_clause_element_name(
        ast::get_implements_heritage_clause_elements(file.statements().nodes()[4])[0],
    );

    // Names within a type reference should get the declared type of the referenced symbol.
    let cases = [
        (foo_reference.as_type_reference_node().type_name, foo_type),
        (bar_reference.as_type_reference_node().type_name, bar_type),
        (bar_reference.as_type_reference_node().type_name.as_qualified_name().right, bar_type),
        (implements_name, bar_type),
        (implements_name.as_qualified_name().right, bar_type),
    ];
    for (node, expected) in cases {
        assert!(
            c.get_type_at_location(node) == expected,
            "Unexpected type for {:?}",
            tsrs_scanner::get_text_of_node(node)
        );
    }
}

#[test]
fn indexed_access_prefixes_cache_both_actual_type_variable_outcomes() {
    use crate::program_test::{config_for, host_for};
    use tsrs_checker::{Checker, ObjectFlags};

    let files = [
        ("/src/tsconfig.json", r#"{"compilerOptions":{"noLib":true},"files":["a.ts"]}"#),
        (
            "/src/a.ts",
            r#"type A<T extends { x: { y: string } }, U extends T> =
            T extends { z: number } ? T["x"]["y"] : U["x"]["y"];"#,
        ),
    ];
    let ctx = Context::default();
    let program =
        new_program(&ctx, ProgramOptions::new(config_for(&files), host_for(&files))).unwrap();
    program.bind_source_files();
    let mut checker = program.get_type_checker(&ctx);
    let file = program.get_source_file("/src/a.ts").unwrap();
    let node = file.statements().nodes()[0].type_node().unwrap().as_conditional_type_node();

    // Only the true branch wraps T in a substitution. Both the initial walk and a cache
    // hit on its prefix must defer to the interning path in that branch.
    for (branch, unchanged) in [(node.true_type, false), (node.false_type, true)] {
        let access = checker.get_type_from_type_node(branch);
        let prefix = access.as_indexed_access_type().object_type().unwrap();
        assert_eq!(
            Checker::actual_type_variable_without_interning(access),
            unchanged.then_some(access)
        );
        assert!(prefix.object_flags().intersects(ObjectFlags::ActualTypeVariableComputed));
        assert_eq!(
            Checker::actual_type_variable_without_interning(prefix),
            unchanged.then_some(prefix)
        );
    }
}

// Port of tsc/internal/api/nodehandle_test.go.

use crate::common::*;
use tsrs_api::Session;
use tsrs_api::sourcefiles::ResolvedNode;
use tsrs_ast::{SourceFile, get_node_id};
use tsrs_compiler::Program;
use tsrs_core::P;

fn create_program<'db>(s: &Session<'db>, root: &str) -> (u64, std::sync::Arc<Program<'db>>) {
    let r = call(
        s,
        "createSnapshot",
        &format!(
            r#"{{"createPrograms":[{{"rootFiles":[{}],"compilerOptions":{{"noLib":true}}}}]}}"#,
            quote(root)
        ),
    );
    let snapshot = num_of(get(&r, "snapshot"));
    let sd = s.snapshot_data(snapshot).unwrap();
    let program =
        sd.get_program(tsrs_project::Handle(num_of(get(&r, "projects.0.handle")))).unwrap();
    (snapshot, program)
}

fn source_file_node_id<'db>(file: P<'db, SourceFile<'db>>) -> u64 {
    get_node_id(file.as_node()).0
}

// nodehandle_test.go: TestNodeHandlesIdentifyExactSourceFiles
#[test]
fn node_handles_identify_exact_source_files() {
    tsrs_compiler::with_session(|db| {
        const TEXT: &str = "export const x = 1;";
        let dir = TempDir::new("nodehandles");
        let index = dir.write("index.ts", TEXT);
        let s = session(db, &dir.dir(), false);
        let (_snapshot, program) = create_program(&s, &index);
        let file = program.get_source_files()[0];
        let node = file.statements().nodes()[0];
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let source =
                        program.source_file_by_node_id(get_node_id(file.as_node())).unwrap();
                    assert_eq!(source.index_in(&program), Some(0));
                    assert_eq!(source.file_name(), file.file_name());
                    assert_eq!(source.text(), TEXT);
                });
            }
        });
        let table = tsrs_api_codec::build_node_index_table(file.get());
        let handle =
            format!("{}.#{}", table.get_index(get_node_id(node)), source_file_node_id(file));
        let resolved = s.resolve_node_handle(&program, &handle).unwrap();
        assert!(resolved.view().is(get_node_id(node)));
        assert_eq!(resolved.view().index_in(&table), table.get_index(get_node_id(node)));

        // Equal text and path do not make a separately parsed AST part of this program.
        let other = session(db, &dir.dir(), false);
        let (_, other_program) = create_program(&other, &index);
        let separate = other_program.get_source_files()[0];
        assert_ne!(source_file_node_id(separate), source_file_node_id(file));
        let file_id = get_node_id(file.as_node());
        let source = program.source_file_by_node_id(file_id).unwrap();
        assert!(source.index_in(&other_program).is_none());
        assert!(other_program.source_file_by_node_id(file_id).is_none());
        assert!(resolved.belongs_to(&program));
        assert!(!resolved.belongs_to(&other_program));
        let custom = ResolvedNode::from_ids(&program, file_id, get_node_id(node)).unwrap();
        assert_eq!(custom.view(), resolved.view());
        assert!(ResolvedNode::from_ids(&other_program, file_id, get_node_id(node)).is_none());
        let foreign_id = get_node_id(separate.statements().nodes()[0]);
        assert!(ResolvedNode::from_ids(&program, file_id, foreign_id).is_none());
        assert!(s.resolve_node_handle(&other_program, &handle).is_err());
        let err = s
            .resolve_node_handle(&program, &format!("1.#{}", source_file_node_id(separate)))
            .unwrap_err();
        assert!(err.to_string().contains("could not be resolved"), "{err}");

        assert!(
            s.resolve_node_handle(&program, &format!("1.#{}", source_file_node_id(file)))
                .unwrap()
                .view()
                .is(get_node_id(file.as_node()))
        );
        assert_eq!(
            s.node_handle_from(node).unwrap(),
            format!(
                "{}.{}.#{}.{}",
                table.get_index(get_node_id(node)),
                node.kind() as u32,
                source_file_node_id(file),
                file.path().as_str()
            )
        );

        for handle in [
            s.node_handle_from(node).unwrap(),
            format!("1.{}.#{}", node.kind() as u32, source_file_node_id(file)),
            format!("1.{}.{}", file.as_node().kind() as u32, file.path().as_str()),
            "1.#0".to_string(),
            "1.#x".to_string(),
            "x.#1".to_string(),
            "1.1".to_string(),
            "1.#18446744073709551616".to_string(),
            format!("0.#{}", source_file_node_id(file)),
            format!("2.#{}", source_file_node_id(file)), // the statements list
            format!("4294967295.#{}", source_file_node_id(file)),
        ] {
            assert!(
                s.resolve_node_handle(&program, &handle).is_err(),
                "unexpectedly resolved {handle:?}"
            );
        }
    });
}

// Node handles in errors are quoted with Go's %q, which escapes a NUL as `\x00` and U+2028 as `\u2028`; Rust's `{:?}`
// would print `\0` and `\u{2028}`. Expected text from Go's resolveNodeHandle at the pinned commit.
#[test]
fn node_handle_errors_quote_the_handle_like_go() {
    tsrs_compiler::with_session(|db| {
        let dir = TempDir::new("nodehandlequote");
        let index = dir.write("index.ts", "export const x = 1;");
        let s = session(db, &dir.dir(), false);
        let (_snapshot, program) = create_program(&s, &index);
        for (handle, expected) in [
            (
                "\0.#1",
                r#"api: client error: invalid node handle "\x00.#1": strconv.ParseUint: parsing "\x00": invalid syntax"#,
            ),
            ("1.#\0", r#"api: client error: invalid node handle "1.#\x00""#),
            (
                "\u{2028}.#1",
                r#"api: client error: invalid node handle "\u2028.#1": strconv.ParseUint: parsing "\u2028": invalid syntax"#,
            ),
            ("1\u{7f}", r#"api: client error: invalid node handle "1\x7f""#),
        ] {
            assert_eq!(s.resolve_node_handle(&program, handle).unwrap_err().to_string(), expected);
        }
    });
}

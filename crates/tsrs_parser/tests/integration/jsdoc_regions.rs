use tsrs_ast::NodeHandle as _;
use tsrs_ast::{Kind, SourceFileParseOptions};
use tsrs_core::{ScriptKind, arena::Region};

use super::isolated::in_child;

#[test]
fn split_parses_keep_only_the_header_and_text_after_scratch_release() {
    if !in_child("jsdoc_regions::split_parses_keep_only_the_header_and_text_after_scratch_release")
    {
        return;
    }
    let owner = Region::new(4096);
    let _scope = owner.enter();
    for (name, kind, text) in
        [("/a.ts", ScriptKind::TS, "const x = 1;"), ("/a.json", ScriptKind::JSON, r#"{"x":1}"#)]
    {
        let options = || SourceFileParseOptions { file_name: name.into(), ..Default::default() };
        let file = {
            let scratch = Region::new_scratch(4096);
            let _tree = scratch.enter_scratch();
            let ordinary = tsrs_parser::parse_source_file(options(), text, kind);
            assert!(!ordinary.tree_reclaimable());
            let split = tsrs_parser::parse_source_file_keep_text(options(), text.to_owned(), kind);
            assert!(Region::containing(split.addr()).unwrap().ptr_eq(&owner));
            assert!(Region::containing(split.text().as_ptr().addr()).unwrap().ptr_eq(&owner));
            assert!(tsrs_core::arena::scratch_contains(split.statements.addr()));
            split
        };
        assert!(file.tree_reclaimable());
        assert_eq!(file.text(), text);
        assert_eq!(file.file_name(), name);
    }
}

#[test]
fn source_descriptor_follows_the_file_outside_the_scratch_tree() {
    if !in_child("jsdoc_regions::source_descriptor_follows_the_file_outside_the_scratch_tree") {
        return;
    }
    let owner = Region::new(4096);
    let _scope = owner.enter();
    let options =
        || SourceFileParseOptions { file_name: "/a.ts".to_string(), ..Default::default() };
    let source = "const café = 1;";
    let file = {
        let scratch = Region::new_scratch(4096);
        let _tree = scratch.enter_scratch();
        tsrs_parser::parse_source_file(options(), source, ScriptKind::TS)
    };
    // Establish ownership before reading any child.
    assert!(Region::containing(file.statements.addr()).unwrap().ptr_eq(&owner));
    assert!(Region::containing(file.end_of_file_token.addr()).unwrap().ptr_eq(&owner));
    let statement = file.statements().nodes()[0];
    assert!(Region::containing(statement.addr()).unwrap().ptr_eq(&owner));
    assert_eq!(statement.kind(), Kind::VariableStatement);
    assert!(Region::containing(file.addr()).unwrap().ptr_eq(&owner));
    assert!(Region::containing(file.text().as_ptr().addr()).unwrap().ptr_eq(&owner));
    let name = &file.text()[6..11];
    let token = tsrs_ast::NodeFactory::default().new_source_identifier(
        name,
        file.identifier_source.get(),
        tsrs_core::TextRange::new(5, 11),
    );
    assert!(std::ptr::eq(token.as_identifier().text(), name));
    assert_eq!(token.as_identifier().text(), "café");

    let (embedded, owned) = {
        let _first = Region::new_scratch(4096).enter_scratch();
        let _second = Region::new_scratch(4096).enter_scratch();
        (
            tsrs_parser::parse_source_file_embedded(options(), source, ScriptKind::TS),
            tsrs_parser::parse_source_file_owned(options(), source.to_owned(), ScriptKind::TS),
        )
    };
    let owned_from_thread = {
        let _scratch = Region::new_scratch(4096).enter_scratch();
        let _temporary_target = tsrs_core::arena::enter_thread_arena();
        tsrs_parser::parse_source_file_owned(options(), source.to_owned(), ScriptKind::TS)
    };
    assert!(Region::containing(owned_from_thread.text().as_ptr().addr()).unwrap().ptr_eq(&owner));
    for parsed in [embedded, owned, owned_from_thread] {
        assert!(Region::containing(parsed.statements.addr()).unwrap().ptr_eq(&owner));
        assert_eq!(parsed.statements().nodes()[0].kind(), Kind::VariableStatement);
    }
    assert!(std::ptr::eq(embedded.text(), source));
}

#[test]
fn lazy_jsdoc_survives_parser_reuse_and_request_region_release() {
    if !in_child("jsdoc_regions::lazy_jsdoc_survives_parser_reuse_and_request_region_release") {
        return;
    }

    let owner = Region::new(4096);
    let file = {
        let _scope = owner.enter();
        tsrs_parser::parse_source_file(
            SourceFileParseOptions { file_name: "/a.ts".to_string(), ..Default::default() },
            "/** @param {number} value */\nfunction a(value: number) {}\n\
             /** @param {string} text */\nfunction b(text: string) {}\nfunction empty() {}",
            ScriptKind::TS,
        )
    };
    let statements = file.statements().nodes();
    let first = {
        let request = Region::new(4096);
        let _scope = request.enter();
        let docs = statements[0].jsdoc(Some(file.get()));
        assert_eq!(docs.len(), 1);
        assert!(Region::containing(docs.as_ptr().addr()).unwrap().ptr_eq(&owner));
        docs
    };
    {
        let request = Region::new(4096);
        let _scope = request.enter();
        let second = statements[1].jsdoc(Some(file.get()));
        assert_eq!(second.len(), 1);
        assert!(Region::containing(second.as_ptr().addr()).unwrap().ptr_eq(&owner));
        assert_ne!(first[0], second[0]);
        assert_eq!(second[0].parent(), Some(statements[1]));
        assert_eq!(statements[2].jsdoc(Some(file.get())), []);
    }
    assert_eq!(first[0].parent(), Some(statements[0]));
    assert_eq!(first[0].as_jsdoc().tags().unwrap().nodes()[0].kind(), Kind::JSDocParameterTag);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let cached = statements[0].jsdoc(Some(file.get()));
                assert!(std::ptr::eq(first, cached));
            });
        }
    });
}

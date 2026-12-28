use tsrs_ast::NodeHandle as _;
use tsrs_ast::{Kind, SourceFileParseOptions};
use tsrs_core::{ScriptKind, arena::Region};

use super::isolated::in_child;

#[test]
fn split_parses_borrow_source_across_tree_release() {
    let db = &tsrs_ast::FileStorage::new(8192);

    if !in_child("jsdoc_regions::split_parses_borrow_source_across_tree_release") {
        return;
    }
    let owner = Region::new(4096);
    let _scope = owner.enter();
    for (name, kind, text) in
        [("/a.ts", ScriptKind::TS, "const x = 1;"), ("/a.json", ScriptKind::JSON, r#"{"x":1}"#)]
    {
        let options = || SourceFileParseOptions { file_name: name.into(), ..Default::default() };
        let input = db.local().alloc_string(text.to_owned());
        {
            let db = &tsrs_ast::FileStorage::new(4096);
            let scratch = Region::new_scratch(4096);
            let _tree = scratch.enter_scratch();
            let ordinary = tsrs_parser::parse_source_file(db, options(), text, kind);
            assert!(!ordinary.tree_reclaimable());
            let split = tsrs_parser::parse_source_file_keep_text(db, options(), input, kind);
            assert!(db.local().contains(split.addr()));
            assert!(db.local().contains(split.statements.addr()));
            assert!(std::ptr::eq(split.text(), input));
            assert!(split.tree_reclaimable());
            assert_eq!(split.file_name(), name);
        }
        assert_eq!(input, text);
    }
}

#[test]
fn source_descriptor_follows_the_file_outside_the_scratch_tree() {
    let db = &tsrs_ast::FileStorage::new(8192);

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
        tsrs_parser::parse_source_file(db, options(), source, ScriptKind::TS)
    };
    // Establish ownership before reading any child.
    assert!(db.local().contains(file.statements.addr()));
    assert!(db.local().contains(file.end_of_file_token.addr()));
    let statement = file.statements().nodes()[0];
    assert!(db.local().contains(statement.addr()));
    assert_eq!(statement.kind(), Kind::VariableStatement);
    assert!(db.local().contains(file.addr()));
    assert!(db.local().contains(file.text().as_ptr().addr()));
    let name = &file.text()[6..11];
    let token = tsrs_ast::NodeFactory::fresh(db).new_source_identifier(
        name,
        file.identifier_source.get(),
        tsrs_core::TextRange::new(5, 11),
    );
    assert!(std::ptr::eq(token.as_identifier().text(), name));
    assert_eq!(token.as_identifier().text(), "café");

    let input = source.to_owned();
    let address = input.as_ptr();
    let (embedded, owned) = {
        let _first = Region::new_scratch(4096).enter_scratch();
        let _second = Region::new_scratch(4096).enter_scratch();
        (
            tsrs_parser::parse_source_file_embedded(db, options(), source, ScriptKind::TS),
            tsrs_parser::parse_source_file_owned(db, options(), input, ScriptKind::TS),
        )
    };
    assert_eq!(owned.text().as_ptr(), address);
    let input = source.to_owned();
    let address = input.as_ptr();
    let owned_from_thread = {
        let _scratch = Region::new_scratch(4096).enter_scratch();
        let _temporary_target = tsrs_core::arena::enter_thread_arena();
        tsrs_parser::parse_source_file_owned(db, options(), input, ScriptKind::TS)
    };
    assert_eq!(owned_from_thread.text().as_ptr(), address);
    for parsed in [embedded, owned, owned_from_thread] {
        assert!(db.local().contains(parsed.statements.addr()));
        assert_eq!(parsed.statements().nodes()[0].kind(), Kind::VariableStatement);
    }
    assert!(std::ptr::eq(embedded.text(), source));
}

#[test]
fn lazy_jsdoc_survives_parser_reuse_and_request_region_release() {
    let db = &tsrs_ast::FileStorage::new(8192);

    if !in_child("jsdoc_regions::lazy_jsdoc_survives_parser_reuse_and_request_region_release") {
        return;
    }

    let owner = Region::new(4096);
    let file = {
        let _scope = owner.enter();
        tsrs_parser::parse_source_file(
            db,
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
        assert!(db.local().contains(docs.as_ptr().addr()));
        docs
    };
    {
        let request = Region::new(4096);
        let _scope = request.enter();
        let second = statements[1].jsdoc(Some(file.get()));
        assert_eq!(second.len(), 1);
        assert!(db.local().contains(second.as_ptr().addr()));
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

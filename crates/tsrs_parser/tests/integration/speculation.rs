use tsrs_ast::{Kind, NodeFlags, SourceFile, SourceFileParseOptions, lazylist};
use tsrs_core::{P, ScriptKind, arena::Region};

use super::isolated::in_child;

fn parse<'db>(db: tsrs_ast::Db<'db>, source: &str) -> P<'db, SourceFile<'db>> {
    let _request = Region::new_scratch(4096).enter_scratch();
    tsrs_parser::parse_source_file(
        db,
        SourceFileParseOptions { file_name: "/api.d.ts".to_string(), ..Default::default() },
        source,
        ScriptKind::TS,
    )
}

#[test]
fn rollback_restores_diagnostics_directives_and_token_values() {
    let db = &tsrs_ast::FileStorage::new(8192);

    // Trying to read type arguments consumes the escaped name and the directive.
    // The missing '>' sends the parser back to read a relational expression.
    let file = parse(
        db,
        r"left < r\u0069ght // @ts-ignore
;",
    );
    assert_eq!(file.diagnostics(), []);
    assert_eq!(file.comment_directives().len(), 1);
    let expression = file.statements().nodes()[0].as_expression_statement().expression;
    let binary = expression.as_binary_expression();
    assert_eq!(binary.operator_token().kind(), Kind::LessThanToken);
    assert_eq!(binary.right().text(), "right");
    assert_eq!(binary.right().parent(), Some(expression));

    // The reference parser counts the attempted predicate identifier as well
    // as the function name and the identifier in the resulting type reference.
    let file = parse(
        db,
        r"function f(): V\u0061lue // @ts-ignore
;",
    );
    assert_eq!(file.diagnostics(), []);
    assert_eq!(file.comment_directives().len(), 1);
    assert_eq!(file.identifier_count.get(), 3);
    assert_eq!(file.text_count.get(), 3);
    let result = file.statements().nodes()[0].type_node().unwrap();
    assert_eq!(result.as_type_reference_node().type_name().text(), "Value");
}

#[test]
fn lazy_probes_preserve_metadata_and_reparse_after_scratch_release() {
    let db = &tsrs_ast::FileStorage::new(8192);

    if !in_child("speculation::lazy_probes_preserve_metadata_and_reparse_after_scratch_release") {
        return;
    }
    let source = r#"interface A { read(): V\u0061lue; label: "x\ny" }
declare class B { check(value: unknown): value is string; }
interface Directed { first: number; // @ts-ignore
    second: string; }
interface Broken { bad: ; }
"#;
    let eager = parse(db, source);
    assert_eq!(eager.lazy_lists(), []);
    assert_eq!(eager.comment_directives().len(), 1);
    assert_eq!(eager.diagnostics().len(), 1);
    tsrs_parser::enable_lazy_dts();
    let lazy = parse(db, source);
    assert_eq!(lazy.node_count.get(), eager.node_count.get());
    assert_eq!(lazy.identifier_count.get(), eager.identifier_count.get());
    assert_eq!(lazy.text_count.get(), eager.text_count.get());
    assert_eq!(lazy.comment_directives(), eager.comment_directives());
    assert_eq!(lazy.diagnostics().len(), eager.diagnostics().len());
    let diagnostic = lazy.diagnostics()[0];
    assert_eq!(diagnostic.file(), Some(lazy));
    assert_eq!(diagnostic.code(), eager.diagnostics()[0].code());
    assert_eq!(diagnostic.loc(), eager.diagnostics()[0].loc());
    assert_eq!(diagnostic.message_args(), eager.diagnostics()[0].message_args());

    let owners = lazy.statements().nodes();
    assert_eq!(owners.len(), 4);
    assert_eq!(lazy.lazy_lists().len(), 2);
    for (i, &owner) in owners.iter().enumerate() {
        let expected = eager.statements().nodes()[i];
        let list = owner.member_list().unwrap();
        assert_eq!(list.loc(), expected.member_list().unwrap().loc());
        if i < 2 {
            let record = list.lazy_record().unwrap();
            assert_eq!(record, lazy.lazy_lists()[i]);
            assert_eq!(record.owner(), owner);
            assert_eq!(record.state(), lazylist::PENDING);
            assert_eq!(record.fills_exports(), i == 1);
            assert!(record.context_flags.contains(NodeFlags::Ambient));
            assert_eq!(list.loc().source_pos(), Some(record.pos));
            assert_eq!(list.loc().source_end(), Some(record.end));
            assert_eq!(owner.members(), []);
            record.mark_unbound();
            let _reader = Region::new_scratch(4096).enter_scratch();
            record.ensure();
        } else {
            // A directive or a diagnostic requires the original file parser.
            assert!(list.lazy_record().is_none());
        }
        assert_eq!(owner.members().len(), expected.members().len());
        for (&member, &original) in owner.members().iter().zip(expected.members()) {
            assert_eq!(member.parent(), Some(owner));
            assert_eq!(member.kind(), original.kind());
            assert_eq!(member.flags(), original.flags());
            assert_eq!(member.loc(), original.loc());
            assert_eq!(member.name().unwrap().text(), original.name().unwrap().text());
        }
    }
    let read = owners[0].members()[0].type_node().unwrap();
    assert_eq!(read.as_type_reference_node().type_name().text(), "Value");
    let label = owners[0].members()[1].type_node().unwrap();
    assert_eq!(label.as_literal_type_node().literal().text(), "x\ny");
    assert_eq!(owners[1].members()[0].type_node().unwrap().kind(), Kind::TypePredicate);
}

#[test]
#[cfg_attr(miri, ignore = "requires a separate process to enable lazy parsing")]
fn lazy_batches_count_only_accepted_probes_across_early_rejection() {
    use std::fmt::Write as _;
    let db = &tsrs_ast::FileStorage::new(8192);

    if !in_child("speculation::lazy_batches_count_only_accepted_probes_across_early_rejection") {
        return;
    }
    let mut source = String::new();
    for i in 0..600 {
        if i % 6 == 0 {
            writeln!(source, r#"interface T{i} {{ first: import("x").X; last: string; }}"#)
                .unwrap();
        } else {
            writeln!(source, "interface T{i} {{ z: string; a: number; }}").unwrap();
        }
    }
    let eager = parse(db, &source);
    assert_eq!(eager.diagnostics(), []);
    tsrs_parser::enable_lazy_dts();
    let lazy = parse(db, &source);
    assert_eq!(lazy.diagnostics(), []);
    assert_eq!(lazy.lazy_lists().len(), 500);
    assert_eq!(lazy.node_count.get(), eager.node_count.get());
    assert_eq!(lazy.text_count.get(), eager.text_count.get());
    assert_eq!(lazy.identifier_count.get(), eager.identifier_count.get());
    for (i, owner) in lazy.statements().nodes().iter().enumerate() {
        let list = owner.member_list().unwrap();
        if i % 6 == 0 {
            assert!(list.lazy_record().is_none());
            assert_eq!(owner.members()[1].name().unwrap().text(), "last");
        } else {
            let record = list.lazy_record().unwrap();
            record.mark_unbound();
            record.ensure();
            assert_eq!(owner.members()[1].name().unwrap().text(), "a");
        }
        assert_eq!(owner.members().len(), 2);
        let expected = eager.statements().nodes()[i];
        assert_eq!(list.loc(), expected.member_list().unwrap().loc());
        assert_eq!(owner.members()[0].loc(), expected.members()[0].loc());
    }
}

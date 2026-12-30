use std::cmp::Ordering;
use tsrs_core::TextRange;
use tsrs_core::arena::Region;
use tsrs_diagnostics as diagnostics;
use tsrs_diagnostics::Category;

use tsrs_ast::diagnostic::*;

#[test]
fn plain_diagnostic_lookup_requires_an_unadorned_catalog_message() {
    let db = &tsrs_ast::FileStorage::new(8192);
    let mut collection = DiagnosticsCollection::default();
    let message = &diagnostics::TYPE_INSTANTIATION_IS_EXCESSIVELY_DEEP_AND_POSSIBLY_INFINITE;
    let loc = TextRange::new(10, 24);
    let find = |collection: &DiagnosticsCollection<'_>| {
        collection.find_plain_diagnostic(None, loc, message).is_some()
    };
    assert!(!find(&collection));
    let first = collection.add(new_diagnostic(db, None, loc, message, &[]));
    assert_eq!(collection.find_plain_diagnostic(None, loc, message), Some(first));
    assert!(collection.find_plain_diagnostic(None, TextRange::new(10, 25), message).is_none());

    first.set_category(Category::Warning);
    assert!(!find(&collection));
    first.set_category(message.category());
    assert!(find(&collection));
    first.add_related_info(Some(new_compiler_diagnostic(
        db,
        &diagnostics::X_0_IS_DECLARED_HERE,
        &[&"x"],
    )));
    assert!(!find(&collection));

    let second = collection.add(new_diagnostic(db, None, loc, message, &[]));
    assert_ne!(first, second);
    assert_eq!(collection.add(new_diagnostic(db, None, loc, message, &[])), second);
    assert_eq!(collection.count(), 2);
}

#[test]
fn diagnostics_collection_deduplicates_exact_diagnostics_on_add() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let mut collection = DiagnosticsCollection::default();
    let first =
        new_compiler_diagnostic(db, &diagnostics::CANNOT_FIND_NAME_0, &[&"x"]).add_related_info(
            Some(new_compiler_diagnostic(db, &diagnostics::X_0_IS_DECLARED_HERE, &[&"first"])),
        );
    let second =
        new_compiler_diagnostic(db, &diagnostics::CANNOT_FIND_NAME_0, &[&"x"]).add_related_info(
            Some(new_compiler_diagnostic(db, &diagnostics::X_0_IS_DECLARED_HERE, &[&"first"])),
        );
    let different =
        new_compiler_diagnostic(db, &diagnostics::CANNOT_FIND_NAME_0, &[&"x"]).add_related_info(
            Some(new_compiler_diagnostic(db, &diagnostics::X_0_IS_DECLARED_HERE, &[&"second"])),
        );

    assert_eq!(collection.add(first), first);
    let canonical = collection.add(second);
    assert_eq!(canonical, first);
    assert_eq!(collection.add(different), different);

    canonical.add_related_info(Some(new_compiler_diagnostic(
        db,
        &diagnostics::X_0_IS_DECLARED_HERE,
        &[&"third"],
    )));
    let collected = collection.get_global_diagnostics();
    assert_eq!(collected.len(), 2);
    assert_eq!(first.related_information().len(), 2);
}

#[test]
fn diagnostics_collection_preserves_distinct_ad_hoc_messages() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let mut collection = DiagnosticsCollection::default();
    let first = new_compiler_diagnostic(db, new_ad_hoc_message("first"), &[]);
    let second = new_compiler_diagnostic(db, new_ad_hoc_message("second"), &[]);
    collection.add(first);
    collection.add(second);
    assert_eq!(collection.get_global_diagnostics().len(), 2);
}

#[test]
fn ad_hoc_message_keeps_text_after_its_creating_region_drops() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let (message, previous) = {
        let region = Region::new(4096);
        let _scope = region.enter();
        let text = tsrs_core::alloc_str(db, "expected {0} here");
        (new_ad_hoc_message(text), region.weak())
    };
    assert!(previous.upgrade().is_none());
    let current = Region::new(4096);
    let _scope = current.enter();
    let diagnostic = new_compiler_diagnostic(db, message.clone(), &[&"x"]);
    drop(message);
    assert_eq!(diagnostic.message().unwrap().text(), "expected {0} here");
    assert_eq!(diagnostic.code(), -1);
    assert_eq!(diagnostic.message_key().as_str(), "-1");
    assert_eq!(diagnostic.localize(), "expected x here");
}

#[test]
fn copied_messages_do_not_retain_arena_backed_message_records() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let current = Region::new(4096);
    let _scope = current.enter();
    let (runtime, catalog, previous) = {
        let region = Region::new(4096);
        let (runtime, catalog) = {
            let _previous_scope = region.enter();
            let text = tsrs_core::alloc_str(db, "missing {0}");
            let message = tsrs_core::alloc(db, diagnostics::MessageView::ad_hoc(text));
            let entry = tsrs_core::alloc(db, diagnostics::X_0_EXPECTED);
            (
                new_diagnostic(db, None, None, message, &[&"x"]),
                new_compiler_diagnostic(db, entry, &[&")"]),
            )
        };
        (runtime.copy_deep(), catalog.clone_diagnostic(), region.weak())
    };
    assert!(previous.upgrade().is_none());
    assert_eq!(runtime.localize(), "missing x");
    assert_eq!(catalog.localize(), "')' expected.");
}

#[test]
fn copied_diagnostics_keep_build_info_keys_after_snapshot_release() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let current = Region::new(4096);
    let _scope = current.enter();
    let (shallow, deep, previous) = {
        let region = Region::new(4096);
        let diagnostic = {
            let _previous_scope = region.enter();
            let key = String::from("_0_expected_1005");
            new_diagnostic_from_serialized(
                db,
                None,
                TextRange::synthetic(),
                1005,
                Category::Error,
                diagnostics::Key(&key),
                vec![String::from(")")],
                &[],
                &[],
                false,
                false,
                false,
            )
        };
        (diagnostic.clone_diagnostic(), diagnostic.copy_deep(), region.weak())
    };
    assert!(previous.upgrade().is_none());
    for diagnostic in [shallow, deep] {
        assert!(diagnostic.message().is_none());
        assert_eq!(diagnostic.message_key(), diagnostics::X_0_EXPECTED.key());
        assert_eq!(diagnostic.localize(), "')' expected.");
    }
}

#[test]
fn copied_external_diagnostics_keep_localized_text_after_snapshot_release() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let current = Region::new(4096);
    let _scope = current.enter();
    let (shallow, deep, previous) = {
        let region = Region::new(4096);
        let diagnostic = {
            let _previous_scope = region.enter();
            new_diagnostic_from_serialized(
                db,
                None,
                TextRange::synthetic(),
                123,
                Category::Warning,
                SerializedMessage {
                    key: diagnostics::Key(tsrs_core::alloc_str(db, "external_123")),
                    source: tsrs_core::alloc_str(db, "mapper"),
                    message_text: tsrs_core::alloc_str(db, "literal {0}"),
                },
                vec![String::from("unsubstituted")],
                &[],
                &[],
                false,
                false,
                false,
            )
        };
        (diagnostic.clone_diagnostic(), diagnostic.copy_deep(), region.weak())
    };
    assert!(previous.upgrade().is_none());
    for diagnostic in [shallow, deep] {
        assert_eq!(diagnostic.source(), "mapper");
        assert_eq!(diagnostic.message_key().as_str(), "external_123");
        assert_eq!(diagnostic.message_text(), "literal {0}");
        assert_eq!(diagnostic.localize(), "literal {0}");
    }
}

#[test]
fn external_diagnostic_identity() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let loc = TextRange::new(1, 2);
    let first = new_external_diagnostic(db, None, loc, "mapper-a", Category::Error, 0, "first");
    let all = [
        first,
        new_external_diagnostic(db, None, loc, "mapper-a", Category::Error, 0, "second"),
        new_external_diagnostic(db, None, loc, "mapper-b", Category::Error, 0, "first"),
        new_external_diagnostic(db, None, loc, "mapper-a", Category::Warning, 0, "first"),
    ];
    let mut collection = DiagnosticsCollection::default();
    for &diagnostic in &all {
        assert!(!equal_diagnostics_no_related_info(first, diagnostic) || diagnostic == first);
        assert!(compare_diagnostics(first, diagnostic) != Ordering::Equal || diagnostic == first);
        collection.add(diagnostic);
    }
    assert_eq!(collection.get_diagnostics().len(), all.len());
}

// displayMessageArgs (diagnostic.go:134): a diagnostic on exactly a virtual alias shows the original name instead of
// the virtual one; a partial span or an external source shows the stored arguments, which never change.
#[test]
fn display_message_args_substitutes_complete_alias() {
    let db = &tsrs_ast::FileStorage::new(8192);

    let f = tsrs_ast::NodeFactory::fresh(db);
    let statements = f.new_node_list(vec![]);
    let eof = f.new_token(tsrs_ast::Kind::EndOfFile);
    let opts =
        tsrs_ast::SourceFileParseOptions { file_name: "/a.vue".to_string(), ..Default::default() };
    let file =
        f.new_source_file(opts.clone(), "let __alias = 1;", statements, eof).as_source_file_p();
    let span_map = tsrs_spanmap::new(&[tsrs_spanmap::Segment {
        virtual_start: 4,
        virtual_end: 11,
        original_start: 5,
        original_end: 6,
        kind: tsrs_spanmap::Kind::ALIAS,
        features: tsrs_spanmap::Feature::All,
    }]);
    file.set_content_mapper_info(tsrs_ast::ContentMapperSourceFileInfo {
        content_mapper: "mapper@1.0.0".into(),
        parse_options: opts,
        original_text: "<a b=x>".into(),
        span_map: Some(span_map),
        ..Default::default()
    });

    let alias = new_diagnostic(
        db,
        Some(file),
        TextRange::new(4, 11),
        &diagnostics::CANNOT_FIND_NAME_0,
        &[&"__alias"],
    );
    assert_eq!(alias.localize(), "Cannot find name 'x'.");
    assert_eq!(alias.message_args(), ["__alias"]);
    let partial = new_diagnostic(
        db,
        Some(file),
        TextRange::new(5, 11),
        &diagnostics::CANNOT_FIND_NAME_0,
        &[&"__alias"],
    );
    assert_eq!(partial.localize(), "Cannot find name '__alias'.");
    let message = &diagnostics::CANNOT_FIND_NAME_0;
    let external = new_diagnostic_from_serialized(
        db,
        Some(file),
        TextRange::new(4, 11),
        message.code(),
        message.category(),
        SerializedMessage { key: message.key(), source: "mapper", message_text: "" },
        vec![String::from("__alias")],
        &[],
        &[],
        false,
        false,
        false,
    );
    assert_eq!(external.localize(), "Cannot find name '__alias'.");
}

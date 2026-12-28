// tsrs-only (diagnosticwriter.rs `format_diagnostics_in_order`): once the context is cancelled no further diagnostic is
// formatted or written. Go checks the context before reporting each diagnostic.

use std::sync::atomic::{AtomicUsize, Ordering};

use tsrs_ast::{
    ContentMapperSourceFileInfo, Kind, NodeFactory, SourceFileParseOptions,
    new_compiler_diagnostic, new_diagnostic, new_external_diagnostic,
};
use tsrs_compiler::Context;
use tsrs_compiler::diagnosticwriter::{
    ErrorSummary, FormattingOptions, format_diagnostics_in_order, write_error_summary,
};
use tsrs_core::{TextRange, alloc_str, arena::Region, tspath::ComparePathsOptions};
use tsrs_diagnostics as diagnostics;

// Independent build tasks can release the checkers and loader regions before reporting in project order.
#[test]
fn summary_outlives_project_files_and_resolves_mapped_lines() {
    fn capture(file_name: &str, mapped: bool) -> ErrorSummary {
        let config_storage = tsrs_compiler::ConfigStorage::new();
        let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

        let region = Region::new(4096);
        let _scope = region.enter();
        let factory = NodeFactory::fresh(db);
        let opts = SourceFileParseOptions { file_name: file_name.to_owned(), ..Default::default() };
        let file = factory
            .new_source_file(
                opts.clone(),
                alloc_str(db, "a\nb"),
                factory.new_node_list(vec![]),
                factory.new_token(Kind::EndOfFile),
            )
            .as_source_file_p();
        let loc = TextRange::new(2, 3);
        let mut errors =
            vec![new_diagnostic(db, Some(file), loc, &diagnostics::CANNOT_FIND_NAME_0, &[&"b"])];
        if mapped {
            file.set_content_mapper_info(ContentMapperSourceFileInfo {
                content_mapper: "mapper".into(),
                parse_options: opts,
                original_text: "\n\n\nb".into(),
                span_map: Some(tsrs_spanmap::new(&[tsrs_spanmap::Segment {
                    virtual_start: 2,
                    virtual_end: 3,
                    original_start: 3,
                    original_end: 4,
                    kind: tsrs_spanmap::Kind::ALIAS,
                    features: tsrs_spanmap::Feature::All,
                }])),
                ..Default::default()
            });
            errors.push(new_compiler_diagnostic(db, &diagnostics::FILE_0_NOT_FOUND, &[&"x"]));
            errors.push(new_external_diagnostic(
                db,
                Some(file),
                loc,
                "mapper",
                diagnostics::Category::Warning,
                1,
                "warning",
            ));
        } else {
            errors.push(new_diagnostic(
                db,
                Some(file),
                TextRange::new(0, 1),
                &diagnostics::CANNOT_FIND_NAME_0,
                &[&"a"],
            ));
        }
        ErrorSummary::from_diagnostics(&errors)
    }

    let mut summary = capture("/proj/b.vue", true);
    summary.append(capture("/proj/a.ts", false));
    let options = FormattingOptions {
        compare_paths_options: ComparePathsOptions {
            current_directory: "/proj".into(),
            use_case_sensitive_file_names: true,
        },
        new_line: "\n".into(),
    };
    let mut output = Vec::new();
    write_error_summary(&mut output, summary, &options);
    assert_eq!(
        String::from_utf8(output).unwrap(),
        "\nFound 4 errors in 2 files.\n\nErrors  Files\n     2  a.ts\x1b[90m:2\x1b[0m\n     1  b.vue\x1b[90m:4\x1b[0m\n\n"
    );
}

// A writer that cancels at its first write must see one diagnostic, and with the parallel path a chunk that had not
// started (the second) is never formatted. With the context cancelled before the call, nothing is formatted.
#[test]
fn formatting_stops_once_the_writer_cancels() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    for (count, single_threaded) in [(5, true), (2048 + 5, false)] {
        let list: Vec<_> = (0..count)
            .map(|i| new_compiler_diagnostic(db, &diagnostics::FILE_0_NOT_FOUND, &[&i]))
            .collect();
        let (ctx, cancel) = Context::default().with_cancel();
        let formatted = AtomicUsize::new(0);
        let mut writes = 0;
        format_diagnostics_in_order(
            &ctx,
            &list,
            single_threaded,
            &|out, _| {
                formatted.fetch_add(1, Ordering::SeqCst);
                out.push(b'.');
            },
            &mut |_| {
                writes += 1;
                cancel.call();
            },
        );
        assert_eq!(writes, 1, "{count} diagnostics");
        let formatted = formatted.load(Ordering::SeqCst);
        if single_threaded {
            assert_eq!(formatted, 1, "formatted after cancellation");
        } else {
            assert!(formatted <= 2048, "formatted {formatted} of {count} after cancellation");
        }

        let (ctx, cancel) = Context::default().with_cancel();
        cancel.call();
        let formatted = AtomicUsize::new(0);
        let mut writes = 0;
        format_diagnostics_in_order(
            &ctx,
            &list,
            single_threaded,
            &|_, _| {
                formatted.fetch_add(1, Ordering::SeqCst);
            },
            &mut |_| writes += 1,
        );
        assert_eq!((formatted.load(Ordering::SeqCst), writes), (0, 0), "{count} diagnostics");
    }
}

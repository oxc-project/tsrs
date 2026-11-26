use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use rustc_hash::FxHashMap;
use tsrs_core::P;
use tsrs_lint::engine::{
    ConfigHost, find_tsconfig, is_mapper_written, is_original_text, original_lint_range,
    verbatim_original_range, without_run_external_code_error,
};
use tsrs_lint::protocol::Range;
use tsrs_spanmap::{Kind, Segment};
use tsrs_vfs::{FS, vfstest, wrapvfs};

#[test]
fn shared_project_discovery_reads_each_config_once() {
    let region = tsrs_core::arena::Region::new(1 << 20);
    let _scope = region.enter();
    let mut files = vec![
        (
            "/project/tsconfig.json".to_owned(),
            r#"{"files":[],"references":[{"path":"./a"},{"path":"./b"},{"path":"."}]}"#.to_owned(),
        ),
        (
            "/project/a/tsconfig.json".to_owned(),
            r#"{"compilerOptions":{"composite":true},"include":["*.ts"],"references":[{"path":".."}]}"#.to_owned(),
        ),
        (
            "/project/b/tsconfig.json".to_owned(),
            r#"{"include":["*.ts"]}"#.to_owned(),
        ),
        (
            "/project/invalid/tsconfig.json".to_owned(),
            r#"{"compilerOptions":"#.to_owned(),
        ),
        ("/project/loose.ts".to_owned(), "export {};".to_owned()),
    ];
    for directory in ["a", "b"] {
        for index in 0..100 {
            files.push((format!("/project/{directory}/file{index}.ts"), "export {};".to_owned()));
        }
    }
    let fs = P::new(vfstest::from_map(files, true)).get();
    let reads = Arc::new(Mutex::new(BTreeMap::<String, usize>::new()));
    let count_reads = Arc::clone(&reads);
    let fs = wrapvfs::wrap(
        fs,
        wrapvfs::Replacements {
            read_file: Some(Box::new(move |path| {
                *count_reads.lock().unwrap().entry(path.to_owned()).or_default() += 1;
                fs.read_file(path)
            })),
            ..Default::default()
        },
    );
    let host = ConfigHost::new(Arc::new(fs), "/project".into());
    let mut configs = FxHashMap::default();
    for directory in ["a", "b"] {
        for index in 0..100 {
            assert_eq!(
                find_tsconfig(&format!("/project/{directory}/file{index}.ts"), &host, &mut configs),
                Some(format!("/project/{directory}/tsconfig.json")),
            );
        }
    }
    assert_eq!(find_tsconfig("/project/loose.ts", &host, &mut configs), None);
    assert_eq!(find_tsconfig("/project/loose.ts", &host, &mut configs), None);
    for name in ["first", "second"] {
        assert_eq!(
            find_tsconfig(&format!("/project/invalid/{name}.ts"), &host, &mut configs),
            None
        );
    }
    let reads = reads.lock().unwrap();
    for path in [
        "/project/tsconfig.json",
        "/project/a/tsconfig.json",
        "/project/b/tsconfig.json",
        "/project/invalid/tsconfig.json",
    ] {
        assert_eq!(reads.get(path), Some(&1), "{path}");
    }
}

#[test]
fn project_discovery_reads_each_extended_config_once() {
    let region = tsrs_core::arena::Region::new(1 << 20);
    let _scope = region.enter();
    let mut files = vec![
        (
            "/project/configs/root.json".to_owned(),
            r#"{"compilerOptions":{"strict":true}}"#.to_owned(),
        ),
        (
            "/project/configs/base.json".to_owned(),
            r#"{"extends":"./root.json","compilerOptions":{"noImplicitReturns":true}}"#.to_owned(),
        ),
    ];
    for project in ["a", "b", "c"] {
        files.push((
            format!("/project/{project}/tsconfig.json"),
            r#"{"extends":"../configs/base.json","include":["*.ts"]}"#.to_owned(),
        ));
        files.push((format!("/project/{project}/index.ts"), "export {};".to_owned()));
    }
    let fs = P::new(vfstest::from_map(files, true)).get();
    let reads = Arc::new(Mutex::new(BTreeMap::<String, usize>::new()));
    let count_reads = Arc::clone(&reads);
    let fs = wrapvfs::wrap(
        fs,
        wrapvfs::Replacements {
            read_file: Some(Box::new(move |path| {
                *count_reads.lock().unwrap().entry(path.to_owned()).or_default() += 1;
                fs.read_file(path)
            })),
            ..Default::default()
        },
    );
    let host = ConfigHost::new(Arc::new(fs), "/project".into());
    let mut configs = FxHashMap::default();
    for project in ["a", "b", "c"] {
        let expected = format!("/project/{project}/tsconfig.json");
        assert_eq!(
            find_tsconfig(&format!("/project/{project}/index.ts"), &host, &mut configs),
            Some(expected.clone()),
        );
        let options = configs[&tsrs_core::tspath::to_path(&expected, "/project", true)]
            .as_ref()
            .unwrap()
            .compiler_options()
            .unwrap();
        assert!(options.strict.is_true());
        assert!(options.no_implicit_returns.is_true());
    }
    let reads = reads.lock().unwrap();
    for path in ["/project/configs/root.json", "/project/configs/base.json"] {
        assert_eq!(reads.get(path), Some(&1), "{path}");
    }
}

#[test]
fn project_discovery_uses_canonical_file_membership() {
    let region = tsrs_core::arena::Region::new(1 << 20);
    let _scope = region.enter();
    let fs = vfstest::from_map(
        [
            (
                "/Project/tsconfig.json",
                r#"{"compilerOptions":{"composite":true},"files":["./src/../src/a.ts"]}"#,
            ),
            ("/Project/src/a.ts", "export {};"),
        ],
        false,
    );
    let host = ConfigHost::new(Arc::new(fs), "/project".into());
    let mut configs = FxHashMap::default();
    for directory in ["/PROJECT", "/project"] {
        assert_eq!(
            find_tsconfig(&format!("{directory}/src/A.ts"), &host, &mut configs),
            Some(format!("{directory}/tsconfig.json")),
        );
    }
}

#[test]
fn project_discovery_traverses_non_matching_composite_references() {
    let region = tsrs_core::arena::Region::new(1 << 20);
    let _scope = region.enter();
    let fs = vfstest::from_map(
        [
            (
                "/project/tsconfig.json",
                r#"{"compilerOptions":{"composite":true,"strict":true,"strictNullChecks":false},"files":[],"references":[{"path":"./app/tsconfig.app.json"},{"path":"./tool/tsconfig.tool.json"}]}"#,
            ),
            (
                "/project/app/tsconfig.app.json",
                r#"{"extends":"../tsconfig.json","include":["*.ts"],"references":[{"path":"../lib/tsconfig.lib.json"}]}"#,
            ),
            (
                "/project/tool/tsconfig.tool.json",
                r#"{"extends":"../tsconfig.json","include":["*.ts"],"references":[{"path":"../lib/tsconfig.lib.json"}]}"#,
            ),
            (
                "/project/lib/tsconfig.lib.json",
                r#"{"extends":"../tsconfig.json","include":["*.ts"],"exclude":["excluded.ts"],"references":[{"path":"../core/tsconfig.core.json"},{"path":"./tsconfig.lib.json"}]}"#,
            ),
            (
                "/project/core/tsconfig.core.json",
                r#"{"extends":"../tsconfig.json","include":["*.ts"],"references":[{"path":"../app/tsconfig.app.json"}]}"#,
            ),
            ("/project/app/index.ts", "export {};"),
            ("/project/tool/index.ts", "export {};"),
            ("/project/lib/index.ts", "export {};"),
            ("/project/core/index.ts", "export {};"),
            ("/project/lib/excluded.ts", "export {};"),
            ("/project/loose.ts", "export {};"),
        ],
        true,
    );
    let host = ConfigHost::new(Arc::new(fs), "/project".into());
    let mut configs = FxHashMap::default();
    for _ in 0..2 {
        for project in ["core", "lib", "tool", "app"] {
            let expected = format!("/project/{project}/tsconfig.{project}.json");
            assert_eq!(
                find_tsconfig(&format!("/project/{project}/index.ts"), &host, &mut configs),
                Some(expected.clone()),
            );
            let config =
                configs[&tsrs_core::tspath::to_path(&expected, "/project", true)].as_ref().unwrap();
            assert!(config.compiler_options().unwrap().strict.is_true());
            assert!(config.compiler_options().unwrap().strict_null_checks.is_false());
        }
        for file in ["loose.ts", "lib/excluded.ts"] {
            assert_eq!(find_tsconfig(&format!("/project/{file}"), &host, &mut configs), None);
        }
    }
    assert_eq!(configs.len(), 5);
}

#[test]
fn project_discovery_matches_extension_shadowed_files_without_capturing_excluded_files() {
    let region = tsrs_core::arena::Region::new(1 << 20);
    let _scope = region.enter();
    let fs = vfstest::from_map(
        [
            ("/project/tsconfig.json", r#"{"include":["src"],"exclude":["src/excluded.tsx"]}"#),
            ("/project/src/widget.ts", "export const a = 1;"),
            ("/project/src/widget.tsx", "export const b = 2;"),
            ("/project/src/excluded.ts", "export const c = 3;"),
            ("/project/src/excluded.tsx", "export const d = 4;"),
            ("/project/src/script.js", "export const e = 5;"),
        ],
        true,
    );
    let host = ConfigHost::new(Arc::new(fs), "/project".into());
    let mut configs = FxHashMap::default();
    assert_eq!(
        find_tsconfig("/project/src/widget.tsx", &host, &mut configs),
        Some("/project/tsconfig.json".into()),
    );
    assert_eq!(find_tsconfig("/project/src/excluded.tsx", &host, &mut configs), None);
    assert_eq!(find_tsconfig("/project/src/script.js", &host, &mut configs), None);
}

fn segment(
    virtual_start: u32,
    virtual_end: u32,
    original_start: u32,
    original_end: u32,
    kind: Kind,
) -> Segment {
    Segment { virtual_start, virtual_end, original_start, original_end, kind, ..Default::default() }
}

#[test]
fn the_fallback_tries_each_mapped_start() {
    // original "f()\nf", virtual "declare function f(): Promise<void>;\nf();\n": a generated atom maps to the empty
    // range at 0, the `f` of `f()` maps to the `f` at 4, and `()` maps to the `()` at 1. The report on `f()` at
    // virtual [37, 40) starts where the atom ends and where the `f` segment starts. Through the `f` segment, the
    // start is 4, after every mapped end, so the start through the atom (0) is used, as Volar's
    // `fallbackToAnyMatch` does.
    let segments = [
        segment(0, 37, 0, 0, Kind::ATOM),
        segment(37, 38, 4, 5, Kind::VERBATIM),
        segment(38, 40, 1, 3, Kind::VERBATIM),
    ];
    assert_eq!(
        original_lint_range(&segments, Range { pos: 37, end: 40 }),
        Some(Range { pos: 0, end: 3 })
    );
}

#[test]
fn ts18068_is_dropped_only_without_run_external_code() {
    let region = tsrs_core::arena::Region::new(1 << 20);
    let _scope = region.enter();
    let ts18068 = tsrs_ast::new_compiler_diagnostic(
        &tsrs_diagnostics::CONTENT_MAPPERS_REQUIRE_THE_RUN_EXTERNAL_CODE_COMMAND_LINE_FLAG_TO_BE_ENABLED,
        &[],
    );
    let other = tsrs_ast::new_compiler_diagnostic(&tsrs_diagnostics::EXPRESSION_EXPECTED, &[]);

    let kept = without_run_external_code_error(vec![ts18068, other], true);
    assert_eq!(kept.len(), 2);

    let filtered = without_run_external_code_error(vec![ts18068, other], false);
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].code(), other.code());
}

#[test]
fn mapper_written_text_is_text_without_a_verbatim_copy() {
    // astro2tsx: original "{\n\treturn x;\n}" (the `return` at 3), virtual "{\n\tthrow  x;\n}". The mapper wrote
    // `throw ` at [3, 9) between two verbatim segments. The report on `x` at [10, 11) maps, but the `throw` keyword
    // that the verdict depends on is mapper-written.
    let segments = [segment(0, 3, 0, 3, Kind::VERBATIM), segment(9, 14, 9, 14, Kind::VERBATIM)];
    assert!(is_mapper_written(&segments, Range { pos: 3, end: 8 }));
    assert!(is_mapper_written(&segments, Range { pos: 3, end: 9 }));
    // The `x` and the user's indentation in front of the keyword are verbatim.
    assert!(!is_mapper_written(&segments, Range { pos: 10, end: 11 }));
    assert!(!is_mapper_written(&segments, Range { pos: 1, end: 3 }));
    // One verbatim byte is enough: the range is not all mapper-written.
    assert!(!is_mapper_written(&segments, Range { pos: 2, end: 8 }));
    assert!(!is_mapper_written(&segments, Range { pos: 3, end: 10 }));
    // An empty range has no text.
    assert!(!is_mapper_written(&segments, Range { pos: 5, end: 5 }));
    // A file whose text is all generated.
    assert!(is_mapper_written(&[], Range { pos: 0, end: 5 }));
    // astro2tsx: original "{\n\treturn;\n}", virtual "{\n\tthrow undefined;\n}". The report on the statement at
    // [3, 19) starts where the first segment ends and ends in the second one, so it maps to `return;`. Its keyword
    // at [3, 8) is mapper-written, and the statement is not, because of its `;`.
    let segments = [segment(0, 3, 0, 3, Kind::VERBATIM), segment(18, 21, 9, 12, Kind::VERBATIM)];
    assert!(is_mapper_written(&segments, Range { pos: 3, end: 8 }));
    assert!(!is_mapper_written(&segments, Range { pos: 3, end: 19 }));
}

#[test]
fn text_inside_atoms_and_empty_segments_is_mapper_written() {
    // The Vue mapper: an event handler wrapper `: (...) => {\nreturn (` is one atom that is attributed to the tag
    // name, and `select(item)` is verbatim. Virtual: atom [10, 40), verbatim [40, 52), atom [52, 60).
    let segments = [
        segment(10, 40, 1, 3, Kind::ATOM),
        segment(40, 52, 20, 32, Kind::VERBATIM),
        segment(52, 60, 1, 3, Kind::ATOM),
    ];
    assert!(is_mapper_written(&segments, Range { pos: 32, end: 38 }));
    assert!(!is_mapper_written(&segments, Range { pos: 40, end: 46 }));
    assert!(is_mapper_written(&segments, Range { pos: 52, end: 53 }));
    // A whole atom or alias in the range is the user's token in another spelling: the Vue mapper writes `=>` for
    // `=&gt;` in an attribute, and `onClick` for `click`. Text inside it is still mapper-written.
    assert!(!is_mapper_written(&[segment(20, 22, 5, 10, Kind::ATOM)], Range { pos: 20, end: 22 }));
    assert!(!is_mapper_written(&[segment(0, 7, 1, 6, Kind::ALIAS)], Range { pos: 0, end: 7 }));
    assert!(is_mapper_written(&[segment(0, 7, 1, 6, Kind::ALIAS)], Range { pos: 1, end: 4 }));
    // An atom with an empty original range is code that the mapper wrote at one point, such as the `export default`
    // of a Vue component.
    assert!(is_mapper_written(&[segment(0, 14, 3, 3, Kind::ATOM)], Range { pos: 0, end: 14 }));
    // An empty verbatim segment (a navigation anchor of the Vue mapper) at the start of, inside, and at the end of
    // generated text covers no text.
    let anchors = [
        segment(0, 4, 0, 4, Kind::VERBATIM),
        segment(4, 4, 7, 7, Kind::VERBATIM),
        segment(6, 6, 8, 8, Kind::VERBATIM),
        segment(9, 9, 9, 9, Kind::VERBATIM),
        segment(9, 12, 9, 12, Kind::VERBATIM),
    ];
    assert!(is_mapper_written(&anchors, Range { pos: 4, end: 9 }));
    assert!(!is_mapper_written(&anchors, Range { pos: 4, end: 10 }));
    assert!(!is_mapper_written(&anchors, Range { pos: 3, end: 9 }));
}

#[test]
fn original_text_is_text_that_verbatim_segments_cover() {
    // The Vue mapper: `member.foo` in a template becomes `member.value.foo`. `member` at [0, 6) and `.foo` at [12, 16)
    // are verbatim, the `.` at [6, 7) is in a gap, and `value` at [7, 12) is an atom that maps to `member`.
    let segments = [
        segment(0, 6, 20, 26, Kind::VERBATIM),
        segment(7, 12, 20, 26, Kind::ATOM),
        segment(12, 16, 26, 30, Kind::VERBATIM),
    ];
    assert!(is_original_text(&segments, Range { pos: 0, end: 6 }));
    assert!(is_original_text(&segments, Range { pos: 13, end: 16 }));
    assert!(!is_original_text(&segments, Range { pos: 7, end: 12 }));
    // A gap or an atom anywhere in the range.
    assert!(!is_original_text(&segments, Range { pos: 0, end: 7 }));
    assert!(!is_original_text(&segments, Range { pos: 6, end: 7 }));
    assert!(!is_original_text(&segments, Range { pos: 11, end: 13 }));
    // Text after the last segment is generated, and an empty range has no text.
    assert!(!is_original_text(&segments, Range { pos: 14, end: 18 }));
    assert!(!is_original_text(&segments, Range { pos: 3, end: 3 }));
    assert!(!is_original_text(&[], Range { pos: 0, end: 1 }));
    // Two verbatim segments that meet, with an empty segment (a navigation anchor) between them.
    let adjacent = [
        segment(0, 4, 0, 4, Kind::VERBATIM),
        segment(4, 4, 9, 9, Kind::ATOM),
        segment(4, 8, 4, 8, Kind::VERBATIM),
    ];
    assert!(is_original_text(&adjacent, Range { pos: 2, end: 6 }));
    // Two verbatim segments that meet in the virtual text but copy two pieces of the original text: `fooBar` from
    // `foo-Bar` is not a spelling that the user wrote.
    let spliced = [segment(0, 3, 0, 3, Kind::VERBATIM), segment(3, 6, 4, 7, Kind::VERBATIM)];
    assert!(is_original_text(&spliced, Range { pos: 3, end: 6 }));
    assert!(!is_original_text(&spliced, Range { pos: 0, end: 6 }));
    // An alias is the user's token in another spelling, not a copy: `onClick` for `@click`.
    assert!(!is_original_text(&[segment(0, 7, 1, 6, Kind::ALIAS)], Range { pos: 0, end: 7 }));
}

#[test]
fn the_verbatim_parts_of_a_range_give_its_original_text() {
    // The Vue mapper: `a + b` at [40, 45) in a template becomes `__VLS_ctx.a + __VLS_ctx.b`. Each `__VLS_ctx.`, at
    // [0, 10) and [14, 24), is an atom that maps to the name after it. `a + ` at [10, 14) and `b` at [24, 25) are
    // verbatim.
    let segments = [
        segment(0, 10, 40, 41, Kind::ATOM),
        segment(10, 14, 40, 44, Kind::VERBATIM),
        segment(14, 24, 44, 45, Kind::ATOM),
        segment(24, 25, 44, 45, Kind::VERBATIM),
    ];
    let original = |pos, end| verbatim_original_range(&segments, Range { pos, end });
    assert_eq!(original(0, 25), Some(Range { pos: 40, end: 45 }));
    assert_eq!(original(0, 11), Some(Range { pos: 40, end: 41 }));
    assert_eq!(original(14, 25), Some(Range { pos: 44, end: 45 }));
    // Part of a verbatim segment.
    assert_eq!(original(12, 13), Some(Range { pos: 42, end: 43 }));
    // No verbatim text, or an empty range.
    assert_eq!(original(14, 24), None);
    assert_eq!(original(10, 10), None);
    // An atom that maps to original text after the verbatim piece: in `a + __VLS_ctx.`, the atom stands for `b`, so the
    // piece `a + ` is not all of the user's text there.
    assert_eq!(original(10, 24), None);
    // The `.value` that the Vue mapper adds to `member` maps to `member`, so `member.value` gives `member`.
    let added_value = [segment(0, 6, 20, 26, Kind::VERBATIM), segment(7, 12, 20, 26, Kind::ATOM)];
    assert_eq!(
        verbatim_original_range(&added_value, Range { pos: 0, end: 12 }),
        Some(Range { pos: 20, end: 26 })
    );
    // Real segments of `@vue/content-mapper` 4.0.0-alpha.0 in misskey, with smaller offsets; 4.0.0-alpha.3 gives the same
    // messages. The mapper writes wrappers as atoms that map to the attribute name in front of the expression, and the
    // piece is the user's text.
    // `:emojiUrl="reactionEmojis[emojiName]"` gives `__VLS_unwrap(emojiName, {} as import('vue').Ref<unknown>)`, with
    // `emojiUrl` at [10, 18) and `emojiName` at [35, 44).
    let unwrapped = [
        segment(0, 13, 10, 18, Kind::ATOM),
        segment(13, 22, 35, 44, Kind::VERBATIM),
        segment(22, 57, 10, 18, Kind::ATOM),
    ];
    assert_eq!(
        verbatim_original_range(&unwrapped, Range { pos: 0, end: 57 }),
        Some(Range { pos: 35, end: 44 })
    );
    // `:title="i18n.ts._visibility[note.visibility]"` gives `note.value.visibility`, with `title` at [3, 8) and
    // `note.visibility` at [30, 45). The `.` of `.value` maps to `title`, and `value` maps to `note`.
    let added_value_in_attribute = [
        segment(0, 4, 30, 34, Kind::VERBATIM),
        segment(4, 5, 3, 8, Kind::ATOM),
        segment(5, 10, 30, 34, Kind::ATOM),
        segment(10, 21, 34, 45, Kind::VERBATIM),
    ];
    assert_eq!(
        verbatim_original_range(&added_value_in_attribute, Range { pos: 0, end: 21 }),
        Some(Range { pos: 30, end: 45 })
    );
    // A name that the mapper wrote for other original text: `user.$camel(nick-name)` becomes `user.nickName`.
    let camelized = [segment(0, 5, 0, 5, Kind::VERBATIM), segment(5, 13, 12, 21, Kind::ALIAS)];
    assert_eq!(verbatim_original_range(&camelized, Range { pos: 0, end: 13 }), None);
    // Verbatim parts that are not one piece of the original text: the original text has a token between them that the
    // mapper replaced, or the mapper wrote them in another order.
    let replaced = [segment(0, 3, 0, 3, Kind::VERBATIM), segment(3, 6, 5, 8, Kind::VERBATIM)];
    assert_eq!(verbatim_original_range(&replaced, Range { pos: 0, end: 6 }), None);
    let reordered = [segment(0, 3, 5, 8, Kind::VERBATIM), segment(3, 6, 0, 3, Kind::VERBATIM)];
    assert_eq!(verbatim_original_range(&reordered, Range { pos: 0, end: 6 }), None);
}

// Port of source_mapper_test.go plus decoder and data-URL coverage.

use std::sync::Arc;
use tsrs_sourcemap::*;

use rustc_hash::FxHashMap;
use tsrs_core::tspath::ComparePathsOptions;

struct TestHost {
    files: FxHashMap<String, String>,
}

impl Host for TestHost {
    fn use_case_sensitive_file_names(&self) -> bool {
        true
    }
    fn get_ecma_line_info(&self, file_name: &str) -> Option<Arc<ECMALineInfo>> {
        let text = self.files.get(file_name)?;
        Some(create_ecma_line_info(text.clone(), tsrs_core::compute_ecma_line_starts(text)))
    }
    fn read_file(&self, file_name: &str) -> Option<String> {
        self.files.get(file_name).cloned()
    }
}

#[test]
fn decoder_reads_what_the_generator_writes() {
    let mut r#gen =
        new_generator("main.js", "", "/", tsrs_core::tspath::ComparePathsOptions::default());
    let s = r#gen.add_source("/main.ts");
    let n = r#gen.add_name("foo");
    r#gen.add_source_mapping(0, 4, s, 1, 2).unwrap();
    r#gen.add_named_source_mapping(0, 40, s, 0, 0, n).unwrap();
    r#gen.add_generated_mapping(2, 1).unwrap();
    let raw = r#gen.raw_source_map();

    let mut decoder = decode_mappings(&raw.mappings);
    let mappings: Vec<Mapping> = decoder.values().collect();
    assert_eq!(decoder.error(), None);
    let m = |gl, gc, si, sl, sc, ni| Mapping {
        generated_line: gl,
        generated_character: gc,
        source_index: si,
        source_line: sl,
        source_character: sc,
        name_index: ni,
    };
    assert_eq!(
        mappings,
        vec![
            m(
                SourceIndex::Index(0).get().unwrap(),
                4,
                SourceIndex::Index(0),
                Some(1),
                Some(2),
                MISSING_NAME
            ),
            m(0, 40, SourceIndex::Index(0), Some(0), Some(0), NameIndex::Index(0)),
            m(2, 1, MISSING_SOURCE, MISSING_LINE_OR_COLUMN, MISSING_UTF16_COLUMN, MISSING_NAME),
        ]
    );
    assert!(mappings[0].is_source_mapping());
    assert!(!mappings[2].is_source_mapping());
}

#[test]
fn decoder_errors_stop_iteration() {
    for (mappings, error) in [
        ("A!", "Invalid character in VLQ"),
        ("g", "Error in decoding base64VLQFormatDecode, past the mapping string"),
        ("AA", "Unsupported Format: No entries after sourceIndex"),
        ("AAA", "Unsupported Format: No entries after sourceLine"),
        ("AAAAAA", "Unsupported Error Format: Entries after nameIndex"),
        ("D", "Invalid generatedCharacter found"),
    ] {
        let mut decoder = decode_mappings(mappings);
        let _: Vec<Mapping> = decoder.values().collect();
        assert_eq!(decoder.error(), Some(error), "{mappings}");
        assert!(decoder.next().is_none());
    }
}

#[test]
fn base64_url_parsing() {
    assert_eq!(try_parse_base64_url("main.js.map"), ("", false));
    assert_eq!(try_parse_base64_url("data:text/plain,x"), ("", true));
    assert_eq!(try_parse_base64_url("data:application/json;base64,eyJ9"), ("eyJ9", true));
    assert_eq!(
        try_parse_base64_url("data:application/json;charset=UTF-8;base64,eyJ9"),
        ("eyJ9", true)
    );
    assert_eq!(
        try_parse_base64_url("data:application/json;charset=latin1;base64,eyJ9"),
        ("", true)
    );
    assert_eq!(try_parse_base64_url("data:application/json;base64,ey J9"), ("", true));
}

#[test]
fn test_try_parse_base64_url() {
    for (url, payload, matched) in [
        ("out.d.ts.map", "", false),
        ("data:", "", true),
        ("data:text/plain;base64,e30=", "", true),
        ("data:application/json;charset=", "", true),
        ("data:application/json;charset=x", "", true),
        ("data:application/json;charset=ut", "", true),
        ("data:application/json;charset=utf", "", true),
        ("data:application/json;charset=utf-", "", true),
        ("data:application/json;charset=utf-8", "", true),
        ("data:application/json;charset=utf-8;", "", true),
        ("data:application/json;charset=ascii;base64,e30=", "", true),
        ("data:application/json;charset=utf-8;base64,e30=!", "", true),
        ("data:application/json;base64,e30=", "e30=", true),
        ("data:application/json;charset=utf-8;base64,e30=", "e30=", true),
        ("data:application/json;charset=UtF-8;base64,e30=", "e30=", true),
    ] {
        assert_eq!(try_parse_base64_url(url), (payload, matched), "{url}");
    }
}

#[test]
fn test_source_mapper_skips_malformed_data_url() {
    const GENERATED_FILE: &str = "/project/out/out.d.ts";
    let mut host = TestHost {
        files: FxHashMap::from_iter([
            (
                GENERATED_FILE.to_string(),
                "declare const value: number;\n//# sourceMappingURL=data:application/json;charset=x"
                    .to_string(),
            ),
            ("/project/out/src.ts".to_string(), "export const value = 0;".to_string()),
        ]),
    };
    assert!(get_document_position_mapper(&host, GENERATED_FILE).is_none());

    host.files.insert(
        format!("{GENERATED_FILE}.map"),
        r#"{"version":3,"file":"out.d.ts","sources":["src.ts"],"names":[],"mappings":"AAAA"}"#
            .to_string(),
    );
    let mapper = get_document_position_mapper(&host, GENERATED_FILE).unwrap();
    assert_eq!(
        mapper.get_source_position(&DocumentPosition {
            file_name: GENERATED_FILE.to_string(),
            pos: 0,
        }),
        Some(DocumentPosition { file_name: "/project/out/src.ts".to_string(), pos: 0 })
    );
}

#[test]
fn base64_std_decoding() {
    assert_eq!(base64_std_decode_string("eyJ9"), Some(b"{\"}".to_vec()));
    assert_eq!(base64_std_decode_string("QQ=="), Some(b"A".to_vec()));
    assert_eq!(base64_std_decode_string("QUI="), Some(b"AB".to_vec()));
    assert_eq!(base64_std_decode_string("QR=="), Some(b"A".to_vec()));
    assert_eq!(base64_std_decode_string("QQ"), None);
    assert_eq!(base64_std_decode_string("QQ=A"), None);
    assert_eq!(base64_std_decode_string("Q==="), None);
    assert_eq!(base64_std_decode_string("QQ==QQ=="), None);
}

fn test_host(map_comment: &str, map_file: Option<&str>) -> TestHost {
    let mut files = FxHashMap::default();
    files.insert("/src/main.ts".to_string(), "let x: number = 1;\nlet y = x;\n".to_string());
    files.insert("/out/main.js".to_string(), format!("let x = 1;\nlet y = x;\n{map_comment}\n"));
    if let Some(map_file) = map_file {
        files.insert("/out/main.js.map".to_string(), map_file.to_string());
    }
    TestHost { files }
}

fn generate_map() -> Generator {
    let mut r#gen = new_generator(
        "main.js",
        "",
        "/out",
        ComparePathsOptions {
            use_case_sensitive_file_names: true,
            current_directory: "/".to_string(),
        },
    );
    let s = r#gen.add_source("/src/main.ts");
    r#gen.add_source_mapping(0, 0, s, 0, 0).unwrap();
    r#gen.add_source_mapping(0, 4, s, 0, 4).unwrap();
    r#gen.add_source_mapping(1, 0, s, 1, 0).unwrap();
    r#gen.add_source_mapping(1, 8, s, 1, 8).unwrap();
    r#gen
}

#[test]
fn document_position_mapper_from_map_file() {
    let map = generate_map().string();
    assert!(map.contains(r#""sources":["../src/main.ts"]"#), "{map}");
    let host = test_host("//# sourceMappingURL=main.js.map", Some(&map));
    let mapper = get_document_position_mapper(&host, "/out/main.js").unwrap();

    // "y" in main.js (line 1, char 4) -> closest mapping at or after it is (1, 8) -> main.ts line 1 char 8.
    let pos = mapper
        .get_source_position(&DocumentPosition { file_name: "/out/main.js".to_string(), pos: 15 })
        .unwrap();
    assert_eq!(pos, DocumentPosition { file_name: "/src/main.ts".to_string(), pos: 19 + 8 });

    let pos = mapper
        .get_generated_position(&DocumentPosition { file_name: "/src/main.ts".to_string(), pos: 4 })
        .unwrap();
    assert_eq!(pos, DocumentPosition { file_name: "/out/main.js".to_string(), pos: 4 });

    assert!(
        mapper
            .get_generated_position(&DocumentPosition {
                file_name: "/src/other.ts".to_string(),
                pos: 0
            })
            .is_none()
    );
    assert!(
        mapper
            .get_source_position(&DocumentPosition {
                file_name: "/out/main.js".to_string(),
                pos: 1000
            })
            .is_none()
    );
}

#[test]
fn document_position_mapper_from_data_url() {
    let url = generate_map().base64_data_url();
    let host = test_host(&format!("//# sourceMappingURL={url}"), None);
    let mapper = get_document_position_mapper(&host, "/out/main.js").unwrap();
    let pos = mapper
        .get_generated_position(&DocumentPosition {
            file_name: "/src/main.ts".to_string(),
            pos: 19,
        })
        .unwrap();
    assert_eq!(pos, DocumentPosition { file_name: "/out/main.js".to_string(), pos: 11 });
}

#[test]
fn document_position_mapper_rejects_inlined_sources() {
    let mut r#gen = generate_map();
    r#gen.set_source_content(SourceIndex::Index(0), "let x: number = 1;\n").unwrap();
    let host = test_host("", Some(&r#gen.string()));
    assert!(get_document_position_mapper(&host, "/out/main.js").is_none());
}

fn mapper_for_source_case(
    source_map: &str,
    source_files: &[(&str, &str)],
) -> DocumentPositionMapper {
    let mut files = FxHashMap::default();
    files.insert("/project/out/out.d.ts".to_string(), "generated".to_string());
    for &(path, text) in source_files {
        files.insert(path.to_string(), text.to_string());
    }
    let host = TestHost { files };
    convert_document_to_source_mapper(&host, source_map, "/project/out/out.d.ts.map").unwrap()
}

fn source_position(mapper: &DocumentPositionMapper) -> Option<DocumentPosition> {
    mapper.get_source_position(&DocumentPosition {
        file_name: "/project/out/out.d.ts".to_string(),
        pos: 0,
    })
}

#[test]
fn test_source_mapper_preserves_empty_source_entries() {
    let mapper = mapper_for_source_case(
        r#"{"version":3,"file":"out.d.ts","sourceRoot":"../src","sources":["","real.ts"],"names":[],"mappings":"ACAA"}"#,
        &[("/project/src/real.ts", "source")],
    );
    assert_eq!(
        source_position(&mapper),
        Some(DocumentPosition { file_name: "/project/src/real.ts".to_string(), pos: 0 })
    );
    assert_eq!(
        mapper.get_generated_position(&DocumentPosition {
            file_name: "/project/src/real.ts".to_string(),
            pos: 0,
        }),
        Some(DocumentPosition { file_name: "/project/out/out.d.ts".to_string(), pos: 0 })
    );
}

#[test]
fn test_source_mapper_resolves_empty_source_to_source_root() {
    let mapper = mapper_for_source_case(
        r#"{"version":3,"file":"out.d.ts","sourceRoot":"../src","sources":[""],"names":[],"mappings":"AAAA"}"#,
        &[("/project/src", "source")],
    );
    assert_eq!(
        source_position(&mapper),
        Some(DocumentPosition { file_name: "/project/src".to_string(), pos: 0 })
    );
}

#[test]
fn test_source_mapper_resolves_empty_source_to_map_url_without_source_root() {
    let mapper = mapper_for_source_case(
        r#"{"version":3,"file":"out.d.ts","sources":[""],"names":[],"mappings":"AAAA"}"#,
        &[("/project/out/out.d.ts.map", "source")],
    );
    assert_eq!(
        source_position(&mapper),
        Some(DocumentPosition { file_name: "/project/out/out.d.ts.map".to_string(), pos: 0 })
    );
}

#[test]
fn test_source_mapper_treats_empty_source_root_as_absent() {
    let files = [
        ("/project/out/out.d.ts.map", "map-relative empty source"),
        ("/project/out/a.ts", "map-relative source"),
        ("/project/src/a.ts", "parent-relative source"),
        ("/", "unrelated root"),
    ];
    for (source, expected) in [
        ("", "/project/out/out.d.ts.map"),
        ("a.ts", "/project/out/a.ts"),
        ("../src/a.ts", "/project/src/a.ts"),
        ("missing.ts", ""),
    ] {
        for root_field in ["", r#""sourceRoot":"","#] {
            let map = format!(
                r#"{{"version":3,"file":"out.d.ts",{root_field}"sources":["{source}"],"names":[],"mappings":"AAAA"}}"#
            );
            let mapper = mapper_for_source_case(&map, &files);
            let pos = source_position(&mapper);
            if expected.is_empty() {
                assert!(pos.is_none(), "{source} / {root_field}");
            } else {
                assert_eq!(
                    pos,
                    Some(DocumentPosition { file_name: expected.to_string(), pos: 0 }),
                    "{source} / {root_field}"
                );
            }
        }
    }
}

#[test]
fn test_source_mapper_prefixes_absolute_source_with_nonempty_source_root() {
    let mapper = mapper_for_source_case(
        r#"{"version":3,"file":"out.d.ts","sourceRoot":"../src","sources":["/actual/a.ts"],"names":[],"mappings":"AAAA"}"#,
        &[("/project/src/actual/a.ts", "prefixed source"), ("/actual/a.ts", "unprefixed")],
    );
    assert_eq!(
        source_position(&mapper),
        Some(DocumentPosition { file_name: "/project/src/actual/a.ts".to_string(), pos: 0 })
    );
}

#[test]
fn test_source_mapper_retains_duplicate_source_indices() {
    let mapper = mapper_for_source_case(
        r#"{"version":3,"file":"out.d.ts","sourceRoot":"../src","sources":["",""],"names":[],"mappings":"AAAA"}"#,
        &[("/project/src", "source")],
    );
    assert_eq!(
        mapper.get_generated_position(&DocumentPosition {
            file_name: "/project/src".to_string(),
            pos: 0,
        }),
        Some(DocumentPosition { file_name: "/project/out/out.d.ts".to_string(), pos: 0 })
    );
}

#[test]
fn test_source_mapper_preserves_null_source_entries() {
    let mapper = mapper_for_source_case(
        r#"{"version":3,"file":"out.d.ts","sources":[null,"real.ts"],"names":[],"mappings":"ACAA"}"#,
        &[("/project/out/real.ts", "source")],
    );
    assert_eq!(
        source_position(&mapper),
        Some(DocumentPosition { file_name: "/project/out/real.ts".to_string(), pos: 0 })
    );
    let null_mapper = mapper_for_source_case(
        r#"{"version":3,"file":"out.d.ts","sources":[null],"names":[],"mappings":"AAAA"}"#,
        &[],
    );
    assert_eq!(source_position(&null_mapper), None);
}

#[test]
fn test_source_mapper_ignores_out_of_range_source_index() {
    let mapper = mapper_for_source_case(
        r#"{"version":3,"file":"out.d.ts","sources":["real.ts"],"names":[],"mappings":"ACAA"}"#,
        &[],
    );
    assert_eq!(source_position(&mapper), None);
}

// Go's host for this test and the next has no file at the URL, so it can't tell a rejected URL from a missing file.
// This host has one, so resolving the URL instead of rejecting it maps the position.
#[test]
fn test_source_mapper_ignores_source_url_suffix() {
    const SOURCE_URL: &str = "https://example.com/source.ts?version=1";
    let mapper = mapper_for_source_case(
        r#"{"version":3,"file":"out.d.ts","sources":["https://example.com/source.ts?version=1"],"names":[],"mappings":"AAAA"}"#,
        &[(SOURCE_URL, "source")],
    );
    assert_eq!(source_position(&mapper), None);
    assert_eq!(
        mapper.get_generated_position(&DocumentPosition {
            file_name: SOURCE_URL.to_string(),
            pos: 0,
        }),
        None
    );
}

#[test]
fn test_source_mapper_ignores_external_map_url_suffix() {
    let generated_file = "/project/out/out.d.ts";
    let mut files = FxHashMap::default();
    files.insert(
        generated_file.to_string(),
        "declare const value: number;\n//# sourceMappingURL=https://example.com/out.d.ts.map?version=1"
            .to_string(),
    );
    files.insert(
        "https://example.com/out.d.ts.map?version=1".to_string(),
        r#"{"version":3,"file":"out.d.ts","sources":["source.ts"],"names":[],"mappings":"AAAA"}"#
            .to_string(),
    );
    let host = TestHost { files };
    assert!(get_document_position_mapper(&host, generated_file).is_none());
}

// source_mapper.go:67: `createDocumentPositionMapper` returns nil when the map's `file` is a URL with a query or
// fragment, so `convertDocumentToSourceMapper` does too.
#[test]
fn source_mapper_rejects_generated_file_url_suffix() {
    let mut files = FxHashMap::default();
    files.insert("https://example.com/out.d.ts?version=1".to_string(), "generated".to_string());
    files.insert("/project/out/source.ts".to_string(), "source".to_string());
    let host = TestHost { files };
    assert!(
        convert_document_to_source_mapper(
            &host,
            r#"{"version":3,"file":"https://example.com/out.d.ts?version=1","sources":["source.ts"],"names":[],"mappings":"AAAA"}"#,
            "/project/out/out.d.ts.map",
        )
        .is_none()
    );
}

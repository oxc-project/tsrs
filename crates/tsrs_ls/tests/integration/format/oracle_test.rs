use tsrs_ls::format::api::*;
use tsrs_ls::format::*;

// Exact comparison of format_document against the Go formatter: tools/oracle/format prints the Go edits for each file
// of a list; this test recomputes them and compares. It needs the Go oracle's output, so it is ignored by default.
// From the repository root, with ts-ref at the pinned commit, for each preset (default, api, alt, insert, indent):
//   mkdir -p ts-ref/tsc/cmd/tsrs-oracle-format && cp tools/oracle/format/main.go ts-ref/tsc/cmd/tsrs-oracle-format/
//   (cd ts-ref/tsc && go build -o /tmp/oracle-format ./cmd/tsrs-oracle-format)
//   find "$PWD"/ts-ref/tsc/testdata/tests/cases/{compiler,conformance} -type f \( -name '*.ts' -o -name '*.tsx' \) \
//     | sort | /tmp/oracle-format <preset, nothing for default> > /tmp/go-<preset>.txt
//   TSRS_FORMAT_ORACLE=/tmp/go-<preset>.txt TSRS_FORMAT_ORACLE_PRESET=<preset> \
//     cargo test -p tsrs_ls --test integration format::oracle_test -- --ignored
use tsrs_core::{ScriptKind, Tristate};

use crate::astnav::tokens_test::parse_for_test;
use crate::format::api_test::settings;
use tsrs_ls::lsutil;

fn serialize(edits: &[tsrs_core::TextChange]) -> String {
    let mut s = String::new();
    s.extend(edits.iter().map(|e| {
        format!("{},{},{};", e.pos(), e.end(), tsrs_core::json::marshal_string(&e.new_text))
    }));
    s
}

/// A corpus file whose formatting differs from Go's on purpose, with the presets it differs under. The test reports
/// it instead of failing, checks that the difference is still only the one described, and fails once it matches.
struct KnownDifference {
    file: &'static str,
    presets: &'static [&'static str],
    reason: &'static str,
}

// docs/DEFAULTS.md, Language server: tsrs trims each line's trailing whitespace once
// (format/span.rs `trim_trailing_whitespaces_for_remaining_range`). In both files the only difference is delete
// edits Go returns and tsrs does not.
const KNOWN_DIFFERENCES: &[KnownDifference] = &[
    KnownDifference {
        file: "compiler/es6ClassTest.ts",
        presets: &["default", "api"],
        reason: "Go returns one delete edit twice, and with CRLF line endings also trims the spaces after a \
                 `//` comment that is followed by another comment; tsrs returns the delete once and keeps those \
                 spaces",
    },
    KnownDifference {
        file: "conformance/parser/ecmascript5/parserSyntaxWalker.generated.ts",
        presets: &["default", "api"],
        reason: "Go returns one delete edit twice; tsrs returns it once",
    },
];

// Go's oracle formats the raw bytes of these files; tsrs parses UTF-8 text, so they are not compared.
const NOT_UTF8: &[&str] = &[
    "compiler/bom-utf16be.ts",
    "compiler/bom-utf16le.ts",
    "compiler/regexInvalidUtf8WithUnicodeFlag.ts",
];

fn is_corpus_file(path: &str, file: &str) -> bool {
    path.ends_with(&format!("/{file}"))
}

/// Splits a serialized edit list (`pos,end,<json string>;` per edit) into its edits; `None` if it is not one
/// (an indentation list, or `PANIC`).
fn edits(serialized: &str) -> Option<Vec<&str>> {
    let mut out = Vec::new();
    let mut rest = serialized;
    while !rest.is_empty() {
        let bytes = rest.as_bytes();
        let mut i = rest.find('"')? + 1;
        while *bytes.get(i)? != b'"' {
            i += if bytes[i] == b'\\' { 2 } else { 1 };
        }
        if bytes.get(i + 1) != Some(&b';') {
            return None;
        }
        out.push(&rest[..i + 2]);
        rest = &rest[i + 2..];
    }
    Some(out)
}

/// Whether `got` is `want` with only some deletions (`"";` edits) left out.
fn only_deletions_missing(want: &str, got: &str) -> bool {
    let (Some(want), Some(got)) = (edits(want), edits(got)) else {
        return false;
    };
    let mut got = got.into_iter().peekable();
    for edit in want {
        if got.peek() == Some(&edit) {
            got.next();
        } else if !edit.ends_with(",\"\";") {
            return false;
        }
    }
    got.next().is_none()
}

#[test]
#[ignore = "needs TSRS_FORMAT_ORACLE, the Go formatter oracle's output (see the comment at the top of the file)"]
fn test_format_document_matches_go_oracle() {
    // Deeply nested corpus files need the stack size the server's worker threads get.
    std::thread::Builder::new().stack_size(512 << 20).spawn(run_oracle).unwrap().join().unwrap();
}

fn run_oracle() {
    let oracle = std::env::var("TSRS_FORMAT_ORACLE")
        .expect("TSRS_FORMAT_ORACLE must name the Go formatter oracle's output");
    let preset =
        std::env::var("TSRS_FORMAT_ORACLE_PRESET").unwrap_or_else(|_| "default".to_string());
    let options = match preset.as_str() {
        "api" => settings(4, 4, 4, Tristate::True, |s| {
            s.insert_space_before_type_annotation = Tristate::True;
        }),
        "alt" | "insert" => {
            let mut s = lsutil::get_default_format_code_settings();
            s.tab_size = 2;
            s.indent_size = 2;
            s.base_indent_size = 1;
            s.convert_tabs_to_spaces = Tristate::False;
            s.insert_space_after_comma_delimiter = Tristate::False;
            s.insert_space_after_semicolon_in_for_statements = Tristate::False;
            s.insert_space_before_and_after_binary_operators = Tristate::False;
            s.insert_space_after_constructor = Tristate::True;
            s.insert_space_after_keywords_in_control_flow_statements = Tristate::False;
            s.insert_space_after_function_keyword_for_anonymous_functions = Tristate::True;
            s.insert_space_after_opening_and_before_closing_nonempty_parenthesis = Tristate::True;
            s.insert_space_after_opening_and_before_closing_nonempty_brackets = Tristate::True;
            s.insert_space_after_opening_and_before_closing_nonempty_braces = Tristate::False;
            s.insert_space_after_opening_and_before_closing_empty_braces = Tristate::True;
            s.insert_space_after_opening_and_before_closing_template_string_braces = Tristate::True;
            s.insert_space_after_opening_and_before_closing_jsx_expression_braces = Tristate::True;
            s.insert_space_after_type_assertion = Tristate::True;
            s.insert_space_before_function_parenthesis = Tristate::True;
            s.place_open_brace_on_new_line_for_functions = Tristate::True;
            s.place_open_brace_on_new_line_for_control_blocks = Tristate::True;
            s.insert_space_before_type_annotation = Tristate::True;
            s.indent_multi_line_object_literal_beginning_on_blank_line = Tristate::True;
            s.indent_switch_case = Tristate::False;
            s.trim_trailing_whitespace = Tristate::False;
            s.semicolons = lsutil::SemicolonPreference::Remove;
            if preset == "insert" {
                s.semicolons = lsutil::SemicolonPreference::Insert;
                s.new_line_character = "\r\n".to_string();
            }
            s
        }
        _ => lsutil::get_default_format_code_settings(),
    };
    let indent_mode = preset == "indent";
    let ctx = with_format_code_settings(&FormatContext::default(), options.clone(), "\n");
    let expected = std::fs::read_to_string(oracle).unwrap();
    let mut total = 0;
    let mut failures: Vec<String> = Vec::new();
    let (mut known, mut not_utf8) = (0, 0);
    for line in expected.lines() {
        let (path, want) = line.split_once('\t').unwrap();
        let not_utf8_entry = NOT_UTF8.iter().find(|file| is_corpus_file(path, file));
        let text = match (std::fs::read(path), not_utf8_entry) {
            (Ok(bytes), Some(file)) => {
                assert!(
                    std::str::from_utf8(&bytes).is_err(),
                    "{file} is valid UTF-8 now; remove it from NOT_UTF8"
                );
                eprintln!("not compared (not UTF-8): {file}");
                not_utf8 += 1;
                continue;
            }
            (Ok(bytes), None) => String::from_utf8(bytes)
                .unwrap_or_else(|_| panic!("{path} is not UTF-8; add it to NOT_UTF8")),
            (Err(e), _) => panic!("cannot read {path}: {e}"),
        };
        total += 1;
        #[expect(
            clippy::case_sensitive_file_extension_comparisons,
            reason = "The Go oracle selects TSX using the exact fixture suffix."
        )]
        let (name, kind) = if path.ends_with(".tsx") {
            ("/file.tsx", ScriptKind::TSX)
        } else {
            ("/file.ts", ScriptKind::TS)
        };
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let file = parse_for_test(name, &text, kind);
            if indent_mode {
                let mut s = String::new();
                s.extend(file.ecma_line_map().iter().enumerate().map(|(i, &ls)| {
                    format!("{},", get_indentation(ls, file, &options, i % 2 == 0))
                }));
                return s;
            }
            serialize(&format_document(&ctx, file))
        }))
        .unwrap_or_else(|_| "PANIC".to_string());
        // Both oracles print PANIC when formatting panics, so equal output would hide a panic on both sides.
        if want == "PANIC" || got == "PANIC" {
            let side = if want == got {
                "Go and tsrs"
            } else if want == "PANIC" {
                "Go"
            } else {
                "tsrs"
            };
            failures.push(format!("{path} ({side} panicked)"));
            continue;
        }
        let known_difference = KNOWN_DIFFERENCES
            .iter()
            .find(|d| d.presets.contains(&preset.as_str()) && is_corpus_file(path, d.file));
        if let Some(difference) = known_difference {
            assert!(
                got != want,
                "{} ({preset}) now matches Go; remove it from KNOWN_DIFFERENCES and docs/DEFAULTS.md",
                difference.file
            );
            if only_deletions_missing(want, &got) {
                eprintln!(
                    "known difference ({preset}): {}: {}",
                    difference.file, difference.reason
                );
                known += 1;
                continue;
            }
        }
        if got != want {
            failures.push(path.to_string());
            if failures.len() <= 5 {
                let dir = crate::astnav::tokens_test::repo_root()
                    .join("target/scratch/lsfound/oracle/diff");
                std::fs::create_dir_all(&dir).unwrap();
                let base =
                    std::path::Path::new(path).file_name().unwrap().to_string_lossy().to_string();
                std::fs::write(dir.join(format!("{base}.want")), want.replace(';', ";\n")).unwrap();
                std::fs::write(dir.join(format!("{base}.got")), got.replace(';', ";\n")).unwrap();
            }
        }
    }
    eprintln!(
        "format oracle: {}/{total} files match, {known} known differences, {not_utf8} not UTF-8 (not compared)",
        total - failures.len() - known,
    );
    assert!(
        failures.is_empty(),
        "{} mismatches, first: {:?}",
        failures.len(),
        &failures[..failures.len().min(20)]
    );
}

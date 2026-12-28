use tsrs_ls::format::*;

use tsrs_core::ScriptKind;

use crate::astnav::tokens_test::parse_for_test;
use tsrs_ls::lsutil;

// indent_getindentation_test.go:12
#[test]
fn test_get_indentation_for_named_imports_position() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let text = "import {\n    type SomeInterface,\n} from \"./exports.js\";";
    // Position 9: \n
    // Position 10: first space of "    type SomeInterface"

    let source_file = parse_for_test(db, "/test.ts", text, ScriptKind::TS);

    let options = lsutil::get_default_format_code_settings();

    // The line that contains "    type SomeInterface" starts at position 9 (the \n).
    // The getAdjustedStartPosition with LeadingTriviaOptionNone returns line start.
    // Let's test at position 9 (start of line containing the specifier)
    let line_start = get_line_start_position_for_position(14, source_file); // 14 is somewhere in "    type"

    let indent = get_indentation(line_start, source_file, &options, true);

    assert_eq!(indent, 4, "Expected indentation 4, got {indent} (lineStart={line_start})");
}

// Go's getCommentIndent subtracts 1 from the position's line, which gives -1 for a comment on the first line; tsrs
// panicked there ("an enclosing comment has a preceding line"). The expected values are Go's `GetIndentation`.
#[test]
fn test_get_indentation_in_comment_on_first_line() {
    let options = lsutil::get_default_format_code_settings();
    for (text, position, expected) in [
        ("/* a b c */ let x = 1;", 5, 0),
        ("  /* a b c */ let x = 1;", 7, 2),
        ("/* a\n b */ let x = 1;", 3, 0),
    ] {
        let source_file = parse_for_test("/test.ts", text, ScriptKind::TS);
        assert_eq!(get_indentation(position, source_file, &options, true), expected, "{text:?}");
    }
}

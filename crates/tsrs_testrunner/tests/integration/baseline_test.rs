use tsrs_testrunner::baseline::*;

#[test]
fn keys_and_classes() {
    let exp = "a.ts(1,5): error TS2322: Type 'x' is not assignable.\r\n  chained line\r\nerror TS5023: Unknown.\r\n\r\n\r\n==== a.ts (1 errors) ====\r\n    let x";
    let act = "a.ts(1,5): error TS2322: Type 'y' is not assignable.\r\nerror TS5023: Unknown.\r\n\r\n\r\n==== a.ts (1 errors) ====\r\n    let x";
    assert_eq!(
        diagnostic_keys(exp),
        vec!["(,) error TS5023".to_string(), "a.ts(1,5) error TS2322".to_string()]
    );
    assert_eq!(classify(Some(exp.as_bytes()), act), Class::Codes);
    assert_eq!(classify(Some(exp.as_bytes()), exp), Class::Pass);
    assert_eq!(classify(None, NO_CONTENT), Class::Pass);
    assert_eq!(classify(Some(NO_CONTENT.as_bytes()), NO_CONTENT), Class::Codes);
    assert_eq!(classify(None, act), Class::Fail);
}

/// Go compares a reference's raw bytes (regexInvalidUtf8WithUnicodeFlag's baselines have the byte 0x80). tsrs reads
/// that byte as U+FFFD, and its output must not match the reference by decoding the reference the same way.
#[test]
fn a_reference_that_is_not_utf8_is_compared_as_bytes() {
    let reference: &[u8] = b"/\x80/u;\r\n";
    let lossy = "/\u{FFFD}/u;\r\n";
    assert_eq!(reference_text(reference), lossy);
    assert_ne!(classify(Some(reference), lossy), Class::Pass);
}

/// Two differences read the same as text: a reference file that says `<no content>` against the output `<no content>`
/// (Go fails it, as the baseline should be deleted) and a reference with bytes that aren't valid UTF-8. The summary names
/// each rather than blaming invalid UTF-8 for both.
#[test]
fn differences_that_read_the_same_as_text_are_named() {
    assert_eq!(
        first_byte_difference(Some(NO_CONTENT.as_bytes()), NO_CONTENT),
        NO_CONTENT_DIFFERENCE
    );
    assert_eq!(first_byte_difference(Some(b"/\x80/u;"), "/\u{FFFD}/u;"), INVALID_UTF8_DIFFERENCE);
    assert_eq!(first_byte_difference(Some(b"a\n"), "b\n"), "L1: -a +b");
}

/// Go's `DiffText` (github.com/peter-evans/patience): with no line unique to both texts and no common first or last
/// line, the gap is all deletions, then all insertions, even where lines repeat in both (a Myers diff would keep the
/// two `x();` lines as context).
#[test]
fn diff_text_deletes_then_inserts_an_unanchored_gap() {
    assert_eq!(
        diff_text("old.js", "new.js", "a();\nx();\nx();\nb();\n", "c();\nx();\nx();\nd();\n"),
        "--- old.js\n+++ new.js\n@@ -1,4 +1,4 @@\n-a();\n-x();\n-x();\n-b();\n+c();\n+x();\n+x();\n+d();"
    );
}

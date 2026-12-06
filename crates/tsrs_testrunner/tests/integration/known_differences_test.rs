use tsrs_testrunner::baseline::Class;
use tsrs_testrunner::compiler_runner::repo_root;
use tsrs_testrunner::known_differences::{self, Kind, Mode, parse, reclassify};

fn exists(path: &str) -> bool {
    path == "docs/A.md"
}

/// Every entry of the committed list is well formed and cites a page that exists.
#[test]
fn the_committed_list_parses() {
    let root = repo_root();
    let text = tsrs_core::utf8::read_to_string(root.join(known_differences::LIST)).unwrap();
    let entries = parse(&text, &|path| root.join(path).is_file()).unwrap();
    assert!(!entries.is_empty());
}

/// A listed difference is `known`, never a pass; an `expected` entry that matches is `stale`; a `varies` entry may
/// match; crashes and timeouts stay what they are.
#[test]
fn listed_baselines_are_reclassified() {
    let entries = parse(
        "a/x errors all expected why (docs/A.md)\na/y types fast varies why (docs/A.md#part)\n",
        &exists,
    )
    .unwrap();
    let list = known_differences::KnownDifferences::new(entries);
    let expected = list.find("a/x", "errors", Mode::Go);
    assert_eq!(expected.map(|e| e.kind), Some(Kind::Expected));
    assert_eq!(reclassify(Class::Fail, expected), Class::Known);
    assert_eq!(reclassify(Class::Codes, expected), Class::Known);
    assert_eq!(reclassify(Class::Pass, expected), Class::Stale);
    assert_eq!(reclassify(Class::Crash, expected), Class::Crash);
    let varies = list.find("a/y", "types", Mode::Fast);
    assert_eq!(reclassify(Class::Pass, varies), Class::Pass);
    assert_eq!(reclassify(Class::Fail, varies), Class::Known);
    assert!(list.find("a/y", "types", Mode::Go).is_none());
    assert!(list.find("a/y", "symbols", Mode::Fast).is_none());
    assert_eq!(reclassify(Class::Fail, None), Class::Fail);
}

#[test]
fn malformed_entries_are_rejected() {
    for (text, message) in [
        ("a/x errors all expected", "expected `<suite/test>"),
        ("a/x errors all expected no page cited", "must cite"),
        ("a/x errors all expected see docs/B.md", "docs/B.md does not exist"),
        ("a/x d.ts all expected docs/A.md", "unknown baseline"),
        ("a/x errors sometimes expected docs/A.md", "unknown mode"),
        ("a/x errors all maybe docs/A.md", "unknown kind"),
        ("x errors all expected docs/A.md", "not a test id"),
        ("a/x js all expected docs/A.md\na/x js go varies docs/A.md", "already listed"),
    ] {
        let error = parse(text, &exists).unwrap_err();
        assert!(error.contains(message), "{text}: {error}");
    }
}

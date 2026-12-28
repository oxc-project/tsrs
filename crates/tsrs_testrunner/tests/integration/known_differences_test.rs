use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use tsrs_testrunner::baseline::{Class, NO_CONTENT};
use tsrs_testrunner::compiler_runner::{
    TestItem, enumerate_test_files, expand_test_file, repo_root,
};
use tsrs_testrunner::known_differences::{
    self, Entry, Kind, KnownDifferences, Mode, current_mode, parse, read_outputs, reclassify,
};
use tsrs_testrunner::{
    EXTRA_BASELINES, EXTRA_JS, EXTRA_JSMAP, EXTRA_SOURCEMAP, EXTRA_SYMBOLS, EXTRA_TYPES,
    TEST_CHECKERS, options, worker,
};

use crate::isolated;

fn exists(path: &str) -> bool {
    path == "docs/A.md"
}

// The committed list with its accepted outputs.
fn committed_entries() -> Vec<Entry> {
    let root = repo_root();
    let text = tsrs_core::utf8::read_to_string(root.join(known_differences::LIST)).unwrap();
    let mut entries = parse(&text, &|path| root.join(path).is_file()).unwrap();
    read_outputs(&mut entries, &root.join(known_differences::OUTPUTS)).unwrap();
    entries
}

/// Every entry of the committed list is well formed, cites a page that exists and has an accepted output, and every
/// file in testdata/known-differences/ belongs to an entry.
#[test]
fn the_committed_list_and_its_outputs_load() {
    let entries = committed_entries();
    assert!(!entries.is_empty());
    assert!(entries.iter().all(|entry| !entry.outputs.is_empty()));
}

/// A listed difference is `known` only when the output is one its entry accepts; any other output fails as it would
/// unlisted. An `expected` entry that matches the reference is `stale`; a `varies` entry may match. Crashes stay what
/// they are.
#[test]
fn only_accepted_outputs_are_known() {
    let mut entries = parse(
        "a/x errors all expected why (docs/A.md)\na/y types fast varies why (docs/A.md#part)\n",
        &exists,
    )
    .unwrap();
    entries[0].outputs.push(("tsrs".to_string(), b"accepted".to_vec()));
    entries[1].outputs.push(("other-order".to_string(), b"accepted".to_vec()));
    let list = KnownDifferences::new(entries);
    let expected = list.find("a/x", "errors", Mode::Go);
    assert_eq!(expected.map(|e| e.kind), Some(Kind::Expected));
    assert_eq!(reclassify(Class::Fail, expected, "accepted"), Class::Known);
    assert_eq!(reclassify(Class::Codes, expected, "accepted"), Class::Known);
    assert_eq!(reclassify(Class::Fail, expected, "another output"), Class::Fail);
    assert_eq!(reclassify(Class::Codes, expected, "another output"), Class::Codes);
    assert_eq!(reclassify(Class::Pass, expected, "the reference"), Class::Stale);
    assert_eq!(reclassify(Class::Crash, expected, "accepted"), Class::Crash);
    let varies = list.find("a/y", "types", Mode::Fast);
    assert_eq!(reclassify(Class::Pass, varies, "the reference"), Class::Pass);
    assert_eq!(reclassify(Class::Fail, varies, "accepted"), Class::Known);
    assert_eq!(reclassify(Class::Fail, varies, "accepted\n"), Class::Fail);
    assert_eq!(reclassify(Class::Fail, None, "accepted"), Class::Fail);
    // `fast` entries apply only in fast mode's default configuration; `all` entries in every run.
    assert!(list.find("a/y", "types", Mode::Go).is_none());
    assert!(list.find("a/y", "types", Mode::Other).is_none());
    assert!(list.find("a/x", "errors", Mode::Other).is_some());
    assert!(list.find("a/y", "symbols", Mode::Fast).is_none());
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
        ("a/x js go expected docs/A.md\na/x js fast varies docs/A.md", "already listed"),
    ] {
        let error = parse(text, &exists).unwrap_err();
        assert!(error.contains(message), "{text}: {error}");
    }
}

// A fresh directory of accepted outputs holding `files` (path, content).
fn outputs_dir(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir()
        .join(format!("tsrs-known-differences-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, content) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    dir
}

fn read(text: &str, dir: &Path) -> Result<Vec<Entry>, String> {
    let mut entries = parse(text, &exists).unwrap();
    let result = read_outputs(&mut entries, dir);
    let _ = std::fs::remove_dir_all(dir);
    result.map(|()| entries)
}

/// Each file of testdata/known-differences/<suite>/<variant>/ is an output that test's entry accepts, named
/// `<label>.<extension>`. A file no entry takes and an entry without a file are errors.
#[test]
fn accepted_outputs_are_read_from_their_files() {
    let list =
        "a/x(o=1) errors all varies why (docs/A.md)\na/y types all expected why (docs/A.md)\n";
    let files = [
        ("a/x(o=1)/one.errors.txt", "1"),
        ("a/x(o=1)/two.errors.txt", "2"),
        ("a/y/fffd.types", "3"),
    ];
    let entries = read(list, &outputs_dir("read", &files)).unwrap();
    assert_eq!(
        entries[0].outputs,
        [("one".to_string(), b"1".to_vec()), ("two".to_string(), b"2".to_vec())]
    );
    assert_eq!(entries[0].accepted("2"), Some("two"));
    assert_eq!(entries[1].accepted("3"), Some("fffd"));
    for (name, extra, message) in [
        ("orphan-test", "a/z/one.types", "no entry"),
        ("orphan-baseline", "a/y/one.symbols", "no entry"),
        ("no-label", "a/y/.types", "no entry"),
    ] {
        let mut with_extra = files.to_vec();
        with_extra.push((extra, "4"));
        let error = read(list, &outputs_dir(name, &with_extra)).unwrap_err();
        assert!(error.contains(message), "{extra}: {error}");
    }
    let error = read(list, &outputs_dir("missing", &files[..2])).unwrap_err();
    assert!(error.contains("a/y types has no accepted output"), "{error}");
}

fn compiler_item(file_name: &str) -> TestItem {
    let table = options::tsoptions_option_table();
    let path = enumerate_test_files("compiler")
        .into_iter()
        .find(|path| path.ends_with(&format!("/{file_name}")))
        .unwrap_or_else(|| panic!("no compiler test {file_name}"));
    let mut items = expand_test_file("compiler", &path, &table).unwrap();
    assert_eq!(items.len(), 1, "{file_name} has one variant");
    items.remove(0)
}

// Runs `item` against `list` in Go's history with every extra baseline compared, as a conformance worker does, and
// returns the classes of its errors, types, symbols and js baselines.
fn classes_of_run(item: &TestItem, list: &KnownDifferences) -> (worker::ItemResult, [Class; 4]) {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_testrunner::compile::Batch {
        storage: tsrs_compiler::ProgramStorage::new(&config_storage),
        cache: std::sync::Mutex::default(),
    };

    EXTRA_BASELINES.store(
        EXTRA_TYPES | EXTRA_SYMBOLS | EXTRA_JS | EXTRA_JSMAP | EXTRA_SOURCEMAP,
        Ordering::Relaxed,
    );
    tsrs_core::compat::use_go_history_for_tsgo_baselines();
    let table = options::tsoptions_option_table();
    let r = std::thread::scope(|s| {
        std::thread::Builder::new()
            .stack_size(worker::WORKER_STACK_SIZE)
            .spawn_scoped(s, || worker::run_item_with(db, &table, item, list, Mode::Go))
            .unwrap()
            .join()
            .unwrap()
    });
    let class =
        |extra: &Option<worker::ExtraResult>| extra.as_ref().map_or(Class::Skip, |e| e.class);
    let classes = [r.class, class(&r.types), class(&r.symbols), class(&r.js)];
    (r, classes)
}

/// regexInvalidUtf8WithUnicodeFlag's source has the byte 0x80, which tsrs reads as U+FFFD, so its `.js`, `.types` and
/// `.symbols` differ from tsgo's. The committed entries accept tsrs's output; with entries that accept another output
/// (as if tsrs's emit or type printing regressed on this test), the same baselines fail.
#[test]
fn a_listed_baseline_fails_on_an_output_its_entry_does_not_accept() {
    if isolated::in_child(
        "known_differences_test::a_listed_baseline_fails_on_an_output_its_entry_does_not_accept",
        &[],
    ) {
        let item = compiler_item("regexInvalidUtf8WithUnicodeFlag.ts");
        let (_, classes) = classes_of_run(&item, &KnownDifferences::new(committed_entries()));
        assert_eq!(classes, [Class::Pass, Class::Known, Class::Known, Class::Known]);
        let mut entries = committed_entries();
        for entry in &mut entries {
            for (_, output) in &mut entry.outputs {
                output.extend_from_slice(b"// another output\r\n");
            }
        }
        let (_, classes) = classes_of_run(&item, &KnownDifferences::new(entries));
        assert_eq!(classes, [Class::Pass, Class::Fail, Class::Fail, Class::Fail]);
    }
}

/// A harness error (here a configuration the test doesn't have; also a checkorderfuzz divergence or a fatal compiler
/// option) produces no baseline, so it fails every baseline of a listed test, whatever the entries accept.
#[test]
fn a_harness_error_on_a_listed_test_fails() {
    if isolated::in_child("known_differences_test::a_harness_error_on_a_listed_test_fails", &[]) {
        let item = TestItem {
            config: "missing".to_string(),
            ..compiler_item("regexInvalidUtf8WithUnicodeFlag.ts")
        };
        let mut entries = parse(
            &["errors", "types", "symbols", "js", "js.map", "sourcemap.txt"]
                .map(|ext| format!("{} {ext} all expected why (docs/A.md)\n", item.id()))
                .concat(),
            &exists,
        )
        .unwrap();
        let message = "harness error: configuration 'missing' not found";
        for entry in &mut entries {
            for (label, output) in [("empty", ""), ("no-content", NO_CONTENT), ("message", message)]
            {
                entry.outputs.push((label.to_string(), output.as_bytes().to_vec()));
            }
        }
        let (r, classes) = classes_of_run(&item, &KnownDifferences::new(entries));
        assert_eq!(r.diff, message);
        assert_eq!(classes, [Class::Fail; 4]);
        assert_eq!(r.jsmap.map(|e| e.class), Some(Class::Fail));
        assert_eq!(r.sourcemap.map(|e| e.class), Some(Class::Fail));
    }
}

const MODE_CASE: &str = "KNOWN_DIFFERENCES_TEST_MODE_CASE";
const FAST: [(&str, &str); 3] = [
    ("TSRS_FAST", "1"),
    ("TS_TEST_PROGRAM_SINGLE_THREADED", "false"),
    ("TSRS_HISTORY", "canonical"),
];

// (environment, --checkers, mode)
fn mode_cases() -> Vec<(Vec<(&'static str, &'static str)>, Option<i64>, Mode)> {
    let with = |extra: &[(&'static str, &'static str)]| [&FAST[..], extra].concat();
    let go = [("TSRS_FAST", "0"), ("TSRS_HISTORY", "")];
    vec![
        (with(&go), None, Mode::Go),
        (with(&[("TSRS_FAST", "0"), ("TSRS_HISTORY", "go")]), None, Mode::Go),
        (with(&[]), None, Mode::Fast),
        // `TSRS_FAST=1` alone keeps programs single-threaded: no work stealing.
        (
            with(&[("TS_TEST_PROGRAM_SINGLE_THREADED", "true"), ("TSRS_HISTORY", "")]),
            None,
            Mode::Other,
        ),
        (with(&[("TSRS_CHECKER_ASSIGNMENT", "random:1")]), None, Mode::Other),
        (with(&[]), Some(4), Mode::Other),
    ]
}

/// `fast` entries apply in the configuration testdata/fast-baselines is for (the gate's default run), not in
/// single-threaded fast mode or the scheduling sweep's runs, whose programs schedule differently.
#[test]
fn the_run_mode_is_the_fast_baselines_configuration() {
    const TEST: &str = "known_differences_test::the_run_mode_is_the_fast_baselines_configuration";
    let cases = mode_cases();
    for (index, (env, _, _)) in cases.iter().enumerate() {
        let index = index.to_string();
        let mut env: Vec<(&str, &str)> = env.clone();
        env.push((MODE_CASE, &index));
        if isolated::in_child(TEST, &env) {
            let index: usize = std::env::var(MODE_CASE).unwrap().parse().unwrap();
            let (_, checkers, mode) = &cases[index];
            if let Some(checkers) = checkers {
                TEST_CHECKERS.set(*checkers).unwrap();
            }
            tsrs_core::compat::use_go_history_for_tsgo_baselines();
            assert_eq!(current_mode(), *mode, "case {index}");
            return;
        }
    }
}

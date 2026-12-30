// Checking a declaration file in pieces on several checkers (crates/tsrs_compiler/src/splitcheck.rs) must not change
// any output. Each directory under testdata/split-check is a project whose expected.txt is tsgo's output for it (the
// reference binary built from the pinned commit); tsrs must print exactly that at four checkers with the split off, at
// its default, and with every checked declaration file forced into 2, 3, 5 or 9 pieces, in shadow mode too (the owner
// checks the other checkers' pieces again and panics if the split would report something else).
// `declaration-errors` has errors in most statements of its declaration file, including ones that span statements
// (merged interfaces with different type parameters, redeclared variables, overloads); `ambient-statements` has two
// executable statements at the top level of a declaration file, of which only the first may report TS1036, so the
// file must not be split at all; `merged-interface-pieces` declares one interface twice in its declaration file with
// different bases, so the TS2320 belongs to the first declaration only, even when the second is in a piece checked by a
// checker that has not checked the interface (notes/fix-history-dependent-diagnostics.md);
// `deep-declaration-file` has a light declaration file that nothing imports and that imports another, so it is both split
// and a deep file (checkerpool.rs `deep_files`), which its queue must pin once.
// Those files are too small to be split without `force`; `a_large_declaration_file_is_split_by_default` generates one
// that is not.

use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

fn run(case: &Path, mode: &str, stats: &Path) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .args(["-p", ".", "--pretty", "false", "--checkers", "4", "--fast"])
        .current_dir(case)
        .env("TSRS_SPLIT_FILES", format!("{mode},stats:{}", stats.display()))
        .env_remove("TSRS_CHECKER_ASSIGNMENT")
        .output()
        .unwrap();
    assert!(
        out.status.code().is_some_and(|c| c <= 2),
        "{} ({mode}): {}",
        case.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn split_check_cases_match_tsgo() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/split-check");
    let mut cases: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_dir())
        .collect();
    cases.sort();
    assert!(cases.len() >= 2, "testdata/split-check has {} cases", cases.len());
    let stats = std::env::temp_dir().join(format!("tsrs-split-check-{}.txt", std::process::id()));
    for case in &cases {
        let expected = std::fs::read_to_string(case.join("expected.txt")).unwrap();
        let _ = std::fs::remove_file(&stats);
        for mode in ["0", "on", "force:2,shadow", "force:3,shadow", "force:5", "force:9,shadow"] {
            assert_eq!(
                run(case, mode, &stats),
                expected,
                "{} with TSRS_SPLIT_FILES={mode}",
                case.display()
            );
        }
        let split = std::fs::read_to_string(&stats).unwrap_or_default();
        if case.ends_with("ambient-statements") {
            assert!(
                split.is_empty(),
                "{}: a declaration file with executable statements was split: {split}",
                case.display()
            );
        } else {
            assert!(
                split.lines().count() >= 4,
                "{}: the forced modes did not split: {split:?}",
                case.display()
            );
        }
    }
    let _ = std::fs::remove_file(&stats);
}

// A declaration file large enough to be split by default (over 16,000 nodes, most of the program), and tsgo's output for
// it. Every seventh reference is an error, so nearly every piece has some. The three `Large` interfaces are several
// pieces long each, so they are checked first: one by the file's checker, and the others by helpers, which join while it
// is at the first. The rest is enough work that helpers who left the large ones alone would not get to them. `Merged`
// and `dup` are declared in the first piece and in the last one, so two checkers report the same errors for them.
fn large_declaration_file() -> (String, String) {
    const MERGED: &str =
        "TS2428: All declarations of 'Merged' must have identical type parameters.";
    const DUP: &str = "TS2451: Cannot redeclare block-scoped variable 'dup'.";
    let mut text = String::new();
    let mut expected = String::new();
    // Appends a line, and the error expected at `at` in it.
    let mut add = |line: String, error: Option<(&str, String)>| {
        text.push_str(&line);
        text.push('\n');
        if let Some((at, message)) = error {
            let (row, column) = (text.lines().count(), line.find(at).unwrap() + 1);
            writeln!(expected, "types.d.ts({row},{column}): error {message}").unwrap();
        }
    };
    let reference = |i: usize| {
        if i % 7 != 3 {
            return (format!("r{i}: Obj<{{ a{i}: Str; b: Obj<{{ c{i}: Str }}> }}>;"), None);
        }
        let message = format!(
            "TS2344: Type '{{ a{i}: Str; b: number; }}' does not satisfy the constraint 'Shape'.\n  \
             Property 'b' is incompatible with index signature.\n    \
             Type 'number' is not assignable to type 'Base'."
        );
        (format!("r{i}: Obj<{{ a{i}: Str; b: number }}>;"), Some(("{", message)))
    };
    add("export interface Shape { [k: string]: Base }".into(), None);
    add("export declare class Base { private brand: string }".into(), None);
    add("export declare class Str extends Base { s: string }".into(), None);
    add("export declare class Obj<T extends Shape> extends Base { shape: T }".into(), None);
    add("export interface Merged<T> { a: T }".into(), Some(("Merged", MERGED.into())));
    add("export declare const dup: string;".into(), Some(("dup", DUP.into())));
    for i in 0..3600 {
        if i > 0 && i % 900 == 0 {
            add(format!("export interface Large{i} {{"), None);
            for i in 5000 + i..5300 + i {
                let (member, error) = reference(i);
                add(member, error);
            }
            add("}".into(), None);
        }
        let (declaration, error) = reference(i);
        add(format!("export declare const {declaration}"), error);
    }
    add("export interface Merged<U> { b: U }".into(), Some(("Merged", MERGED.into())));
    add("export declare const dup: number;".into(), Some(("dup", DUP.into())));
    (text, expected)
}

#[test]
fn a_large_declaration_file_is_split_by_default() {
    let case = std::env::temp_dir().join(format!("tsrs-split-large-{}", std::process::id()));
    std::fs::create_dir_all(&case).unwrap();
    let (text, expected) = large_declaration_file();
    std::fs::write(case.join("types.d.ts"), text).unwrap();
    for (name, i) in [("a", 1), ("b", 2), ("c", 4)] {
        let source =
            format!("import {{ r{i} }} from \"./types\";\nexport const {name} = r{i}.shape;\n");
        std::fs::write(case.join(format!("{name}.ts")), source).unwrap();
    }
    std::fs::write(
        case.join("tsconfig.json"),
        r#"{ "compilerOptions": { "strict": true, "noEmit": true, "skipLibCheck": false, "skipDefaultLibCheck": true, "types": [] }, "files": ["a.ts", "b.ts", "c.ts", "types.d.ts"] }"#,
    )
    .unwrap();
    let stats = case.join("stats.txt");
    // Which checker runs a piece is decided while they run, so repeat it.
    for mode in ["0", "on", "on", "on", "on", "on,shadow", "on,shadow"] {
        let output = run(&case, mode, &stats);
        assert!(
            output == expected,
            "TSRS_SPLIT_FILES={mode}: {} lines instead of {}, first difference: {:?}",
            output.lines().count(),
            expected.lines().count(),
            output.lines().zip(expected.lines()).find(|(got, want)| got != want)
        );
    }
    let split = std::fs::read_to_string(&stats).unwrap();
    assert_eq!(split.lines().count(), 6, "the default did not split the file: {split:?}");
    assert!(
        split.lines().any(|l| !l.contains(" 0 run by another checker")),
        "no other checker ran a piece, so nothing was merged: {split:?}"
    );
    assert!(
        split.lines().all(|l| l.ends_with(" of 3 large ones"))
            && split.lines().any(|l| !l.ends_with(" 0 of 3 large ones")),
        "helpers did not take the large pieces first: {split:?}"
    );
    let _ = std::fs::remove_dir_all(&case);
}

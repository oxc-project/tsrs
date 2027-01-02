// `scan_number` starts TS1121 one byte before the literal when the previous token is `-`, which can be inside a
// multi-byte space. Go counts each byte of a split character as one UTF-16 unit, so the code frame's squiggle starts
// late. EXPECTED is pinned tsgo's stdout for this project; testdata/regressions/octal-minus-multibyte-space covers
// `--pretty false`.

use std::process::Command;

const SOURCE: &str = "-\u{a0}01;\n-\u{3000}01;\n-/* 😀 */\u{3000}01;\n";

const TSCONFIG: &str = r#"{"compilerOptions":{"strict":true,"target":"es2022","module":"esnext","types":[],"noEmit":true},"files":["a.ts"]}"#;

const EXPECTED: &str = "\u{1b}[96ma.ts\u{1b}[0m:\u{1b}[93m1\u{1b}[0m:\u{1b}[93m3\u{1b}[0m - \u{1b}[91merror\u{1b}[0m\u{1b}[90m TS1121: \u{1b}[0mOctal literals are not allowed. Use the syntax '-0o1'.

\u{1b}[7m1\u{1b}[0m -\u{a0}01;
\u{1b}[7m \u{1b}[0m \u{1b}[91m  ~~\u{1b}[0m

\u{1b}[96ma.ts\u{1b}[0m:\u{1b}[93m2\u{1b}[0m:\u{1b}[93m4\u{1b}[0m - \u{1b}[91merror\u{1b}[0m\u{1b}[90m TS1121: \u{1b}[0mOctal literals are not allowed. Use the syntax '-0o1'.

\u{1b}[7m2\u{1b}[0m -\u{3000}01;
\u{1b}[7m \u{1b}[0m \u{1b}[91m   ~\u{1b}[0m

\u{1b}[96ma.ts\u{1b}[0m:\u{1b}[93m3\u{1b}[0m:\u{1b}[93m12\u{1b}[0m - \u{1b}[91merror\u{1b}[0m\u{1b}[90m TS1121: \u{1b}[0mOctal literals are not allowed. Use the syntax '-0o1'.

\u{1b}[7m3\u{1b}[0m -/* 😀 */\u{3000}01;
\u{1b}[7m \u{1b}[0m \u{1b}[91m           ~\u{1b}[0m


Found 3 errors in the same file, starting at: a.ts\u{1b}[90m:1\u{1b}[0m

";

#[test]
fn code_frame_starts_inside_a_multibyte_space_like_go() {
    let dir = std::env::temp_dir()
        .join(format!("tsrs-pretty-mid-character-position-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.ts"), SOURCE).unwrap();
    std::fs::write(dir.join("tsconfig.json"), TSCONFIG).unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .current_dir(&dir)
        .args(["-p", ".", "--pretty", "true", "--singleThreaded"])
        .env_remove("TSRS_FAST")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), EXPECTED);
    let _ = std::fs::remove_dir_all(&dir);
}

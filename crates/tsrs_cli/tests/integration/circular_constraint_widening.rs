// EXPECTED is pinned tsgo's stdout for this project. Checking the call widens `v` for its contextual type `T`,
// whose base constraint is circular, so that is where tsgo first finds the cycle: TS2313's related location is
// `[v]`. A widening shortcut that skipped the constraint found it later, at the call, in both modes.

use std::process::Command;

const SOURCE: &str = "declare const v: any;
g({ a: [v] });
function g<T extends U, U extends T>(x: { a: [T] }) {}
";

const TSCONFIG: &str = r#"{"compilerOptions":{"strict":true,"target":"es2022","module":"esnext","types":[],"noEmit":true},"files":["a.ts"]}"#;

const EXPECTED: &str = "\u{1b}[96ma.ts\u{1b}[0m:\u{1b}[93m3\u{1b}[0m:\u{1b}[93m22\u{1b}[0m - \u{1b}[91merror\u{1b}[0m\u{1b}[90m TS2313: \u{1b}[0mType parameter 'T' has a circular constraint.

\u{1b}[7m3\u{1b}[0m function g<T extends U, U extends T>(x: { a: [T] }) {}
\u{1b}[7m \u{1b}[0m \u{1b}[91m                     ~\u{1b}[0m

  \u{1b}[96ma.ts\u{1b}[0m:\u{1b}[93m2\u{1b}[0m:\u{1b}[93m8\u{1b}[0m - Circularity originates in type at this location.
    \u{1b}[7m2\u{1b}[0m g({ a: [v] });
    \u{1b}[7m \u{1b}[0m \u{1b}[96m       ~~~\u{1b}[0m

\u{1b}[96ma.ts\u{1b}[0m:\u{1b}[93m3\u{1b}[0m:\u{1b}[93m35\u{1b}[0m - \u{1b}[91merror\u{1b}[0m\u{1b}[90m TS2313: \u{1b}[0mType parameter 'U' has a circular constraint.

\u{1b}[7m3\u{1b}[0m function g<T extends U, U extends T>(x: { a: [T] }) {}
\u{1b}[7m \u{1b}[0m \u{1b}[91m                                  ~\u{1b}[0m

  \u{1b}[96ma.ts\u{1b}[0m:\u{1b}[93m2\u{1b}[0m:\u{1b}[93m8\u{1b}[0m - Circularity originates in type at this location.
    \u{1b}[7m2\u{1b}[0m g({ a: [v] });
    \u{1b}[7m \u{1b}[0m \u{1b}[96m       ~~~\u{1b}[0m


Found 2 errors in the same file, starting at: a.ts\u{1b}[90m:3\u{1b}[0m

";

#[test]
fn circularity_is_found_while_widening_for_the_contextual_type() {
    for fast in ["0", "1"] {
        let dir = std::env::temp_dir()
            .join(format!("tsrs-circular-constraint-widening-{}-{fast}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.ts"), SOURCE).unwrap();
        std::fs::write(dir.join("tsconfig.json"), TSCONFIG).unwrap();

        let mut cmd = Command::new(env!("CARGO_BIN_EXE_tsrs"));
        cmd.current_dir(&dir).args(["-p", ".", "--pretty", "true", "--singleThreaded"]);
        // The preset, the history and the tsrs-only caches can change which path finds the cycle first.
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("TSRS_") {
                cmd.env_remove(name);
            }
        }
        let out = cmd.env("TSRS_FAST", fast).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8_lossy(&out.stdout), EXPECTED, "TSRS_FAST={fast}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// tsgo reports a circular constraint (TS2313) once, from whichever check finds it first, and its related location
// is the node being checked then. A shortcut that skips such a check moves the location. The expected outputs are
// pinned tsgo's stdout; `--pretty false` does not print related locations.

use std::process::Command;

const TSCONFIG: &str = r#"{"compilerOptions":{"strict":true,"target":"es2022","module":"esnext","types":[],"noEmit":true},"files":["a.ts"]}"#;

fn assert_matches_tsgo(name: &str, source: &str, expected: &str) {
    let dir = std::env::temp_dir()
        .join(format!("tsrs-circular-constraint-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.ts"), source).unwrap();
    std::fs::write(dir.join("tsconfig.json"), TSCONFIG).unwrap();
    for fast in ["0", "1"] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_tsrs"));
        cmd.current_dir(&dir).args(["-p", ".", "--pretty", "true", "--singleThreaded"]);
        // The history and the tsrs-only caches can change which check finds the cycle first.
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("TSRS_") {
                cmd.env_remove(name);
            }
        }
        let out = cmd.env("TSRS_FAST", fast).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{name} TSRS_FAST={fast}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// Widening `v` for its contextual type `T` computes the base constraint of `T`: the location is `[v]`.
const WIDENING: &str = "declare const v: any;
g({ a: [v] });
function g<T extends U, U extends T>(x: { a: [T] }) {}
";

const WIDENING_EXPECTED: &str = "\u{1b}[96ma.ts\u{1b}[0m:\u{1b}[93m3\u{1b}[0m:\u{1b}[93m22\u{1b}[0m - \u{1b}[91merror\u{1b}[0m\u{1b}[90m TS2313: \u{1b}[0mType parameter 'T' has a circular constraint.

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
fn found_while_widening_for_the_contextual_type() {
    assert_matches_tsgo("widening", WIDENING, WIDENING_EXPECTED);
}

// The arrow's body is checked to infer `R`, before its type parameters are. Checking `arr` asks whether it is the
// target of an evolving-array operation, which relates the index type `K` to number: the location is `arr`.
const ELEMENT_ASSIGNMENT: &str = "declare function g<R>(x: () => R): R;
g(<K extends J, J extends K>() => { let arr: number[] = []; return arr[0 as K] = 1; });
";

const ELEMENT_ASSIGNMENT_EXPECTED: &str = "\u{1b}[96ma.ts\u{1b}[0m:\u{1b}[93m2\u{1b}[0m:\u{1b}[93m14\u{1b}[0m - \u{1b}[91merror\u{1b}[0m\u{1b}[90m TS2313: \u{1b}[0mType parameter 'K' has a circular constraint.

\u{1b}[7m2\u{1b}[0m g(<K extends J, J extends K>() => { let arr: number[] = []; return arr[0 as K] = 1; });
\u{1b}[7m \u{1b}[0m \u{1b}[91m             ~\u{1b}[0m

  \u{1b}[96ma.ts\u{1b}[0m:\u{1b}[93m2\u{1b}[0m:\u{1b}[93m68\u{1b}[0m - Circularity originates in type at this location.
    \u{1b}[7m2\u{1b}[0m g(<K extends J, J extends K>() => { let arr: number[] = []; return arr[0 as K] = 1; });
    \u{1b}[7m \u{1b}[0m \u{1b}[96m                                                                   ~~~\u{1b}[0m

\u{1b}[96ma.ts\u{1b}[0m:\u{1b}[93m2\u{1b}[0m:\u{1b}[93m27\u{1b}[0m - \u{1b}[91merror\u{1b}[0m\u{1b}[90m TS2313: \u{1b}[0mType parameter 'J' has a circular constraint.

\u{1b}[7m2\u{1b}[0m g(<K extends J, J extends K>() => { let arr: number[] = []; return arr[0 as K] = 1; });
\u{1b}[7m \u{1b}[0m \u{1b}[91m                          ~\u{1b}[0m

  \u{1b}[96ma.ts\u{1b}[0m:\u{1b}[93m2\u{1b}[0m:\u{1b}[93m68\u{1b}[0m - Circularity originates in type at this location.
    \u{1b}[7m2\u{1b}[0m g(<K extends J, J extends K>() => { let arr: number[] = []; return arr[0 as K] = 1; });
    \u{1b}[7m \u{1b}[0m \u{1b}[96m                                                                   ~~~\u{1b}[0m

\u{1b}[96ma.ts\u{1b}[0m:\u{1b}[93m2\u{1b}[0m:\u{1b}[93m68\u{1b}[0m - \u{1b}[91merror\u{1b}[0m\u{1b}[90m TS2536: \u{1b}[0mType 'K' cannot be used to index type 'number[]'.

\u{1b}[7m2\u{1b}[0m g(<K extends J, J extends K>() => { let arr: number[] = []; return arr[0 as K] = 1; });
\u{1b}[7m \u{1b}[0m \u{1b}[91m                                                                   ~~~~~~~~~~~\u{1b}[0m


Found 3 errors in the same file, starting at: a.ts\u{1b}[90m:2\u{1b}[0m

";

#[test]
fn found_while_checking_an_element_assignment_target() {
    assert_matches_tsgo("element-assignment", ELEMENT_ASSIGNMENT, ELEMENT_ASSIGNMENT_EXPECTED);
}

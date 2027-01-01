// Incremental emit under `noEmitOnError` decides for all pending files at once
// (`Program::no_emit_on_error_allows_all`). `emits_all_or_nothing` checks the whole path: the incremental program holds
// everything back while it has an error, and the build after the fix emits it all. `missing_global_types` reaches
// the decision itself with something to report, a global type that only one file needs.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, SystemTime};

fn tsrs(dir: &Path, args: &[&str]) -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .current_dir(dir)
        .args(args)
        .args(["--pretty", "false"])
        .env("TSRS_STAT_CACHE_DIR", crate::test_stat_cache_dir())
        .env_remove("TSRS_FAST")
        .output()
        .unwrap();
    (out.status.code(), String::from_utf8(out.stdout).unwrap())
}

#[test]
fn emits_all_or_nothing() {
    let root = std::env::temp_dir().join(format!("tsrs-no-emit-on-error-{}", std::process::id()));
    for (name, args, option, extension) in [
        ("parallel", &["--checkers", "2"][..], "incremental", "js"),
        ("single", &["--singleThreaded"], "incremental", "js"),
        ("fast", &["--fast"], "incremental", "js"),
        ("composite", &["--checkers", "2"], "composite", "js"),
        ("build", &["-b", "--checkers", "2"], "composite", "js"),
        ("declarations", &["--checkers", "2"], "incremental\":true,\"emitDeclarationOnly", "d.ts"),
    ] {
        let dir = root.join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let write = |file: &str, text: &str| std::fs::write(dir.join(file), text).unwrap();
        // `-b` rebuilds only for an input newer than the build info, and an edit right after a build can get the same
        // time.
        let edit = |file: &str, text: &str| {
            write(file, text);
            let file = std::fs::File::options().write(true).open(dir.join(file)).unwrap();
            file.set_modified(SystemTime::now() + Duration::from_secs(60)).unwrap();
        };
        write(
            "tsconfig.json",
            &format!(
                r#"{{"compilerOptions":{{"{option}":true,"noEmitOnError":true,"declaration":true,"strict":true,"outDir":"out","rootDir":"."}}}}"#
            ),
        );
        for i in 0..8 {
            write(&format!("f{i}.ts"), &format!("export const v{i} = {i};\n"));
        }
        let output_of = |i: usize| dir.join(format!("out/f{i}.{extension}"));
        let emitted = || (0..8).filter(|&i| output_of(i).exists()).count();

        write("f3.ts", "export const v3: string = 3;\n");
        let (status, output) = tsrs(&dir, args);
        assert!(output.contains("f3.ts(1,14): error TS2322"), "{name}: {output}");
        assert_eq!((status, emitted()), (Some(1), 0), "{name}: with an error");

        edit("f3.ts", "export const v3 = \"3\";\n");
        assert_eq!(tsrs(&dir, args), (Some(0), String::new()), "{name}: fixed");
        assert_eq!(emitted(), 8, "{name}: fixed");
        assert!(dir.join("out/f3.d.ts").exists());

        // A declaration error counts too. (The incremental program finds it before the batch is decided.)
        edit(
            "f5.ts",
            "const s: unique symbol = Symbol();\nexport const v5 = class { private [s] = 1; };\n",
        );
        let (status, output) = tsrs(&dir, args);
        assert!(output.contains("error TS4"), "{name}: {output}");
        assert_eq!(status, Some(1), "{name}: declaration error: {output}");
        let old = std::fs::read_to_string(output_of(5)).unwrap();
        assert!(old.contains("v5 = 5"), "{name}: {old}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// A build after `--noEmit` has no diagnostics cached against the files, so the emit's own checks are the first to
/// report the missing global type. Go's result depends on scheduling in both cases; these are two of its outcomes.
#[test]
fn missing_global_types() {
    // A build that names no tsrs commit reuses no build info, and reports the global before it emits.
    if !tsrs_incremental::reuses_own_build_info() {
        return;
    }
    let root = std::env::temp_dir().join(format!("tsrs-no-emit-global-{}", std::process::id()));
    let project = |name: &str, options: &str, files: &[(&str, &str)]| {
        let dir = root.join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let options = format!(
            r#"{{"compilerOptions":{{"incremental":true,"noEmitOnError":true,"strict":true,"target":"esnext","module":"esnext","types":[],"outDir":"out","rootDir":".",{options}}}}}"#
        );
        std::fs::write(dir.join("tsconfig.json"), options).unwrap();
        for (file, text) in files {
            std::fs::write(dir.join(file), text).unwrap();
        }
        dir
    };
    let emitted = |dir: &Path| {
        ["a", "b", "c", "d"]
            .into_iter()
            .filter(|f| dir.join(format!("out/{f}.js")).exists())
            .count()
    };
    for checkers in ["1", "4"] {
        let args = ["--checkers", checkers];
        let no_emit = ["--checkers", checkers, "--noEmit"];

        // Only the declaration transform of c.ts needs `AsyncGenerator`: every file may be emitted.
        let dir = project(
            &format!("declaration-{checkers}"),
            r#""declaration":true,"noCheck":true,"lib":["es5"]"#,
            &[
                ("a.ts", "export const a = 1;\n"),
                ("b.ts", "export const b = 1;\n"),
                ("c.ts", "export const c = { async *g() { yield 1; } };\n"),
                ("d.ts", "export const d = 1;\n"),
            ],
        );
        assert_eq!(tsrs(&dir, &no_emit), (Some(0), String::new()), "{checkers} checkers");
        assert_eq!(tsrs(&dir, &args), (Some(0), String::new()), "{checkers} checkers");
        assert_eq!(emitted(&dir), 4, "{checkers} checkers");

        // The check of c.ts needs `ImportMeta`: no file may be emitted.
        let dir = project(
            &format!("check-{checkers}"),
            r#""noLib":true,"moduleDetection":"force""#,
            &[
                (
                    "lib.d.ts",
                    "interface Array<T> { length: number; [n: number]: T }\ninterface Boolean {}\n\
                     interface CallableFunction {}\ninterface Function {}\ninterface IArguments {}\n\
                     interface NewableFunction {}\ninterface Number {}\ninterface Object {}\n\
                     interface RegExp {}\ninterface String {}\n",
                ),
                ("a.ts", "export const a = import.meta;\n"),
                ("b.ts", "export const b = 1;\n"),
                ("c.ts", "export const c = import.meta;\n"),
                ("d.ts", "export const d = 1;\n"),
            ],
        );
        let (_, output) = tsrs(&dir, &no_emit);
        assert!(output.contains("error TS2318: Cannot find global type 'ImportMeta'"), "{output}");
        // With one checker the build info holds the error against a.ts alone, so the build gets as far as the decision.
        // With four it holds it against c.ts too, and the build stops before.
        std::fs::write(dir.join("a.ts"), "export const a = 1;\n").unwrap();
        let (status, output) = tsrs(&dir, &args);
        assert!(output.contains("error TS2318: Cannot find global type 'ImportMeta'"), "{output}");
        assert_eq!((status, emitted(&dir)), (Some(1), 0), "{checkers} checkers");
    }
    let _ = std::fs::remove_dir_all(&root);
}

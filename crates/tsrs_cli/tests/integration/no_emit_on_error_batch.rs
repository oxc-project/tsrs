// Incremental emit under `noEmitOnError` decides for all pending files in one pass
// (`Program::no_emit_on_error_allows_all`). It must write what deciding file by file writes: everything when no file has
// an error, nothing when one has, and what was held back once the error is fixed. (A global diagnostic that only a
// file's check finds is the exception that function documents.)

use std::path::Path;
use std::process::Command;

fn tsrs(dir: &Path, args: &[&str]) -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_tsrs"))
        .current_dir(dir)
        .args(args)
        .args(["--pretty", "false"])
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

        write("f3.ts", "export const v3 = \"3\";\n");
        assert_eq!(tsrs(&dir, args), (Some(0), String::new()), "{name}: fixed");
        assert_eq!(emitted(), 8, "{name}: fixed");
        assert!(dir.join("out/f3.d.ts").exists());

        // A declaration error counts too.
        write(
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

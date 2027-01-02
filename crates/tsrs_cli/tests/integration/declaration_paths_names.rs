// Declaration emit remembers the `paths` name of a module for the whole program (tsrs_modulespecifiers
// `ModuleNameCache`). Files that name the same module but allow other endings must not share a name: here the CommonJS
// files write no extension and the ES modules write `.js`. Expected outputs were taken from pinned tsgo.

use std::process::Command;

const FILES: [(&str, &str); 8] = [
    (
        "tsconfig.json",
        r#"{"compilerOptions":{"declaration":true,"emitDeclarationOnly":true,"module":"nodenext","rootDir":".","types":[],"paths":{"@lib/*":["./lib/*"]}},"include":["app","lib"]}"#,
    ),
    // Only a name that crosses a package boundary uses `paths`.
    ("lib/package.json", r#"{"type":"commonjs"}"#),
    ("lib/target.ts", "export interface T { t: number }\n"),
    (
        "lib/make.ts",
        "import type { T } from \"./target\";\nexport declare function make(): { t: T };\n",
    ),
    ("app/a.cts", "import { make } from \"@lib/make\";\nexport const v = make();\n"),
    ("app/b.cts", "import { make } from \"@lib/make\";\nexport const v = make();\n"),
    ("app/c.mts", "import { make } from \"@lib/make.js\";\nexport const v = make();\n"),
    ("app/d.mts", "import { make } from \"@lib/make.js\";\nexport const v = make();\n"),
];

#[test]
fn files_with_other_allowed_endings_do_not_share_a_paths_name() {
    let dir =
        std::env::temp_dir().join(format!("tsrs-declaration-paths-names-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, text) in FILES {
        let file = dir.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    for mode in [&["--singleThreaded"][..], &["--checkers", "4"], &["--fast"]] {
        let out_dir = format!("out{}", mode[0]);
        let out = Command::new(env!("CARGO_BIN_EXE_tsrs"))
            .args(["-p", ".", "--pretty", "false", "--outDir", &out_dir])
            .args(mode)
            .current_dir(&dir)
            .env_remove("TSRS_FAST")
            .output()
            .unwrap();
        assert_eq!(
            (out.status.code(), String::from_utf8_lossy(&out.stdout).as_ref()),
            (Some(0), ""),
            "{mode:?}, stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        for (file, name) in [
            ("a.d.cts", "@lib/target"),
            ("b.d.cts", "@lib/target"),
            ("c.d.mts", "@lib/target.js"),
            ("d.d.mts", "@lib/target.js"),
        ] {
            let declaration =
                std::fs::read_to_string(dir.join(&out_dir).join("app").join(file)).unwrap();
            assert_eq!(
                declaration,
                format!("export declare const v: {{\n    t: import(\"{name}\").T;\n}};\n"),
                "{file} {mode:?}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

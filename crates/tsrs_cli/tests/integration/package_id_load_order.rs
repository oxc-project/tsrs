// `pkg/sub` has a package.json of its own, so importing it directly gives its file the package ID `pkg-sub@1.0.0`, while
// `./sub/index` inside `pkg` gives the same file `pkg/sub/index@1.0.0`. The file keeps the ID that the load reaches first.
// Go's single-threaded load runs the last queued file first, so the import of `pkg` wins, the copy inside `other` has
// another ID, and the two classes with a private property are incompatible. Expected values were taken from tsgo
// `--singleThreaded` built from the pinned ts-ref commit. Go's parallel load is a race that prints either result, so this
// is not a testdata/regressions case, which also runs with several checkers.

use std::process::Command;

const PACKAGE_JSON: &str = r#"{"name":"pkg","version":"1.0.0","types":"index.d.ts"}"#;
const PACKAGE_DTS: &str = "import { S } from \"./sub/index\";\nexport declare function get(): S;\n";
const SUB_PACKAGE_JSON: &str = r#"{"name":"pkg-sub","version":"1.0.0","types":"index.d.ts"}"#;
const SUB_DTS: &str = "export declare class S { private p: number; }\n";

#[test]
fn single_threaded_load_keeps_the_package_id_go_keeps() {
    let dir =
        std::env::temp_dir().join(format!("tsrs-package-id-load-order-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, text) in [
        (
            "tsconfig.json",
            r#"{"compilerOptions":{"module":"esnext","moduleResolution":"bundler","noEmit":true,"strict":true,"types":[]},"files":["a.ts"]}"#,
        ),
        (
            "a.ts",
            "import { S as Local } from \"pkg/sub\";
import { get } from \"pkg\";
import { S as Nested } from \"other\";
declare const nested: Nested;
const a: Local = nested;
const b: Nested = get();
",
        ),
        ("node_modules/pkg/package.json", PACKAGE_JSON),
        ("node_modules/pkg/index.d.ts", PACKAGE_DTS),
        ("node_modules/pkg/sub/package.json", SUB_PACKAGE_JSON),
        ("node_modules/pkg/sub/index.d.ts", SUB_DTS),
        (
            "node_modules/other/package.json",
            r#"{"name":"other","version":"1.0.0","types":"index.d.ts"}"#,
        ),
        ("node_modules/other/index.d.ts", "export { S } from \"pkg/sub\";\n"),
        ("node_modules/other/node_modules/pkg/package.json", PACKAGE_JSON),
        ("node_modules/other/node_modules/pkg/sub/package.json", SUB_PACKAGE_JSON),
        ("node_modules/other/node_modules/pkg/sub/index.d.ts", SUB_DTS),
    ] {
        let file = dir.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    for mode in [&["--singleThreaded"][..], &["--singleThreaded", "--fast"]] {
        let out = Command::new(env!("CARGO_BIN_EXE_tsrs"))
            .args(["-p", ".", "--pretty", "false"])
            .args(mode)
            .current_dir(&dir)
            .env_remove("TSRS_FAST")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let errors: Vec<&str> = stdout
            .lines()
            .filter(|line| line.contains("error"))
            .map(|line| line.split(": Type").next().unwrap())
            .collect();
        assert_eq!(
            (out.status.code(), errors),
            (Some(2), vec!["a.ts(5,7): error TS2322", "a.ts(6,7): error TS2322"]),
            "{mode:?}: {stdout}{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

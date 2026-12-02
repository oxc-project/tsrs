// `tsrs -b` without --fast gives every project Go's 4 checkers, whatever the machine; only --fast sizes them for the
// builders sharing the cores (tsrs_compiler checkerpool.rs `fast_build_checkers`). Each checker counts the types and
// instantiations it creates, so a project's --extendedDiagnostics counters show how many checkers it had: the default
// build must report exactly what `--checkers 4` reports, and `--checkers 1` must report something else.

use std::path::Path;
use std::process::Command;

fn write_solution(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
    let options = r#""composite": true, "strict": true, "skipLibCheck": true, "types": [], "rootDir": "src", "outDir": "out""#;
    let kit = dir.join("kit");
    std::fs::create_dir_all(kit.join("src")).unwrap();
    std::fs::write(
        kit.join("tsconfig.json"),
        format!(r#"{{ "compilerOptions": {{ {options} }} }}"#),
    )
    .unwrap();
    // Generic types every file of the features instantiates: each checker builds its own copies.
    std::fs::write(
        kit.join("src/index.ts"),
        "export type DeepReadonly<T> = { readonly [K in keyof T]: T[K] extends object ? DeepReadonly<T[K]> : T[K] };\n\
         export type Paths<T> = { [K in keyof T & string]: T[K] extends object ? K | `${K}.${Paths<T[K]>}` : K }[keyof T & string];\n\
         export interface Model { id: string; owner: { name: string; tags: string[] }; settings: { theme: string; size: number } }\n\
         export function freeze<T>(value: T): DeepReadonly<T> { return value as DeepReadonly<T>; }\n",
    )
    .unwrap();
    let mut references = vec![r#"{ "path": "kit" }"#.to_string()];
    for feature in ["a", "b"] {
        let project = dir.join(feature);
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(
            project.join("tsconfig.json"),
            format!(r#"{{ "compilerOptions": {{ {options} }}, "references": [{{ "path": "../kit" }}] }}"#),
        )
        .unwrap();
        for i in 0..8 {
            std::fs::write(
                project.join(format!("src/f{i}.ts")),
                format!(
                    "import {{ freeze, type Model, type Paths }} from \"../../kit/src/index\";\n\
                     interface Local{i} {{ model: Model; count: number; nested: {{ flag: boolean; label: string }} }}\n\
                     export const paths{i}: Paths<Local{i}>[] = [\"model.owner.name\", \"nested.flag\"];\n\
                     export const frozen{i} = freeze<Local{i}>({{ model: {{ id: \"{i}\", owner: {{ name: \"\", tags: [] }}, settings: {{ theme: \"\", size: {i} }} }}, count: {i}, nested: {{ flag: true, label: \"\" }} }});\n"
                ),
            )
            .unwrap();
        }
        references.push(format!(r#"{{ "path": "{feature}" }}"#));
    }
    std::fs::write(
        dir.join("tsconfig.json"),
        format!(r#"{{ "files": [], "references": [{}] }}"#, references.join(", ")),
    )
    .unwrap();
}

// The Types and Instantiations counters of each project, in build order.
fn counters(dir: &Path, args: &[&str], fast_env: Option<&str>) -> Vec<(String, String)> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tsrs"));
    cmd.current_dir(dir)
        .args(["-b", "--force", "--extendedDiagnostics", "--pretty", "false"])
        .args(args);
    cmd.env_remove("TSRS_CHECKER_ASSIGNMENT");
    match fast_env {
        Some(value) => cmd.env("TSRS_FAST", value),
        None => cmd.env_remove("TSRS_FAST"),
    };
    let out = cmd.output().expect("run tsrs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{args:?}: {stdout}{}", String::from_utf8_lossy(&out.stderr));
    let value = |line: &str, name: &str| line.strip_prefix(name).map(|v| v.trim().to_string());
    let types: Vec<String> = stdout.lines().filter_map(|l| value(l, "Types:")).collect();
    let instantiations: Vec<String> =
        stdout.lines().filter_map(|l| value(l, "Instantiations:")).collect();
    assert_eq!(types.len(), 3, "one block per project:\n{stdout}");
    types.into_iter().zip(instantiations).collect()
}

#[test]
fn build_without_fast_keeps_four_checkers_per_project() {
    let dir =
        std::env::temp_dir().join(format!("tsrs-build-checker-defaults-{}", std::process::id()));
    write_solution(&dir);
    let four = counters(&dir, &["--checkers", "4"], None);
    assert_ne!(
        counters(&dir, &["--checkers", "1"], None),
        four,
        "the counters must show the checker count"
    );
    assert_eq!(counters(&dir, &[], None), four, "default");
    assert_eq!(
        counters(&dir, &["--fast", "false"], Some("1")),
        four,
        "--fast false over TSRS_FAST=1"
    );
    // --builders alone turns --fast's machine sizing off: each project keeps Go's 4 checkers.
    assert_eq!(
        counters(&dir, &["--fast", "--builders", "2"], None),
        counters(&dir, &["--fast", "--builders", "2", "--checkers", "4"], None),
        "--fast --builders 2"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

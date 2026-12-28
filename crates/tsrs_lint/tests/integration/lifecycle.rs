use std::io::{self, Write};

use tsrs_core::json::{self, Value};
use tsrs_lint::engine::{self, Options};
use tsrs_lint::payload::{Config, ConfiguredRule, Payload};
use tsrs_vfs::osvfs;

struct BrokenWriter;

impl Write for BrokenWriter {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::other("injected output failure"))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn repeated_library_calls_release_request_state_on_success_and_failure() {
    std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(|| {
            let cwd = std::env::current_dir().unwrap().to_string_lossy().into_owned();
            let files = (0..16)
                .map(|index| format!("{cwd}/target/lint-lifecycle/virtual{index}.ts"))
                .collect::<Vec<_>>();
            let mut payload = Payload {
                configs: vec![Config {
                    file_paths: files.clone(),
                    rules: vec![ConfiguredRule {
                        name: "await-thenable".into(),
                        ..Default::default()
                    }],
                }],
                source_overrides: files
                    .into_iter()
                    .map(|file| (file, "export {}; await 123; const wrong: string = 1;".into()))
                    .collect(),
                report_semantic: false,
                ..Default::default()
            };
            for semantic in [false, true] {
                payload.report_semantic = semantic;
                for _ in 0..3 {
                    assert!(
                        engine::run(&payload, Options::default(), &cwd, &mut BrokenWriter).is_err()
                    );
                    let mut output = Vec::new();
                    engine::run(&payload, Options::default(), &cwd, &mut output).unwrap();
                    let mut count = 0;
                    let mut bytes = output.as_slice();
                    while !bytes.is_empty() {
                        let length = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
                        assert_eq!(bytes[4], 1);
                        bytes = &bytes[length + 5..];
                        count += 1;
                    }
                    assert_eq!(count, if semantic { 32 } else { 16 });
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn repeated_library_calls_observe_changed_project_configuration() {
    std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(|| {
            let cwd = std::env::current_dir().unwrap().to_string_lossy().into_owned();
            let base = format!("{cwd}/target/lint-config-cache-lifecycle");
            let file = format!("{base}/virtual.ts");
            let config = format!("{base}/tsconfig.json");
            let mut payload = Payload {
                configs: vec![Config {
                    file_paths: vec![file.clone()],
                    rules: Vec::new(),
                }],
                source_overrides: std::iter::once((file, "export {}; const value: number = null;".into()))
                    .collect(),
                report_semantic: true,
                ..Default::default()
            };
            for strict in [true, false, true, false] {
                payload.source_overrides.insert(
                    config.clone(),
                    format!(
                        r#"{{"compilerOptions":{{"strictNullChecks":{strict},"types":[]}},"files":["virtual.ts"]}}"#
                    ),
                );
                let mut output = Vec::new();
                engine::run(&payload, Options::default(), &cwd, &mut output).unwrap();
                if strict {
                    let length = u32::from_le_bytes(output[..4].try_into().unwrap()) as usize;
                    assert_eq!(output.len(), length + 5);
                    assert_eq!(output[4], 1);
                    assert!(std::str::from_utf8(&output[5..]).unwrap().contains("TS2322"));
                } else {
                    assert_eq!(output, [] as [u8; 0]);
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn multi_program_request_shares_ts_and_package_json_with_deterministic_output() {
    std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(|| {
            let cwd = std::env::current_dir().unwrap().to_string_lossy().into_owned();
            let base = format!("{cwd}/target/lint-multi-program-shared");
            let mut overrides = std::collections::BTreeMap::new();
            overrides.insert(
                format!("{base}/shared/util.ts"),
                "export interface Boxed { value: string | null }\nexport function makeBox(): Boxed { return { value: null }; }\n".into(),
            );
            overrides.insert(
                format!("{base}/node_modules/pkg/package.json"),
                r#"{"name":"pkg","types":"./index.d.ts"}"#.into(),
            );
            overrides.insert(
                format!("{base}/node_modules/pkg/index.d.ts"),
                "export declare function tag(v: string): number;\n".into(),
            );
            let mut file_paths = Vec::new();
            for i in 0..8 {
                let strict = i % 2 == 0;
                let dir = format!("{base}/p{i}");
                overrides.insert(
                    format!("{dir}/tsconfig.json"),
                    format!(
                        r#"{{"compilerOptions":{{"strictNullChecks":{strict},"module":"esnext","moduleResolution":"bundler","types":[]}},"files":["index.ts"]}}"#
                    ),
                );
                let file = format!("{dir}/index.ts");
                overrides.insert(
                    file.clone(),
                    "import { makeBox } from '../shared/util';\nimport { tag } from 'pkg';\nexport const n = tag(makeBox().value);\nexport async function run() { await n; }\n".into(),
                );
                file_paths.push(file);
            }
            let payload = Payload {
                configs: vec![Config {
                    file_paths,
                    rules: vec![ConfiguredRule {
                        name: "await-thenable".into(),
                        ..Default::default()
                    }],
                }],
                source_overrides: overrides.into_iter().collect(),
                report_semantic: true,
                ..Default::default()
            };
            let mut first = Vec::new();
            engine::run(&payload, Options::default(), &cwd, &mut first).unwrap();
            let mut second = Vec::new();
            engine::run(&payload, Options::default(), &cwd, &mut second).unwrap();
            assert_eq!(first, second, "multi-program output must be deterministic");

            // Every program reports its await-thenable; only the strictNullChecks programs report the
            // `string | null` argument (TS2345), so the shared util.ts and package.json must not carry one program's
            // options into another's diagnostics.
            let mut found = Vec::new();
            let mut bytes = first.as_slice();
            while !bytes.is_empty() {
                let length = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
                assert_eq!(bytes[4], 1);
                let frame = json::unmarshal(std::str::from_utf8(&bytes[5..5 + length]).unwrap()).unwrap();
                let Value::Object(diagnostic) = frame else { panic!() };
                let Value::String(file) = &diagnostic["file_path"] else { panic!() };
                let program = file.strip_prefix(&format!("{base}/")).unwrap_or_else(|| panic!("{file}")).to_owned();
                let Value::Object(message) = &diagnostic["message"] else { panic!() };
                let Value::String(id) = &message["id"] else { panic!() };
                let Value::String(description) = &message["description"] else { panic!() };
                let what = if let Some(Value::String(rule)) = diagnostic.get("rule") {
                    rule.clone()
                } else {
                    assert!(description.contains("'string | null'"), "{description}");
                    id.clone()
                };
                found.push((program, what));
                bytes = &bytes[length + 5..];
            }
            found.sort();
            let mut expected = Vec::new();
            for i in 0..8 {
                expected.push((format!("p{i}/index.ts"), "await-thenable".to_owned()));
                if i % 2 == 0 {
                    expected.push((format!("p{i}/index.ts"), "TS2345".to_owned()));
                }
            }
            expected.sort();
            assert_eq!(found, expected);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn programs_share_module_resolutions_only_when_their_paths_match() {
    // One program at a time, so each program after the first finds the resolutions of those before it.
    if !crate::isolated::in_child(
        "lifecycle::programs_share_module_resolutions_only_when_their_paths_match",
        &[("RAYON_NUM_THREADS", "1")],
    ) {
        return;
    }
    std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(|| {
            let cwd = std::env::current_dir().unwrap().to_string_lossy().into_owned();
            let base = format!("{cwd}/target/lint-shared-module-resolution");
            let mut overrides = std::collections::BTreeMap::new();
            // Two groups of programs map `@lib/target` to different libraries, and every program includes the same
            // shared file that re-exports it, so the import resolves from the same directory in all of them.
            for (group, export) in [("a", "onlyInA"), ("b", "onlyInB")] {
                overrides.insert(
                    format!("{base}/tsconfig.{group}.json"),
                    format!(
                        r#"{{"compilerOptions":{{"module":"esnext","moduleResolution":"bundler","types":[],"paths":{{"@lib/target":["./lib-{group}/index.ts"]}}}}}}"#
                    ),
                );
                overrides.insert(
                    format!("{base}/lib-{group}/index.ts"),
                    format!("export const {export} = 1;\n"),
                );
            }
            overrides.insert(
                format!("{base}/shared/reexport.ts"),
                "export * from '@lib/target';\n".into(),
            );
            let mut file_paths = Vec::new();
            for i in 0..8 {
                let group = if i % 2 == 0 { "a" } else { "b" };
                let dir = format!("{base}/p{i}");
                overrides.insert(
                    format!("{dir}/tsconfig.json"),
                    format!(
                        r#"{{"extends":"../tsconfig.{group}.json","compilerOptions":{{"outDir":"../dist/p{i}","rootDir":".."}},"files":["index.ts","../shared/reexport.ts"]}}"#
                    ),
                );
                let file = format!("{dir}/index.ts");
                overrides.insert(
                    file.clone(),
                    "import { onlyInA } from '../shared/reexport';\nexport const v: number = onlyInA;\n".into(),
                );
                file_paths.push(file);
            }
            let payload = Payload {
                configs: vec![Config {
                    file_paths,
                    rules: vec![ConfiguredRule { name: "await-thenable".into(), ..Default::default() }],
                }],
                source_overrides: overrides.into_iter().collect(),
                report_semantic: true,
                ..Default::default()
            };
            let mut output = Vec::new();
            engine::run(&payload, Options::default(), &cwd, &mut output).unwrap();

            // Only the programs mapping `@lib/target` to lib-b lack `onlyInA`: a resolution shared across the
            // two groups would give every program the same answer.
            let expected: Vec<_> =
                (0..8).filter(|i| i % 2 == 1).map(|i| (format!("p{i}/index.ts"), "TS2724".to_owned())).collect();
            assert_eq!(diagnostic_ids(&output, &base), expected);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn programs_keep_resolutions_that_depend_on_their_layout() {
    // One program at a time, the program that can't map outputs to sources first, so a resolution it wrongly shared
    // would reach the program after it.
    if !crate::isolated::in_child(
        "lifecycle::programs_keep_resolutions_that_depend_on_their_layout",
        &[("RAYON_NUM_THREADS", "1")],
    ) {
        return;
    }
    std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(|| {
            let cwd = std::env::current_dir().unwrap().to_string_lossy().into_owned();
            let base = format!("{cwd}/target/lint-layout-dependent-resolution");
            let options = r#""module":"esnext","moduleResolution":"bundler","types":[]"#;
            let mut overrides = std::collections::BTreeMap::new();
            // A package importing itself by name, through an `exports` target in its unbuilt outDir: only a program
            // whose outDir that is maps the target back to the source.
            overrides.insert(
                format!("{base}/selfpkg/package.json"),
                r#"{"name":"selfpkg","exports":{".":"./dist/index.js"}}"#.into(),
            );
            overrides.insert(format!("{base}/selfpkg/src/index.ts"), "export const fromSource = 1;\n".into());
            overrides.insert(format!("{base}/selfpkg/src/use.ts"), "export * from 'selfpkg';\n".into());
            overrides.insert(
                format!("{base}/selfpkg/src/consumer.ts"),
                "import { fromSource } from './use';\nexport const v: number = fromSource;\n".into(),
            );
            overrides.insert(
                format!("{base}/selfpkg/tsconfig.json"),
                format!(
                    r#"{{"compilerOptions":{{{options},"outDir":"./dist","rootDir":"./src"}},"files":["src/index.ts","src/use.ts","src/consumer.ts"]}}"#
                ),
            );
            overrides.insert(
                format!("{base}/plain/tsconfig.json"),
                format!(r#"{{"compilerOptions":{{{options}}},"files":["index.ts","../selfpkg/src/use.ts"]}}"#),
            );
            overrides.insert(
                format!("{base}/plain/index.ts"),
                "import { fromSource } from '../selfpkg/src/use';\nexport const v: number = fromSource;\n".into(),
            );
            // A referenced project's unbuilt declaration output: only a program whose references stand in their
            // sources for their outputs (the default) finds it.
            overrides.insert(
                format!("{base}/lib/tsconfig.json"),
                format!(
                    r#"{{"compilerOptions":{{{options},"composite":true,"outDir":"./dist","rootDir":"./src"}},"files":["src/index.ts"]}}"#
                ),
            );
            overrides.insert(format!("{base}/lib/src/index.ts"), "export const fromLib = 1;\n".into());
            overrides.insert(format!("{base}/shared/use.ts"), "export * from '../lib/dist/index';\n".into());
            for (dir, redirect_off) in [("redirect-off", true), ("redirect-on", false)] {
                overrides.insert(
                    format!("{base}/{dir}/tsconfig.json"),
                    format!(
                        r#"{{"compilerOptions":{{{options},"outDir":"../dist/{dir}","rootDir":"..","disableSourceOfProjectReferenceRedirect":{redirect_off}}},"files":["index.ts","../shared/use.ts"],"references":[{{"path":"../lib"}}]}}"#
                    ),
                );
                overrides.insert(
                    format!("{base}/{dir}/index.ts"),
                    "import { fromLib } from '../shared/use';\nexport const v: number = fromLib;\n".into(),
                );
            }
            let payload = Payload {
                configs: vec![Config {
                    file_paths: ["plain/index.ts", "selfpkg/src/consumer.ts", "redirect-off/index.ts", "redirect-on/index.ts"]
                        .iter()
                        .map(|file| format!("{base}/{file}"))
                        .collect(),
                    rules: vec![ConfiguredRule { name: "await-thenable".into(), ..Default::default() }],
                }],
                source_overrides: overrides.into_iter().collect(),
                report_semantic: true,
                ..Default::default()
            };
            let mut output = Vec::new();
            engine::run(&payload, Options::default(), &cwd, &mut output).unwrap();

            let found = diagnostic_ids(&output, &base);
            assert!(!found.iter().any(|(file, _)| file == "selfpkg/src/consumer.ts"), "{found:?}");
            assert!(!found.iter().any(|(file, _)| file == "redirect-on/index.ts"), "{found:?}");
            assert!(found.iter().any(|(file, _)| file == "plain/index.ts"), "{found:?}");
            assert!(found.iter().any(|(file, _)| file == "redirect-off/index.ts"), "{found:?}");
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The (file relative to `base`, diagnostic id) of each diagnostic in an engine output, sorted.
fn diagnostic_ids(output: &[u8], base: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut bytes = output;
    while !bytes.is_empty() {
        let length = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        let frame = json::unmarshal(std::str::from_utf8(&bytes[5..5 + length]).unwrap()).unwrap();
        let Value::Object(diagnostic) = frame else { panic!() };
        let Value::String(file) = &diagnostic["file_path"] else { panic!() };
        let Value::Object(message) = &diagnostic["message"] else { panic!() };
        let Value::String(id) = &message["id"] else { panic!() };
        found.push((file.strip_prefix(&format!("{base}/")).unwrap().to_owned(), id.clone()));
        bytes = &bytes[length + 5..];
    }
    found.sort();
    found
}

#[test]
fn freeing_leaf_files_keeps_the_frames_of_every_program() {
    // Poisoned arenas: a read of a freed tree crashes or changes the frames.
    if !crate::isolated::in_child(
        "lifecycle::freeing_leaf_files_keeps_the_frames_of_every_program",
        &[("TSRS_ARENA_POISON", "1")],
    ) {
        return;
    }
    std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(|| {
            let cwd = std::env::current_dir().unwrap().to_string_lossy().into_owned();
            let base = format!("{cwd}/target/lint-leaf-files");
            let test = "import { load } from './lib';\nexport const local = { n: 1 };\n\
                        export async function run() { await local.n; await load(); }\n\
                        const wrong: string = 1;\n";
            let mut overrides = std::collections::BTreeMap::new();
            let mut file_paths = Vec::new();
            // Two tsconfig programs, each with leaves: one listed once, one listed under two names, one not listed.
            for group in ["a", "b"] {
                let dir = format!("{base}/{group}");
                overrides.insert(
                    format!("{dir}/tsconfig.json"),
                    r#"{"compilerOptions":{"module":"esnext","moduleResolution":"bundler","types":[]}}"#.into(),
                );
                overrides.insert(
                    format!("{dir}/lib.ts"),
                    "export async function load() { await 123; return 1; }\n".into(),
                );
                for name in ["once.test.ts", "twice.test.ts", "unlisted.test.ts"] {
                    overrides.insert(format!("{dir}/{name}"), test.into());
                }
                file_paths.extend([
                    format!("{dir}/lib.ts"),
                    format!("{dir}/once.test.ts"),
                    format!("{dir}/twice.test.ts"),
                    format!("{dir}/./twice.test.ts"),
                ]);
            }
            // No tsconfig covers this one: its program is made after the other two were freed.
            let loose = format!("{base}/loose.test.ts");
            overrides.insert(loose.clone(), "export async function run() { await 1; }\n".into());
            file_paths.push(loose);
            let mut payload = Payload {
                configs: vec![Config {
                    file_paths,
                    rules: vec![ConfiguredRule { name: "await-thenable".into(), ..Default::default() }],
                }],
                source_overrides: overrides.into_iter().collect(),
                ..Default::default()
            };
            let mut run = |semantic| {
                payload.report_semantic = semantic;
                let mut output = Vec::new();
                engine::run(&payload, Options::default(), &cwd, &mut output).unwrap();
                output
            };
            let kept = [run(false), run(true)];
            assert!(diagnostic_ids(&kept[1], &base).iter().any(|(_, id)| id == "TS2322"));
            tsrs_compiler::enable_file_regions(
                tsrs_compiler::LeafSettings {
                    mode: tsrs_compiler::LeafMode::Free,
                    stats: true,
                    every_file: false,
                },
                &cwd,
            );
            assert_eq!([run(false), run(true)], kept);
            // Per request: `once.test.ts` of both projects and `loose.test.ts`.
            let report = tsrs_compiler::leaf_stats_report().unwrap();
            assert!(report.contains("; freed 6 ("), "{report}");
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Lints `file` with `rule`, with `text` as the source override `key`, and returns the output.
fn lint_override(rule: &str, file: &str, key: String, text: &str) -> Vec<u8> {
    let payload = Payload {
        configs: vec![Config {
            file_paths: vec![file.to_owned()],
            rules: vec![ConfiguredRule { name: rule.into(), ..Default::default() }],
        }],
        source_overrides: std::iter::once((key, text.to_owned())).collect(),
        report_semantic: false,
        report_syntactic: false,
    };
    std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(move || {
            let cwd = std::env::current_dir().unwrap().to_string_lossy().into_owned();
            let mut output = Vec::new();
            engine::run(&payload, Options::default(), &cwd, &mut output).unwrap();
            output
        })
        .unwrap()
        .join()
        .unwrap()
}

#[test]
fn source_overrides_match_any_spelling_of_a_path() {
    let base = std::env::current_dir()
        .unwrap()
        .join("target/lint-override-spelling")
        .to_string_lossy()
        .replace('\\', "/");
    std::fs::create_dir_all(format!("{base}/src")).unwrap();
    let file = format!("{base}/src/a.ts");
    std::fs::write(&file, "export const x = 1;\n").unwrap();
    let mut spellings =
        vec![file.clone(), format!("{base}/./src/a.ts"), format!("{base}\\src\\a.ts")];
    if !osvfs::fs().use_case_sensitive_file_names() {
        spellings.push(format!("{base}/SRC/A.ts"));
    }
    for key in spellings {
        let output = lint_override("await-thenable", &file, key.clone(), "export {}; await 123;");
        assert!(String::from_utf8_lossy(&output).contains("await"), "{key}");
    }
    std::fs::remove_dir_all(&base).unwrap();
}

use std::io::{self, Write};

use tsrs_core::json::{self, Value};
use tsrs_lint::engine::{self, Options};
use tsrs_lint::payload::{Config, ConfiguredRule, Payload};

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

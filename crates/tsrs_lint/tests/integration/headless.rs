use std::fmt::Write as _;
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use tsrs_core::json::{self, JsonMap, Value};
use tsrs_lint::protocol;

pub fn run(payload: &Value, flags: &[&str]) -> (i32, Vec<(u8, Value)>) {
    run_raw(&json::marshal(payload).unwrap(), flags)
}

fn run_raw(input: &str, flags: &[&str]) -> (i32, Vec<(u8, Value)>) {
    run_raw_with_env(input, flags, &[])
}

fn run_raw_with_env(input: &str, flags: &[&str], env: &[(&str, &str)]) -> (i32, Vec<(u8, Value)>) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tsrs-lint"))
        .envs(env.iter().copied())
        .arg("headless")
        .args(flags)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    (output.status.code().unwrap(), parse_frames(&output.stdout))
}

fn parse_frames(mut bytes: &[u8]) -> Vec<(u8, Value)> {
    let mut frames = Vec::new();
    while !bytes.is_empty() {
        assert!(bytes.len() >= 5, "truncated header");
        let len = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        assert!(bytes.len() >= 5 + len, "truncated payload");
        frames.push((
            bytes[4],
            json::unmarshal(std::str::from_utf8(&bytes[5..5 + len]).unwrap()).unwrap(),
        ));
        bytes = &bytes[5 + len..];
    }
    frames
}

fn no_base_to_string_descriptions(name: &str, source: &str, limit: Duration) -> Vec<String> {
    rule_descriptions("no-base-to-string", &[(name, source)], limit)
}

/// Lints the first of `sources` (name and text) with `rule` alone and returns the descriptions it
/// reports, in order. Fails if the process is still running after `limit`. Only for output that
/// fits in a pipe's buffer: nothing reads it until the process has exited.
fn rule_descriptions(rule: &str, sources: &[(&str, &str)], limit: Duration) -> Vec<String> {
    let directory = std::env::current_dir().unwrap().join("target/lint-cycles").join(rule);
    let path = |name: &str| directory.join(name).to_string_lossy().into_owned();
    let name = sources[0].0;
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(path(name))])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([("name", Value::String(rule.into()))])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(
                sources
                    .iter()
                    .map(|(name, source)| (path(name), Value::String((*source).into())))
                    .collect(),
            ),
        ),
    ]);
    let mut child = Command::new(env!("CARGO_BIN_EXE_tsrs-lint"))
        .arg("headless")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(json::marshal(&payload).unwrap().as_bytes()).unwrap();
    let deadline = Instant::now() + limit;
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("{name}: tsrs-lint was still running after {limit:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{name}");
    parse_frames(&output.stdout)
        .into_iter()
        .map(|(_, frame)| {
            let Value::Object(diagnostic) = frame else { panic!() };
            let Value::Object(message) = &diagnostic["message"] else { panic!() };
            let Value::String(description) = &message["description"] else { panic!() };
            description.clone()
        })
        .collect()
}

#[test]
fn raw_json_unpaired_surrogates_emit_one_error_frame_and_fail() {
    for input in [
        r#"{"version":2,"source_overrides":{"a.ts":"\ud800"}}"#,
        r#"{"version":2,"source_overrides":{"a.ts":"\udbff"}}"#,
        r#"{"version":2,"source_overrides":{"a.ts":"\udc00"}}"#,
        r#"{"version":2,"source_overrides":{"a.ts":"\udfff"}}"#,
        r#"{"version":2,"source_overrides":{"a.ts":"\ud800x\udc00"}}"#,
        r#"{"version":2,"source_overrides":{"a.ts":"\ud800\n\udc00"}}"#,
        r#"{"version":2,"source_overrides":{"a.ts":"\ud800\u0041"}}"#,
        r#"{"version":2,"source_overrides":{"a.ts":"\ud800\ud800"}}"#,
        r#"{"version":2,"source_overrides":{"a.ts":"\udc00\ud800"}}"#,
        r#"{"version":2,"source_overrides":{"a.ts":"\udc00\udfff"}}"#,
        r#"{"version":2,"source_overrides":{"a.ts":"\ud800\\udc00"}}"#,
        r#"{"version":2,"source_overrides":{"\udc00":""}}"#,
        r#"{"version":2,"configs":[{"rules":[{"name":"await-thenable","options":["\ud800"]}]}]}"#,
        r#"{"version":2,"configs":[{"rules":[{"name":"await-thenable","options":{"\udc00":true}}]}]}"#,
        r#"{"version":2,"ignored":{"nested":["\ud800"]}}"#,
        r#"{"version":2,"\udc00":null}"#,
        r#"{"files":[{"file_path":"\ud800"}]}"#,
    ] {
        let (status, frames) = run_raw(input, &[]);
        assert_eq!(status, 1, "{input}: {frames:?}");
        assert_eq!(frames.len(), 1, "{input}: {frames:?}");
        assert_eq!(frames[0].0, protocol::MessageType::Error as u8, "{input}");
        let Value::Object(error) = &frames[0].1 else { panic!() };
        assert_eq!(error.len(), 1, "{input}");
        let Value::String(message) = &error["error"] else { panic!() };
        assert!(
            message.starts_with("error parsing config: jsontext: invalid surrogate pair `"),
            "{input}: {message}"
        );
    }
    let (_, frames) = run_raw(r#"{"version":2,"source_overrides":{"a.ts":"\ud800"}}"#, &[]);
    assert_eq!(
        frames[0].1,
        protocol::object([(
            "error",
            Value::String(
                r#"error parsing config: jsontext: invalid surrogate pair `\ud800"}}` in string within "/source_overrides/a.ts" after offset 41"#
                    .into()
            )
        )])
    );
}

#[test]
fn raw_json_valid_unicode_and_textual_surrogates_succeed() {
    for input in [
        r#"{"version":2,"source_overrides":{"\ud83d\ude00.ts":"const s = \"\\ud800\\udc00\"; // �\ufffdé中\ud83d\ude00"}}"#,
        r#"{"version":2,"ignored":{"\ud800\udc00":["\udbff\udfff","\"\\\/\b\f\n\r\t"]}}"#,
        r#"{"version":2,"configs":[{"rules":[{"name":"await-thenable","options":{"\ud800\udc00":"\udbff\udfff","text":"\\ud800"}}]}]}"#,
    ] {
        assert_eq!(run_raw(input, &[]), (0, Vec::new()), "{input}");
    }
}

#[test]
fn empty_payload_and_debug_timing_frame() {
    let payload = json::unmarshal(r#"{"version":2}"#).unwrap();
    assert_eq!(run(&payload, &[]), (0, Vec::new()));
    assert_eq!(
        run(&payload, &["--debug", "timings"]),
        (0, vec![(2, protocol::object([("rules", Value::Array(Vec::new()))]))])
    );
}

#[test]
fn strict_boolean_expressions_preserves_utf8_options_predicates_state_and_flags() {
    let Value::Array(cases) =
        json::unmarshal(include_str!("../fixtures/strict_boolean_expressions/regressions.json"))
            .unwrap()
    else {
        panic!()
    };
    let base = std::env::current_dir().unwrap().join("target/lint-strict-boolean-regressions");
    let mut strict_files = Vec::new();
    let mut configs = Vec::new();
    let mut overrides = JsonMap::default();
    let mut expected_by_file = Vec::new();
    for case in cases {
        let Value::Object(case) = case else { panic!() };
        let Value::String(name) = &case["name"] else { panic!() };
        let strict = case.get("strict") != Some(&Value::Bool(false));
        let file =
            if strict { base.join(format!("{name}.ts")) } else { base.join(name).join("file.ts") }
                .to_string_lossy()
                .into_owned();
        if strict {
            strict_files.push(Value::String(file.clone()));
        }
        configs.push(protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            (
                "rules",
                Value::Array(vec![protocol::object([
                    ("name", Value::String("strict-boolean-expressions".into())),
                    ("options", case["options"].clone()),
                ])]),
            ),
        ]));
        if !strict {
            overrides.insert(
                base.join(name).join("tsconfig.json").to_string_lossy().into_owned(),
                Value::String(r#"{"compilerOptions":{"strict":false,"target":"esnext","types":[]},"files":["file.ts"]}"#.into()),
            );
        }
        overrides.insert(file.clone(), case["source"].clone());
        expected_by_file.push((file, case["diagnostics"].clone()));
    }
    overrides.insert(
        base.join("tsconfig.json").to_string_lossy().into_owned(),
        Value::String(format!(
            r#"{{"compilerOptions":{{"strict":true,"target":"esnext","types":[]}},"files":{}}}"#,
            json::marshal(&Value::Array(strict_files)).unwrap(),
        )),
    );
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(configs)),
        ("source_overrides", Value::Object(overrides)),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{flags:?}: {frames:?}");
        let mut count = 0;
        for (file, expected) in &expected_by_file {
            let Value::Array(expected) = expected else { panic!() };
            count += expected.len();
            let actual: Vec<_> = frames
                .iter()
                .filter_map(|(kind, value)| {
                    assert_eq!(*kind, protocol::MessageType::Diagnostic as u8);
                    let Value::Object(diagnostic) = value else { panic!() };
                    (diagnostic["file_path"] == Value::String(file.clone()))
                        .then_some(value.clone())
                })
                .collect();
            let expected: Vec<_> = expected
                .iter()
                .map(|value| {
                    let Value::Object(mut diagnostic) = value.clone() else { panic!() };
                    diagnostic.insert("file_path", Value::String(file.clone()));
                    Value::Object(diagnostic)
                })
                .collect();
            assert_eq!(actual, expected, "{flags:?}: {file}");
        }
        assert_eq!(frames.len(), count, "{flags:?}: {frames:?}");
    }
}

#[test]
fn related_getter_setter_pairs_preserves_names_order_utf8_options_and_flags() {
    let Value::Array(cases) =
        json::unmarshal(include_str!("../fixtures/related_getter_setter_pairs/regressions.json"))
            .unwrap()
    else {
        panic!()
    };
    let base =
        std::env::current_dir().unwrap().join("target/lint-related-getter-setter-regressions");
    let mut configs = Vec::new();
    let mut overrides = JsonMap::default();
    let mut expected_by_file = Vec::new();
    for case in cases {
        let Value::Object(case) = case else { panic!() };
        let Value::String(name) = &case["name"] else { panic!() };
        let file = base.join(format!("{name}.ts")).to_string_lossy().into_owned();
        configs.push(protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            (
                "rules",
                Value::Array(vec![protocol::object([
                    ("name", Value::String("related-getter-setter-pairs".into())),
                    ("options", case["options"].clone()),
                ])]),
            ),
        ]));
        overrides.insert(file.clone(), case["source"].clone());
        expected_by_file.push((file, case["diagnostics"].clone()));
    }
    overrides.insert(
        base.join("tsconfig.json").to_string_lossy().into_owned(),
        Value::String(
            r#"{"compilerOptions":{"strict":true,"target":"esnext"},"include":["*.ts"]}"#.into(),
        ),
    );
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(configs)),
        ("source_overrides", Value::Object(overrides)),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{flags:?}: {frames:?}");
        let mut count = 0;
        for (file, expected) in &expected_by_file {
            let Value::Array(expected) = expected else { panic!() };
            count += expected.len();
            let actual: Vec<_> = frames
                .iter()
                .filter_map(|(kind, value)| {
                    assert_eq!(*kind, protocol::MessageType::Diagnostic as u8);
                    let Value::Object(diagnostic) = value else { panic!() };
                    (diagnostic["file_path"] == Value::String(file.clone()))
                        .then_some(value.clone())
                })
                .collect();
            let expected: Vec<_> = expected
                .iter()
                .map(|value| {
                    let Value::Object(mut diagnostic) = value.clone() else { panic!() };
                    diagnostic.insert("file_path", Value::String(file.clone()));
                    Value::Object(diagnostic)
                })
                .collect();
            assert_eq!(actual, expected, "{flags:?}: {file}");
        }
        assert_eq!(frames.len(), count, "{flags:?}: {frames:?}");
    }
}

#[test]
fn unbound_method_preserves_utf8_labels_bindings_options_and_flags() {
    let Value::Array(cases) =
        json::unmarshal(include_str!("../fixtures/unbound_method/regressions.json")).unwrap()
    else {
        panic!()
    };
    let base = std::env::current_dir().unwrap().join("target/lint-unbound-method-regressions");
    std::fs::create_dir_all(&base).unwrap();
    let mut configs = Vec::new();
    let mut overrides = JsonMap::default();
    let mut expected_by_file = Vec::new();
    for case in cases {
        let Value::Object(case) = case else { panic!() };
        let Value::String(name) = &case["name"] else { panic!() };
        let file = base.join(format!("{name}.ts")).to_string_lossy().into_owned();
        configs.push(protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            (
                "rules",
                Value::Array(vec![protocol::object([
                    ("name", Value::String("unbound-method".into())),
                    ("options", case["options"].clone()),
                ])]),
            ),
        ]));
        overrides.insert(file.clone(), case["source"].clone());
        let Value::Object(files) = &case["files"] else { panic!() };
        for (name, source) in files {
            overrides.insert(base.join(name).to_string_lossy().into_owned(), source.clone());
        }
        expected_by_file.push((file, case["diagnostics"].clone()));
    }
    overrides.insert(
        base.join("tsconfig.json").to_string_lossy().into_owned(),
        Value::String(
            r#"{"compilerOptions":{"strict":true,"target":"esnext","module":"commonjs","lib":["esnext","dom"],"types":[]},"include":["*.ts"]}"#.into(),
        ),
    );
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(configs)),
        ("source_overrides", Value::Object(overrides)),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{flags:?}: {frames:?}");
        let mut count = 0;
        for (file, expected) in &expected_by_file {
            let Value::Array(expected) = expected else { panic!() };
            count += expected.len();
            let actual: Vec<_> = frames
                .iter()
                .filter_map(|(kind, value)| {
                    assert_eq!(*kind, protocol::MessageType::Diagnostic as u8);
                    let Value::Object(diagnostic) = value else { panic!() };
                    (diagnostic["file_path"] == Value::String(file.clone()))
                        .then_some(value.clone())
                })
                .collect();
            let expected: Vec<_> = expected
                .iter()
                .map(|value| {
                    let Value::Object(mut diagnostic) = value.clone() else { panic!() };
                    diagnostic.insert("file_path", Value::String(file.clone()));
                    Value::Object(diagnostic)
                })
                .collect();
            assert_eq!(actual, expected, "{flags:?}: {file}");
        }
        assert_eq!(frames.len(), count, "{flags:?}: {frames:?}");
    }
}

#[test]
fn unbound_method_rejects_invalid_options() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-unbound-method-invalid/a.ts")
        .to_string_lossy()
        .into_owned();
    for options in [
        "true",
        "false",
        "[]",
        "1",
        r#""invalid""#,
        r#"{"ignoreStatic":1}"#,
        r#"{"ignoreStatic":[]}"#,
        r#"{"ignoreStatic":{}}"#,
        r#"{"ignoreStatic":"true"}"#,
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("unbound-method".into())),
                            ("options", json::unmarshal(options).unwrap()),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String("export {};".into()))).collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &["-fix", "-fix-suggestions"]);
        assert_eq!(status, 1, "{options}: {frames:?}");
        assert_eq!(frames.len(), 1, "{options}: {frames:?}");
        assert_eq!(frames[0].0, protocol::MessageType::Error as u8);
    }
}

#[test]
fn unknown_rules_and_bad_versions_emit_error_frames() {
    for (input, error) in [
        (
            r#"{"version":3}"#,
            "error parsing config: unsupported version `3`: expected `unset` or `2`",
        ),
        (
            r#"{"version":2,"configs":[{"file_paths":["a.ts"],"rules":[{"name":"unknown-rule"}]}]}"#,
            "error running linter: unknown rule: unknown-rule",
        ),
    ] {
        let (status, frames) = run(&json::unmarshal(input).unwrap(), &[]);
        assert_eq!(status, 1);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].0, 0);
        assert_eq!(frames[0].1, protocol::object([("error", Value::String(error.into()))]));
    }
}

#[test]
fn catch_callback_unknown_preserves_utf8_options_branches_constraints_and_suggestion_flags() {
    let Value::Array(cases) = json::unmarshal(include_str!(
        "../fixtures/use_unknown_in_catch_callback_variable/regressions.json"
    ))
    .unwrap() else {
        panic!()
    };
    let base =
        std::env::current_dir().unwrap().join("target/lint-catch-callback-unknown-regressions");
    let mut configs = Vec::new();
    let mut overrides = JsonMap::default();
    let mut expected_by_file = Vec::new();
    for case in cases {
        let Value::Object(case) = case else { panic!() };
        let Value::String(name) = &case["name"] else { panic!() };
        let file = base.join(format!("{name}.ts")).to_string_lossy().into_owned();
        configs.push(protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            (
                "rules",
                Value::Array(vec![protocol::object([
                    ("name", Value::String("use-unknown-in-catch-callback-variable".into())),
                    ("options", case["options"].clone()),
                ])]),
            ),
        ]));
        overrides.insert(file.clone(), case["source"].clone());
        expected_by_file.push((file, case["diagnostics"].clone()));
    }
    overrides.insert(
        base.join("tsconfig.json").to_string_lossy().into_owned(),
        Value::String(
            r#"{"compilerOptions":{"strict":true,"target":"esnext","types":[]},"include":["*.ts"]}"#.into(),
        ),
    );
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(configs)),
        ("source_overrides", Value::Object(overrides)),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{flags:?}: {frames:?}");
        let mut count = 0;
        for (file, expected) in &expected_by_file {
            let Value::Array(expected) = expected else { panic!() };
            count += expected.len();
            let actual: Vec<_> = frames
                .iter()
                .filter_map(|(kind, value)| {
                    assert_eq!(*kind, protocol::MessageType::Diagnostic as u8);
                    let Value::Object(diagnostic) = value else { panic!() };
                    (diagnostic["file_path"] == Value::String(file.clone()))
                        .then_some(value.clone())
                })
                .collect();
            let expected: Vec<_> = expected
                .iter()
                .map(|value| {
                    let Value::Object(mut diagnostic) = value.clone() else { panic!() };
                    diagnostic.insert("file_path", Value::String(file.clone()));
                    if !flags.contains(&"-fix-suggestions") {
                        diagnostic.shift_remove("suggestions");
                    }
                    Value::Object(diagnostic)
                })
                .collect();
            assert_eq!(actual, expected, "{flags:?}: {file}");
        }
        assert_eq!(count, 19);
        assert_eq!(frames.len(), count, "{flags:?}: {frames:?}");
    }
}

#[test]
fn require_array_sort_compare_preserves_utf8_constraints_per_file_options_and_flags() {
    let base = std::env::current_dir().unwrap().join("target/lint-require-array-sort-compare");
    let source = include_str!("../fixtures/require_array_sort_compare/edge_cases.ts");
    let Value::Object(expected) =
        json::unmarshal(include_str!("../fixtures/require_array_sort_compare/regressions.json"))
            .unwrap()
    else {
        panic!()
    };
    let mut configs = Vec::new();
    let mut overrides = Vec::new();
    let mut expected_by_file = Vec::new();
    for (index, (options, expected_key)) in [
        ("null", "default"),
        ("{}", "default"),
        (r#"{"ignoreStringArrays":false}"#, "required"),
        (r#"{"ignoreStringArrays":null}"#, "default"),
        (r#"{"ignoreStringArrays":true,"unknown":42}"#, "default"),
    ]
    .into_iter()
    .enumerate()
    {
        let file = base.join(format!("{index}.ts")).to_string_lossy().into_owned();
        configs.push(protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            (
                "rules",
                Value::Array(vec![protocol::object([
                    ("name", Value::String("require-array-sort-compare".into())),
                    ("options", json::unmarshal(options).unwrap()),
                ])]),
            ),
        ]));
        overrides.push((file.clone(), Value::String(source.into())));
        expected_by_file.push((file, &expected[expected_key]));
    }
    overrides.push((
        base.join("tsconfig.json").to_string_lossy().into_owned(),
        Value::String(r#"{"compilerOptions":{"strict":true,"target":"esnext","types":[]}}"#.into()),
    ));
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(configs)),
        ("source_overrides", Value::Object(overrides.into_iter().collect())),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{flags:?}: {frames:?}");
        let mut count = 0;
        for (file, expected) in &expected_by_file {
            let Value::Array(expected) = expected else { panic!() };
            count += expected.len();
            let actual: Vec<_> = frames
                .iter()
                .filter_map(|(kind, value)| {
                    assert_eq!(*kind, protocol::MessageType::Diagnostic as u8);
                    let Value::Object(diagnostic) = value else { panic!() };
                    (diagnostic["file_path"] == Value::String(file.clone()))
                        .then_some(value.clone())
                })
                .collect();
            let expected: Vec<_> = expected
                .iter()
                .map(|value| {
                    let Value::Object(mut diagnostic) = value.clone() else { panic!() };
                    diagnostic.insert("file_path", Value::String(file.clone()));
                    Value::Object(diagnostic)
                })
                .collect();
            assert_eq!(actual, expected, "{flags:?}: {file}");
        }
        assert_eq!(frames.len(), count, "{flags:?}: {frames:?}");
    }
}

#[test]
fn require_array_sort_compare_rejects_invalid_options() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-require-array-sort-compare-invalid/a.ts")
        .to_string_lossy()
        .into_owned();
    for options in [
        "true",
        "false",
        "[]",
        "1",
        r#""invalid""#,
        r#"{"ignoreStringArrays":1}"#,
        r#"{"ignoreStringArrays":[]}"#,
        r#"{"ignoreStringArrays":{}}"#,
        r#"{"ignoreStringArrays":"true"}"#,
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("require-array-sort-compare".into())),
                            ("options", json::unmarshal(options).unwrap()),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String("export {};".into()))).collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &["-fix", "-fix-suggestions"]);
        assert_eq!(status, 1, "{options}: {frames:?}");
        assert_eq!(frames.len(), 1, "{options}: {frames:?}");
        assert_eq!(frames[0].0, protocol::MessageType::Error as u8);
    }
}

#[test]
fn restrict_template_expressions_preserves_utf8_options_constraints_and_flags() {
    let base = std::env::current_dir().unwrap().join("target/lint-restrict-template-expressions");
    let source = include_str!("../fixtures/restrict_template_expressions/edge_cases.ts");
    let Value::Array(options) = json::unmarshal(include_str!(
        "../fixtures/restrict_template_expressions/edge_cases.options.json"
    ))
    .unwrap() else {
        panic!()
    };
    let Value::Array(expected) = json::unmarshal(include_str!(
        "../fixtures/restrict_template_expressions/edge_cases.diagnostics.json"
    ))
    .unwrap() else {
        panic!()
    };
    let mut configs = Vec::new();
    let mut overrides = Vec::new();
    for (index, options) in options.into_iter().enumerate() {
        let file = base.join(format!("case-{index}.ts")).to_string_lossy().into_owned();
        configs.push(protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            (
                "rules",
                Value::Array(vec![protocol::object([
                    ("name", Value::String("restrict-template-expressions".into())),
                    ("options", options),
                ])]),
            ),
        ]));
        overrides.push((file, Value::String(source.into())));
    }
    overrides.push((
        base.join("tsconfig.json").to_string_lossy().into_owned(),
        Value::String(r#"{"compilerOptions":{"strict":true,"target":"esnext","types":[]},"include":["*.ts"]}"#.into()),
    ));
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(configs)),
        ("source_overrides", Value::Object(overrides.into_iter().collect())),
    ]);
    let expected: Vec<_> = expected
        .into_iter()
        .map(|diagnostic| {
            let Value::Object(mut diagnostic) = diagnostic else { panic!() };
            let Value::String(file) = &diagnostic["file_path"] else { panic!() };
            diagnostic
                .insert("file_path", Value::String(base.join(file).to_string_lossy().into_owned()));
            (protocol::MessageType::Diagnostic as u8, Value::Object(diagnostic))
        })
        .collect();
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{flags:?}: {frames:?}");
        assert_eq!(frames.len(), expected.len(), "{flags:?}");
        for (index, (actual, expected)) in frames.iter().zip(&expected).enumerate() {
            assert_eq!(actual, expected, "{flags:?}: diagnostic {index}");
        }
    }
}

#[test]
fn restrict_template_expressions_rejects_invalid_options() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-restrict-template-expressions/invalid.ts")
        .to_string_lossy()
        .into_owned();
    for options in [
        "true",
        "42",
        "[]",
        r#""invalid""#,
        r#"{"allow":true}"#,
        r#"{"allow":[false]}"#,
        r#"{"allowAny":1}"#,
        r#"{"allowArray":"true"}"#,
        r#"{"allowBoolean":[]}"#,
        r#"{"allowNever":{}}"#,
        r#"{"allowNullish":0}"#,
        r#"{"allowNumber":"false"}"#,
        r#"{"allowRegExp":1}"#,
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("restrict-template-expressions".into())),
                            ("options", json::unmarshal(options).unwrap()),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String("const value = `${1}`;".into())))
                        .collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &[]);
        assert_eq!(status, 1, "{options}: {frames:?}");
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].0, protocol::MessageType::Error as u8);
    }
}

#[test]
fn strict_boolean_expressions_rejects_invalid_options() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-strict-boolean-expressions-invalid/a.ts")
        .to_string_lossy()
        .into_owned();
    for options in [
        "true",
        "false",
        "[]",
        "1",
        r#""invalid""#,
        r#"{"allowAny":1}"#,
        r#"{"allowAny":[]}"#,
        r#"{"allowAny":{}}"#,
        r#"{"allowAny":"true"}"#,
        r#"{"allowNullableBoolean":1}"#,
        r#"{"allowNullableBoolean":[]}"#,
        r#"{"allowNullableBoolean":{}}"#,
        r#"{"allowNullableBoolean":"true"}"#,
        r#"{"allowNullableEnum":1}"#,
        r#"{"allowNullableEnum":[]}"#,
        r#"{"allowNullableEnum":{}}"#,
        r#"{"allowNullableEnum":"true"}"#,
        r#"{"allowNullableNumber":1}"#,
        r#"{"allowNullableNumber":[]}"#,
        r#"{"allowNullableNumber":{}}"#,
        r#"{"allowNullableNumber":"true"}"#,
        r#"{"allowNullableObject":1}"#,
        r#"{"allowNullableObject":[]}"#,
        r#"{"allowNullableObject":{}}"#,
        r#"{"allowNullableObject":"true"}"#,
        r#"{"allowNullableString":1}"#,
        r#"{"allowNullableString":[]}"#,
        r#"{"allowNullableString":{}}"#,
        r#"{"allowNullableString":"true"}"#,
        r#"{"allowNumber":1}"#,
        r#"{"allowNumber":[]}"#,
        r#"{"allowNumber":{}}"#,
        r#"{"allowNumber":"true"}"#,
        r#"{"allowString":1}"#,
        r#"{"allowString":[]}"#,
        r#"{"allowString":{}}"#,
        r#"{"allowString":"true"}"#,
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("strict-boolean-expressions".into())),
                            ("options", json::unmarshal(options).unwrap()),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String("export {};".into()))).collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &["-fix", "-fix-suggestions"]);
        assert_eq!(status, 1, "{options}: {frames:?}");
        assert_eq!(frames.len(), 1, "{options}: {frames:?}");
        assert_eq!(frames[0].0, protocol::MessageType::Error as u8);
    }
}

#[test]
fn prefer_reduce_type_parameter_keeps_utf8_trivia_constraints_options_and_fix_flags() {
    let base = std::env::current_dir().unwrap().join("target/lint-prefer-reduce-type-parameter");
    let file = base.join("virtual.ts").to_string_lossy().into_owned();
    let source = include_str!("../fixtures/prefer_reduce_type_parameter/edge_cases.ts");
    let Value::Array(expected) = json::unmarshal(include_str!(
        "../fixtures/prefer_reduce_type_parameter/edge_cases.diagnostics.json"
    ))
    .unwrap() else {
        panic!()
    };
    for options in [
        Value::Null,
        Value::String("ignored".into()),
        Value::Bool(false),
        Value::Integer(42),
        Value::Array(Vec::new()),
        protocol::object([("unknown", Value::Bool(true))]),
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("prefer-reduce-type-parameter".into())),
                            ("options", options.clone()),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    [
                        (file.clone(), Value::String(source.into())),
                        (
                            base.join("tsconfig.json").to_string_lossy().into_owned(),
                            Value::String(r#"{"compilerOptions":{"strict":true,"target":"esnext","types":[]},"files":["virtual.ts"]}"#.into()),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                ),
            ),
        ]);
        for flags in
            [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
        {
            let (status, frames) = run(&payload, &flags);
            assert_eq!(status, 0, "{options:?}: {flags:?}: {frames:?}");
            let expected: Vec<_> = expected
                .iter()
                .map(|diagnostic| {
                    let Value::Object(mut diagnostic) = diagnostic.clone() else { panic!() };
                    diagnostic.insert("file_path", Value::String(file.clone()));
                    if !flags.contains(&"-fix") {
                        diagnostic.shift_remove("fixes");
                    }
                    (protocol::MessageType::Diagnostic as u8, Value::Object(diagnostic))
                })
                .collect();
            assert_eq!(frames, expected, "{options:?}: {flags:?}");
        }
    }
}

#[test]
fn prefer_return_this_type_preserves_utf8_type_identity_return_boundaries_and_flags() {
    let mut configs = Vec::new();
    let mut overrides = Vec::new();
    let mut files = Vec::new();
    for (name, source, options) in [
        (
            "first.ts",
            include_str!("../fixtures/prefer_return_this_type/first.ts"),
            Value::String("ignored".into()),
        ),
        (
            "second.ts",
            include_str!("../fixtures/prefer_return_this_type/second.ts"),
            Value::Array(vec![Value::Bool(false), Value::Integer(42)]),
        ),
    ] {
        let file = std::env::current_dir()
            .unwrap()
            .join(format!("target/lint-return-this-type/{name}"))
            .to_string_lossy()
            .into_owned();
        configs.push(protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            (
                "rules",
                Value::Array(vec![protocol::object([
                    ("name", Value::String("prefer-return-this-type".into())),
                    ("options", options),
                ])]),
            ),
        ]));
        overrides.push((file.clone(), Value::String(source.into())));
        files.push((name, file));
    }
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(configs)),
        ("source_overrides", Value::Object(overrides.into_iter().collect())),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let Value::Array(mut expected) =
            json::unmarshal(include_str!("../fixtures/prefer_return_this_type/diagnostics.json"))
                .unwrap()
        else {
            panic!()
        };
        for diagnostic in &mut expected {
            let Value::Object(diagnostic) = diagnostic else { panic!() };
            let file = files
                .iter()
                .find(|(name, _)| diagnostic["file_path"] == Value::String((*name).into()))
                .unwrap();
            diagnostic.insert("file_path", Value::String(file.1.clone()));
            if !flags.contains(&"-fix") {
                diagnostic.shift_remove("fixes");
            }
        }
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(
            frames,
            expected.into_iter().map(|diagnostic| (1, diagnostic)).collect::<Vec<_>>()
        );
    }
}

#[test]
fn only_throw_error_preserves_utf8_ranges_options_and_rethrow_boundaries() {
    let strict = r#"{"allowThrowingAny":false,"allowThrowingUnknown":false}"#;
    let thenable = "export {}; declare const p: { then(cb: (value: unknown) => void, reject?: (reason: unknown) => void): void; catch(cb: (reason: unknown) => void): void; }; ";
    let cases = [
        (
            "export {}; const café = 1; throw café; throw undefined;".to_owned(),
            "null",
            vec![("object", "café;", 5), ("undef", "throw undefined;", 16)],
        ),
        ("export {}; declare const v: any; throw v;".to_owned(), "null", vec![]),
        ("export {}; declare const v: any; throw v;".to_owned(), strict, vec![("object", "v;", 1)]),
        (
            "export {}; declare const v: unknown; throw v;".to_owned(),
            strict,
            vec![("object", "v;", 1)],
        ),
        ("export {}; try {} catch (é) { throw é; }".to_owned(), strict, vec![]),
        (
            "export {}; try {} catch (é) { throw é; }".to_owned(),
            r#"{"allowThrowingAny":false,"allowThrowingUnknown":false,"allowRethrowing":false}"#,
            vec![("object", "é;", 2)],
        ),
        (format!("{thenable}p.catch(é => {{ throw é; }});"), strict, vec![]),
        (format!("{thenable}p.then(() => {{}}, é => {{ throw é; }});"), strict, vec![]),
        (format!("{thenable}p.catch(é => {{ throw (é); }});"), strict, vec![("object", "(é);", 4)]),
        (
            format!("{thenable}p.catch(function (é) {{ throw é; }});"),
            strict,
            vec![("object", "é;", 2)],
        ),
        (
            format!("{thenable}p.then(...([] as any[]), é => {{ throw é; }});"),
            strict,
            vec![("object", "é;", 2)],
        ),
        (
            "export {}; throw undefined;".to_owned(),
            r#"{"allow":["undefined"],"allowRethrowing":null,"allowThrowingAny":null,"allowThrowingUnknown":null}"#,
            vec![],
        ),
    ];
    let mut configs = Vec::new();
    let mut overrides = Vec::new();
    let mut expected = Vec::new();
    for (index, (source, options, diagnostics)) in cases.into_iter().enumerate() {
        let file = std::env::current_dir()
            .unwrap()
            .join(format!("target/lint-only-throw-error/{index}.ts"))
            .to_string_lossy()
            .into_owned();
        configs.push(protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            (
                "rules",
                Value::Array(vec![protocol::object([
                    ("name", Value::String("only-throw-error".into())),
                    ("options", json::unmarshal(options).unwrap()),
                ])]),
            ),
        ]));
        for (id, needle, length) in diagnostics {
            let pos = source.rfind(needle).unwrap();
            expected.push((file.clone(), id, pos, pos + length));
        }
        overrides.push((file, Value::String(source)));
    }
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(configs)),
        ("source_overrides", Value::Object(overrides.into_iter().collect())),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), expected.len(), "{frames:?}");
        for (file, id, pos, end) in &expected {
            let diagnostic = frames
                .iter()
                .find_map(|(kind, value)| {
                    assert_eq!(*kind, 1);
                    let Value::Object(diagnostic) = value else { panic!() };
                    (diagnostic["file_path"] == Value::String(file.clone())
                        && diagnostic["range"]
                            == protocol::object([
                                ("pos", Value::Number(*pos as f64)),
                                ("end", Value::Number(*end as f64)),
                            ]))
                    .then_some(diagnostic)
                })
                .unwrap_or_else(|| {
                    panic!("expected diagnostic for {file}:{pos}-{end}: {frames:?}")
                });
            assert_eq!(diagnostic["rule"], Value::String("only-throw-error".into()));
            assert_eq!(
                diagnostic["message"],
                protocol::object([
                    ("id", Value::String((*id).into())),
                    (
                        "description",
                        Value::String(
                            if *id == "undef" {
                                "Do not throw undefined."
                            } else {
                                "Expected an error object to be thrown."
                            }
                            .into()
                        )
                    ),
                ])
            );
            assert!(!diagnostic.contains_key("fixes"));
            assert!(!diagnostic.contains_key("suggestions"));
        }
    }
}

#[test]
fn only_throw_error_rejects_invalid_options() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-only-throw-error/invalid.ts")
        .to_string_lossy()
        .into_owned();
    for options in [
        "true",
        "[]",
        r#"{"allow":true}"#,
        r#"{"allowRethrowing":"true"}"#,
        r#"{"allowThrowingAny":1}"#,
        r#"{"allowThrowingUnknown":[]}"#,
        r#"{"allow":[false]}"#,
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("only-throw-error".into())),
                            ("options", json::unmarshal(options).unwrap()),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String("throw 1;".into()))).collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &[]);
        assert_eq!(status, 1, "{options}: {frames:?}");
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].0, 0);
    }
}

#[test]
fn source_overrides_support_inferred_type_diagnostics() {
    let cwd = std::env::current_dir().unwrap();
    let path = cwd.join("target/lint-inferred/virtual.ts").to_string_lossy().into_owned();
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(path.clone())])),
                ("rules", Value::Array(Vec::new())),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(
                std::iter::once((path, Value::String("const value: string = 1;".into()))).collect(),
            ),
        ),
        ("report_semantic", Value::Bool(true)),
    ]);
    let mut payload = payload;
    let Value::Object(fields) = &mut payload else { panic!() };
    let Some(Value::Array(configs)) = fields.get_mut("configs") else { panic!() };
    let Value::Object(config) = &mut configs[0] else { panic!() };
    let Some(Value::Array(paths)) = config.get_mut("file_paths") else { panic!() };
    paths.push(paths[0].clone());
    let (status, frames) = run(&payload, &[]);
    assert_eq!(status, 0);
    assert_eq!(frames.len(), 1, "duplicate paths must execute once: {frames:?}");
    assert!(
        frames.iter().any(|(kind, value)| {
            let Value::Object(diagnostic) = value else {
                return false;
            };
            let Some(Value::Object(message)) = diagnostic.get("message") else {
                return false;
            };
            *kind == 1 && message.get("id") == Some(&Value::String("TS2322".into()))
        }),
        "{frames:?}"
    );
}

#[test]
fn tsrs_lib_path_overrides_the_default_libraries() {
    // The override's lib.es5.d.ts declares a global the bundled one lacks, so the file's diagnostic shows which
    // libraries the program read.
    let base = std::env::current_dir().unwrap().join("target/lint-lib-path");
    let libs = base.join("libs");
    std::fs::create_dir_all(&libs).unwrap();
    std::fs::write(
        libs.join("lib.es5.d.ts"),
        "interface Array<T> {}\ninterface Boolean {}\ninterface CallableFunction {}\ninterface Function {}\n\
         interface IArguments {}\ninterface NewableFunction {}\ninterface Number {}\ninterface Object {}\n\
         interface RegExp {}\ninterface String {}\ndeclare const fromLibPath: number;\n",
    )
    .unwrap();
    let file = base.join("a.ts").to_string_lossy().into_owned();
    let config = base.join("tsconfig.json").to_string_lossy().into_owned();
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                ("rules", Value::Array(Vec::new())),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(
                [
                    (file, Value::String("const value: string = fromLibPath;".into())),
                    (
                        config,
                        Value::String(
                            r#"{"compilerOptions":{"lib":["es5"],"types":[]},"files":["a.ts"]}"#
                                .into(),
                        ),
                    ),
                ]
                .into_iter()
                .collect(),
            ),
        ),
        ("report_semantic", Value::Bool(true)),
    ]);
    let input = json::marshal(&payload).unwrap();
    let codes = |env: &[(&str, &str)]| {
        let (status, frames) = run_raw_with_env(&input, &[], env);
        assert_eq!(status, 0, "{frames:?}");
        frames
            .iter()
            .map(|(_, value)| {
                let Value::Object(diagnostic) = value else { panic!("{value:?}") };
                let Value::Object(message) = &diagnostic["message"] else { panic!("{value:?}") };
                message["id"].clone()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(codes(&[]), [Value::String("TS2304".into())]);
    let libs = libs.to_string_lossy();
    assert_eq!(codes(&[("TSRS_LIB_PATH", &libs)]), [Value::String("TS2322".into())]);
}

#[test]
fn jsconfig_controls_javascript_checking() {
    let base = std::env::current_dir().unwrap().join("target/lint-jsconfig");
    let file = base.join("a.js").to_string_lossy().into_owned();
    let config = base.join("jsconfig.json").to_string_lossy().into_owned();
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(vec![protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            ("rules", Value::Array(Vec::new())),
        ])])),
        ("source_overrides", Value::Object([
            (file, Value::String("/** @type {string} */ const x = 1;".into())),
            (config, Value::String(r#"{"compilerOptions":{"checkJs":true,"noEmit":true},"files":["a.js"]}"#.into())),
        ].into_iter().collect())),
        ("report_semantic", Value::Bool(true)),
    ]);
    let (status, frames) = run(&payload, &[]);
    assert_eq!(status, 0);
    assert_eq!(frames.len(), 1, "{frames:?}");
    let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
    let Value::Object(message) = &diagnostic["message"] else { panic!() };
    assert_eq!(message["id"], Value::String("TS2322".into()));
}

#[test]
fn a_type_error_is_reported_with_its_message_chain() {
    // The description of a type error had only its first line, so the reason that the types are not assignable was
    // lost. The description now has the message chain, one line for each message, as `tsc` prints it.
    let base = std::env::current_dir().unwrap().join("target/lint-type-error-message-chain");
    let file = base.join("a.ts").to_string_lossy().into_owned();
    let config = base.join("tsconfig.json").to_string_lossy().into_owned();
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(vec![protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            ("rules", Value::Array(Vec::new())),
        ])])),
        ("source_overrides", Value::Object([
            (file, Value::String("const n: number = \"text\";\nconst f: (a: number) => void = (a: string) => {};\nexport { n, f };\n".into())),
            (config, Value::String(r#"{"compilerOptions":{"strict":true,"noEmit":true,"types":[]},"files":["a.ts"]}"#.into())),
        ].into_iter().collect())),
        ("report_semantic", Value::Bool(true)),
    ]);
    let (status, frames) = run(&payload, &[]);
    assert_eq!(status, 0, "{frames:?}");
    let messages: Vec<_> = frames
        .iter()
        .map(|(_, value)| {
            let Value::Object(diagnostic) = value else { panic!("{value:?}") };
            let Value::Object(message) = &diagnostic["message"] else { panic!("{value:?}") };
            (message["id"].clone(), message["description"].clone(), message.get("help").cloned())
        })
        .collect();
    let ts2322 = |description: &str| {
        (Value::String("TS2322".into()), Value::String(description.into()), None)
    };
    assert_eq!(
        messages,
        [
            ts2322("Type 'string' is not assignable to type 'number'."),
            ts2322(
                "Type '(a: string) => void' is not assignable to type '(a: number) => void'.\n  \
                 Types of parameters 'a' and 'a' are incompatible.\n    \
                 Type 'number' is not assignable to type 'string'."
            ),
        ]
    );
}

#[test]
fn a_grammar_error_from_the_checker_is_reported() {
    // Suggestions stay out of the type check; grammar errors the checker reports, such as TS1450, stay in.
    let base = std::env::current_dir().unwrap().join("target/lint-message-category");
    let file = base.join("a.ts").to_string_lossy().into_owned();
    let config = base.join("tsconfig.json").to_string_lossy().into_owned();
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(vec![protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            ("rules", Value::Array(Vec::new())),
        ])])),
        ("source_overrides", Value::Object([
            (file, Value::String("export const p = import();\n".into())),
            (config, Value::String(r#"{"compilerOptions":{"module":"esnext","strict":true,"noEmit":true,"types":[]},"files":["a.ts"]}"#.into())),
        ].into_iter().collect())),
        ("report_semantic", Value::Bool(true)),
    ]);
    let (status, frames) = run(&payload, &[]);
    assert_eq!(status, 0, "{frames:?}");
    let ids: Vec<_> = frames
        .iter()
        .map(|(_, value)| {
            let Value::Object(diagnostic) = value else { panic!("{value:?}") };
            let Value::Object(message) = &diagnostic["message"] else { panic!("{value:?}") };
            message["id"].clone()
        })
        .collect();
    assert_eq!(ids, [Value::String("TS1450".into())]);
}

#[test]
fn type_check_diagnostic_includes_category() {
    let base = std::env::current_dir().unwrap().join("target/lint-category-field");
    let file = base.join("a.ts").to_string_lossy().into_owned();
    let config = base.join("tsconfig.json").to_string_lossy().into_owned();
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(vec![protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            ("rules", Value::Array(Vec::new())),
        ])])),
        ("source_overrides", Value::Object([
            (file, Value::String("const x: string = 1;\n".into())),
            (config, Value::String(r#"{"compilerOptions":{"strict":true,"noEmit":true,"types":[]},"files":["a.ts"]}"#.into())),
        ].into_iter().collect())),
        ("report_semantic", Value::Bool(true)),
    ]);
    let (status, frames) = run(&payload, &[]);
    assert_eq!(status, 0, "{frames:?}");
    assert_eq!(frames.len(), 1, "{frames:?}");
    let Value::Object(ref diagnostic) = frames[0].1 else { panic!("{frames:?}") };
    assert_eq!(diagnostic["kind"], Value::Number(1.0));
    assert_eq!(diagnostic["category"], Value::String("error".into()));
    let Value::Object(ref message) = diagnostic["message"] else { panic!("{frames:?}") };
    assert_eq!(message["id"], Value::String("TS2322".into()));
}

#[test]
fn dynamic_import_argument_diagnostic_is_an_error() {
    // TS1450 was the only checker diagnostic in the Message category until upstream 85b810856 made it an error;
    // the frame carries the diagnostic's own category.
    let base = std::env::current_dir().unwrap().join("target/lint-message-category-field");
    let file = base.join("a.ts").to_string_lossy().into_owned();
    let config = base.join("tsconfig.json").to_string_lossy().into_owned();
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(vec![protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            ("rules", Value::Array(Vec::new())),
        ])])),
        ("source_overrides", Value::Object([
            (file, Value::String("export const p = import();\n".into())),
            (config, Value::String(r#"{"compilerOptions":{"module":"esnext","strict":true,"noEmit":true,"types":[]},"files":["a.ts"]}"#.into())),
        ].into_iter().collect())),
        ("report_semantic", Value::Bool(true)),
    ]);
    let (status, frames) = run(&payload, &[]);
    assert_eq!(status, 0, "{frames:?}");
    assert_eq!(frames.len(), 1, "{frames:?}");
    let Value::Object(ref diagnostic) = frames[0].1 else { panic!("{frames:?}") };
    assert_eq!(diagnostic["kind"], Value::Number(1.0));
    assert_eq!(diagnostic["category"], Value::String("error".into()));
    let Value::Object(ref message) = diagnostic["message"] else { panic!("{frames:?}") };
    assert_eq!(message["id"], Value::String("TS1450".into()));
}

#[test]
fn excluded_files_use_inferred_programs_and_node_modules_stops_config_search() {
    for (relative, config, code, expected_count) in [
        ("a.ts", r#"{"files":["b.ts"]}"#, "const x: string = 1;", 1),
        (
            "node_modules/pkg/a.js",
            r#"{"compilerOptions":{"checkJs":true,"noEmit":true},"files":["node_modules/pkg/a.js"]}"#,
            "/** @type {string} */ const x = 1;",
            0,
        ),
    ] {
        let base = std::env::current_dir().unwrap().join("target/lint-config-boundaries");
        let file = base.join(relative).to_string_lossy().into_owned();
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    ("rules", Value::Array(Vec::new())),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    [
                        (file, Value::String(code.into())),
                        (
                            base.join("b.ts").to_string_lossy().into_owned(),
                            Value::String("export {};".into()),
                        ),
                        (
                            base.join("tsconfig.json").to_string_lossy().into_owned(),
                            Value::String(config.into()),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                ),
            ),
            ("report_semantic", Value::Bool(true)),
        ]);
        let (status, frames) = run(&payload, &["-fix", "-fix-suggestions"]);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), expected_count, "{frames:?}");
    }
}

#[test]
fn a_json_file_outside_any_tsconfig_uses_the_inferred_program() {
    // Only a file in a foreign format (such as `.vue`) that no tsconfig includes is skipped. A JSON file still gets
    // its syntactic diagnostics from the inferred program.
    let base = std::env::current_dir().unwrap().join("target/lint-inferred-json");
    let file = base.join("data.json").to_string_lossy().into_owned();
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                ("rules", Value::Array(Vec::new())),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(
                std::iter::once((file.clone(), Value::String("{ \"a\": }".into()))).collect(),
            ),
        ),
        ("report_syntactic", Value::Bool(true)),
    ]);
    let (status, frames) = run(&payload, &[]);
    assert_eq!(status, 0, "{frames:?}");
    let ids: Vec<_> = frames
        .iter()
        .map(|(_, frame)| {
            let Value::Object(frame) = frame else { panic!("{frame:?}") };
            assert_eq!(
                frame["file_path"],
                Value::String(tsrs_core::tspath::normalize_slashes(&file))
            );
            let Value::Object(ref message) = frame["message"] else { panic!("{frame:?}") };
            message["id"].clone()
        })
        .collect();
    assert_eq!(ids, [Value::String("TS1328".into()), Value::String("TS1109".into())]);
}

#[test]
fn unrelated_invalid_config_does_not_capture_excluded_files() {
    // A config with a syntax error counts as `{}`, which includes every file below it.
    for (config, expected) in [
        (r#"{"compilerOptions":{"badOption":true},"files":["b.ts"]}"#, "TS2322"),
        (r#"{"files":[]}"#, "TS2322"),
        (r#"{"compilerOptions":"#, "tsconfig-error"),
        (r#"{"files":["b.ts"],"compilerOptions":"#, "tsconfig-error"),
        (r#"true {"files":[]}"#, "tsconfig-error"),
    ] {
        let base = std::env::current_dir().unwrap().join("target/lint-invalid-config");
        let file = base.join("a.ts").to_string_lossy().into_owned();
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    ("rules", Value::Array(Vec::new())),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    [
                        (file, Value::String("const x: string = 1;".into())),
                        (
                            base.join("b.ts").to_string_lossy().into_owned(),
                            Value::String("export {};".into()),
                        ),
                        (
                            base.join("tsconfig.json").to_string_lossy().into_owned(),
                            Value::String(config.into()),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                ),
            ),
            ("report_semantic", Value::Bool(true)),
        ]);
        let (status, frames) = run(&payload, &[]);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), 1, "{frames:?}");
        let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
        let Value::Object(message) = &diagnostic["message"] else { panic!() };
        assert_eq!(message["id"], Value::String(expected.into()), "{config}");
    }
}

// https://github.com/oxc-project/tsrs/issues/1533: with default options, a.ts passes and the rule reports b.ts.
#[test]
fn tsconfig_syntax_error_is_reported_instead_of_linting_with_default_options() {
    let base = std::env::current_dir().unwrap().join("target/lint-tsconfig-syntax-error");
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(base.join("a.ts"), "export const first: string = ['a'][0];").unwrap();
    std::fs::write(
        base.join("b.ts"),
        "export const live = (s: { [id: string]: { live: boolean } }) => s.x?.live !== true;",
    )
    .unwrap();
    let files = ["a.ts", "b.ts"]
        .map(|name| Value::String(base.join(name).to_string_lossy().into_owned()))
        .to_vec();
    let payload = type_check_payload_with_rule(files, "no-unnecessary-boolean-literal-compare");
    for (comma, expected) in [("", "tsconfig.json tsconfig-error"), (",", "a.ts TS2322")] {
        let options = format!(r#""strict": true{comma} "noUncheckedIndexedAccess": true"#);
        std::fs::write(
            base.join("tsconfig.json"),
            format!(r#"{{ "compilerOptions": {{ {options} }} }}"#),
        )
        .unwrap();
        assert_eq!(reported_ids(&payload, &[], "lint-tsconfig-syntax-error"), [expected]);
    }
}

// As `{}`, the referenced project is not `composite`, whatever its broken config says (TS6306).
#[test]
fn a_syntax_error_in_a_referenced_tsconfig_is_reported() {
    let base = std::env::current_dir().unwrap().join("target/lint-referenced-syntax-error");
    std::fs::create_dir_all(base.join("lib")).unwrap();
    std::fs::write(base.join("lib/l.ts"), "export const l = 1;").unwrap();
    std::fs::write(base.join("a.ts"), "import { l } from './lib/l'; export const a: string = l;")
        .unwrap();
    std::fs::write(
        base.join("tsconfig.json"),
        r#"{ "files": ["a.ts"], "references": [{ "path": "./lib" }] }"#,
    )
    .unwrap();
    let payload =
        type_check_payload(vec![Value::String(base.join("a.ts").to_string_lossy().into_owned())]);
    for (comma, expected) in [("", "tsconfig.json tsconfig-error"), (",", "a.ts TS2322")] {
        std::fs::write(
            base.join("lib/tsconfig.json"),
            format!(r#"{{ "compilerOptions": {{ "composite": true{comma} "strict": true }} }}"#),
        )
        .unwrap();
        assert_eq!(reported_ids(&payload, &[], "lint-referenced-syntax-error"), [expected]);
    }
}

#[test]
fn await_thenable_obeys_last_file_configuration_and_suggestion_flags() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-await/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let code = "const greeting = '😀'; await 1;";
    let configured = protocol::object([
        ("file_paths", Value::Array(vec![Value::String(file.clone())])),
        (
            "rules",
            Value::Array(vec![protocol::object([(
                "name",
                Value::String("await-thenable".into()),
            )])]),
        ),
    ]);
    let disabled = protocol::object([
        ("file_paths", Value::Array(vec![Value::String(file.clone())])),
        ("rules", Value::Array(Vec::new())),
    ]);
    let mut payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(vec![configured.clone(), disabled.clone()])),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(code.into()))).collect()),
        ),
    ]);
    assert_eq!(run(&payload, &[]), (0, Vec::new()));
    let Value::Object(fields) = &mut payload else { panic!() };
    fields.insert("configs", Value::Array(vec![disabled, configured]));
    for flags in [&[][..], &["-fix-suggestions"][..]] {
        let (status, frames) = run(&payload, flags);
        assert_eq!(status, 0);
        assert_eq!(frames.len(), 1);
        let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
        let Value::Object(range) = &diagnostic["range"] else { panic!() };
        assert_eq!(range["pos"], Value::Number(code.find("await").unwrap() as f64));
        assert_eq!(diagnostic.contains_key("suggestions"), !flags.is_empty());
    }
}

#[test]
fn timing_counts_rule_initialization_and_listener_calls() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-timing/virtual.ts")
        .to_string_lossy()
        .into_owned();
    for (code, calls) in [("", 1.0), ("await 1;", 2.0)] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([(
                            "name",
                            Value::String("await-thenable".into()),
                        )])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String(code.into()))).collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &["-debug", "timings"]);
        assert_eq!(status, 0);
        let (kind, Value::Object(timing)) = frames.last().unwrap() else { panic!() };
        assert_eq!(*kind, 2);
        let Value::Array(rules) = &timing["rules"] else { panic!() };
        assert_eq!(rules.len(), 1);
        let Value::Object(rule) = &rules[0] else { panic!() };
        assert_eq!(rule["rule_name"], Value::String("await-thenable".into()));
        assert_eq!(rule["calls"], Value::Number(calls));
    }
}

#[test]
fn consistent_return_preserves_nested_function_state_and_options() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-return/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let scenarios = [
        (
            "async function outer(flag: boolean): Promise<number> { function inner(flag: boolean): number { if (flag) return 1; return; } await 1; if (flag) return 2; return; }",
            false,
            3,
        ),
        (
            "function f(flag: boolean): number | undefined { if (flag) return 1; return void 0; }",
            false,
            0,
        ),
        (
            "function f(flag: boolean): number | undefined { if (flag) return 1; return void 0; }",
            true,
            1,
        ),
    ];
    for (code, treat_undefined, count) in scenarios {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![
                            protocol::object([("name", Value::String("await-thenable".into()))]),
                            protocol::object([
                                ("name", Value::String("consistent-return".into())),
                                (
                                    "options",
                                    protocol::object([(
                                        "treatUndefinedAsUnspecified",
                                        Value::Bool(treat_undefined),
                                    )]),
                                ),
                            ]),
                        ]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String(code.into()))).collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &[]);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), count, "{frames:?}");
        if count == 3 {
            let descriptions = frames
                .iter()
                .map(|(_, frame)| {
                    let Value::Object(diagnostic) = frame else { panic!() };
                    let Value::Object(message) = &diagnostic["message"] else { panic!() };
                    message["description"].clone()
                })
                .collect::<Vec<_>>();
            assert!(
                descriptions
                    .contains(&Value::String("Function 'inner' expected a return value.".into()))
            );
            assert!(descriptions.contains(&Value::String(
                "Async function 'outer' expected a return value.".into()
            )));
        }
    }
}

#[test]
fn consistent_type_exports_resolves_overrides_and_both_fix_modes() {
    let base = std::env::current_dir().unwrap().join("target/lint-export-overrides");
    std::fs::create_dir_all(&base).unwrap();
    let file = base.join("a.ts").to_string_lossy().into_owned();
    let types = base.join("types.ts").to_string_lossy().into_owned();
    let source = "export { T, V } from './types';";
    for inline in [false, true] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("consistent-type-exports".into())),
                            (
                                "options",
                                protocol::object([(
                                    "fixMixedExportsWithInlineTypeSpecifier",
                                    Value::Bool(inline),
                                )]),
                            ),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    [
                        (file.clone(), Value::String(source.into())),
                        (
                            types.clone(),
                            Value::String("export interface T {} export const V = 1;".into()),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &["-fix"]);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), 1, "{frames:?}");
        let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
        let Value::Object(message) = &diagnostic["message"] else { panic!() };
        assert_eq!(message["id"], Value::String("singleExportIsType".into()));
        let Value::Array(fixes) = &diagnostic["fixes"] else { panic!() };
        assert_eq!(fixes.len(), 1);
        let Value::Object(fix) = &fixes[0] else { panic!() };
        let expected = if inline {
            "type "
        } else {
            "export type { T } from './types';\nexport { V } from './types';"
        };
        assert_eq!(fix["text"], Value::String(expected.into()));
    }
}

#[test]
fn dot_notation_accepts_go_regex_syntax_for_ascii_property_names() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-dot-regex/virtual.ts")
        .to_string_lossy()
        .into_owned();
    for (pattern, count) in [
        (r"^\Qa\E$", 0),
        ("^(?P<1>a)$", 0),
        ("^[a&&b]$", 0),
        ("^[^^]$", 0),
        (r"^\141$", 0),
        ("^[[a]$", 0),
        ("^[[:alpha:]]$", 0),
        ("^a{01}$", 1),
        ("^a{1, 2}$", 1),
        ("^a{1,0002}$", 1),
        ("^a{foo|a$", 0),
        (r"^[\d-a]$", 0),
        (r"^[\w-a]$", 0),
        (r"^[\pL-a]$", 0),
        (r"^[\p{L}-a]$", 0),
        (r"^[\d-\w]$", 0),
        (r"^\p{^L}$", 1),
        (r"^\P{^L}$", 0),
        (r"^\p{Cs}$", 1),
        (r"^\P{Cs}$", 0),
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("dot-notation".into())),
                            (
                                "options",
                                protocol::object([("allowPattern", Value::String(pattern.into()))]),
                            ),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String("foo['a'];".into()))).collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &[]);
        assert_eq!(status, 0, "{pattern}: {frames:?}");
        assert_eq!(frames.len(), count, "{pattern}: {frames:?}");
    }
}

#[test]
fn no_array_delete_obeys_suggestion_flags_and_utf8_ranges() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-array-delete/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "declare const 数组: number[]; delete ((数组[0]));";
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([(
                        "name",
                        Value::String("no-array-delete".into()),
                    )])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source.into()))).collect()),
        ),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"]] {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0);
        assert_eq!(frames.len(), 1);
        let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
        assert_eq!(
            diagnostic["range"],
            protocol::object([
                ("pos", Value::Number(source.find("delete").unwrap() as f64)),
                ("end", Value::Number((source.find("delete").unwrap() + 6) as f64)),
            ])
        );
        assert!(!diagnostic.contains_key("fixes"));
        if flags.contains(&"-fix-suggestions") {
            let Value::Array(suggestions) = &diagnostic["suggestions"] else { panic!() };
            let Value::Object(suggestion) = &suggestions[0] else { panic!() };
            let Value::Array(fixes) = &suggestion["fixes"] else { panic!() };
            assert_eq!(fixes.len(), 3);
            let mut result = source.to_owned();
            for fix in fixes.iter().rev() {
                let Value::Object(fix) = fix else { panic!() };
                let Value::Object(range) = &fix["range"] else { panic!() };
                let Value::Number(pos) = range["pos"] else { panic!() };
                let Value::Number(end) = range["end"] else { panic!() };
                let Value::String(text) = &fix["text"] else { panic!() };
                result.replace_range(pos as usize..end as usize, text);
            }
            assert_eq!(result, "declare const 数组: number[];  ((数组.splice(0, 1)));");
        } else {
            assert!(!diagnostic.contains_key("suggestions"));
        }
    }
}

#[test]
fn no_base_to_string_keeps_options_and_recursive_memos_per_file() {
    let root = std::env::current_dir().unwrap().join("target/lint-base-string");
    let files =
        ["checked.ts", "ignored.ts"].map(|name| root.join(name).to_string_lossy().into_owned());
    let source = "export {}; declare const 值: unknown; String(值); type Loop = Loop[]; declare const loop: Loop; String(loop); loop.join();";
    let configs = files
        .iter()
        .enumerate()
        .map(|(index, file)| {
            protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([
                        ("name", Value::String("no-base-to-string".into())),
                        (
                            "options",
                            protocol::object([
                                ("checkUnknown", Value::Bool(index == 0)),
                                ("ignoredTypeNames", Value::Array(vec![Value::Null])),
                            ]),
                        ),
                    ])]),
                ),
            ])
        })
        .collect();
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(configs)),
        (
            "source_overrides",
            Value::Object(
                files.iter().map(|file| (file.clone(), Value::String(source.into()))).collect(),
            ),
        ),
    ]);
    let (status, frames) = run(&payload, &[]);
    assert_eq!(status, 0);
    assert_eq!(frames.len(), 1);
    let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
    assert_eq!(diagnostic["file_path"], Value::String(files[0].clone()));
    let Value::Object(message) = &diagnostic["message"] else { panic!() };
    assert_eq!(message["id"], Value::String("baseToString".into()));
    assert_eq!(message["description"], Value::String("'值' may use Object's default stringification format ('[object Object]') when stringified.".into()));
}

#[test]
fn no_base_to_string_finishes_on_tuples_that_each_reach_their_union_through_another_union() {
    // Every `"a0" | Useful` is a union of its own, so no tuple reaches `Useful` itself again. A
    // certainty computed again on every path into the cycle takes more than 16! steps here.
    let members = |alias: &str| {
        (0..16)
            .map(|index| format!(r#"["a{index}" | {alias}, "b{index}" | {alias}]"#))
            .collect::<Vec<_>>()
            .join(" | ")
    };
    let source = format!(
        "export {{}};
type Useful = {};
type Mixed = [{{ id: number }}] | {};
declare const useful: Useful;
declare const mixed: Mixed;
String(useful);
`${{useful}}`;
String(mixed);
mixed.join();
",
        members("Useful"),
        members("Mixed"),
    );
    assert_eq!(
        no_base_to_string_descriptions("sixteen.ts", &source, Duration::from_secs(30)),
        [
            "'mixed' may use Object's default stringification format ('[object Object]') when stringified.",
            "Using `join()` for mixed may use Object's default stringification format ('[object Object]') when stringified.",
        ]
    );
}

#[test]
fn no_base_to_string_keeps_statement_order_answers_for_a_cycle_through_an_intersection() {
    // tsgolint's answers here depend on which check comes first; sharing certainties inside the
    // cycle would give the narrowed answer to both orders.
    let declarations =
        "export {}; type X = ([X] & { a: number }) | { b: number }; declare const x: X;";
    let whole = "String(x);";
    let narrowed = "if ('a' in x) { String(x); }";
    let description = |certainty: &str| {
        format!(
            "'x' {certainty} use Object's default stringification format ('[object Object]') when stringified."
        )
    };
    assert_eq!(
        no_base_to_string_descriptions(
            "whole-first.ts",
            &format!("{declarations} {whole} {narrowed}"),
            Duration::from_secs(30),
        ),
        [description("may"), description("will")]
    );
    assert_eq!(
        no_base_to_string_descriptions(
            "narrowed-first.ts",
            &format!("{declarations} {narrowed} {whole}"),
            Duration::from_secs(30),
        ),
        [description("will"), description("will")]
    );
}

#[test]
fn no_confusing_void_expression_separates_fixes_and_suggestions() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-void/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(vec![protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            ("rules", Value::Array(vec![protocol::object([
                ("name", Value::String("no-confusing-void-expression".into())),
                ("options", protocol::object([("ignoreVoidOperator", Value::Bool(true))])),
            ])])),
        ])])),
        ("source_overrides", Value::Object(std::iter::once((file, Value::String("declare function effect(): void; const 值 = effect(); const arrow = () => effect();".into()))).collect())),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0);
        assert_eq!(frames.len(), 2);
        for (index, (_, value)) in frames.iter().enumerate() {
            let Value::Object(diagnostic) = value else { panic!() };
            let Value::Object(message) = &diagnostic["message"] else { panic!() };
            assert_eq!(
                message["id"],
                Value::String(
                    if index == 0 {
                        "invalidVoidExprWrapVoid"
                    } else {
                        "invalidVoidExprArrowWrapVoid"
                    }
                    .into()
                )
            );
            assert_eq!(diagnostic.contains_key("fixes"), index == 1 && flags.contains(&"-fix"));
            assert_eq!(
                diagnostic.contains_key("suggestions"),
                index == 0 && flags.contains(&"-fix-suggestions")
            );
        }
    }
}

#[test]
fn no_deprecated_preserves_unicode_reasons_and_nullable_allow_specifiers() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-deprecated/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "/** @deprecated use 新 instead */ function 旧() {} 旧;";
    for (allow, count) in
        [(Value::Array(vec![Value::Null]), 1), (Value::Array(vec![Value::String("旧".into())]), 0)]
    {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("no-deprecated".into())),
                            ("options", protocol::object([("allow", allow)])),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String(source.into()))).collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &["-fix", "-fix-suggestions"]);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), count);
        if count != 0 {
            let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
            let Value::Object(message) = &diagnostic["message"] else { panic!() };
            assert_eq!(
                message["description"],
                Value::String("`旧` is deprecated. use 新 instead".into())
            );
            assert!(!diagnostic.contains_key("fixes"));
            assert!(!diagnostic.contains_key("suggestions"));
        }
    }
}

#[test]
fn no_deprecated_distinguishes_shorthand_aliases_from_binding_keys() {
    let base = std::env::current_dir().unwrap().join("target/lint-deprecated-shorthand-binding");
    let file = base.join("file.ts").to_string_lossy().into_owned();
    let source = "import { foo } from \"./lib\";\nconst { foo: bar } = { foo };\n";
    let overrides = [
        (file.clone(), source),
        (
            base.join("lib.ts").to_string_lossy().into_owned(),
            "/** @deprecated old */\nexport const foo = 1;",
        ),
        (
            base.join("tsconfig.json").to_string_lossy().into_owned(),
            r#"{"compilerOptions":{"strict":true,"target":"esnext","types":[]}}"#,
        ),
    ];
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([(
                        "name",
                        Value::String("no-deprecated".into()),
                    )])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(
                overrides
                    .into_iter()
                    .map(|(path, text)| (path, Value::String(text.into())))
                    .collect(),
            ),
        ),
    ]);
    let mut expected = json::unmarshal(
        r#"{"kind":0,"message":{"id":"deprecatedWithReason","description":"`foo` is deprecated. old"},"range":{"pos":52,"end":55},"rule":"no-deprecated"}"#,
    )
    .unwrap();
    let Value::Object(ref mut diagnostic) = expected else { panic!() };
    diagnostic.insert("file_path", Value::String(file));
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames, vec![(1, expected.clone())], "{flags:?}");
    }
}

#[test]
fn no_deprecated_preserves_bigint_property_names() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-deprecated-bigint/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "interface X {\n/** @deprecated one n */\n'1n': number;\n/** @deprecated one */\n'1': number;\n}\ndeclare const x: X; x[1n]; const key = 1n; const object: X = { [key]: 0 };";
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([(
                        "name",
                        Value::String("no-deprecated".into()),
                    )])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source.into()))).collect()),
        ),
    ]);
    let (status, frames) = run(&payload, &[]);
    assert_eq!(status, 0);
    assert_eq!(frames.len(), 2);
    for (_, value) in frames {
        let Value::Object(diagnostic) = value else { panic!() };
        let Value::Object(message) = &diagnostic["message"] else { panic!() };
        assert_eq!(message["description"], Value::String("`1n` is deprecated. one n".into()));
    }
}

#[test]
fn no_deprecated_skips_primitive_intersections_in_object_literal_contexts() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-deprecated-primitive-intersection/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let payload = |source: &str| {
        protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([(
                            "name",
                            Value::String("no-deprecated".into()),
                        )])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String(source.into()))).collect(),
                ),
            ),
        ])
    };
    for source in [
        "type Cell = (string | { text: string; bold?: boolean }) & { colSpan?: number };\n\nexport const cell: Cell = { text: 'a', bold: true };\n",
        "interface CellProps { colSpan?: number }\ninterface Text { text: string; bold?: boolean }\ntype Cell = (string & CellProps) | (Text & CellProps);\nconst cell: Cell = { text: 'x', bold: true };\n",
    ] {
        let (status, frames) = run(&payload(source), &[]);
        assert_eq!(status, 0, "{frames:?}");
        assert!(frames.is_empty(), "{source}: {frames:?}");
    }

    let source = "interface CellProps { colSpan?: number }\ninterface Text {\n  /** @deprecated legacy */\n  bold?: boolean;\n}\ntype Cell = (string & CellProps) | (Text & CellProps);\nconst cell: Cell = { bold: true };\n";
    let (status, frames) = run(&payload(source), &[]);
    assert_eq!(status, 0, "{frames:?}");
    assert_eq!(frames.len(), 1, "{frames:?}");
    let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
    let Value::Object(message) = &diagnostic["message"] else { panic!() };
    assert_eq!(message["description"], Value::String("`bold` is deprecated. legacy".into()));
}

#[test]
fn no_deprecated_ignores_an_object_literals_own_and_unrelated_contextual_types() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-deprecated-own-literal/virtual.ts")
        .to_string_lossy()
        .into_owned();
    // Reported diagnostic descriptions.
    let reported = |source: &str| -> Vec<String> {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([(
                            "name",
                            Value::String("no-deprecated".into()),
                        )])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String(source.into()))).collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &[]);
        assert_eq!(status, 0, "{source}: {frames:?}");
        frames
            .iter()
            .map(|(_, frame)| {
                let Value::Object(diagnostic) = frame else { panic!("{frame:?}") };
                let Value::Object(message) = &diagnostic["message"] else { panic!("{frame:?}") };
                let Value::String(description) = &message["description"] else {
                    panic!("{frame:?}")
                };
                description.clone()
            })
            .collect()
    };
    let legacy = "interface Legacy {\n  /** @deprecated use status */\n  code: number;\n  name: string;\n}\ndeclare const legacy: Legacy;\ndeclare function each<T>(cases: readonly T[]): T;\n";
    let code = "`code` is deprecated. use status";
    let old = "`old` is deprecated. use fresh";

    // The literal isn't a `Legacy`: inference only puts the two in one union.
    for call in [
        "each([legacy, { code: 500 }]);",
        "each([legacy, { code: 500 }, { code: 501 }]);",
        "declare function rows<T extends any[] | [any]>(cases: readonly T[]): T;\nrows([['a', legacy], ['b', { code: 500 }]]);",
    ] {
        assert_eq!(reported(&format!("{legacy}{call}\n")), Vec::<String>::new(), "{call}");
    }
    // These literals can be a `Legacy`, so they set the deprecated property.
    for call in [
        "each([legacy, { code: 500, name: 'x' }]);",
        "const one: Legacy = { code: 500, name: 'x' };",
        "const either: Legacy | { other: string } = { code: 500, name: 'x' };",
        "const extra: Legacy | Record<string, unknown> = { code: 500, name: 'x', extra: 1 };",
        "declare const base: { code?: number; name: string };\nconst spread: Legacy | { extra: boolean } = { code: 500, ...base, extra: true };",
        "declare const base: { code?: number; name: string } | { name: string };\nconst spread: Legacy | { extra: boolean } = { code: 500, ...base, extra: true };",
    ] {
        assert_eq!(reported(&format!("{legacy}{call}\n")), [code], "{call}");
    }

    // These can match `Old`, so `code` is still reported as deprecated.
    let kinds = "interface Old {\n  kind: 'old';\n  /** @deprecated use status */\n  code: number;\n}\ninterface New {\n  kind: 'new';\n  code: number;\n}\ntype Open = Old | New | Record<string, unknown>;\n";
    for literal in [
        "declare const kind: 'old' | 'new';\nconst x: Open = { kind, code: 1 };",
        "declare const base: { kind: 'old' } | { kind: 'new' };\nconst x: Open = { ...base, code: 1 };",
        "declare const base: { kind: 'old' } | { kind: 'new' };\nconst x: Open = { ...base, code: 1, extra: true };",
        "const x: Open = { kind: 'old', code: 1 };",
    ] {
        assert_eq!(reported(&format!("{kinds}{literal}\n")), [code], "{literal}");
    }
    let source = format!("{kinds}const x: Open = {{ kind: 'new', code: 1 }};\n");
    assert_eq!(reported(&source), Vec::<String>::new());

    // A `@deprecated` tag inside the literal shouldn't flag the declaration itself; reading the
    // property later still reports.
    for parameter in ["P", "P | { props: P }", "Readonly<P>", "P & { extra?: number }"] {
        let source = format!(
            "declare function define<P extends object>(props: {parameter}): P;\nconst made = define({{\n  /** @deprecated use fresh */\n  old: 1,\n  fresh: 2,\n}});\nexport const read = made.old;\n"
        );
        assert_eq!(reported(&source), [old], "{parameter}");
    }
    // The same property is also deprecated where the parameter type declares it.
    let source = "interface Options {\n  /** @deprecated use fresh */\n  old?: number;\n}\ndeclare function define<P extends object>(props: P & Options): void;\ndefine({ old: 1 });\n";
    assert_eq!(reported(source), [old]);
}

#[test]
fn no_duplicate_type_constituents_obeys_options_and_fix_flags_with_unicode() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-duplicates/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "type U = '值' | '值'; type I = number & number;";
    for ignore_unions in [false, true] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("no-duplicate-type-constituents".into())),
                            (
                                "options",
                                protocol::object([("ignoreUnions", Value::Bool(ignore_unions))]),
                            ),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String(source.into()))).collect(),
                ),
            ),
        ]);
        for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"]] {
            let (status, frames) = run(&payload, &flags);
            assert_eq!(status, 0);
            assert_eq!(frames.len(), if ignore_unions { 1 } else { 2 });
            for (_, value) in &frames {
                let Value::Object(diagnostic) = value else { panic!() };
                assert_eq!(diagnostic.contains_key("fixes"), flags.contains(&"-fix"));
                assert!(!diagnostic.contains_key("suggestions"));
                assert!(diagnostic.contains_key("labeled_ranges"));
            }
            if !ignore_unions {
                let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
                let Value::Array(labels) = &diagnostic["labeled_ranges"] else { panic!() };
                let Value::Object(label) = &labels[0] else { panic!() };
                assert_eq!(
                    label["label"],
                    Value::String("Type ''值'' is first declared here.".into())
                );
                assert_eq!(label["range"], json::unmarshal("{\"pos\":9,\"end\":14}").unwrap());
            }
        }
    }
}

#[test]
fn no_duplicate_type_constituents_uses_go_token_ranges_inside_jsdoc() {
    let root = std::env::current_dir().unwrap().join("target/lint-duplicates-jsdoc");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("tsconfig.json"),
        r#"{"compilerOptions":{"allowJs":true,"checkJs":true,"noEmit":true},"include":["*.js"]}"#,
    )
    .unwrap();
    std::fs::write(root.join("virtual.js"), "").unwrap();
    let file = root.join("virtual.js").to_string_lossy().into_owned();
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([(
                        "name",
                        Value::String("no-duplicate-type-constituents".into()),
                    )])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(
                std::iter::once((
                    file,
                    Value::String("/** @type {string |\n * string} */ let x;".into()),
                ))
                .collect(),
            ),
        ),
    ]);
    let (status, frames) = run(&payload, &["-fix"]);
    assert_eq!(status, 0);
    assert_eq!(frames.len(), 1);
    let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
    let range = json::unmarshal("{\"pos\":21,\"end\":29}").unwrap();
    assert_eq!(diagnostic["range"], range);
    let Value::Array(fixes) = &diagnostic["fixes"] else { panic!() };
    let Value::Object(fix) = &fixes[0] else { panic!() };
    assert_eq!(fix["range"], range);
}

#[test]
fn no_floating_promises_gates_suggestions_and_preserves_unicode_insertion_ranges() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-floating/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "declare const 等待: Promise<void>; 等待;";
    for ignore_void in [false, true] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("no-floating-promises".into())),
                            (
                                "options",
                                protocol::object([("ignoreVoid", Value::Bool(ignore_void))]),
                            ),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String(source.into()))).collect(),
                ),
            ),
        ]);
        for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"]] {
            let (status, frames) = run(&payload, &flags);
            assert_eq!(status, 0);
            assert_eq!(frames.len(), 1);
            let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
            assert!(!diagnostic.contains_key("fixes"));
            if flags.contains(&"-fix-suggestions") {
                let Value::Array(suggestions) = &diagnostic["suggestions"] else { panic!() };
                assert_eq!(suggestions.len(), if ignore_void { 2 } else { 1 });
                for suggestion in suggestions {
                    let Value::Object(suggestion) = suggestion else { panic!() };
                    let Value::Array(fixes) = &suggestion["fixes"] else { panic!() };
                    assert_eq!(fixes.len(), 1);
                    let Value::Object(fix) = &fixes[0] else { panic!() };
                    let position = source.rfind("等待").unwrap();
                    assert_eq!(
                        fix["range"],
                        json::unmarshal(&format!("{{\"pos\":{position},\"end\":{position}}}"))
                            .unwrap()
                    );
                }
            } else {
                assert!(!diagnostic.contains_key("suggestions"));
            }
        }
    }
}

#[test]
fn no_for_in_array_checks_structural_union_members_and_header_byte_ranges() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-for-in/virtual.ts")
        .to_string_lossy()
        .into_owned();
    for (length_type, count) in [("3", 1), ("string", 0)] {
        let source = format!(
            "declare const arr: {{ [index: number]: unknown; length: {length_type} }} | {{ foo: string }}; for (const 索引 in arr) /*body*/ {{}}"
        );
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([(
                            "name",
                            Value::String("no-for-in-array".into()),
                        )])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String(source.clone()))).collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &["-fix", "-fix-suggestions"]);
        assert_eq!(status, 0);
        assert_eq!(frames.len(), count);
        if count != 0 {
            let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
            let start = source.find("for (").unwrap();
            let end = source.find(") /*body*/").unwrap() + 1;
            assert_eq!(
                diagnostic["range"],
                json::unmarshal(&format!("{{\"pos\":{start},\"end\":{end}}}")).unwrap()
            );
            assert!(!diagnostic.contains_key("fixes"));
            assert!(!diagnostic.contains_key("suggestions"));
        }
    }
}

#[test]
fn no_implied_eval_reports_unicode_handlers_and_preserves_local_shadowing() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-implied/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "setTimeout('旧();'); new Function('return 1'); setTimeout(() => {}); function run(setTimeout: (handler: string) => void) { setTimeout('local'); }";
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([(
                        "name",
                        Value::String("no-implied-eval".into()),
                    )])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source.into()))).collect()),
        ),
    ]);
    let (status, frames) = run(&payload, &["-fix", "-fix-suggestions"]);
    assert_eq!(status, 0);
    assert_eq!(frames.len(), 2);
    let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
    let start = source.find("'旧();'").unwrap();
    let end = start + "'旧();'".len();
    assert_eq!(
        diagnostic["range"],
        json::unmarshal(&format!("{{\"pos\":{start},\"end\":{end}}}")).unwrap()
    );
    for (_, value) in frames {
        let Value::Object(diagnostic) = value else { panic!() };
        assert!(!diagnostic.contains_key("fixes"));
        assert!(!diagnostic.contains_key("suggestions"));
    }
}

#[test]
fn no_meaningless_void_operator_separates_void_fixes_and_never_suggestions() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-meaningless/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "declare function 无(): void; declare function neverReturns(): never; void /*keep*/无(); void neverReturns();";
    for check_never in [false, true] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("no-meaningless-void-operator".into())),
                            (
                                "options",
                                protocol::object([("checkNever", Value::Bool(check_never))]),
                            ),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String(source.into()))).collect(),
                ),
            ),
        ]);
        for flags in
            [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
        {
            let (status, frames) = run(&payload, &flags);
            assert_eq!(status, 0);
            assert_eq!(frames.len(), if check_never { 2 } else { 1 });
            for (index, (_, value)) in frames.iter().enumerate() {
                let Value::Object(diagnostic) = value else { panic!() };
                assert_eq!(diagnostic.contains_key("fixes"), index == 0 && flags.contains(&"-fix"));
                assert_eq!(
                    diagnostic.contains_key("suggestions"),
                    index == 1 && flags.contains(&"-fix-suggestions")
                );
                if index == 0 && flags.contains(&"-fix") {
                    let Value::Array(fixes) = &diagnostic["fixes"] else { panic!() };
                    let Value::Object(fix) = &fixes[0] else { panic!() };
                    let start = source.find("void /*keep*/").unwrap();
                    let end = start + 4;
                    assert_eq!(
                        fix["range"],
                        json::unmarshal(&format!("{{\"pos\":{start},\"end\":{end}}}")).unwrap()
                    );
                }
            }
        }
    }
}

#[test]
fn no_misused_promises_preserves_conditional_dedup_and_void_option_fallbacks() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-misused/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "export {}; declare const 待つ: Promise<void>; declare function take(fn: () => void): void; if (待つ && 待つ) {} take(async () => {}); const object = { ...待つ };";
    for (options, count) in [
        ("{}", 4),
        (r#"{"checksVoidReturn":{"arguments":false}}"#, 3),
        (r#"{"checksConditionals":false,"checksSpreads":false,"checksVoidReturn":false}"#, 0),
        (r#"{"checksVoidReturn":{"arguments":false,"properties":"bad"}}"#, 4),
        (r#"{"checksVoidReturn":"unexpected"}"#, 3),
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("no-misused-promises".into())),
                            ("options", json::unmarshal(options).unwrap()),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String(source.into()))).collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &["-fix", "-fix-suggestions"]);
        assert_eq!(status, 0, "{options}: {frames:?}");
        assert_eq!(frames.len(), count, "{options}: {frames:?}");
        for (_, value) in frames {
            let Value::Object(diagnostic) = value else { panic!() };
            assert!(!diagnostic.contains_key("fixes"));
            assert!(!diagnostic.contains_key("suggestions"));
        }
    }
}

#[test]
fn no_misused_promises_decodes_checks_conditionals_flag_unions() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-misused-flag-unions/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "export {}; declare const always: Promise<void>; if (always) {} declare const matching: Promise<number> | number; if (matching) {} declare const mixed: Promise<void> | boolean; if (mixed) {}";
    let always = source.find("always) {}").unwrap();
    let matching = source.find("matching) {}").unwrap();
    let mixed = source.find("mixed) {}").unwrap();
    for (options, expected) in [
        (r#"{"checksConditionals":false}"#, vec![]),
        ("{}", vec![always]),
        (r#"{"checksConditionals":{}}"#, vec![always]),
        (r#"{"checksConditionals":{"flagUnions":null}}"#, vec![always]),
        (r#"{"checksConditionals":{"flagUnions":"none"}}"#, vec![always]),
        (r#"{"checksConditionals":{"flagUnions":"bogus"}}"#, vec![always]),
        (r#"{"checksConditionals":{"flagUnions":"ALL"}}"#, vec![always]),
        (r#"{"checksConditionals":"unexpected"}"#, vec![always]),
        (r#"{"checksConditionals":{"flagUnions":"strict"}}"#, vec![always, matching]),
        (r#"{"checksConditionals":{"flagUnions":"all"}}"#, vec![always, matching, mixed]),
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("no-misused-promises".into())),
                            ("options", json::unmarshal(options).unwrap()),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String(source.into()))).collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &[]);
        assert_eq!(status, 0, "{options}: {frames:?}");
        let mut starts = frames
            .iter()
            .map(|(_, value)| {
                let Value::Object(diagnostic) = value else { panic!() };
                let Value::Object(message) = &diagnostic["message"] else { panic!() };
                assert_eq!(message["id"], Value::String("conditional".into()));
                let Value::Object(range) = &diagnostic["range"] else { panic!() };
                let Value::Number(pos) = range["pos"] else { panic!() };
                pos as usize
            })
            .collect::<Vec<_>>();
        starts.sort_unstable();
        assert_eq!(starts, expected, "{options}: {frames:?}");
    }
}

#[test]
fn no_misused_promises_reports_async_functions_under_computed_keys() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-misused-computed-keys/virtual.ts")
        .to_string_lossy()
        .into_owned();
    for source in [
        "export const a: { run: () => void } = { ['run']: async () => {} };",
        "enum Key { A = 'A' } export const b: { [K in Key]: () => void } = { [Key.A]: async () => {} };",
        "declare const key: string; export const c: Record<string, () => void> = { [key]: async () => {} };",
        "declare const run: unique symbol; export const d: { [run]: () => void } = { [run]: async () => {} };",
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([(
                            "name",
                            Value::String("no-misused-promises".into()),
                        )])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String(source.into()))).collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &[]);
        assert_eq!(status, 0, "{source}: {frames:?}");
        assert_eq!(frames.len(), 1, "{source}: {frames:?}");
        let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
        let Value::Object(message) = &diagnostic["message"] else { panic!() };
        assert_eq!(message["id"], Value::String("voidReturnProperty".into()), "{source}");
        let pos = source.rfind("=> {}").unwrap();
        assert_eq!(
            diagnostic["range"],
            json::unmarshal(&format!(r#"{{"pos":{pos},"end":{}}}"#, pos + 2)).unwrap(),
            "{source}"
        );
    }
}

#[test]
fn no_misused_spread_gates_await_suggestions_and_keeps_unicode_byte_ranges() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-spread/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "export {}; declare const 等待: Promise<void>; const object = { ...等待 };";
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([(
                        "name",
                        Value::String("no-misused-spread".into()),
                    )])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source.into()))).collect()),
        ),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"]] {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0);
        assert_eq!(frames.len(), 1);
        let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
        assert!(!diagnostic.contains_key("fixes"));
        if flags.contains(&"-fix-suggestions") {
            let Value::Array(suggestions) = &diagnostic["suggestions"] else { panic!() };
            assert_eq!(suggestions.len(), 1);
            let Value::Object(suggestion) = &suggestions[0] else { panic!() };
            let position = source.rfind("等待").unwrap();
            assert_eq!(
                suggestion["fixes"],
                json::unmarshal(&format!(
                    r#"[{{"text":"await ","range":{{"pos":{position},"end":{position}}}}}]"#
                ))
                .unwrap()
            );
        } else {
            assert!(!diagnostic.contains_key("suggestions"));
        }
    }
}

#[test]
fn no_mixed_enums_uses_first_merged_definition_and_unicode_member_ranges() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-enums/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "export {}; enum 果物 { 林檎 = 'a' } enum 果物 { 梨, 桃 = 0 }";
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([(
                        "name",
                        Value::String("no-mixed-enums".into()),
                    )])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source.into()))).collect()),
        ),
    ]);
    let (status, frames) = run(&payload, &["-fix", "-fix-suggestions"]);
    assert_eq!(status, 0);
    assert_eq!(frames.len(), 1);
    let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
    let pos = source.find('梨').unwrap();
    let end = pos + '梨'.len_utf8();
    assert_eq!(
        diagnostic["range"],
        json::unmarshal(&format!(r#"{{"pos":{pos},"end":{end}}}"#)).unwrap()
    );
    assert!(!diagnostic.contains_key("fixes"));
    assert!(!diagnostic.contains_key("suggestions"));
}

#[test]
fn no_redundant_type_constituents_quotes_aliased_literals_and_unicode_ranges() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-redundant/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "export {}; type 組 = 'x\u{a0}\u{61c}'; type U = 組 | string;";
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([(
                        "name",
                        Value::String("no-redundant-type-constituents".into()),
                    )])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source.into()))).collect()),
        ),
    ]);
    let (status, frames) = run(&payload, &["-fix", "-fix-suggestions"]);
    assert_eq!(status, 0);
    assert_eq!(frames.len(), 1);
    let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
    let pos = source.rfind('組').unwrap();
    let end = pos + '組'.len_utf8();
    assert_eq!(
        diagnostic["range"],
        json::unmarshal(&format!(r#"{{"pos":{pos},"end":{end}}}"#)).unwrap()
    );
    assert_eq!(
        diagnostic["message"],
        protocol::object([
            ("id", Value::String("literalOverridden".into())),
            (
                "description",
                Value::String(
                    "\"x\u{a0}\u{61c}\" is overridden by string in this union type.".into()
                )
            ),
        ])
    );
    assert!(!diagnostic.contains_key("fixes"));
    assert!(!diagnostic.contains_key("suggestions"));
}

#[test]
fn no_redundant_type_constituents_uses_pinned_surrogate_semantics() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-redundant/virtual.ts")
        .to_string_lossy()
        .into_owned();
    for (literal, text) in [
        (r"\uD800", "���"),
        (r"\uFDD0\uFDE0\uFDE0", "\u{FDD0}\u{FDE0}\u{FDE0}"),
        (r"\uDC00", "���"),
        (r"\uD800\uDC00", "𐀀"),
        (r"\u{D800}", "���"),
        (r"\u{DC00}", "���"),
        (r"\u{D800}\u{DC00}", "𐀀"),
        (r"\uD800\u{DC00}", "𐀀"),
        (r"\u{D800}\uDC00", "𐀀"),
    ] {
        for direct in [false, true] {
            let constituent = if direct { format!("\"{literal}\"") } else { "A".into() };
            let source =
                format!("export {{}}; type A = \"{literal}\"; type X = {constituent} | string;");
            let payload = protocol::object([
                ("version", Value::Integer(2)),
                (
                    "configs",
                    Value::Array(vec![protocol::object([
                        ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                        (
                            "rules",
                            Value::Array(vec![protocol::object([(
                                "name",
                                Value::String("no-redundant-type-constituents".into()),
                            )])]),
                        ),
                    ])]),
                ),
                (
                    "source_overrides",
                    Value::Object(std::iter::once((file.clone(), Value::String(source))).collect()),
                ),
            ]);
            let (status, frames) = run(&payload, &[]);
            assert_eq!(status, 0);
            assert_eq!(frames.len(), 1);
            let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
            let Value::Object(message) = &diagnostic["message"] else { panic!() };
            assert_eq!(
                message["description"],
                Value::String(format!("\"{text}\" is overridden by string in this union type.")),
                "{literal}, direct={direct}"
            );
        }
    }
}

#[test]
fn boolean_literal_compare_initializes_on_empty_files_without_strict_null_checks() {
    let directory = std::env::current_dir().unwrap().join("target/lint-boolean-empty");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(
        directory.join("tsconfig.json"),
        r#"{"compilerOptions":{"strict":false},"files":["empty.ts"]}"#,
    )
    .unwrap();
    std::fs::write(directory.join("empty.ts"), "").unwrap();
    let file = directory.join("empty.ts").to_string_lossy().into_owned();
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([(
                        "name",
                        Value::String("no-unnecessary-boolean-literal-compare".into()),
                    )])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(String::new()))).collect()),
        ),
    ]);
    let (status, frames) = run(&payload, &["-debug", "timings"]);
    assert_eq!(status, 0);
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].0, 1);
    let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
    assert_eq!(diagnostic["range"], json::unmarshal(r#"{"pos":0,"end":0}"#).unwrap());
    let Value::Object(message) = &diagnostic["message"] else { panic!() };
    assert_eq!(message["id"], Value::String("noStrictNullCheck".into()));
    assert_eq!(frames[1].0, 2);
    let Value::Object(timing_frame) = &frames[1].1 else { panic!() };
    let Value::Array(timings) = &timing_frame["rules"] else { panic!() };
    let Value::Object(timing) = &timings[0] else { panic!() };
    assert_eq!(timing["calls"], Value::Number(1.0));
}

#[test]
fn no_unnecessary_condition_keeps_unicode_help_and_loop_option_fallbacks() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-condition/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "export {}; declare const 文字: string; if (文字 === null) {} while (true) {} const x = { foo: 1 }; x?.foo;";
    for (mode, count) in [
        (r#""never""#, 3),
        ("true", 2),
        (r#""only-allowed-literals""#, 2),
        ("false", 3),
        ("23", 3),
        (r#""unexpected""#, 3),
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("no-unnecessary-condition".into())),
                            (
                                "options",
                                protocol::object([(
                                    "allowConstantLoopConditions",
                                    json::unmarshal(mode).unwrap(),
                                )]),
                            ),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String(source.into()))).collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &["-fix", "-fix-suggestions"]);
        assert_eq!(status, 0);
        assert_eq!(frames.len(), count, "{mode}: {frames:?}");
        let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
        let pos = source.find("文字 === null").unwrap();
        let end = pos + "文字 === null".len();
        assert_eq!(
            diagnostic["range"],
            json::unmarshal(&format!(r#"{{"pos":{pos},"end":{end}}}"#)).unwrap()
        );
        assert!(!diagnostic.contains_key("labeled_ranges"));
        let Value::Object(message) = &diagnostic["message"] else { panic!() };
        assert_eq!(
            message["help"],
            Value::String(
                "The left side has type `string`, and the right side has type `null`.".into()
            )
        );
        for (_, value) in frames {
            let Value::Object(diagnostic) = value else { panic!() };
            assert!(!diagnostic.contains_key("fixes"));
            let Value::Object(message) = &diagnostic["message"] else { panic!() };
            if message["id"] == Value::String("neverOptionalChain".into()) {
                let pos = source.find("?.").unwrap();
                let end = pos + 2;
                let Value::Array(suggestions) = &diagnostic["suggestions"] else { panic!() };
                assert_eq!(suggestions.len(), 1);
                let Value::Object(suggestion) = &suggestions[0] else { panic!() };
                assert_eq!(
                    suggestion["fixes"],
                    json::unmarshal(&format!(
                        r#"[{{"text":".","range":{{"pos":{pos},"end":{end}}}}}]"#
                    ))
                    .unwrap()
                );
            } else {
                assert!(!diagnostic.contains_key("suggestions"));
            }
        }
    }
}

// The four cases are from oxc-project/tsgolint#1650. Without the depth limit, each of the first two takes seconds.
#[test]
fn no_unsafe_class_instance_assignment_stops_at_infinitely_expanding_types() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-class-instance-expanding/virtual.ts")
        .to_string_lossy()
        .into_owned();
    // The source text of each report.
    let reported = |source: &str| -> Vec<String> {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([(
                            "name",
                            Value::String("no-unsafe-class-instance-assignment".into()),
                        )])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String(source.into()))).collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &[]);
        assert_eq!(status, 0, "{source}: {frames:?}");
        frames
            .iter()
            .map(|(_, frame)| {
                let Value::Object(diagnostic) = frame else { panic!("{frame:?}") };
                let Value::Object(message) = &diagnostic["message"] else { panic!("{frame:?}") };
                assert_eq!(message["id"], Value::String("nonInstance".into()), "{frame:?}");
                let Value::Object(range) = &diagnostic["range"] else { panic!("{frame:?}") };
                let (Value::Number(pos), Value::Number(end)) = (&range["pos"], &range["end"])
                else {
                    panic!("{frame:?}")
                };
                source[*pos as usize..*end as usize].to_string()
            })
            .collect()
    };

    let values = "type Values = { [field: string]: any };\n";
    for source in [
        "type Errors<V> = { [K in keyof V]?: V[K] extends any[] ? V[K][number] extends object ? Errors<V[K][number]>[] | string | string[] : string | string[] : V[K] extends object ? Errors<V[K]> : string };\ndeclare function validate(): void | object | Promise<any>;\nfunction form<V extends Values>(): void | object | Promise<Errors<V>> { return validate(); }",
        "class Point { x = 0; }\ntype Errors<V> = { [K in keyof V]?: V[K] extends any[] ? Errors<V[K][number]>[] | Point : V[K] extends object ? Errors<V[K]> : Point };\ndeclare function getErrors(): { [key: string]: { x: number } };\nfunction form<V extends Values>(): Errors<V> { return getErrors(); }",
    ] {
        assert_eq!(reported(&format!("{values}{source}\n")), Vec::<String>::new(), "{source}");
    }
    // Types written out in full are still searched to the end.
    assert_eq!(
        reported(
            "class Point { x = 0; }\ndeclare const source: { x: number }[][][][][][];\nconst target: Point[][][][][][] = source;\ntype Box<T> = { [key: string]: T };\ndeclare const boxes: Box<Box<Box<Box<Box<{ x: number }>>>>>;\nconst boxed: Box<Box<Box<Box<Box<Point>>>>> = boxes;\n"
        ),
        ["source", "boxes"]
    );
    // This type expands forever, but a class in its first levels is found.
    assert_eq!(
        reported(
            "class Point { x = 0; }\ntype Deep<T> = { [key: string]: Deep<T[]> | T };\ndeclare const source: Deep<{ x: number }>;\nconst target: Deep<Point> = source;\n"
        ),
        ["source"]
    );
}

#[test]
fn no_unnecessary_condition_matches_regression_records() {
    let Value::Array(cases) =
        json::unmarshal(include_str!("../fixtures/no_unnecessary_condition/regressions.json"))
            .unwrap()
    else {
        panic!()
    };
    let base = std::env::current_dir().unwrap().join("target/lint-condition-regressions");
    let config = base.join("tsconfig.json").to_string_lossy().into_owned();
    let file = base.join("a.ts").to_string_lossy().into_owned();
    for case in cases {
        let Value::Object(case) = case else { panic!() };
        let Value::Bool(unchecked) = case["noUncheckedIndexedAccess"] else { panic!() };
        let label = format!("{:?}, noUncheckedIndexedAccess: {unchecked}", case["name"]);
        let config_text = format!(
            r#"{{"compilerOptions":{{"strict":true,"target":"esnext","types":[],"noUncheckedIndexedAccess":{unchecked}}},"files":["a.ts"]}}"#
        );
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([(
                            "name",
                            Value::String("no-unnecessary-condition".into()),
                        )])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    [
                        (file.clone(), case["source"].clone()),
                        (config.clone(), Value::String(config_text)),
                    ]
                    .into_iter()
                    .collect(),
                ),
            ),
        ]);
        let Value::Array(expected) = &case["expected"] else { panic!() };
        let expected: Vec<_> = expected
            .iter()
            .map(|value| {
                let Value::Object(mut diagnostic) = value.clone() else { panic!() };
                diagnostic.insert("file_path", Value::String(file.clone()));
                (protocol::MessageType::Diagnostic as u8, Value::Object(diagnostic))
            })
            .collect();
        let (status, frames) = run(&payload, &["-fix-suggestions"]);
        assert_eq!(status, 0, "{label}: {frames:?}");
        assert_eq!(frames, expected, "{label}");
    }
}

#[test]
fn no_unnecessary_qualifier_finishes_on_alias_cycles() {
    // The report on `N.T` shows that the rule goes on after the cycle.
    let used = "namespace N { x.y; export type T = 1; export const t: N.T = 1; }";
    let imported = format!("import {{ x }} from './a'; {used}");
    let own = format!("export var x = 1; export {{ x }}; {used}");
    for (case, sources) in [
        ("an export of itself", vec![("own.ts", own.as_str())]),
        (
            "an imported export of itself",
            vec![("b.ts", imported.as_str()), ("a.ts", "export var x = 1; export { x as x };")],
        ),
        (
            "two files that export each other's variable",
            vec![
                ("b.ts", imported.as_str()),
                ("a.ts", "export var x = 1; export { x } from './c';"),
                ("c.ts", "export var x = 1; export { x } from './a';"),
            ],
        ),
    ] {
        assert_eq!(
            rule_descriptions("no-unnecessary-qualifier", &sources, Duration::from_secs(30)),
            ["Qualifier is unnecessary since 'T' is in scope."],
            "{case}"
        );
    }
}

#[test]
fn no_unnecessary_qualifier_resets_nested_suppression_and_keeps_utf8_fix_ranges() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-qualifier/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "export {}; namespace 名 { export const 値 = 1; export const r = 名.値; export namespace 内 { export const 値 = 2; export const r = 名.内.値; } export const t = 名.値; }";
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([(
                        "name",
                        Value::String("no-unnecessary-qualifier".into()),
                    )])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source.into()))).collect()),
        ),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"]] {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0);
        assert_eq!(frames.len(), 3);
        let positions = [
            (source.find("名.値").unwrap(), "名."),
            (source.find("名.内.値").unwrap(), "名.内."),
            (source.rfind("名.値").unwrap(), "名."),
        ];
        for ((_, value), (pos, prefix)) in frames.into_iter().zip(positions) {
            let Value::Object(diagnostic) = value else { panic!() };
            let end = pos + prefix.len() - 1;
            assert_eq!(
                diagnostic["range"],
                json::unmarshal(&format!(r#"{{"pos":{pos},"end":{end}}}"#)).unwrap()
            );
            assert!(!diagnostic.contains_key("suggestions"));
            if flags.contains(&"-fix") {
                let end = pos + prefix.len();
                assert_eq!(
                    diagnostic["fixes"],
                    json::unmarshal(&format!(
                        r#"[{{"text":"","range":{{"pos":{pos},"end":{end}}}}}]"#
                    ))
                    .unwrap()
                );
            } else {
                assert!(!diagnostic.contains_key("fixes"));
            }
        }
    }
}

#[test]
fn template_expression_preserves_dollar_boundaries_comments_and_utf8_ranges() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-template/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "export {}; const x = `é${'$'}{😀}`; const untouched = `${/*keep*/ 'x'}`;";
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([(
                        "name",
                        Value::String("no-unnecessary-template-expression".into()),
                    )])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source.into()))).collect()),
        ),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"]] {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0);
        assert_eq!(frames.len(), 1);
        let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
        let pos = source.find("${'$'}").unwrap();
        let end = pos + 6;
        assert_eq!(
            diagnostic["range"],
            json::unmarshal(&format!(r#"{{"pos":{pos},"end":{end}}}"#)).unwrap()
        );
        assert!(!diagnostic.contains_key("suggestions"));
        if flags.contains(&"-fix") {
            let quote = pos + 2;
            let after_quote = pos + 5;
            assert_eq!(diagnostic["fixes"], json::unmarshal(&format!(r#"[{{"text":"","range":{{"pos":{pos},"end":{quote}}}}},{{"text":"","range":{{"pos":{after_quote},"end":{end}}}}},{{"text":"\\$","range":{{"pos":{quote},"end":{after_quote}}}}}]"#)).unwrap());
        } else {
            assert!(!diagnostic.contains_key("fixes"));
        }
    }
}

#[test]
fn template_expression_handles_unterminated_utf8_literals_like_pinned_go() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-template/virtual.ts")
        .to_string_lossy()
        .into_owned();
    for source in [
        "export {}; const v = `a${\"é",
        "export {}; const v = `a${`é",
        "export {}; const v = `a${\"😀",
        "export {}; type X = `a${\"é",
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([(
                            "name",
                            Value::String("no-unnecessary-template-expression".into()),
                        )])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String(source.into()))).collect(),
                ),
            ),
        ]);
        for flags in
            [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
        {
            let (status, frames) = run(&payload, &flags);
            assert_eq!(status, 0, "{source:?}: {frames:?}");
            assert_eq!(
                frames.len(),
                usize::from(!flags.contains(&"-fix")),
                "{source:?}: {frames:?}"
            );
            if let Some((_, Value::Object(diagnostic))) = frames.first() {
                let pos = source.find("${").unwrap();
                let end = source.len() + 1;
                assert_eq!(
                    diagnostic["range"],
                    json::unmarshal(&format!(r#"{{"pos":{pos},"end":{end}}}"#)).unwrap()
                );
                assert!(!diagnostic.contains_key("fixes"));
            }
        }
    }
}

#[test]
fn type_conversion_gates_suggestions_and_keeps_unicode_labels_and_replacements() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-conversion/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "export {}; declare const 数: number; +数;";
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([(
                        "name",
                        Value::String("no-unnecessary-type-conversion".into()),
                    )])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source.into()))).collect()),
        ),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"]] {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0);
        assert_eq!(frames.len(), 1);
        let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
        let pos = source.rfind('+').unwrap();
        let end = pos + 1;
        assert_eq!(
            diagnostic["range"],
            json::unmarshal(&format!(r#"{{"pos":{pos},"end":{end}}}"#)).unwrap()
        );
        assert!(!diagnostic.contains_key("fixes"));
        let Value::Array(labels) = &diagnostic["labeled_ranges"] else { panic!() };
        let Value::Object(label) = &labels[0] else { panic!() };
        assert_eq!(
            label["label"],
            Value::String("This expression already has type 'number'.".into())
        );
        if flags.contains(&"-fix-suggestions") {
            let Value::Array(suggestions) = &diagnostic["suggestions"] else { panic!() };
            assert_eq!(suggestions.len(), 2);
            for (suggestion, replacement) in suggestions.iter().zip(["数", "数 satisfies number"])
            {
                let Value::Object(suggestion) = suggestion else { panic!() };
                let end = pos + 1 + "数".len();
                assert_eq!(
                    suggestion["fixes"],
                    json::unmarshal(&format!(
                        r#"[{{"text":"{replacement}","range":{{"pos":{pos},"end":{end}}}}}]"#
                    ))
                    .unwrap()
                );
            }
        } else {
            assert!(!diagnostic.contains_key("suggestions"));
        }
    }
}

#[test]
fn default_type_arguments_gate_fixes_and_preserve_constructor_inference() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-type-arguments/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "export {}; type 名<T = string> = T; type 双<A, B = string> = [A, B]; type X = 名<string>; type Y = 双<number, /*値*/ string>; class C<T = string> { constructor(value: T) {} } new C<string>('値');";
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([
                        ("name", Value::String("no-unnecessary-type-arguments".into())),
                        ("options", Value::String("ignored".into())),
                    ])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source.into()))).collect()),
        ),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), 2, "{frames:?}");
        for ((_, diagnostic), (argument, removal)) in frames
            .iter()
            .zip([("名<string>", "<string>"), ("双<number, /*値*/ string>", ", /*値*/ string")])
        {
            let Value::Object(diagnostic) = diagnostic else { panic!() };
            let base = source.find(argument).unwrap();
            let pos = base + argument.rfind("string").unwrap();
            let end = pos + "string".len();
            assert_eq!(
                diagnostic["range"],
                json::unmarshal(&format!(r#"{{"pos":{pos},"end":{end}}}"#)).unwrap()
            );
            assert!(!diagnostic.contains_key("suggestions"));
            if flags.contains(&"-fix") {
                let pos = base + argument.find(removal).unwrap();
                let end = pos + removal.len();
                assert_eq!(
                    diagnostic["fixes"],
                    json::unmarshal(&format!(
                        r#"[{{"text":"","range":{{"pos":{pos},"end":{end}}}}}]"#
                    ))
                    .unwrap()
                );
            } else {
                assert!(!diagnostic.contains_key("fixes"));
            }
        }
    }
}

#[test]
fn type_parameter_suggestions_replace_unicode_signature_and_body_references() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-type-parameters/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "export {}; function 函<型 extends string | number>(值: 型[]): void { const body: 型 = 值[0]; }";
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([(
                        "name",
                        Value::String("no-unnecessary-type-parameters".into()),
                    )])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source.into()))).collect()),
        ),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), 1, "{frames:?}");
        let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
        assert!(!diagnostic.contains_key("fixes"));
        let Value::Object(message) = &diagnostic["message"] else { panic!() };
        assert_eq!(
            message["description"],
            Value::String("Type parameter 型 is used only once in the function signature.".into())
        );
        let Value::Array(labels) = &diagnostic["labeled_ranges"] else { panic!() };
        let Value::Object(label) = &labels[0] else { panic!() };
        let pos = source.find("型[]").unwrap();
        let end = pos + "型".len();
        assert_eq!(
            label["range"],
            json::unmarshal(&format!(r#"{{"pos":{pos},"end":{end}}}"#)).unwrap()
        );
        if flags.contains(&"-fix-suggestions") {
            let Value::Array(suggestions) = &diagnostic["suggestions"] else { panic!() };
            let Value::Object(suggestion) = &suggestions[0] else { panic!() };
            let body_pos = source.find("型 =").unwrap();
            let body_end = body_pos + "型".len();
            let remove_pos = source.find('<').unwrap();
            let remove_end = source.find('>').unwrap() + 1;
            assert_eq!(suggestion["fixes"], json::unmarshal(&format!(r#"[{{"text":"(string | number)","range":{{"pos":{pos},"end":{end}}}}},{{"text":"string | number","range":{{"pos":{body_pos},"end":{body_end}}}}},{{"text":"","range":{{"pos":{remove_pos},"end":{remove_end}}}}}]"#)).unwrap());
        } else {
            assert!(!diagnostic.contains_key("suggestions"));
        }
    }
}

#[test]
fn no_unnecessary_type_assertion_matches_regression_records() {
    let Value::Array(cases) =
        json::unmarshal(include_str!("../fixtures/no_unnecessary_type_assertion/regressions.json"))
            .unwrap()
    else {
        panic!()
    };
    let base = std::env::current_dir().unwrap().join("target/lint-type-assertion-regressions");
    let config = base.join("tsconfig.json").to_string_lossy().into_owned();
    let file = base.join("a.ts").to_string_lossy().into_owned();
    for case in cases {
        let Value::Object(case) = case else { panic!() };
        let name = &case["name"];
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([(
                            "name",
                            Value::String("no-unnecessary-type-assertion".into()),
                        )])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    [
                        (file.clone(), case["source"].clone()),
                        (
                            config.clone(),
                            Value::String(
                                r#"{"compilerOptions":{"strict":true,"target":"esnext","types":[]},"files":["a.ts"]}"#
                                    .into(),
                            ),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                ),
            ),
        ]);
        let Value::Array(expected) = &case["expected"] else { panic!() };
        let modes: [&[&str]; 4] =
            [&[], &["-fix"], &["-fix-suggestions"], &["-fix", "-fix-suggestions"]];
        assert_eq!(expected.len(), modes.len(), "{name:?}");
        for (flags, expected) in modes.into_iter().zip(expected) {
            let Value::Array(expected) = expected else { panic!() };
            let expected: Vec<_> = expected
                .iter()
                .map(|value| {
                    let Value::Object(mut diagnostic) = value.clone() else { panic!() };
                    diagnostic.insert("file_path", Value::String(file.clone()));
                    (protocol::MessageType::Diagnostic as u8, Value::Object(diagnostic))
                })
                .collect();
            let (status, frames) = run(&payload, flags);
            assert_eq!(status, 0, "{flags:?}: {name:?}: {frames:?}");
            assert_eq!(frames, expected, "{flags:?}: {name:?}");
        }
    }
}

#[test]
fn type_assertion_fixes_match_go_comment_removal_and_unicode_and_skip_unassigned_variables() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-type-assertion/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "export {}; declare const 名: string; const 値 = 名 as /*保*/ string; 名!; let 未: string; 未!;";
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([
                        ("name", Value::String("no-unnecessary-type-assertion".into())),
                        (
                            "options",
                            protocol::object([("typesToIgnore", Value::Array(vec![Value::Null]))]),
                        ),
                    ])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source.into()))).collect()),
        ),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), 2, "{frames:?}");
        let Value::Object(assertion) = &frames[0].1 else { panic!() };
        let Value::Object(nonnull) = &frames[1].1 else { panic!() };
        for diagnostic in [assertion, nonnull] {
            assert!(!diagnostic.contains_key("suggestions"));
            assert!(!diagnostic.contains_key("labeled_ranges"));
        }
        if flags.contains(&"-fix") {
            let keyword_pos = source.find(" as").unwrap();
            let type_pos = source.find("/*保*/ string").unwrap() + "/*保*/ ".len();
            let type_end = type_pos + "string".len();
            assert_eq!(
                assertion["fixes"],
                json::unmarshal(&format!(
                    r#"[{{"text":"","range":{{"pos":{keyword_pos},"end":{type_end}}}}}]"#
                ))
                .unwrap()
            );
            let pos = source.find('!').unwrap();
            let end = pos + 1;
            assert_eq!(
                nonnull["fixes"],
                json::unmarshal(&format!(r#"[{{"text":"","range":{{"pos":{pos},"end":{end}}}}}]"#))
                    .unwrap()
            );
        } else {
            assert!(!assertion.contains_key("fixes"));
            assert!(!nonnull.contains_key("fixes"));
        }
    }
}

#[test]
fn semantic_reporting_reuses_the_lint_checker_in_serial_and_parallel_runs() {
    let base = std::env::current_dir().unwrap().join("target/lint-assertion-semantic");
    let files: Vec<_> = (0..2)
        .map(|index| base.join(format!("{index}.ts")).to_string_lossy().into_owned())
        .collect();
    let source = "export {}; declare function factory<T = unknown>(): T; declare function takeString(value: string): void; const a = factory() as string; takeString(a); const b = factory<>() as string; const c = (0, factory<>()) as string; declare const n: number; n as number; const wrong: string = 1;";
    let mut overrides: JsonMap =
        files.iter().map(|file| (file.clone(), Value::String(source.into()))).collect();
    overrides.insert(base.join("tsconfig.json").to_string_lossy().into_owned(), Value::String(r#"{"compilerOptions":{"strict":true,"noLib":true,"types":[]},"files":["0.ts","1.ts"]}"#.into()));
    for semantic in [false, true] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            ("report_semantic", Value::Bool(semantic)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    (
                        "file_paths",
                        Value::Array(files.iter().cloned().map(Value::String).collect()),
                    ),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([(
                            "name",
                            Value::String("no-unnecessary-type-assertion".into()),
                        )])]),
                    ),
                ])]),
            ),
            ("source_overrides", Value::Object(overrides.clone())),
        ]);
        let input = json::marshal(&payload).unwrap();
        for threads in ["1", "2"] {
            for flags in
                [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
            {
                let (status, frames) =
                    run_raw_with_env(&input, &flags, &[("RAYON_NUM_THREADS", threads)]);
                assert_eq!(status, 0, "{frames:?}");
                for file in &files {
                    let diagnostics: Vec<_> = frames
                        .iter()
                        .filter_map(|(_, value)| match value {
                            Value::Object(diagnostic)
                                if diagnostic.get("file_path")
                                    == Some(&Value::String(file.clone())) =>
                            {
                                Some(diagnostic)
                            }
                            _ => None,
                        })
                        .collect();
                    let lint: Vec<_> = diagnostics
                        .iter()
                        .filter(|diagnostic| diagnostic.contains_key("rule"))
                        .collect();
                    let expressions = [
                        ("factory() as string", "contextuallyInferredTypeArguments"),
                        ("factory<>() as string", "contextuallyInferredTypeArguments"),
                        ("(0, factory<>()) as string", "contextuallyInferredTypeArguments"),
                        ("n as number", "unnecessaryAssertion"),
                    ];
                    assert_eq!(
                        lint.len(),
                        expressions.len(),
                        "{semantic} {threads} {flags:?}: {frames:?}"
                    );
                    for (diagnostic, (expression, message_id)) in lint.iter().zip(expressions) {
                        let start = source.find(expression).unwrap();
                        let end = start + expression.len();
                        assert_eq!(
                            diagnostic["range"],
                            json::unmarshal(&format!(r#"{{"pos":{start},"end":{end}}}"#)).unwrap()
                        );
                        let Value::Object(message) = &diagnostic["message"] else { panic!() };
                        assert_eq!(message["id"], Value::String(message_id.into()));
                        if flags.contains(&"-fix") && message_id == "unnecessaryAssertion" {
                            let start = start + expression.find(" as ").unwrap();
                            assert_eq!(
                                diagnostic["fixes"],
                                json::unmarshal(&format!(
                                    r#"[{{"text":"","range":{{"pos":{start},"end":{end}}}}}]"#
                                ))
                                .unwrap()
                            );
                        } else {
                            assert!(!diagnostic.contains_key("fixes"));
                        }
                        assert!(!diagnostic.contains_key("suggestions"));
                    }
                    let compiler: Vec<_> = diagnostics
                        .iter()
                        .filter(|diagnostic| !diagnostic.contains_key("rule"))
                        .collect();
                    let expected_ids: &[&str] =
                        if semantic { &["TS1099", "TS2695", "TS1099", "TS2322"] } else { &[] };
                    assert_eq!(compiler.len(), expected_ids.len(), "{frames:?}");
                    for (diagnostic, &id) in compiler.iter().zip(expected_ids) {
                        let Value::Object(message) = &diagnostic["message"] else { panic!() };
                        assert_eq!(message["id"], Value::String(id.into()));
                    }
                }
            }
        }
    }
}

#[test]
fn default_assignments_keep_unicode_ranges_and_separate_fixes_from_suggestions() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-default-assignment/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "export {}; const obj = { 名: 1 }; const { 名 = 2 } = obj; function f(値: string | undefined = undefined) {}";
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([
                        ("name", Value::String("no-useless-default-assignment".into())),
                        ("options", Value::String("ignored".into())),
                    ])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source.into()))).collect()),
        ),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), 2, "{frames:?}");
        let Value::Object(property) = &frames[0].1 else { panic!() };
        let Value::Object(parameter) = &frames[1].1 else { panic!() };
        let pos = source.find("名 = 2").unwrap() + "名 = ".len();
        let end = pos + 1;
        assert_eq!(
            property["range"],
            json::unmarshal(&format!(r#"{{"pos":{pos},"end":{end}}}"#)).unwrap()
        );
        assert!(!property.contains_key("fixes"));
        assert!(!parameter.contains_key("fixes"));
        if flags.contains(&"-fix-suggestions") {
            let Value::Array(suggestions) = &property["suggestions"] else { panic!() };
            let Value::Object(suggestion) = &suggestions[0] else { panic!() };
            let pos = source.find("名 = 2").unwrap() + "名".len();
            assert_eq!(
                suggestion["fixes"],
                json::unmarshal(&format!(r#"[{{"text":"","range":{{"pos":{pos},"end":{end}}}}}]"#))
                    .unwrap()
            );
        } else {
            assert!(!property.contains_key("suggestions"));
        }
        if flags.contains(&"-fix-suggestions") {
            let pos = source.find(" = undefined").unwrap();
            let end = pos + " = undefined".len();
            let name_end = source.find("値:").unwrap() + "値".len();
            assert_eq!(parameter["suggestions"], json::unmarshal(&format!(r#"[{{"message":{{"id":"useOptionalSyntax","description":"Use the `?` optional syntax instead."}},"fixes":[{{"text":"","range":{{"pos":{pos},"end":{end}}}}},{{"text":"?","range":{{"pos":{name_end},"end":{name_end}}}}}]}}]"#)).unwrap());
        } else {
            assert!(!parameter.contains_key("suggestions"));
        }
    }
}

#[test]
fn unsafe_arguments_keep_unicode_ranges_and_consume_variadic_tuple_and_template_parameters() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-unsafe-argument/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "export {}; declare const 値: any; declare const 組: [any, ...string[]]; declare function f(x: number, ...rest: string[]): void; f(値); f(...組, 値); declare function tag(s: TemplateStringsArray, x: number): void; tag`${値}`; declare function safe(x: unknown): void; safe(値);";
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([
                        ("name", Value::String("no-unsafe-argument".into())),
                        ("options", Value::String("ignored".into())),
                    ])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source.into()))).collect()),
        ),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), 4, "{frames:?}");
        for ((_, value), (needle, offset, width, id)) in frames.iter().zip([
            ("f(値)", 2, "値".len(), "unsafeArgument"),
            ("...組", 0, "...組".len(), "unsafeTupleSpread"),
            (", 値)", 2, "値".len(), "unsafeArgument"),
            ("${値}", 2, "値".len(), "unsafeArgument"),
        ]) {
            let Value::Object(diagnostic) = value else { panic!() };
            let pos = source.find(needle).unwrap() + offset;
            let end = pos + width;
            assert_eq!(
                diagnostic["range"],
                json::unmarshal(&format!(r#"{{"pos":{pos},"end":{end}}}"#)).unwrap()
            );
            let Value::Object(message) = &diagnostic["message"] else { panic!() };
            assert_eq!(message["id"], Value::String(id.into()));
            assert!(!diagnostic.contains_key("fixes"));
            assert!(!diagnostic.contains_key("suggestions"));
        }
        let Value::Object(last_tuple_argument) = &frames[2].1 else { panic!() };
        let Value::Object(message) = &last_tuple_argument["message"] else { panic!() };
        assert_eq!(
            message["description"],
            Value::String(
                "Unsafe argument of type any assigned to a parameter of type string.".into()
            )
        );
    }
}

#[test]
fn unsafe_assignments_keep_unicode_nested_pattern_and_generic_ranges_without_fixes() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-unsafe-assignment/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "export {}; declare const obj: { 名: any }; const { 名: 値 } = obj; declare const gen: Set<any>; const 安: Set<number> = gen; declare const 危: any; const 未知: unknown = 危;";
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([
                        ("name", Value::String("no-unsafe-assignment".into())),
                        ("options", Value::String("ignored".into())),
                    ])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source.into()))).collect()),
        ),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), 2, "{frames:?}");
        for ((_, value), (needle, id, description)) in frames.iter().zip([
            (
                "値",
                "unsafeArrayPatternFromTuple",
                "Unsafe array destructuring of a tuple element with an any value.",
            ),
            (
                "安: Set<number> = gen",
                "unsafeAssignment",
                "Unsafe assignment between incompatible types.",
            ),
        ]) {
            let Value::Object(diagnostic) = value else { panic!() };
            let pos = source.find(needle).unwrap();
            let end = pos + needle.len();
            assert_eq!(
                diagnostic["range"],
                json::unmarshal(&format!(r#"{{"pos":{pos},"end":{end}}}"#)).unwrap()
            );
            let Value::Object(message) = &diagnostic["message"] else { panic!() };
            assert_eq!(message["id"], Value::String(id.into()));
            assert_eq!(message["description"], Value::String(description.into()));
            assert!(!diagnostic.contains_key("fixes"));
            assert!(!diagnostic.contains_key("suggestions"));
        }
    }
}

#[test]
fn unsafe_assignment_checks_object_literal_properties_after_assignment_valued_property() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-unsafe-assignment/object-literal-assignments.ts")
        .to_string_lossy()
        .into_owned();
    let payload = |source: &str| {
        protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([(
                            "name",
                            Value::String("no-unsafe-assignment".into()),
                        )])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String(source.into()))).collect(),
                ),
            ),
        ])
    };
    for (source, expected) in [
        (
            "declare const value: any;\nlet n: number;\nexport const before = { a: value, b: (n = 1) };\nexport const after = { b: (n = 1), a: value };",
            vec![(65, 73), (124, 132)],
        ),
        (
            "declare const value: any;\nlet n: any;\nexport const obj = { b: (n = value), a: value };",
            vec![(59, 73), (75, 83), (63, 72)],
        ),
    ] {
        let (status, frames) = run(&payload(source), &[]);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), expected.len(), "{source}: {frames:?}");
        for ((_, value), (pos, end)) in frames.iter().zip(expected) {
            let Value::Object(diagnostic) = value else { panic!() };
            assert_eq!(
                diagnostic["range"],
                json::unmarshal(&format!(r#"{{"pos":{pos},"end":{end}}}"#)).unwrap()
            );
            let Value::Object(message) = &diagnostic["message"] else { panic!() };
            assert_eq!(message["id"], Value::String("anyAssignment".into()));
            assert_eq!(
                message["description"],
                Value::String("Unsafe assignment of an any value.".into())
            );
            assert_eq!(diagnostic["rule"], Value::String("no-unsafe-assignment".into()));
        }
    }
}

#[test]
fn unsafe_calls_keep_unicode_call_new_and_template_ranges_without_fixes() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-unsafe-call/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "export {}; declare const 呼: any; 呼(); new 呼(); 呼`字`; declare const 函: Function; 函();";
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([
                        ("name", Value::String("no-unsafe-call".into())),
                        ("options", Value::String("ignored".into())),
                    ])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source.into()))).collect()),
        ),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), 4, "{frames:?}");
        for ((_, value), (needle, width, id, description)) in frames.iter().zip([
            ("呼()", "呼".len(), "unsafeCall", "Unsafe call of a(n) `any` typed value."),
            (
                "new 呼()",
                "new 呼()".len(),
                "unsafeNew",
                "Unsafe construction of a(n) `any` typed value.",
            ),
            (
                "呼`",
                "呼".len(),
                "unsafeTemplateTag",
                "Unsafe use of a(n) `any` typed template tag.",
            ),
            ("函()", "函".len(), "unsafeCall", "Unsafe call of a(n) `Function` typed value."),
        ]) {
            let Value::Object(diagnostic) = value else { panic!() };
            let pos = source.find(needle).unwrap();
            let end = pos + width;
            assert_eq!(
                diagnostic["range"],
                json::unmarshal(&format!(r#"{{"pos":{pos},"end":{end}}}"#)).unwrap()
            );
            let Value::Object(message) = &diagnostic["message"] else { panic!() };
            assert_eq!(message["id"], Value::String(id.into()));
            assert_eq!(message["description"], Value::String(description.into()));
            assert!(!diagnostic.contains_key("fixes"));
            assert!(!diagnostic.contains_key("suggestions"));
        }
    }
}

#[test]
fn enum_comparisons_keep_unicode_labels_and_gate_quoted_member_suggestions() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-enum-comparison/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "export {}; enum 枚 { '空 白' = '値' } declare const 値: 枚; 値 === '値'; switch (値) { case '値': break; }";
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([
                        ("name", Value::String("no-unsafe-enum-comparison".into())),
                        ("options", Value::String("ignored".into())),
                    ])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source.into()))).collect()),
        ),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), 2, "{frames:?}");
        let Value::Object(comparison) = &frames[0].1 else { panic!() };
        let Value::Object(case) = &frames[1].1 else { panic!() };
        assert!(!comparison.contains_key("fixes"));
        assert!(!case.contains_key("fixes"));
        assert!(!case.contains_key("suggestions"));
        let pos = source.find("値 ===").unwrap();
        let end = pos + "値 === '値'".len();
        assert_eq!(
            comparison["range"],
            json::unmarshal(&format!(r#"{{"pos":{pos},"end":{end}}}"#)).unwrap()
        );
        let Value::Array(labels) = &comparison["labeled_ranges"] else { panic!() };
        assert_eq!(labels.len(), 2);
        let Value::Object(label) = &labels[0] else { panic!() };
        let left_end = pos + "値".len();
        assert_eq!(
            label["range"],
            json::unmarshal(&format!(r#"{{"pos":{pos},"end":{left_end}}}"#)).unwrap()
        );
        if flags.contains(&"-fix-suggestions") {
            let Value::Array(suggestions) = &comparison["suggestions"] else { panic!() };
            assert_eq!(suggestions.len(), 1);
            let Value::Object(suggestion) = &suggestions[0] else { panic!() };
            let pos = pos + "値 === ".len();
            assert_eq!(
                suggestion["fixes"],
                json::unmarshal(&format!(
                    r#"[{{"text":"枚['空 白']","range":{{"pos":{pos},"end":{end}}}}}]"#
                ))
                .unwrap()
            );
        } else {
            assert!(!comparison.contains_key("suggestions"));
        }
    }
}

#[test]
fn unsafe_member_access_keeps_chain_state_and_optional_options_per_file() {
    let root = std::env::current_dir().unwrap().join("target/lint-member-access");
    let source = "export {}; declare const 对: any; declare const 键: any; 对.名.次; 对[键].末; 对?.[键]; 对?.名.尾;";
    let files: Vec<_> = ["denied.ts", "allowed.ts"]
        .iter()
        .map(|name| root.join(name).to_string_lossy().into_owned())
        .collect();
    let configs = files
        .iter()
        .enumerate()
        .map(|(index, file)| {
            protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([
                        ("name", Value::String("no-unsafe-member-access".into())),
                        (
                            "options",
                            protocol::object([("allowOptionalChaining", Value::Bool(index == 1))]),
                        ),
                    ])]),
                ),
            ])
        })
        .collect();
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(configs)),
        (
            "source_overrides",
            Value::Object(
                files.iter().map(|file| (file.clone(), Value::String(source.into()))).collect(),
            ),
        ),
    ]);
    let first = source.find("名.次").unwrap();
    let computed = source.find("键].末").unwrap();
    let optional_computed = source.find("键];").unwrap();
    let optional_name = source.find("名.尾").unwrap();
    let tail = source.find("尾;").unwrap();
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), 10, "{frames:?}");
        for (file, expected) in [
            (
                &files[0],
                vec![
                    (first, "unsafeMemberExpression"),
                    (computed, "unsafeMemberExpression"),
                    (computed, "unsafeComputedMemberAccess"),
                    (optional_computed, "unsafeMemberExpression"),
                    (optional_computed, "unsafeComputedMemberAccess"),
                    (optional_name, "unsafeMemberExpression"),
                ],
            ),
            (
                &files[1],
                vec![
                    (first, "unsafeMemberExpression"),
                    (computed, "unsafeMemberExpression"),
                    (computed, "unsafeComputedMemberAccess"),
                    (tail, "unsafeMemberExpression"),
                ],
            ),
        ] {
            let diagnostics: Vec<_> = frames
                .iter()
                .filter_map(|(_, frame)| {
                    let Value::Object(diagnostic) = frame else { panic!() };
                    (diagnostic["file_path"] == Value::String(file.clone())).then_some(diagnostic)
                })
                .collect();
            assert_eq!(diagnostics.len(), expected.len());
            for (diagnostic, (pos, id)) in diagnostics.into_iter().zip(expected) {
                let end = pos + 3;
                assert_eq!(
                    diagnostic["range"],
                    json::unmarshal(&format!(r#"{{"pos":{pos},"end":{end}}}"#)).unwrap()
                );
                let Value::Object(message) = &diagnostic["message"] else { panic!() };
                assert_eq!(message["id"], Value::String(id.into()));
                assert!(!diagnostic.contains_key("fixes"));
                assert!(!diagnostic.contains_key("suggestions"));
            }
        }
    }
}

#[test]
fn unsafe_returns_keep_contextual_unknown_generic_and_unicode_ranges_without_fixes() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-unsafe-return/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "export {}; const 安全: () => unknown = () => (null as any); const 危険 = () => (null as any); function 配列(){return [] as any[];} async function 非同期(){return Promise.resolve(null as any);} const 集合: () => Set<string> = () => new Set<any>();";
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([
                        ("name", Value::String("no-unsafe-return".into())),
                        ("options", Value::String("ignored".into())),
                    ])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source.into()))).collect()),
        ),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), 4, "{frames:?}");
        for ((_, value), (needle, id, description)) in frames.iter().zip([
            ("(null as any); function", "unsafeReturn", "Unsafe return of a value of type `any`."),
            ("return [] as any[];", "unsafeReturn", "Unsafe return of a value of type `any[]`."),
            (
                "return Promise.resolve(null as any);",
                "unsafeReturn",
                "Unsafe return of a value of type `Promise<any>`.",
            ),
            (
                "new Set<any>()",
                "unsafeReturnAssignment",
                "Unsafe return of type `Set<any>` from function with return type `Set<string>`.",
            ),
        ]) {
            let Value::Object(diagnostic) = value else { panic!() };
            let pos = source.find(needle).unwrap();
            let end = pos
                + if needle.starts_with("(null") { "(null as any)".len() } else { needle.len() };
            assert_eq!(
                diagnostic["range"],
                json::unmarshal(&format!(r#"{{"pos":{pos},"end":{end}}}"#)).unwrap()
            );
            let Value::Object(message) = &diagnostic["message"] else { panic!() };
            assert_eq!(message["id"], Value::String(id.into()));
            assert_eq!(message["description"], Value::String(description.into()));
            assert!(!diagnostic.contains_key("fixes"));
            assert!(!diagnostic.contains_key("suggestions"));
        }
    }
}

#[test]
fn unsafe_type_assertions_keep_unicode_narrowing_and_generic_ranges_without_fixes() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-unsafe-type-assertion/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "export {}; declare const 値: unknown; 値 as any; declare const 数: number | string; 数 as number; function 関数<型>(入: unknown) { return 入 as 型; }";
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([
                        ("name", Value::String("no-unsafe-type-assertion".into())),
                        ("options", Value::String("ignored".into())),
                    ])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source.into()))).collect()),
        ),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), 3, "{frames:?}");
        for ((_, value), (needle, id, description)) in frames.iter().zip([
            ("値 as any", "unsafeToAnyTypeAssertion", "Unsafe assertion to `any` detected."),
            ("数 as number", "unsafeTypeAssertion", "Unsafe type assertion: type 'number' is more narrow than the original type."),
            ("入 as 型", "unsafeToUnconstrainedTypeAssertion", "Unsafe type assertion: '型' could be instantiated with an arbitrary type which could be unrelated to the original type."),
        ]) {
            let Value::Object(diagnostic) = value else { panic!() };
            let pos = source.find(needle).unwrap();
            let end = pos + needle.len();
            assert_eq!(diagnostic["range"], json::unmarshal(&format!(r#"{{"pos":{pos},"end":{end}}}"#)).unwrap());
            let Value::Object(message) = &diagnostic["message"] else { panic!() };
            assert_eq!(message["id"], Value::String(id.into()));
            assert_eq!(message["description"], Value::String(description.into()));
            assert!(!diagnostic.contains_key("fixes"));
            assert!(!diagnostic.contains_key("suggestions"));
        }
    }
}

#[test]
fn unsafe_unary_minus_keeps_unicode_union_and_constraint_ranges_without_fixes() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-unsafe-unary-minus/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let source = "export {}; declare const 数: number | string; declare const 真: boolean; declare const 任: any; -数; -真; -任; +真; function 否<型 extends string>(値: 型) { return -値; }";
    for options in [
        Value::Null,
        Value::Bool(false),
        Value::Integer(42),
        Value::String("ignored".into()),
        Value::Array(vec![Value::Null]),
        protocol::object([("ignored", Value::Bool(true))]),
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("no-unsafe-unary-minus".into())),
                            ("options", options),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String(source.into()))).collect(),
                ),
            ),
        ]);
        for flags in
            [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
        {
            let (status, frames) = run(&payload, &flags);
            assert_eq!(status, 0, "{frames:?}");
            assert_eq!(frames.len(), 3, "{frames:?}");
            for ((kind, value), (needle, ty)) in
                frames.iter().zip([("-数", "string"), ("-真", "false"), ("-値", "string")])
            {
                let pos = source.find(needle).unwrap();
                let end = pos + needle.len();
                assert_eq!(*kind, protocol::MessageType::Diagnostic as u8);
                let expected = protocol::Diagnostic {
                        range: Some(protocol::Range {
                            pos: pos.try_into().unwrap(),
                            end: end.try_into().unwrap(),
                        }),
                        message: protocol::RuleMessage {
                            id: "unaryMinus".into(),
                            description: format!(
                                "Argument of unary negation should be assignable to number | bigint but is {ty} instead."
                            ),
                            ..Default::default()
                        },
                        file_path: Some(file.clone()),
                        rule: Some("no-unsafe-unary-minus".into()),
                        ..Default::default()
                    }
                    .to_json();
                assert_eq!(*value, json::unmarshal(&json::marshal(&expected).unwrap()).unwrap(),);
            }
        }
    }
}

#[test]
fn non_nullable_assertions_keep_utf8_precedence_constraints_and_suggestion_flags() {
    let base = std::env::current_dir().unwrap().join("target/lint-non-nullable-type-assertion");
    let file = base.join("virtual.ts").to_string_lossy().into_owned();
    let source = "export {};\n\
declare const 値: string | null;\n\
値 /* 保持 */ as string;\n\
<string>値;\n\
declare function nullable(): Promise<string | null>;\n\
async function f() { return <string> /* 保持 */ await nullable(); }\n\
function constrained<T extends string>(items: ArrayLike<T>) { return items[0] as T; }\n\
function unconstrained<T>(items: ArrayLike<T>) { return items[0] as T; }\n\
function nullableConstraint<T extends string | null>(items: ArrayLike<T>) { return items[0] as T; }\n\
function unknownConstraint<T extends unknown>(items: ArrayLike<T>) { return items[0] as T; }\n\
function anyConstraint<T extends any>(items: ArrayLike<T>) { return items[0] as T; }\n\
declare const union: string | number | undefined;\n\
union as string | number;\n\
union as string;\n\
declare const alias: {value: string} | null;\n\
alias as {value: string};\n\
declare const loose: any;\n\
loose as string;\n\
値 as unknown;\n\
[] as const;\n";
    for options in [Value::Null, Value::String("ignored".into())] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("non-nullable-type-assertion-style".into())),
                            ("options", options),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    [
                        (file.clone(), Value::String(source.into())),
                        (
                            base.join("tsconfig.json").to_string_lossy().into_owned(),
                            Value::String(r#"{"compilerOptions":{"strict":true,"noUncheckedIndexedAccess":true,"target":"esnext"},"files":["virtual.ts"]}"#.into()),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                ),
            ),
        ]);
        for flags in
            [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
        {
            let (status, frames) = run(&payload, &flags);
            assert_eq!(status, 0, "{frames:?}");
            let expected: Vec<_> = [
                ("", "値 /* 保持 */ as string", "値", false),
                ("", "<string>値", "値", false),
                ("", "<string> /* 保持 */ await nullable()", "await nullable()", true),
                ("function constrained", "items[0] as T", "items[0]", false),
                ("function unknownConstraint", "items[0] as T", "items[0]", false),
                ("function anyConstraint", "items[0] as T", "items[0]", false),
                ("", "union as string | number", "union", false),
            ]
            .into_iter()
            .map(|(scope, needle, expression, parenthesize)| {
                let scope_pos = source.find(scope).unwrap();
                let pos = scope_pos + source[scope_pos..].find(needle).unwrap();
                let end = pos + needle.len();
                let expression_pos = pos + needle.rfind(expression).unwrap();
                let expression_end = expression_pos + expression.len();
                let message = protocol::RuleMessage {
                    id: "preferNonNullAssertion".into(),
                    description: "Use a ! assertion to more succinctly remove null and undefined from the type.".into(),
                    ..Default::default()
                };
                let mut fixes = vec![protocol::Fix {
                    range: protocol::Range { pos: expression_end as u32, end: end as u32 },
                    text: String::new(),
                }];
                if parenthesize {
                    fixes.push(protocol::Fix {
                        range: protocol::Range { pos: expression_pos as u32, end: expression_pos as u32 },
                        text: "(".into(),
                    });
                }
                fixes.push(protocol::Fix {
                    range: protocol::Range { pos: expression_end as u32, end: expression_end as u32 },
                    text: if parenthesize { ")!" } else { "!" }.into(),
                });
                let suggestions = if flags.contains(&"-fix-suggestions") {
                    vec![protocol::Suggestion { message: message.clone(), fixes }]
                } else {
                    Vec::new()
                };
                let diagnostic = protocol::Diagnostic {
                    rule: Some("non-nullable-type-assertion-style".into()),
                    file_path: Some(file.clone()),
                    range: Some(protocol::Range { pos: pos as u32, end: end as u32 }),
                    message,
                    suggestions,
                    ..Default::default()
                }.to_json();
                (1, json::unmarshal(&json::marshal(&diagnostic).unwrap()).unwrap())
            })
            .collect();
            assert_eq!(frames, expected);
        }
    }
}

#[test]
fn only_throw_error_package_mismatch_resolves_virtual_dependency() {
    let root =
        std::env::temp_dir().join(format!("tsrs-lint-only-throw-package-{}", std::process::id()));
    let package = root.join("node_modules/errors-like");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(
        root.join("tsconfig.json"),
        r#"{"compilerOptions":{"strict":true,"target":"ESNext","module":"NodeNext","moduleResolution":"NodeNext","types":[]},"files":["main.ts"]}"#,
    )
    .unwrap();
    let file = root.join("main.ts").to_string_lossy().into_owned();
    std::fs::write(&file, "").unwrap();
    let source = "import { createError } from 'errors-like'; throw createError();";
    for allowed_package in ["errors", "errors-like"] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            ("report_semantic", Value::Bool(true)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("only-throw-error".into())),
                            (
                                "options",
                                protocol::object([
                                    ("allowThrowingAny", Value::Bool(false)),
                                    ("allowThrowingUnknown", Value::Bool(false)),
                                    (
                                        "allow",
                                        Value::Array(vec![protocol::object([
                                            ("from", Value::String("package".into())),
                                            ("name", Value::String("ErrorLike".into())),
                                            ("package", Value::String(allowed_package.into())),
                                        ])]),
                                    ),
                                ]),
                            ),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    [
                        (file.clone(), Value::String(source.into())),
                        (
                            package.join("package.json").to_string_lossy().into_owned(),
                            Value::String(r#"{"name":"errors-like","version":"1.0.0","types":"index.d.ts"}"#.into()),
                        ),
                        (
                            package.join("index.d.ts").to_string_lossy().into_owned(),
                            Value::String("export interface ErrorLike { message: string; } export function createError(): ErrorLike;".into()),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                ),
            ),
        ]);
        for flags in
            [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
        {
            let (status, frames) = run(&payload, &flags);
            assert_eq!(status, 0, "{frames:?}");
            assert_eq!(frames.len(), usize::from(allowed_package == "errors"), "{frames:?}");
            if let Some((_, Value::Object(diagnostic))) = frames.first() {
                assert_eq!(diagnostic["rule"], Value::String("only-throw-error".into()));
                let Value::Object(message) = &diagnostic["message"] else { panic!() };
                assert_eq!(message["id"], Value::String("object".into()));
                let pos = source.find("createError()").unwrap();
                let end = pos + "createError()".len();
                assert_eq!(
                    diagnostic["range"],
                    json::unmarshal(&format!(r#"{{"pos":{pos},"end":{end}}}"#)).unwrap()
                );
            }
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn prefer_find_preserves_utf8_comments_and_independent_suggestion_flags() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-prefer-find/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let prefix = "export {}; const 名 = 'filter'; const 零 = -0n; declare const 数组: number[]; ";
    let expression =
        "(true ? 数组[名](x => x) : (0, 数组.filter(x => x))) /* 汉 [ . */\u{2003}[零]";
    let source = format!("{prefix}{expression};");
    let expected = format!(
        "{prefix}(true ? 数组[\"find\"](x => x) : (0, 数组.find(x => x))) /* 汉 [ . */\u{2003};"
    );
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([
                        ("name", Value::String("prefer-find".into())),
                        ("options", Value::Bool(true)),
                    ])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source.clone()))).collect()),
        ),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), 1, "{frames:?}");
        assert_eq!(frames[0].0, 1);
        let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
        assert_eq!(
            diagnostic["message"],
            protocol::object([
                ("id", Value::String("preferFind".into())),
                (
                    "description",
                    Value::String("Prefer .find(...) instead of .filter(...)[0].".into())
                ),
            ])
        );
        assert_eq!(
            diagnostic["range"],
            protocol::object([
                ("pos", Value::Number(prefix.len() as f64)),
                ("end", Value::Number((prefix.len() + expression.len()) as f64)),
            ])
        );
        assert!(!diagnostic.contains_key("fixes"));
        assert!(!diagnostic.contains_key("labeled_ranges"));
        if flags.contains(&"-fix-suggestions") {
            let Value::Array(suggestions) = &diagnostic["suggestions"] else { panic!() };
            assert_eq!(suggestions.len(), 1);
            let Value::Object(suggestion) = &suggestions[0] else { panic!() };
            assert_eq!(
                suggestion["message"],
                protocol::object([
                    ("id", Value::String("preferFindSuggestion".into())),
                    (
                        "description",
                        Value::String("Use .find(...) instead of .filter(...)[0].".into())
                    ),
                ])
            );
            let Value::Array(fixes) = &suggestion["fixes"] else { panic!() };
            assert_eq!(fixes.len(), 3);
            let mut result = source.clone();
            for fix in fixes.iter().rev() {
                let Value::Object(fix) = fix else { panic!() };
                let Value::Object(range) = &fix["range"] else { panic!() };
                let Value::Number(pos) = range["pos"] else { panic!() };
                let Value::Number(end) = range["end"] else { panic!() };
                let Value::String(text) = &fix["text"] else { panic!() };
                result.replace_range(pos as usize..end as usize, text);
            }
            assert_eq!(result, expected);
        } else {
            assert!(!diagnostic.contains_key("suggestions"));
        }
    }
}

#[test]
fn prefer_find_static_coercions_and_const_resolution_stay_per_file() {
    let root = std::env::current_dir().unwrap().join("target/lint-prefer-find-static");
    let scenarios = [
        ("const zero = +false; const alias = zero; [1].filter(Boolean).at(alias);", 1),
        ("const zero = 2; const alias = zero; [1].filter(Boolean).at(alias);", 0),
        ("const first = second; const second = first; [1].filter(Boolean).at(first);", 0),
        ("let zero = 0; [1].filter(Boolean)[zero];", 0),
        (
            "[1].filter(Boolean).at('1e309'); [1].filter(Boolean).at('1e-999'); [1].filter(Boolean).at('0_0'); [1].filter(Boolean).at('-0x0');",
            4,
        ),
        (
            "[1].filter(Boolean).at('1_0'); [1].filter(Boolean).at(0n); [1].filter(Boolean).at(Symbol.for('0')); [1].filter(Boolean).at(Infinity);",
            0,
        ),
        (
            "[1].filter(Boolean).at('0x-1'); [1].filter(Boolean).at('0x+1'); [1].filter(Boolean).at('0b-1'); [1].filter(Boolean).at('0o+1');",
            0,
        ),
        (
            "[1].filter(Boolean).at('+0x+1'); [1].filter(Boolean).at('-0x-1'); [1].filter(Boolean).at('0x-0'); [1].filter(Boolean).at('0x+0');",
            4,
        ),
        (
            "[1].filter(Boolean).at(null); [1].filter(Boolean).at(undefined); [1].filter(Boolean).at(false); [1].filter(Boolean).at(+null);",
            4,
        ),
        (
            "[1].filter(Boolean)[false]; [1].filter(Boolean)[null]; [1].filter(Boolean)[undefined]; [1].filter(Boolean)[NaN]; [1].filter(Boolean)['00'];",
            0,
        ),
        (
            "[1].filter(Boolean)[-0x0n]; [1].filter(Boolean)[0o0n]; [1].filter(Boolean)[0b0n]; [1].filter(Boolean)[0n as bigint];",
            4,
        ),
        (
            "[1].filter(Boolean)[+0n]; [1].filter(Boolean)[0 satisfies number]; [1].filter(Boolean).at(void 0);",
            0,
        ),
        ("declare const values: number[] & {tag: true}; values.filter(Boolean)[0];", 0),
        ("declare const values: number[] | readonly number[]; values.filter(Boolean)[0];", 1),
    ];
    let paths: Vec<_> = (0..scenarios.len())
        .map(|index| root.join(format!("case-{index}.ts")).to_string_lossy().into_owned())
        .collect();
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(
                paths
                    .iter()
                    .enumerate()
                    .map(|(index, path)| {
                        protocol::object([
                            ("file_paths", Value::Array(vec![Value::String(path.clone())])),
                            (
                                "rules",
                                Value::Array(vec![protocol::object([
                                    ("name", Value::String("prefer-find".into())),
                                    (
                                        "options",
                                        if index % 2 == 0 {
                                            Value::String("ignored".into())
                                        } else {
                                            Value::Array(vec![Value::Integer(1)])
                                        },
                                    ),
                                ])]),
                            ),
                        ])
                    })
                    .collect(),
            ),
        ),
        (
            "source_overrides",
            Value::Object(
                paths
                    .iter()
                    .zip(scenarios)
                    .map(|(path, (source, _))| {
                        (path.clone(), Value::String(format!("export {{}}; {source}")))
                    })
                    .collect(),
            ),
        ),
    ]);
    let (status, frames) = run(&payload, &["-fix", "-fix-suggestions"]);
    assert_eq!(status, 0, "{frames:?}");
    for (path, (source, expected)) in paths.iter().zip(scenarios) {
        let count = frames
            .iter()
            .filter(|(_, frame)| {
                let Value::Object(diagnostic) = frame else { panic!() };
                diagnostic["file_path"] == Value::String(path.clone())
            })
            .count();
        assert_eq!(count, expected, "{source}: {frames:?}");
    }
}

#[test]
fn prefer_includes_preserves_pinned_edges_utf8_options_and_fix_flags() {
    let base = std::env::current_dir().unwrap().join("target/lint-prefer-includes");
    let first = base.join("first.ts").to_string_lossy().into_owned();
    let second = base.join("second.ts").to_string_lossy().into_owned();
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![
                protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(first.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("prefer-includes".into())),
                            ("options", Value::Array(vec![Value::Integer(42)])),
                        ])]),
                    ),
                ]),
                protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(second.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("prefer-includes".into())),
                            ("options", Value::String("invalid".into())),
                        ])]),
                    ),
                ]),
            ]),
        ),
        (
            "source_overrides",
            Value::Object(
                [
                    (
                        first,
                        Value::String(include_str!("../fixtures/prefer_includes/first.ts").into()),
                    ),
                    (
                        second,
                        Value::String(include_str!("../fixtures/prefer_includes/second.ts").into()),
                    ),
                    (
                        base.join("tsconfig.json").to_string_lossy().into_owned(),
                        Value::String(
                            r#"{"compilerOptions":{"target":"esnext","strict":true},"files":["first.ts","second.ts"]}"#.into(),
                        ),
                    ),
                ]
                .into_iter()
                .collect(),
            ),
        ),
    ]);
    let Value::Array(expected) =
        json::unmarshal(include_str!("../fixtures/prefer_includes/diagnostics.json")).unwrap()
    else {
        panic!()
    };
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        let mut actual: Vec<_> = frames
            .into_iter()
            .map(|(kind, value)| {
                assert_eq!(kind, 1);
                value
            })
            .collect();
        let mut expected = expected.clone();
        for diagnostic in &mut expected {
            let Value::Object(fields) = diagnostic else { panic!() };
            let Value::String(file) = &fields["file_path"] else { panic!() };
            fields
                .insert("file_path", Value::String(base.join(file).to_string_lossy().into_owned()));
            if !flags.contains(&"-fix") {
                fields.shift_remove("fixes");
            }
        }
        let key = |value: &Value| {
            let Value::Object(fields) = value else { panic!() };
            let Value::String(file) = &fields["file_path"] else { panic!() };
            let Value::Object(range) = &fields["range"] else { panic!() };
            let Value::Number(pos) = range["pos"] else { panic!() };
            (file.clone(), pos as u32)
        };
        actual.sort_by_key(key);
        expected.sort_by_key(key);
        assert_eq!(actual, expected, "flags: {flags:?}");
    }
}

#[test]
fn prefer_includes_rejects_character_classes_after_escaped_backslashes() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-prefer-includes-categories/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let patterns = [
        r"\\[\PC\\]",
        r"\\[\PL\\]",
        r"\\[\PM\\]",
        r"\\[\PN\\]",
        r"\\[\PP\\]",
        r"\\[\PS\\]",
        r"\\[\PZ\\]",
        r"\\[\PQ\\]",
        r"\\[a-\PP\\]",
        r"\\[\P\\]",
    ];
    let mut source = String::from("export {}; declare const 字: string; ");
    for (index, pattern) in patterns.iter().enumerate() {
        let literal = json::marshal(&Value::String((*pattern).into())).unwrap();
        write!(source, "const p{index} = new RegExp({literal}); p{index}.test(字); ").unwrap();
    }
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([(
                        "name",
                        Value::String("prefer-includes".into()),
                    )])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source))).collect()),
        ),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        assert!(frames.is_empty(), "{frames:?}");
    }
}

#[test]
fn prefer_optional_chain_preserves_unicode_comments_flags_and_file_state() {
    let base = std::env::current_dir().unwrap().join("target/lint-prefer-optional-chain");
    let source = "export {}; const 絵 = '😀'; declare const 値: { 子: number } | undefined; 値 && /* 保持 */ 値.子; 値 != null && 値.子;";
    let any_source = "export {}; declare const 値: any; 値 && 値.子;";
    let mut overrides = vec![(
        base.join("tsconfig.json").to_string_lossy().into_owned(),
        Value::String(r#"{"compilerOptions":{"strict":true},"include":["*.ts"]}"#.into()),
    )];
    let mut files = Vec::new();
    let configs = [
        ("default", source, Value::Null),
        (
            "unsafe",
            source,
            protocol::object([(
                "allowPotentiallyUnsafeFixesThatModifyTheReturnTypeIKnowWhatImDoing",
                Value::Bool(true),
            )]),
        ),
        (
            "defaults",
            source,
            json::unmarshal(r#"{"checkAny":null,"checkBigInt":null,"checkBoolean":null,"checkNumber":null,"checkString":null,"checkUnknown":null,"requireNullish":null,"allowPotentiallyUnsafeFixesThatModifyTheReturnTypeIKnowWhatImDoing":null,"ignored":42}"#).unwrap(),
        ),
        (
            "nullish",
            any_source,
            protocol::object([("requireNullish", Value::Bool(true))]),
        ),
        (
            "any",
            any_source,
            protocol::object([("checkAny", Value::Bool(false))]),
        ),
    ]
    .into_iter()
    .map(|(name, source, options)| {
        let file = base.join(format!("{name}.ts")).to_string_lossy().into_owned();
        files.push(file.clone());
        overrides.push((file.clone(), Value::String(source.into())));
        protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file)])),
            (
                "rules",
                Value::Array(vec![protocol::object([
                    ("name", Value::String("prefer-optional-chain".into())),
                    ("options", options),
                ])]),
            ),
        ])
    })
    .collect();
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(configs)),
        ("source_overrides", Value::Object(overrides.into_iter().collect())),
    ]);
    for (fix, suggestions) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut flags = Vec::new();
        if fix {
            flags.push("-fix");
        }
        if suggestions {
            flags.push("-fix-suggestions");
        }
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), 6, "{frames:?}");
        for (file_index, file) in files.iter().enumerate().take(3) {
            for (needle, replacement, suggestion) in [
                ("値 && /* 保持 */ 値.子", "/* 保持 */ 値?.子", false),
                ("値 != null && 値.子", "値?.子", file_index != 1),
            ] {
                let pos = source.find(needle).unwrap();
                let range = protocol::Range {
                    pos: pos.try_into().unwrap(),
                    end: (pos + needle.len()).try_into().unwrap(),
                };
                let fixes = vec![protocol::Fix { text: replacement.into(), range }];
                let expected = protocol::Diagnostic {
                    range: Some(range),
                    message: protocol::RuleMessage {
                        id: "preferOptionalChain".into(),
                        description: "Prefer using an optional chain expression instead, as it's more concise and easier to read.".into(),
                        ..Default::default()
                    },
                    file_path: Some(file.clone()),
                    rule: Some("prefer-optional-chain".into()),
                    fixes: if !suggestion && fix { fixes.clone() } else { Vec::new() },
                    suggestions: if suggestion && suggestions {
                        vec![protocol::Suggestion {
                            message: protocol::RuleMessage {
                                id: "optionalChainSuggest".into(),
                                description: "Change to an optional chain.".into(),
                                ..Default::default()
                            },
                            fixes,
                        }]
                    } else { Vec::new() },
                    ..Default::default()
                }.to_json();
                let expected = json::unmarshal(&json::marshal(&expected).unwrap()).unwrap();
                assert!(
                    frames
                        .iter()
                        .any(|(kind, value)| *kind == protocol::MessageType::Diagnostic as u8
                            && *value == expected),
                    "{flags:?}: missing {expected:?} in {frames:?}"
                );
            }
        }
    }
}

#[test]
fn prefer_optional_chain_rejects_invalid_options() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-prefer-optional-chain-invalid/virtual.ts")
        .to_string_lossy()
        .into_owned();
    let mut options = vec![
        Value::Bool(false),
        Value::Integer(1),
        Value::String("invalid".into()),
        Value::Array(Vec::new()),
    ];
    options.extend(
        [
            "allowPotentiallyUnsafeFixesThatModifyTheReturnTypeIKnowWhatImDoing",
            "checkAny",
            "checkBigInt",
            "checkBoolean",
            "checkNumber",
            "checkString",
            "checkUnknown",
            "requireNullish",
        ]
        .into_iter()
        .map(|name| protocol::object([(name, Value::Integer(1))])),
    );
    for options in options {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("prefer-optional-chain".into())),
                            ("options", options),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String("export {};".into()))).collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &["-fix", "-fix-suggestions"]);
        assert_eq!(status, 1, "{frames:?}");
        assert_eq!(frames.len(), 1, "{frames:?}");
        assert_eq!(frames[0].0, protocol::MessageType::Error as u8);
    }
}

#[test]
fn prefer_optional_chain_matches_regression_records() {
    let Value::Array(cases) =
        json::unmarshal(include_str!("../fixtures/prefer_optional_chain/regressions.json"))
            .unwrap()
    else {
        panic!()
    };
    let base = std::env::current_dir().unwrap().join("target/lint-optional-chain-regressions");
    let config = base.join("tsconfig.json").to_string_lossy().into_owned();
    for case in cases {
        let Value::Object(case) = case else { panic!() };
        let file_name = if case.get("tsx") == Some(&Value::Bool(true)) { "a.tsx" } else { "a.ts" };
        let file = base.join(file_name).to_string_lossy().into_owned();
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            ("configs", Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                ("rules", Value::Array(vec![protocol::object([
                    ("name", Value::String("prefer-optional-chain".into())),
                    ("options", case["options"].clone()),
                ])])),
            ])])),
            ("source_overrides", Value::Object([
                (file.clone(), case["source"].clone()),
                (config.clone(), Value::String(r#"{"compilerOptions":{"strict":true,"target":"esnext","jsx":"preserve","types":[]},"files":["a.ts"]}"#.replace("a.ts", file_name))),
            ].into_iter().collect())),
        ]);
        let Value::Array(expected) = &case["expected"] else { panic!() };
        for (flags, expected) in
            [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
                .iter()
                .zip(expected)
        {
            let (status, frames) = run(&payload, flags);
            assert_eq!(status, 0, "{flags:?}: {case:?}: {frames:?}");
            let Value::Array(expected) = expected else { panic!() };
            let expected: Vec<_> = expected
                .iter()
                .map(|value| {
                    let Value::Object(mut diagnostic) = value.clone() else { panic!() };
                    diagnostic.insert("file_path", Value::String(file.clone()));
                    (protocol::MessageType::Diagnostic as u8, Value::Object(diagnostic))
                })
                .collect();
            assert_eq!(frames, expected, "{flags:?}: {case:?}");
        }
    }
}

fn prefer_nullish_payload(
    base: &std::path::Path,
    cases: &[(&str, &str, Value)],
    strict: bool,
) -> Value {
    let files: Vec<_> =
        cases.iter().map(|(name, _, _)| base.join(name).to_string_lossy().into_owned()).collect();
    let configs = cases
        .iter()
        .zip(&files)
        .map(|((_, _, options), file)| {
            protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([
                        ("name", Value::String("prefer-nullish-coalescing".into())),
                        ("options", options.clone()),
                    ])]),
                ),
            ])
        })
        .collect();
    let mut overrides: JsonMap = cases
        .iter()
        .zip(&files)
        .map(|((_, source, _), file)| (file.clone(), Value::String((*source).into())))
        .collect();
    overrides.insert(
        base.join("tsconfig.json").to_string_lossy().into_owned(),
        Value::String(
            json::marshal(&protocol::object([
                (
                    "compilerOptions",
                    protocol::object([
                        ("strict", Value::Bool(strict)),
                        ("target", Value::String("esnext".into())),
                    ]),
                ),
                (
                    "files",
                    Value::Array(
                        cases.iter().map(|(name, _, _)| Value::String((*name).into())).collect(),
                    ),
                ),
            ]))
            .unwrap(),
        ),
    );
    protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(configs)),
        ("source_overrides", Value::Object(overrides)),
    ])
}

#[test]
fn prefer_nullish_coalescing_keeps_utf8_ranges_and_independent_suggestion_flags() {
    let base = std::env::current_dir().unwrap().join("target/lint-prefer-nullish-flags");
    let file = base.join("virtual.ts").to_string_lossy().into_owned();
    let source = "export {};\n\
declare const 値: string | null | undefined;\n\
const α = 値 || \"雪\";\n\
function update(値: string | null | undefined) { 値 ||= \"雪\"; }\n\
const β = 値 == null ? \"雪\" : 値;\n\
function initialize(対象: string | null | undefined) { if (対象 == null) { (((対象))) = \"雪\"; } }\n\
function generic<T extends string | null>(value: T) { return value || \"雪\"; }\n";
    let payload = prefer_nullish_payload(&base, &[("virtual.ts", source, Value::Null)], true);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        let expected: Vec<_> = [
            (
                "||",
                "preferNullishOverOr",
                "Prefer using nullish coalescing operator (`??`) instead of a logical or (`||`), as it is a safer operator.",
                "??",
            ),
            (
                "||=",
                "preferNullishOverOr",
                "Prefer using nullish coalescing operator (`??=`) instead of a logical assignment (`||=`), as it is a safer operator.",
                "??=",
            ),
            (
                "値 == null ? \"雪\" : 値",
                "preferNullishOverTernary",
                "Prefer using nullish coalescing operator (`??`) instead of a ternary expression, as it is simpler to read.",
                "値 ?? \"雪\"",
            ),
            (
                "if (対象 == null) { (((対象))) = \"雪\"; }",
                "preferNullishOverAssignment",
                "Prefer using nullish coalescing operator (`??=`) instead of an assignment expression, as it is simpler to read.",
                "(対象) ??= \"雪\";",
            ),
        ]
        .into_iter()
        .map(|(needle, id, description, replacement)| {
            let pos = source.find(needle).unwrap();
            let range = protocol::Range {
                pos: pos as u32,
                end: (pos + needle.len()) as u32,
            };
            let diagnostic = protocol::Diagnostic {
                rule: Some("prefer-nullish-coalescing".into()),
                file_path: Some(file.clone()),
                range: Some(range),
                message: protocol::RuleMessage {
                    id: id.into(),
                    description: description.into(),
                    ..Default::default()
                },
                suggestions: if flags.contains(&"-fix-suggestions") {
                    vec![protocol::Suggestion {
                        message: protocol::RuleMessage {
                            id: "suggestNullishCoalescing".into(),
                            description: "Change to the nullish coalescing operator.".into(),
                            ..Default::default()
                        },
                        fixes: vec![protocol::Fix {
                            range,
                            text: replacement.into(),
                        }],
                    }]
                } else {
                    Vec::new()
                },
                ..Default::default()
            }
            .to_json();
            (1, json::unmarshal(&json::marshal(&diagnostic).unwrap()).unwrap())
        })
        .collect();
        assert_eq!(frames, expected);
    }
}

#[test]
fn prefer_nullish_coalescing_keeps_per_file_options_context_and_raw_generic_types() {
    let base = std::env::current_dir().unwrap().join("target/lint-prefer-nullish-context");
    let source = "export {};\n\
declare const 値: string | null;\n\
declare const branded: (string & { readonly tag: unique symbol }) | null;\n\
declare const opaque: unknown;\n\
const direct = 値 || \"雪\";\n\
const intersection = branded || \"雪\";\n\
const unknownValue = opaque || \"雪\";\n\
if (値 || \"雪\") {}\n\
Boolean(値 || \"雪\");\n\
Boolean(値 ? 値 : \"雪\");\n\
Boolean((値 ? 値 : \"雪\"));\n\
const mixed = (値 || \"雪\") && true;\n\
function local(Boolean: (value: unknown) => boolean) { return Boolean(値 || \"雪\"); }\n\
function generic<T extends string | null>(value: T) { return value || \"雪\"; }\n\
function partial<T extends string | null | undefined>(value: T) { return value === null ? \"雪\" : value; }\n";
    let default_lines = &[5, 6, 7, 9, 10, 11, 12, 13, 15][..];
    let cases = [
        ("a.ts", "null", default_lines),
        ("b.ts", "{}", default_lines),
        (
            "c.ts",
            r#"{"ignoreBooleanCoercion":true,"ignoreMixedLogicalExpressions":true}"#,
            &[5, 6, 7, 10, 13, 15][..],
        ),
        (
            "d.ts",
            r#"{"ignoreConditionalTests":false,"ignoreBooleanCoercion":true}"#,
            &[5, 6, 7, 8, 10, 12, 13, 15][..],
        ),
        ("e.ts", r#"{"ignorePrimitives":{"string":true}}"#, &[15][..]),
        ("f.ts", r#"{"ignorePrimitives":true}"#, &[15][..]),
        ("g.ts", r#"{"ignorePrimitives":{"string":true,"number":"invalid"}}"#, default_lines),
        ("h.ts", r#"{"ignorePrimitives":["invalid"]}"#, default_lines),
        ("i.ts", r#"{"ignorePrimitives":{"String":true}}"#, default_lines),
        ("j.ts", r#"{"ignoreTernaryTests":true}"#, &[5, 6, 7, 9, 12, 13][..]),
        (
            "k.ts",
            r#"{"ignoreConditionalTests":null,"ignoreBooleanCoercion":null,"ignoreIfStatements":null,"ignoreMixedLogicalExpressions":null,"ignoreTernaryTests":null,"ignorePrimitives":null,"ignoredOption":true}"#,
            default_lines,
        ),
        ("l.ts", r#"{"ignorePrimitives":42}"#, default_lines),
        ("m.ts", r#"{"ignorePrimitives":"invalid"}"#, default_lines),
    ];
    let input_cases: Vec<_> = cases
        .iter()
        .map(|(name, options, _)| (*name, source, json::unmarshal(options).unwrap()))
        .collect();
    let payload = prefer_nullish_payload(&base, &input_cases, true);
    let (status, frames) = run(&payload, &[]);
    assert_eq!(status, 0, "{frames:?}");
    let mut expected_count = 0;
    for (name, _, lines) in cases {
        let file = base.join(name).to_string_lossy().into_owned();
        let actual: Vec<_> = frames
            .iter()
            .filter(|(_, diagnostic)| {
                matches!(diagnostic, Value::Object(fields) if fields.get("file_path") == Some(&Value::String(file.clone())))
            })
            .cloned()
            .collect();
        let expected: Vec<_> = lines
            .iter()
            .map(|line| {
                let line_index = line - 1;
                let line_text = source.lines().nth(line_index).unwrap();
                let offset: usize = source.split_inclusive('\n').take(line_index).map(str::len).sum();
                let (needle, id, description) = if matches!(line, 10 | 11) {
                    (
                        "値 ? 値 : \"雪\"",
                        "preferNullishOverTernary",
                        "Prefer using nullish coalescing operator (`??`) instead of a ternary expression, as it is simpler to read.",
                    )
                } else if *line == 15 {
                    (
                        "value === null ? \"雪\" : value",
                        "preferNullishOverTernary",
                        "Prefer using nullish coalescing operator (`??`) instead of a ternary expression, as it is simpler to read.",
                    )
                } else {
                    (
                        "||",
                        "preferNullishOverOr",
                        "Prefer using nullish coalescing operator (`??`) instead of a logical or (`||`), as it is a safer operator.",
                    )
                };
                let pos = offset + line_text.find(needle).unwrap();
                let diagnostic = protocol::Diagnostic {
                    rule: Some("prefer-nullish-coalescing".into()),
                    file_path: Some(file.clone()),
                    range: Some(protocol::Range {
                        pos: pos as u32,
                        end: (pos + needle.len()) as u32,
                    }),
                    message: protocol::RuleMessage {
                        id: id.into(),
                        description: description.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }.to_json();
                (1, json::unmarshal(&json::marshal(&diagnostic).unwrap()).unwrap())
            })
            .collect();
        assert_eq!(actual, expected, "{name}");
        expected_count += lines.len();
    }
    assert_eq!(frames.len(), expected_count);
}

#[test]
fn prefer_nullish_coalescing_reports_strictness_per_file_and_rejects_invalid_options() {
    let base = std::env::current_dir().unwrap().join("target/lint-prefer-nullish-invalid");
    let payload = prefer_nullish_payload(
        &base,
        &[("a.ts", "export {};", Value::Null), ("b.ts", "export {};", Value::Null)],
        false,
    );
    let (status, frames) = run(&payload, &["-fix", "-fix-suggestions"]);
    assert_eq!(status, 0, "{frames:?}");
    let expected: Vec<_> = ["a.ts", "b.ts"].into_iter().map(|name| {
        let diagnostic = protocol::Diagnostic {
            rule: Some("prefer-nullish-coalescing".into()),
            file_path: Some(base.join(name).to_string_lossy().into_owned()),
            range: Some(protocol::Range { pos: 0, end: 0 }),
            message: protocol::RuleMessage {
                id: "noStrictNullCheck".into(),
                description: "This rule requires the `strictNullChecks` compiler option to be turned on to function correctly.".into(),
                ..Default::default()
            },
            ..Default::default()
        }.to_json();
        (1, json::unmarshal(&json::marshal(&diagnostic).unwrap()).unwrap())
    }).collect();
    assert_eq!(frames, expected);
    for options in [r#""invalid""#, "42", "[]", "true"].into_iter().chain([
        r#"{"ignoreBooleanCoercion":"invalid"}"#,
        r#"{"ignoreConditionalTests":42}"#,
        r#"{"ignoreIfStatements":[]}"#,
        r#"{"ignoreMixedLogicalExpressions":{}}"#,
        r#"{"ignoreTernaryTests":"invalid"}"#,
    ]) {
        let payload = prefer_nullish_payload(
            &base,
            &[("a.ts", "export {};", json::unmarshal(options).unwrap())],
            true,
        );
        let (status, frames) = run(&payload, &[]);
        assert_eq!(status, 1, "{options}: {frames:?}");
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].0, 0);
        let Value::Object(fields) = &frames[0].1 else { panic!() };
        let Some(Value::String(error)) = fields.get("error") else { panic!() };
        assert!(error.contains("prefer-nullish-coalescing:"));
    }
}

#[test]
fn prefer_promise_reject_errors_preserves_utf8_options_and_executor_boundaries() {
    let cases = [
        (
            "export {}; const café = '😀'; (Promise['reject'])(café);",
            "null",
            vec!["(Promise['reject'])(café)"],
        ),
        (
            "export {}; const clé: 'reject' = 'reject'; Promise[clé]?.('é');",
            "null",
            vec!["Promise[clé]?.('é')"],
        ),
        (
            "export {}; new Promise(((résout, rejette) => { (() => (rejette)('😀'))(); function nested() { rejette(1); } const alias = rejette; alias('x'); function inner(rejette: (x: unknown) => void) { rejette(2); } }));",
            "null",
            vec!["(rejette)('😀')", "rejette(1)"],
        ),
        (
            "export {}; new Promise(undefined, (résout, rejette) => rejette('é'));",
            "null",
            vec!["rejette('é')"],
        ),
        (
            "export {}; class P extends Promise<number> {} new P((résout, rejette) => rejette('é')); P.reject('é');",
            "null",
            vec!["P.reject('é')"],
        ),
        (
            "export {}; declare const é: Error | Readonly<Error>; Promise.reject(é);",
            "null",
            vec!["Promise.reject(é)"],
        ),
        (
            "export {}; function f<T extends Readonly<Readonly<Error>>>(é: T) { Promise.reject(é); }",
            "null",
            vec![],
        ),
        (
            "export {}; type Readonly<T> = { reason: T }; declare const é: Readonly<Error>; Promise.reject(é);",
            "null",
            vec!["Promise.reject(é)"],
        ),
        (
            "export {}; const café = 1; Promise.reject(café); Promise.reject(undefined); Promise.reject();",
            r#"{"allow":["number","undefined"]}"#,
            vec!["Promise.reject(café)", "Promise.reject()"],
        ),
        (
            "export {}; declare const é: any; declare const u: unknown; Promise.reject(é); Promise.reject(u); Promise.reject();",
            "null",
            vec!["Promise.reject(é)", "Promise.reject(u)", "Promise.reject()"],
        ),
        (
            "export {}; declare const é: any; declare const u: unknown; Promise.reject(é); Promise.reject(u); Promise.reject();",
            r#"{"allowThrowingAny":true,"allowEmptyReject":true}"#,
            vec!["Promise.reject(u)"],
        ),
        (
            "export {}; declare const é: any; declare const u: unknown; Promise.reject(é); Promise.reject(u); Promise.reject();",
            r#"{"allowThrowingUnknown":true}"#,
            vec!["Promise.reject(é)", "Promise.reject()"],
        ),
        (
            "export {}; declare const é: any; declare const u: unknown; Promise.reject(é); Promise.reject(u); Promise.reject();",
            r#"{"allow":null,"allowEmptyReject":null,"allowThrowingAny":null,"allowThrowingUnknown":null}"#,
            vec!["Promise.reject(é)", "Promise.reject(u)", "Promise.reject()"],
        ),
        (
            "export {}; function f<T extends PromiseConstructor>(p: T) { p.reject('😀'); }",
            "null",
            vec!["p.reject('😀')"],
        ),
    ];
    let mut configs = Vec::new();
    let mut overrides = Vec::new();
    let mut expected = Vec::new();
    for (index, (source, options, calls)) in cases.into_iter().enumerate() {
        let file = std::env::current_dir()
            .unwrap()
            .join(format!("target/lint-prefer-promise-reject-errors/{index}.ts"))
            .to_string_lossy()
            .into_owned();
        configs.push(protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            (
                "rules",
                Value::Array(vec![protocol::object([
                    ("name", Value::String("prefer-promise-reject-errors".into())),
                    ("options", json::unmarshal(options).unwrap()),
                ])]),
            ),
        ]));
        for call in calls {
            let pos = source.rfind(call).unwrap();
            expected.push(protocol::object([
                ("kind", Value::Number(0.0)),
                ("file_path", Value::String(file.clone())),
                ("rule", Value::String("prefer-promise-reject-errors".into())),
                (
                    "range",
                    protocol::object([
                        ("pos", Value::Number(pos as f64)),
                        ("end", Value::Number((pos + call.len()) as f64)),
                    ]),
                ),
                (
                    "message",
                    protocol::object([
                        ("id", Value::String("rejectAnError".into())),
                        (
                            "description",
                            Value::String(
                                "Expected the Promise rejection reason to be an Error.".into(),
                            ),
                        ),
                    ]),
                ),
            ]));
        }
        overrides.push((file, Value::String(source.into())));
    }
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(configs)),
        ("source_overrides", Value::Object(overrides.into_iter().collect())),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), expected.len(), "{frames:?}");
        for diagnostic in &expected {
            assert!(frames.contains(&(1, diagnostic.clone())), "{diagnostic:?}: {frames:?}");
        }
    }
}

#[test]
fn prefer_promise_reject_errors_rejects_invalid_options() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-prefer-promise-reject-errors/invalid.ts")
        .to_string_lossy()
        .into_owned();
    for options in [
        "true",
        "[]",
        r#"{"allow":true}"#,
        r#"{"allowEmptyReject":"true"}"#,
        r#"{"allowThrowingAny":1}"#,
        r#"{"allowThrowingUnknown":[]}"#,
        r#"{"allow":[false]}"#,
        r#"{"allow":[{"from":"lib","name":1}]}"#,
        r#"{"allow":[{"from":"package","package":false}]}"#,
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("prefer-promise-reject-errors".into())),
                            ("options", json::unmarshal(options).unwrap()),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String("Promise.reject(1);".into())))
                        .collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &[]);
        assert_eq!(status, 1, "{options}: {frames:?}");
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].0, 0);
    }
}

#[test]
fn prefer_readonly_parameter_types_preserves_utf8_options_and_recursive_state() {
    let cases: [(&str, &str, &[&str]); 20] = [
        (
            "export {}; const 前 = 1; function f(/*é*/ café?: string[]) {}",
            "null",
            &["café?: string[]"],
        ),
        (
            "export {}; class C { constructor(public /*é*/ café: string[] = []) {} }",
            "null",
            &["café: string[] = []"],
        ),
        (
            "export {}; class C { constructor(public café: string[], naïve: string[]) {} }",
            "{\"checkParameterProperties\":false}",
            &["naïve: string[]"],
        ),
        (
            "export {}; class C { constructor(readonly café: string[]) {} }",
            "{\"checkParameterProperties\":null,\"ignoreInferredTypes\":null,\"treatMethodsAsReadonly\":null,\"allow\":null}",
            &["café: string[]"],
        ),
        ("export {}; interface M { method(): void } function f(café: M) {}", "null", &["café: M"]),
        (
            "export {}; interface M { method(): void } function f(café: M) {}",
            "{\"treatMethodsAsReadonly\":true}",
            &[],
        ),
        (
            "export {}; interface M { method(): void } function f(café: M) {}",
            "{\"treatMethodsAsReadonly\":null}",
            &["café: M"],
        ),
        ("export {}; function f(café = []) {}", "null", &["café = []"]),
        ("export {}; function f(café = []) {}", "{\"ignoreInferredTypes\":true}", &[]),
        ("export {}; function f(café = []) {}", "{\"ignoreInferredTypes\":null}", &["café = []"]),
        (
            "export {}; interface Loop {readonly next: Loop; readonly value: {field: number}} function f(café: Loop, naïve: Loop) {}",
            "null",
            &["café: Loop", "naïve: Loop"],
        ),
        (
            "export {}; interface Loop {readonly next: Loop} function f(café: Loop, naïve: Loop) {}",
            "null",
            &[],
        ),
        (
            "export {}; function f<T extends string[]>(café: T, naïve: readonly [string[]]) {}",
            "null",
            &["naïve: readonly [string[]]"],
        ),
        (
            "export {}; type Brand = string & {tag: number[]}; function f(café: Brand, naïve: Brand | number) {}",
            "null",
            &["naïve: Brand | number"],
        ),
        ("export {}; class C { #é: string[] = []; } function f(café: C) {}", "null", &[]),
        (
            "export {}; class C { set café(value: string[]) {} } type Construct = new(value: string[]) => C; function f(café: Readonly<{x: number[]}>) {}",
            "null",
            &["café: Readonly<{x: number[]}>"],
        ),
        (
            "export {}; function f({café}: {café: string[]}, ...naïve: readonly [string[]]) {}",
            "null",
            &["{café}: {café: string[]}", "...naïve: readonly [string[]]"],
        ),
        (
            "export {}; function f(café: {readonly [key: string]: {value: number}}) {}",
            "null",
            &["café: {readonly [key: string]: {value: number}}"],
        ),
        (
            "export {}; interface Allowed {value: number[]} function f(café: Allowed) {}",
            "{\"allow\":[\"Allowed\"]}",
            &[],
        ),
        (
            "export {}; interface Allowed {value: number[]} function f(café: Allowed) {}",
            "null",
            &["café: Allowed"],
        ),
    ];
    let mut configs = Vec::new();
    let mut overrides = Vec::new();
    let mut expected = Vec::new();
    for (index, (source, options, parameters)) in cases.into_iter().enumerate() {
        let file = std::env::current_dir()
            .unwrap()
            .join(format!("target/lint-prefer-readonly-parameter-types/{index}.ts"))
            .to_string_lossy()
            .into_owned();
        configs.push(protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            (
                "rules",
                Value::Array(vec![protocol::object([
                    ("name", Value::String("prefer-readonly-parameter-types".into())),
                    ("options", json::unmarshal(options).unwrap()),
                ])]),
            ),
        ]));
        for parameter in parameters {
            let pos = source.rfind(parameter).unwrap();
            expected.push((
                1,
                protocol::object([
                    ("kind", Value::Number(0.0)),
                    ("file_path", Value::String(file.clone())),
                    ("rule", Value::String("prefer-readonly-parameter-types".into())),
                    (
                        "range",
                        protocol::object([
                            ("pos", Value::Number(pos as f64)),
                            ("end", Value::Number((pos + parameter.len()) as f64)),
                        ]),
                    ),
                    (
                        "message",
                        protocol::object([
                            ("id", Value::String("shouldBeReadonly".into())),
                            (
                                "description",
                                Value::String("Parameter should be a readonly type.".into()),
                            ),
                        ]),
                    ),
                ]),
            ));
        }
        overrides.push((file, Value::String(source.into())));
    }
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(configs)),
        ("source_overrides", Value::Object(overrides.into_iter().collect())),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), expected.len(), "{frames:?}");
        for diagnostic in &expected {
            assert!(frames.contains(diagnostic), "missing {diagnostic:?}: {frames:?}");
        }
    }
}

#[test]
fn prefer_readonly_parameter_types_rejects_invalid_options() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-prefer-readonly-parameter-types/invalid.ts")
        .to_string_lossy()
        .into_owned();
    for options in [
        "true",
        "[]",
        r#"{"allow":true}"#,
        r#"{"allow":[false]}"#,
        r#"{"checkParameterProperties":"true"}"#,
        r#"{"ignoreInferredTypes":1}"#,
        r#"{"treatMethodsAsReadonly":[]}"#,
        r#"{"allow":[{"from":"lib","name":false}]}"#,
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("prefer-readonly-parameter-types".into())),
                            ("options", json::unmarshal(options).unwrap()),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((
                        file.clone(),
                        Value::String("function f(value: string[]) {}".into()),
                    ))
                    .collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &[]);
        assert_eq!(status, 1, "{options}: {frames:?}");
        assert_eq!(frames.len(), 1, "{options}: {frames:?}");
        assert_eq!(frames[0].0, 0, "{options}: {frames:?}");
    }
}

#[test]
fn prefer_regexp_exec_preserves_utf8_options_flags_aliases_and_precedence() {
    let base = std::env::current_dir().unwrap().join("target/lint-prefer-regexp-exec");
    let first = base.join("first.ts").to_string_lossy().into_owned();
    let second = base.join("second.ts").to_string_lossy().into_owned();
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![
                protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(first.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("prefer-regexp-exec".into())),
                            ("options", Value::Array(vec![Value::Integer(42)])),
                        ])]),
                    ),
                ]),
                protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(second.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("prefer-regexp-exec".into())),
                            ("options", Value::String("invalid".into())),
                        ])]),
                    ),
                ]),
            ]),
        ),
        (
            "source_overrides",
            Value::Object(
                [
                    (
                        first,
                        Value::String(include_str!("../fixtures/prefer_regexp_exec/first.ts").into()),
                    ),
                    (
                        second,
                        Value::String(include_str!("../fixtures/prefer_regexp_exec/second.ts").into()),
                    ),
                    (
                        base.join("tsconfig.json").to_string_lossy().into_owned(),
                        Value::String(
                            r#"{"compilerOptions":{"target":"esnext","strict":true},"files":["first.ts","second.ts"]}"#.into(),
                        ),
                    ),
                ]
                .into_iter()
                .collect(),
            ),
        ),
    ]);
    let Value::Array(expected) =
        json::unmarshal(include_str!("../fixtures/prefer_regexp_exec/diagnostics.json")).unwrap()
    else {
        panic!()
    };
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        let mut actual: Vec<_> = frames
            .into_iter()
            .map(|(kind, value)| {
                assert_eq!(kind, 1);
                value
            })
            .collect();
        let mut expected = expected.clone();
        for diagnostic in &mut expected {
            let Value::Object(fields) = diagnostic else { panic!() };
            let Value::String(file) = &fields["file_path"] else { panic!() };
            fields
                .insert("file_path", Value::String(base.join(file).to_string_lossy().into_owned()));
            if !flags.contains(&"-fix") {
                fields.shift_remove("fixes");
            }
        }
        let key = |value: &Value| {
            let Value::Object(fields) = value else { panic!() };
            let Value::String(file) = &fields["file_path"] else { panic!() };
            let Value::Object(range) = &fields["range"] else { panic!() };
            let Value::Number(pos) = range["pos"] else { panic!() };
            (file.clone(), pos as u32)
        };
        actual.sort_by_key(key);
        expected.sort_by_key(key);
        assert_eq!(actual, expected, "flags: {flags:?}");
    }
}

#[test]
fn regex_fixes_keep_literal_noncharacters_in_raw_regex_and_cooked_patterns() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-regexp-unicode/a.ts")
        .to_string_lossy()
        .into_owned();
    let marker = "\u{FDD0}\u{FDE0}\u{FDE0}";
    let source = format!(
        r#"export {{}}; declare const s: string;
        s.match("\uD800");
        s.match("[\uD800");
        s.match("\uFDD0\uFDE0\uFDE0");
        const pattern = new RegExp("{marker}");
        pattern.test(s);
        /{marker}/.test(s);
    "#
    );
    let rules = ["prefer-includes", "prefer-regexp-exec"]
        .map(|name| protocol::object([("name", Value::String(name.into()))]));
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                ("rules", Value::Array(rules.into())),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source))).collect()),
        ),
    ]);
    let (status, checked) = run(&payload, &[]);
    assert_eq!(status, 0);
    assert_eq!(checked.len(), 4, "{checked:?}");
    let (status, frames) = run(&payload, &["-fix"]);
    assert_eq!(status, 0);
    assert_eq!(frames.len(), 3, "{frames:?}");
    let mut replacements = Vec::new();
    for (_, frame) in frames {
        let Value::Object(frame) = frame else { panic!() };
        if let Some(Value::Array(fixes)) = frame.get("fixes") {
            let Value::Object(last) = fixes.last().unwrap() else { panic!() };
            let Value::String(text) = &last["text"] else { panic!() };
            replacements.push(text.clone());
        }
    }
    replacements.sort();
    let includes = format!(".includes('{marker}')");
    assert_eq!(replacements, [includes.clone(), includes, format!("/{marker}/.exec(s)")]);
}

#[test]
fn prefer_regexp_exec_keeps_unicode_predicates_and_conditional_group_options() {
    let Value::Object(fixture) =
        json::unmarshal(include_str!("../fixtures/prefer_regexp_exec/audit-regressions.json"))
            .unwrap()
    else {
        panic!()
    };
    let base = std::env::current_dir().unwrap().join("target/lint-regexp-audit-regressions");
    let file = base.join("a.ts").to_string_lossy().into_owned();
    let config = base.join("tsconfig.json").to_string_lossy().into_owned();
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(vec![protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            ("rules", Value::Array(vec![protocol::object([("name", Value::String("prefer-regexp-exec".into()))])])),
        ])])),
        ("source_overrides", Value::Object([
            (file.clone(), fixture["source"].clone()),
            (config, Value::String(r#"{"compilerOptions":{"strict":true,"target":"esnext"},"files":["a.ts"]}"#.into())),
        ].into_iter().collect())),
    ]);
    let Value::Array(diagnostics) = &fixture["diagnostics"] else { panic!() };
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{flags:?}: {frames:?}");
        let expected: Vec<_> = diagnostics
            .iter()
            .map(|value| {
                let Value::Object(mut diagnostic) = value.clone() else { panic!() };
                diagnostic.insert("file_path", Value::String(file.clone()));
                if !flags.contains(&"-fix") {
                    diagnostic.shift_remove("fixes");
                }
                (protocol::MessageType::Diagnostic as u8, Value::Object(diagnostic))
            })
            .collect();
        assert_eq!(frames, expected, "{flags:?}");
    }
}

#[test]
fn prefer_readonly_preserves_utf8_options_flags_and_per_file_scope() {
    let Value::Array(cases) =
        json::unmarshal(include_str!("../fixtures/prefer_readonly/regressions.json")).unwrap()
    else {
        panic!()
    };
    let base = std::env::current_dir().unwrap().join("target/lint-prefer-readonly-regressions");
    let mut configs = Vec::new();
    let mut overrides = JsonMap::default();
    let mut expected_by_file = Vec::new();
    for case in cases {
        let Value::Object(case) = case else { panic!() };
        let Value::String(name) = &case["name"] else { panic!() };
        let file = base.join(format!("{name}.ts")).to_string_lossy().into_owned();
        configs.push(protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            (
                "rules",
                Value::Array(vec![protocol::object([
                    ("name", Value::String("prefer-readonly".into())),
                    ("options", case["options"].clone()),
                ])]),
            ),
        ]));
        overrides.insert(file.clone(), case["source"].clone());
        expected_by_file.push((file, case["expected"].clone()));
    }
    overrides.insert(
        base.join("tsconfig.json").to_string_lossy().into_owned(),
        Value::String(
            r#"{"compilerOptions":{"strict":true,"target":"esnext"},"include":["*.ts"]}"#.into(),
        ),
    );
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(configs)),
        ("source_overrides", Value::Object(overrides)),
    ]);
    for (index, flags) in
        [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
            .iter()
            .enumerate()
    {
        let (status, frames) = run(&payload, flags);
        assert_eq!(status, 0, "{flags:?}: {frames:?}");
        let mut count = 0;
        for (file, expected) in &expected_by_file {
            let Value::Array(expected) = expected else { panic!() };
            let Value::Array(expected) = &expected[index] else { panic!() };
            count += expected.len();
            let actual: Vec<_> = frames
                .iter()
                .filter_map(|(kind, value)| {
                    assert_eq!(*kind, protocol::MessageType::Diagnostic as u8);
                    let Value::Object(diagnostic) = value else { panic!() };
                    (diagnostic["file_path"] == Value::String(file.clone()))
                        .then_some(value.clone())
                })
                .collect();
            let expected: Vec<_> = expected
                .iter()
                .map(|value| {
                    let Value::Object(mut diagnostic) = value.clone() else { panic!() };
                    diagnostic.insert("file_path", Value::String(file.clone()));
                    Value::Object(diagnostic)
                })
                .collect();
            assert_eq!(actual, expected, "{flags:?}: {file}");
        }
        assert_eq!(frames.len(), count, "{flags:?}: {frames:?}");
    }
}

#[test]
fn prefer_readonly_rejects_invalid_options() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-prefer-readonly-invalid/a.ts")
        .to_string_lossy()
        .into_owned();
    for options in [
        "true",
        "[]",
        "1",
        r#""invalid""#,
        r#"{"onlyInlineLambdas":1}"#,
        r#"{"onlyInlineLambdas":[]}"#,
        r#"{"onlyInlineLambdas":"true"}"#,
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("prefer-readonly".into())),
                            ("options", json::unmarshal(options).unwrap()),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String("export {};".into()))).collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &["-fix", "-fix-suggestions"]);
        assert_eq!(status, 1, "{options}: {frames:?}");
        assert_eq!(frames.len(), 1, "{options}: {frames:?}");
        assert_eq!(frames[0].0, protocol::MessageType::Error as u8);
    }
}

#[test]
fn prefer_string_starts_ends_with_preserves_oracle_edges_options_and_fix_flags() {
    let base = std::env::current_dir().unwrap().join("target/lint-prefer-string-starts-ends-with");
    let first = base.join("first.ts").to_string_lossy().into_owned();
    let second = base.join("second.ts").to_string_lossy().into_owned();
    let mut payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![
                protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(first.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("prefer-string-starts-ends-with".into())),
                            ("options", Value::Null),
                        ])]),
                    ),
                ]),
                protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(second.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("prefer-string-starts-ends-with".into())),
                            (
                                "options",
                                json::unmarshal(r#"{"allowSingleElementEquality":"always"}"#)
                                    .unwrap(),
                            ),
                        ])]),
                    ),
                ]),
            ]),
        ),
        (
            "source_overrides",
            Value::Object(
                [
                    (
                        first,
                        Value::String(
                            include_str!("../fixtures/prefer_string_starts_ends_with/first.ts")
                                .into(),
                        ),
                    ),
                    (
                        second,
                        Value::String(
                            include_str!("../fixtures/prefer_string_starts_ends_with/second.ts")
                                .into(),
                        ),
                    ),
                ]
                .into_iter()
                .collect(),
            ),
        ),
    ]);
    let Value::Array(expected) = json::unmarshal(include_str!(
        "../fixtures/prefer_string_starts_ends_with/diagnostics.json"
    ))
    .unwrap() else {
        panic!()
    };
    for (flags, options) in [
        (vec![], "null"),
        (vec!["-fix"], r#"{"allowSingleElementEquality":"never"}"#),
        (vec!["-fix-suggestions"], r#"{"allowSingleElementEquality":null,"ignored":true}"#),
        (vec!["-fix", "-fix-suggestions"], "{}"),
    ] {
        let Value::Object(payload_fields) = &mut payload else { panic!() };
        let Value::Array(configs) = payload_fields.get_mut("configs").unwrap() else { panic!() };
        let Value::Object(config) = &mut configs[0] else { panic!() };
        let Value::Array(rules) = config.get_mut("rules").unwrap() else { panic!() };
        let Value::Object(rule) = &mut rules[0] else { panic!() };
        rule.insert("options", json::unmarshal(options).unwrap());
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        let mut actual: Vec<_> = frames
            .into_iter()
            .map(|(kind, value)| {
                assert_eq!(kind, 1);
                value
            })
            .collect();
        let mut expected = expected.clone();
        for diagnostic in &mut expected {
            let Value::Object(fields) = diagnostic else { panic!() };
            let Value::String(file) = &fields["file_path"] else { panic!() };
            fields
                .insert("file_path", Value::String(base.join(file).to_string_lossy().into_owned()));
            if !flags.contains(&"-fix") {
                fields.shift_remove("fixes");
            }
        }
        let key = |value: &Value| {
            let Value::Object(fields) = value else { panic!() };
            let Value::String(file) = &fields["file_path"] else { panic!() };
            let Value::Object(range) = &fields["range"] else { panic!() };
            let Value::Number(pos) = range["pos"] else { panic!() };
            (file.clone(), pos as u32)
        };
        actual.sort_by_key(key);
        expected.sort_by_key(key);
        assert_eq!(actual, expected, "flags: {flags:?}");
    }
}

#[test]
fn prefer_string_starts_ends_with_rejects_invalid_options() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-prefer-string-starts-ends-with/invalid.ts")
        .to_string_lossy()
        .into_owned();
    for options in [
        "true",
        "[]",
        "42",
        r#""always""#,
        r#"{"allowSingleElementEquality":true}"#,
        r#"{"allowSingleElementEquality":"sometimes"}"#,
        r#"{"allowSingleElementEquality":[]}"#,
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("prefer-string-starts-ends-with".into())),
                            ("options", json::unmarshal(options).unwrap()),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((
                        file.clone(),
                        Value::String("declare const s: string; s[0] === 'x';".into()),
                    ))
                    .collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &["-fix", "-fix-suggestions"]);
        assert_eq!(status, 1, "options: {options}; {frames:?}");
        assert_eq!(frames.len(), 1, "{frames:?}");
        assert_eq!(frames[0].0, 0);
        let Value::Object(error) = &frames[0].1 else { panic!() };
        let Value::String(message) = &error["error"] else { panic!() };
        assert!(message.contains("prefer-string-starts-ends-with"), "{message}");
    }
}

#[test]
fn promise_function_async_preserves_utf8_options_inheritance_and_independent_flags() {
    let Value::Array(cases) =
        json::unmarshal(include_str!("../fixtures/promise_function_async/regressions.json"))
            .unwrap()
    else {
        panic!()
    };
    let base = std::env::current_dir().unwrap().join("target/lint-promise-function-async");
    let mut configs = Vec::new();
    let mut overrides = Vec::new();
    let mut diagnostics = Vec::new();
    let mut files = Vec::new();
    for (index, case) in cases.into_iter().enumerate() {
        let Value::Object(case) = case else { panic!() };
        let filename = format!("{index}.ts");
        let file = base.join(&filename).to_string_lossy().into_owned();
        files.push(Value::String(filename));
        configs.push(protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            (
                "rules",
                Value::Array(vec![protocol::object([
                    ("name", Value::String("promise-function-async".into())),
                    ("options", case["options"].clone()),
                ])]),
            ),
        ]));
        overrides.push((file.clone(), case["source"].clone()));
        let Value::Array(expected) = &case["diagnostics"] else { panic!() };
        for diagnostic in expected {
            let Value::Object(mut diagnostic) = diagnostic.clone() else { panic!() };
            diagnostic.insert("file_path", Value::String(file.clone()));
            diagnostics.push(diagnostic);
        }
    }
    overrides.push((
        base.join("tsconfig.json").to_string_lossy().into_owned(),
        Value::String(
            json::marshal(&protocol::object([
                (
                    "compilerOptions",
                    protocol::object([
                        ("target", Value::String("esnext".into())),
                        ("strict", Value::Bool(true)),
                        ("experimentalDecorators", Value::Bool(true)),
                        ("types", Value::Array(Vec::new())),
                    ]),
                ),
                ("files", Value::Array(files)),
            ]))
            .unwrap(),
        ),
    ));
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(configs)),
        ("source_overrides", Value::Object(overrides.into_iter().collect())),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{flags:?}: {frames:?}");
        let expected: Vec<_> = diagnostics
            .iter()
            .cloned()
            .map(|mut diagnostic| {
                if !flags.contains(&"-fix") {
                    diagnostic.shift_remove("fixes");
                }
                if !flags.contains(&"-fix-suggestions") {
                    diagnostic.shift_remove("suggestions");
                }
                (1, Value::Object(diagnostic))
            })
            .collect();
        assert_eq!(frames.len(), expected.len(), "{flags:?}: {frames:?}");
        for diagnostic in &expected {
            assert!(frames.contains(diagnostic), "{flags:?}: missing {diagnostic:?}: {frames:?}");
        }
    }
}

#[test]
fn promise_function_async_rejects_invalid_options() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-promise-function-async/invalid.ts")
        .to_string_lossy()
        .into_owned();
    for options in [
        "true",
        "[]",
        r#"{"allowAny":"true"}"#,
        r#"{"checkArrowFunctions":1}"#,
        r#"{"checkFunctionDeclarations":[]}"#,
        r#"{"checkFunctionExpressions":{}}"#,
        r#"{"checkMethodDeclarations":"false"}"#,
        r#"{"allowedPromiseNames":false}"#,
        r#"{"allowedPromiseNames":[1]}"#,
        r#"{"allowedPromiseNames":[{}]}"#,
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("promise-function-async".into())),
                            ("options", json::unmarshal(options).unwrap()),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String("function café() {}".into())))
                        .collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &[]);
        assert_eq!(status, 1, "{options}: {frames:?}");
        assert_eq!(frames.len(), 1, "{options}: {frames:?}");
        assert_eq!(frames[0].0, 0, "{options}: {frames:?}");
    }
}

#[test]
fn require_await_preserves_utf8_scopes_types_options_and_suggestion_flags() {
    let base = std::env::current_dir().unwrap().join("target/lint-require-await");
    let first = base.join("first.ts").to_string_lossy().into_owned();
    let second = base.join("second.ts").to_string_lossy().into_owned();
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![
                protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(first.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("require-await".into())),
                            ("options", Value::Array(vec![Value::Integer(42)])),
                        ])]),
                    ),
                ]),
                protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(second.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("require-await".into())),
                            ("options", Value::String("invalid".into())),
                        ])]),
                    ),
                ]),
            ]),
        ),
        (
            "source_overrides",
            Value::Object(
                [
                    (
                        first,
                        Value::String(include_str!("../fixtures/require_await/first.ts").into()),
                    ),
                    (
                        second,
                        Value::String(include_str!("../fixtures/require_await/second.ts").into()),
                    ),
                    (
                        base.join("tsconfig.json").to_string_lossy().into_owned(),
                        Value::String(
                            r#"{"compilerOptions":{"target":"esnext","strict":true},"files":["first.ts","second.ts"]}"#.into(),
                        ),
                    ),
                ]
                .into_iter()
                .collect(),
            ),
        ),
    ]);
    let Value::Array(expected) =
        json::unmarshal(include_str!("../fixtures/require_await/diagnostics.json")).unwrap()
    else {
        panic!()
    };
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        let mut actual: Vec<_> = frames
            .into_iter()
            .map(|(kind, value)| {
                assert_eq!(kind, 1);
                value
            })
            .collect();
        let mut expected = expected.clone();
        for diagnostic in &mut expected {
            let Value::Object(fields) = diagnostic else { panic!() };
            let Value::String(file) = &fields["file_path"] else { panic!() };
            fields
                .insert("file_path", Value::String(base.join(file).to_string_lossy().into_owned()));
            if !flags.contains(&"-fix-suggestions") {
                fields.shift_remove("suggestions");
            }
        }
        let key = |value: &Value| {
            let Value::Object(fields) = value else { panic!() };
            let Value::String(file) = &fields["file_path"] else { panic!() };
            let Value::Object(range) = &fields["range"] else { panic!() };
            let Value::Number(pos) = range["pos"] else { panic!() };
            (file.clone(), pos as u32)
        };
        actual.sort_by_key(key);
        expected.sort_by_key(key);
        assert_eq!(actual, expected, "flags: {flags:?}");
    }
}

#[test]
fn restrict_plus_operands_preserves_utf8_labels_options_constraints_and_flags() {
    let Value::Array(cases) =
        json::unmarshal(include_str!("../fixtures/restrict_plus_operands/regressions.json"))
            .unwrap()
    else {
        panic!()
    };
    let base =
        std::env::current_dir().unwrap().join("target/lint-restrict-plus-operands-regressions");
    let mut configs = Vec::new();
    let mut overrides = JsonMap::default();
    let mut expected_by_file = Vec::new();
    for case in cases {
        let Value::Object(case) = case else { panic!() };
        let Value::String(name) = &case["name"] else { panic!() };
        let file = base.join(format!("{name}.ts")).to_string_lossy().into_owned();
        configs.push(protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            (
                "rules",
                Value::Array(vec![protocol::object([
                    ("name", Value::String("restrict-plus-operands".into())),
                    ("options", case["options"].clone()),
                ])]),
            ),
        ]));
        overrides.insert(file.clone(), case["source"].clone());
        expected_by_file.push((file, case["expected"].clone()));
    }
    overrides.insert(
        base.join("tsconfig.json").to_string_lossy().into_owned(),
        Value::String(
            r#"{"compilerOptions":{"strict":true,"target":"esnext","types":[]},"include":["*.ts"]}"#.into(),
        ),
    );
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(configs)),
        ("source_overrides", Value::Object(overrides)),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{flags:?}: {frames:?}");
        let mut count = 0;
        for (file, expected) in &expected_by_file {
            let Value::Array(expected) = expected else { panic!() };
            count += expected.len();
            let actual: Vec<_> = frames
                .iter()
                .filter_map(|(kind, value)| {
                    assert_eq!(*kind, protocol::MessageType::Diagnostic as u8);
                    let Value::Object(diagnostic) = value else { panic!() };
                    (diagnostic["file_path"] == Value::String(file.clone()))
                        .then_some(value.clone())
                })
                .collect();
            let expected: Vec<_> = expected
                .iter()
                .map(|value| {
                    let Value::Object(mut diagnostic) = value.clone() else { panic!() };
                    diagnostic.insert("file_path", Value::String(file.clone()));
                    Value::Object(diagnostic)
                })
                .collect();
            assert_eq!(actual, expected, "{flags:?}: {file}");
        }
        assert_eq!(frames.len(), count, "{flags:?}: {frames:?}");
    }
}

#[test]
fn restrict_plus_operands_rejects_invalid_options() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-restrict-plus-operands/invalid.ts")
        .to_string_lossy()
        .into_owned();
    for options in [
        "true",
        "[]",
        "42",
        r#""invalid""#,
        r#"{"allowAny":"true"}"#,
        r#"{"allowBoolean":1}"#,
        r#"{"allowNullish":[]}"#,
        r#"{"allowNumberAndString":{}}"#,
        r#"{"allowRegExp":"false"}"#,
        r#"{"skipCompoundAssignments":0}"#,
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("restrict-plus-operands".into())),
                            ("options", json::unmarshal(options).unwrap()),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String("export {}; 1 + 1;".into())))
                        .collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &["-fix", "-fix-suggestions"]);
        assert_eq!(status, 1, "{options}: {frames:?}");
        assert_eq!(frames.len(), 1, "{options}: {frames:?}");
        assert_eq!(frames[0].0, protocol::MessageType::Error as u8);
        let Value::Object(error) = &frames[0].1 else { panic!() };
        let Value::String(error) = &error["error"] else { panic!() };
        assert!(error.starts_with("error running linter: restrict-plus-operands:"), "{error}");
    }
}

#[test]
fn return_await_preserves_utf8_options_scopes_precedence_and_independent_flags() {
    let Value::Array(cases) =
        json::unmarshal(include_str!("../fixtures/return_await/regressions.json")).unwrap()
    else {
        panic!()
    };
    let base = std::env::current_dir().unwrap().join("target/lint-return-await");
    let mut configs = Vec::new();
    let mut overrides = Vec::new();
    let mut diagnostics = Vec::new();
    let mut files = Vec::new();
    for (index, case) in cases.into_iter().enumerate() {
        let Value::Object(case) = case else { panic!() };
        let filename = format!("{index}.ts");
        let file = base.join(&filename).to_string_lossy().into_owned();
        files.push(Value::String(filename));
        configs.push(protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            (
                "rules",
                Value::Array(vec![protocol::object([
                    ("name", Value::String("return-await".into())),
                    ("options", case["options"].clone()),
                ])]),
            ),
        ]));
        overrides.push((file.clone(), case["source"].clone()));
        let Value::Array(expected) = &case["diagnostics"] else { panic!() };
        for diagnostic in expected {
            let Value::Object(mut diagnostic) = diagnostic.clone() else { panic!() };
            diagnostic.insert("file_path", Value::String(file.clone()));
            diagnostics.push(diagnostic);
        }
    }
    overrides.push((
        base.join("tsconfig.json").to_string_lossy().into_owned(),
        Value::String(
            json::marshal(&protocol::object([
                (
                    "compilerOptions",
                    protocol::object([
                        ("target", Value::String("esnext".into())),
                        ("strict", Value::Bool(true)),
                        ("experimentalDecorators", Value::Bool(true)),
                        ("types", Value::Array(Vec::new())),
                    ]),
                ),
                ("files", Value::Array(files)),
            ]))
            .unwrap(),
        ),
    ));
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(configs)),
        ("source_overrides", Value::Object(overrides.into_iter().collect())),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{flags:?}: {frames:?}");
        let expected: Vec<_> = diagnostics
            .iter()
            .cloned()
            .map(|mut diagnostic| {
                if !flags.contains(&"-fix") {
                    diagnostic.shift_remove("fixes");
                }
                if !flags.contains(&"-fix-suggestions") {
                    diagnostic.shift_remove("suggestions");
                }
                (1, Value::Object(diagnostic))
            })
            .collect();
        assert_eq!(frames.len(), expected.len(), "{flags:?}: {frames:?}");
        for diagnostic in &expected {
            assert!(frames.contains(diagnostic), "{flags:?}: missing {diagnostic:?}: {frames:?}");
        }
    }
}

#[test]
fn return_await_rejects_invalid_options() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-return-await/invalid.ts")
        .to_string_lossy()
        .into_owned();
    for options in [
        "true",
        "false",
        "42",
        "[]",
        "{}",
        r#"["always"]"#,
        r#"{"option":"always"}"#,
        r#""""#,
        r#""ALWAYS""#,
        r#""unknown""#,
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("return-await".into())),
                            ("options", json::unmarshal(options).unwrap()),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((file.clone(), Value::String("function café() {}".into())))
                        .collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &[]);
        assert_eq!(status, 1, "{options}: {frames:?}");
        assert_eq!(frames.len(), 1, "{options}: {frames:?}");
        assert_eq!(frames[0].0, 0, "{options}: {frames:?}");
    }
}

#[test]
fn strict_void_return_preserves_utf8_contexts_options_scopes_and_flags() {
    let Value::Array(cases) =
        json::unmarshal(include_str!("../fixtures/strict_void_return/regressions.json")).unwrap()
    else {
        panic!()
    };
    let base = std::env::current_dir().unwrap().join("target/lint-strict-void-return-regressions");
    let mut configs = Vec::new();
    let mut overrides = JsonMap::default();
    let mut expected_by_file = Vec::new();
    for case in cases {
        let Value::Object(case) = case else { panic!() };
        let Value::String(name) = &case["name"] else { panic!() };
        let file = base.join(format!("{name}.tsx")).to_string_lossy().into_owned();
        configs.push(protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            (
                "rules",
                Value::Array(vec![protocol::object([
                    ("name", Value::String("strict-void-return".into())),
                    ("options", case["options"].clone()),
                ])]),
            ),
        ]));
        overrides.insert(file.clone(), case["source"].clone());
        expected_by_file.push((file, case["diagnostics"].clone()));
    }
    overrides.insert(
        base.join("tsconfig.json").to_string_lossy().into_owned(),
        Value::String(
            r#"{"compilerOptions":{"strict":true,"target":"esnext","jsx":"preserve"},"include":["*.tsx"]}"#.into(),
        ),
    );
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(configs)),
        ("source_overrides", Value::Object(overrides)),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{flags:?}: {frames:?}");
        let mut count = 0;
        for (file, expected) in &expected_by_file {
            let Value::Array(expected) = expected else { panic!() };
            count += expected.len();
            let actual: Vec<_> = frames
                .iter()
                .filter_map(|(kind, value)| {
                    assert_eq!(*kind, protocol::MessageType::Diagnostic as u8);
                    let Value::Object(diagnostic) = value else { panic!() };
                    (diagnostic["file_path"] == Value::String(file.clone()))
                        .then_some(value.clone())
                })
                .collect();
            let expected: Vec<_> = expected
                .iter()
                .map(|value| {
                    let Value::Object(mut diagnostic) = value.clone() else { panic!() };
                    diagnostic.insert("file_path", Value::String(file.clone()));
                    Value::Object(diagnostic)
                })
                .collect();
            assert_eq!(actual, expected, "{flags:?}: {file}");
        }
        assert_eq!(frames.len(), count, "{flags:?}: {frames:?}");
    }
}

#[test]
fn strict_void_return_rejects_invalid_options() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-strict-void-return-invalid/file.ts")
        .to_string_lossy()
        .into_owned();
    for (options, error) in [
        ("[]", "strict-void-return: options must be an object"),
        ("true", "strict-void-return: options must be an object"),
        ("42", "strict-void-return: options must be an object"),
        (r#""invalid""#, "strict-void-return: options must be an object"),
        (r#"{"allowReturnAny":1}"#, "strict-void-return: allowReturnAny must be a boolean"),
        (r#"{"allowReturnAny":"true"}"#, "strict-void-return: allowReturnAny must be a boolean"),
        (r#"{"allowReturnAny":[]}"#, "strict-void-return: allowReturnAny must be a boolean"),
        (r#"{"allowReturnAny":{}}"#, "strict-void-return: allowReturnAny must be a boolean"),
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("strict-void-return".into())),
                            ("options", json::unmarshal(options).unwrap()),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((
                        file.clone(),
                        Value::String("export {}; const café: () => void = () => 1;".into()),
                    ))
                    .collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &[]);
        assert_eq!(status, 1, "{options}: {frames:?}");
        assert_eq!(frames.len(), 1, "{options}: {frames:?}");
        assert_eq!(frames[0].0, 0);
        let Value::Object(fields) = &frames[0].1 else { panic!() };
        let Value::String(actual) = &fields["error"] else { panic!() };
        assert!(actual.contains(error), "{options}: {actual}");
    }
}

#[test]
fn switch_exhaustiveness_check_preserves_utf8_constraints_options_and_flags() {
    let Value::Array(cases) =
        json::unmarshal(include_str!("../fixtures/switch_exhaustiveness_check/regressions.json"))
            .unwrap()
    else {
        panic!()
    };
    let base = std::env::current_dir()
        .unwrap()
        .join("target/lint-switch-exhaustiveness-check-regressions");
    let mut configs = Vec::new();
    let mut overrides = JsonMap::default();
    let mut expected_by_file = Vec::new();
    for case in cases {
        let Value::Object(case) = case else { panic!() };
        let Value::String(name) = &case["name"] else { panic!() };
        let file = base.join(format!("{name}.ts")).to_string_lossy().into_owned();
        let config = protocol::object([
            ("file_paths", Value::Array(vec![Value::String(file.clone())])),
            (
                "rules",
                Value::Array(vec![protocol::object([
                    ("name", Value::String("switch-exhaustiveness-check".into())),
                    ("options", case["options"].clone()),
                ])]),
            ),
        ]);
        if let Some(Value::String(error)) = case.get("error") {
            let payload = protocol::object([
                ("version", Value::Integer(2)),
                ("configs", Value::Array(vec![config])),
                (
                    "source_overrides",
                    Value::Object(std::iter::once((file, case["source"].clone())).collect()),
                ),
            ]);
            for flags in
                [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
            {
                let (status, frames) = run(&payload, &flags);
                assert_eq!(status, 1, "{flags:?}: {frames:?}");
                assert_eq!(frames.len(), 1, "{flags:?}: {frames:?}");
                assert_eq!(frames[0].0, 0);
                let Value::Object(fields) = &frames[0].1 else { panic!() };
                let Value::String(actual) = &fields["error"] else { panic!() };
                assert!(actual.contains(error), "{flags:?}: {actual}");
            }
            continue;
        }
        configs.push(config);
        overrides.insert(file.clone(), case["source"].clone());
        expected_by_file.push((file, case["expected"].clone()));
    }
    overrides.insert(
        base.join("tsconfig.json").to_string_lossy().into_owned(),
        Value::String(
            r#"{"compilerOptions":{"strict":true,"target":"esnext","types":[]},"include":["*.ts"]}"#.into(),
        ),
    );
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("configs", Value::Array(configs)),
        ("source_overrides", Value::Object(overrides)),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{flags:?}: {frames:?}");
        let mut count = 0;
        for (file, expected) in &expected_by_file {
            let Value::Array(expected) = expected else { panic!() };
            count += expected.len();
            let actual: Vec<_> = frames
                .iter()
                .filter_map(|(kind, value)| {
                    assert_eq!(*kind, protocol::MessageType::Diagnostic as u8);
                    let Value::Object(diagnostic) = value else { panic!() };
                    (diagnostic["file_path"] == Value::String(file.clone()))
                        .then_some(value.clone())
                })
                .collect();
            let expected: Vec<_> = expected
                .iter()
                .map(|value| {
                    let Value::Object(mut diagnostic) = value.clone() else { panic!() };
                    diagnostic.insert("file_path", Value::String(file.clone()));
                    if !flags.contains(&"-fix-suggestions") {
                        diagnostic.shift_remove("suggestions");
                    }
                    Value::Object(diagnostic)
                })
                .collect();
            assert_eq!(actual, expected, "{flags:?}: {file}");
        }
        assert_eq!(frames.len(), count, "{flags:?}: {frames:?}");
    }
}

#[test]
fn switch_exhaustiveness_check_rejects_invalid_options() {
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-switch-exhaustiveness-check/invalid.ts")
        .to_string_lossy()
        .into_owned();
    for options in [
        "true",
        "[]",
        "42",
        r#""invalid""#,
        r#"{"allowDefaultCaseForExhaustiveSwitch":"true"}"#,
        r#"{"considerDefaultExhaustiveForUnions":1}"#,
        r#"{"requireDefaultForNonUnion":[]}"#,
        r#"{"defaultCaseCommentPattern":false}"#,
        r#"{"defaultCaseCommentPattern":{}}"#,
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([
                            ("name", Value::String("switch-exhaustiveness-check".into())),
                            ("options", json::unmarshal(options).unwrap()),
                        ])]),
                    ),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    std::iter::once((
                        file.clone(),
                        Value::String("export {}; switch (true) {}".into()),
                    ))
                    .collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &["-fix", "-fix-suggestions"]);
        assert_eq!(status, 1, "{options}: {frames:?}");
        assert_eq!(frames.len(), 1, "{options}: {frames:?}");
        assert_eq!(frames[0].0, protocol::MessageType::Error as u8);
        let Value::Object(error) = &frames[0].1 else { panic!() };
        let Value::String(error) = &error["error"] else { panic!() };
        assert!(error.starts_with("error running linter: switch-exhaustiveness-check:"), "{error}");
    }
}

#[test]
fn all_pinned_rules_run_together_with_independent_fix_modes() {
    let base = std::env::current_dir().unwrap().join("target/lint-all-rules-integration");
    std::fs::create_dir_all(&base).unwrap();
    let file = base.join("a.ts").to_string_lossy().into_owned();
    let mut overrides = JsonMap::default();
    overrides
        .insert(file.clone(), Value::String(include_str!("../fixtures/all_rules/a.ts").into()));
    overrides.insert(
        base.join("tsconfig.json").to_string_lossy().into_owned(),
        Value::String(r#"{"compilerOptions":{"strict":true,"target":"esnext","module":"commonjs","lib":["esnext","dom"],"types":[]},"include":["*.ts"]}"#.into()),
    );
    let rules = tsrs_lint::registry::BASELINE_RULES
        .iter()
        .map(|&name| protocol::object([("name", Value::String(name.into()))]))
        .collect();
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                ("rules", Value::Array(rules)),
            ])]),
        ),
        ("source_overrides", Value::Object(overrides)),
    ]);
    let Value::Array(expected) =
        json::unmarshal(include_str!("../fixtures/all_rules/diagnostics.json")).unwrap()
    else {
        panic!()
    };
    assert_eq!(expected.len(), 4);
    for (flags, expected) in
        [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
            .into_iter()
            .zip(expected)
    {
        let (status, mut frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{flags:?}: {frames:?}");
        let Value::Array(expected) = expected else { panic!() };
        let mut expected: Vec<_> = expected
            .into_iter()
            .map(|value| {
                let Value::Object(mut diagnostic) = value else { panic!() };
                diagnostic.insert("file_path", Value::String(file.clone()));
                (protocol::MessageType::Diagnostic as u8, Value::Object(diagnostic))
            })
            .collect();
        let order = |(_, value): &(u8, Value)| {
            let Value::Object(diagnostic) = value else { panic!() };
            let Value::Object(message) = &diagnostic["message"] else { panic!() };
            (
                json::marshal(&diagnostic["rule"]).unwrap(),
                json::marshal(&diagnostic["range"]).unwrap(),
                json::marshal(&message["id"]).unwrap(),
            )
        };
        frames.sort_by_key(&order);
        expected.sort_by_key(order);
        assert_eq!(frames, expected, "{flags:?}");
    }
}

#[test]
fn removed_options_link_to_upstream_guidance_only_for_program_diagnostics() {
    let base = std::env::current_dir().unwrap().join("target/lint-removed-options");
    let file = base.join("a.ts").to_string_lossy().into_owned();
    for (options, enhanced) in [
        (r#"{"baseUrl":"."}"#, true),
        (r#"{"outFile":"out.js"}"#, true),
        (r#"{"Please remove it from your configuration.":true}"#, false),
    ] {
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                    ("rules", Value::Array(Vec::new())),
                ])]),
            ),
            (
                "source_overrides",
                Value::Object(
                    [
                        (file.clone(), Value::String("export {};".into())),
                        (
                            base.join("tsconfig.json").to_string_lossy().into_owned(),
                            Value::String(format!(
                                r#"{{"compilerOptions":{options},"files":["a.ts"]}}"#
                            )),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                ),
            ),
        ]);
        let (status, frames) = run(&payload, &[]);
        assert_eq!(status, 0, "{frames:?}");
        assert!(!frames.is_empty(), "{options}");
        for (kind, diagnostic) in frames {
            assert_eq!(kind, 1);
            let Value::Object(diagnostic) = diagnostic else { panic!() };
            let Value::Object(message) = &diagnostic["message"] else { panic!() };
            assert_eq!(message["id"], Value::String("tsconfig-error".into()));
            let Value::String(help) = &message["help"] else { panic!() };
            assert_eq!(
                help.contains("https://github.com/oxc-project/tsgolint/issues/351"),
                enhanced,
                "{help}"
            );
        }
    }
}

#[test]
fn type_diagnostic_rendering_matches_go_utf8_truncation() {
    let Value::Array(cases) =
        json::unmarshal(include_str!("../fixtures/diagnostic_rendering_utf8/regressions.json"))
            .unwrap()
    else {
        panic!()
    };
    let base = std::env::current_dir().unwrap().join("target/lint-type-rendering-utf8");
    let file = base.join("a.ts").to_string_lossy().into_owned();
    for case in cases {
        let Value::Object(case) = case else { panic!() };
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            ("configs", Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                ("rules", Value::Array(vec![protocol::object([("name", case["rule"].clone())])])),
            ])])),
            ("source_overrides", Value::Object([
                (file.clone(), case["source"].clone()),
                (base.join("tsconfig.json").to_string_lossy().into_owned(), Value::String(r#"{"compilerOptions":{"strict":true,"target":"esnext","types":[]},"files":["a.ts"]}"#.into())),
            ].into_iter().collect())),
        ]);
        let Value::Array(expected) = &case["expected"] else { panic!() };
        for (flags, expected) in
            [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
                .into_iter()
                .zip(expected)
        {
            let (status, frames) = run(&payload, &flags);
            assert_eq!(status, 0, "{:?} {flags:?}: {frames:?}", case["name"]);
            let Value::Array(expected) = expected else { panic!() };
            let expected: Vec<_> = expected
                .iter()
                .cloned()
                .map(|value| {
                    let Value::Object(mut diagnostic) = value else { panic!() };
                    diagnostic.insert("file_path", Value::String(file.clone()));
                    (protocol::MessageType::Diagnostic as u8, Value::Object(diagnostic))
                })
                .collect();
            assert_eq!(frames, expected, "{:?} {flags:?}", case["name"]);
        }
    }
}

/// Lints each case with every fix mode and compares the frames with the recorded tsgolint output.
fn assert_matches_recorded_modes(rule: &str, directory: &str, cases: &str) {
    let Value::Array(cases) = json::unmarshal(cases).unwrap() else { panic!() };
    let base = std::env::current_dir().unwrap().join(directory);
    let file = base.join("a.ts").to_string_lossy().into_owned();
    for case in cases {
        let Value::Object(case) = case else { panic!() };
        let payload = protocol::object([
            ("version", Value::Integer(2)),
            ("configs", Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                ("rules", Value::Array(vec![protocol::object([("name", Value::String(rule.into()))])])),
            ])])),
            ("source_overrides", Value::Object([
                (file.clone(), case["source"].clone()),
                (base.join("tsconfig.json").to_string_lossy().into_owned(), Value::String(r#"{"compilerOptions":{"strict":true,"target":"esnext","types":[]},"files":["a.ts"]}"#.into())),
            ].into_iter().collect())),
        ]);
        let Value::Array(expected) = &case["expected"] else { panic!() };
        for (flags, expected) in
            [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
                .into_iter()
                .zip(expected)
        {
            let (status, frames) = run(&payload, &flags);
            assert_eq!(status, 0, "{:?} {flags:?}: {frames:?}", case["name"]);
            let Value::Array(expected) = expected else { panic!() };
            let expected: Vec<_> = expected
                .iter()
                .cloned()
                .map(|value| {
                    let Value::Object(mut diagnostic) = value else { panic!() };
                    diagnostic.insert("file_path", Value::String(file.clone()));
                    (protocol::MessageType::Diagnostic as u8, Value::Object(diagnostic))
                })
                .collect();
            assert_eq!(frames, expected, "{:?} {flags:?}", case["name"]);
        }
    }
}

#[test]
fn type_parameter_reference_traversal_matches_go_terminal_reference_branch() {
    assert_matches_recorded_modes(
        "no-unnecessary-type-parameters",
        "target/lint-type-parameter-references",
        include_str!("../fixtures/type_parameter_references/regressions.json"),
    );
}

#[test]
fn no_useless_default_assignment_keeps_defaults_for_contextual_parameters_with_initializers() {
    assert_matches_recorded_modes(
        "no-useless-default-assignment",
        "target/lint-no-useless-default-assignment",
        include_str!("../fixtures/no_useless_default_assignment/regressions.json"),
    );
}

#[test]
fn parallel_rules_and_type_checking_match_serial_for_independent_modules() {
    let base = std::env::current_dir().unwrap().join("target/lint-parallel-integration");
    let files = (0..24)
        .map(|index| base.join(format!("{index:02}.ts")).to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    let mut overrides = JsonMap::default();
    for file in &files {
        overrides
            .insert(file.clone(), Value::String(include_str!("../fixtures/all_rules/a.ts").into()));
    }
    let rules: Vec<_> = tsrs_lint::registry::BASELINE_RULES
        .iter()
        .copied()
        .map(|name| protocol::object([("name", Value::String(name.into()))]))
        .collect();
    for semantic in [false, true] {
        let input_for = |single_threaded| {
            let mut overrides = overrides.clone();
            overrides.insert(base.join("tsconfig.json").to_string_lossy().into_owned(), Value::String(
                format!(r#"{{"compilerOptions":{{"singleThreaded":{single_threaded},"strict":true,"skipLibCheck":true,"target":"esnext","module":"commonjs","lib":["esnext","dom"],"types":[]}},"include":["*.ts"]}}"#)
            ));
            let payload = protocol::object([
                ("version", Value::Integer(2)),
                ("report_semantic", Value::Bool(semantic)),
                ("report_syntactic", Value::Bool(semantic)),
                (
                    "configs",
                    Value::Array(vec![protocol::object([
                        (
                            "file_paths",
                            Value::Array(files.iter().cloned().map(Value::String).collect()),
                        ),
                        ("rules", Value::Array(rules.clone())),
                    ])]),
                ),
                ("source_overrides", Value::Object(overrides.clone())),
            ]);
            json::marshal(&payload).unwrap()
        };
        let serial_input = input_for(true);
        let input = input_for(false);
        for flags in
            [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
        {
            let (serial_status, serial) =
                run_raw_with_env(&serial_input, &flags, &[("RAYON_NUM_THREADS", "1")]);
            assert_eq!(serial_status, 0, "{serial:?}");
            assert_ne!(serial, [] as [(u8, tsrs_core::json::Value); 0]);
            for threads in ["1", "2", "4", "8", "12"] {
                let (status, parallel) =
                    run_raw_with_env(&input, &flags, &[("RAYON_NUM_THREADS", threads)]);
                assert_eq!(status, 0, "{parallel:?}");
                assert_eq!(
                    parallel, serial,
                    "semantic={semantic}, threads={threads}, flags={flags:?}"
                );
            }
        }
    }
}

// A tsconfig's own `checkers` caps the checkers its program runs with: neither `RAYON_NUM_THREADS` on a one-program
// request nor the split of the thread budget over a two-program request raises it. The checkers come from
// `TSRS_ASSIGNMENT_DUMP`, the checker each file went to, which the one-file program (one checker) does not write.
#[test]
fn tsconfig_checkers_caps_the_scheduled_checker_count() {
    let root = std::env::current_dir().unwrap().join("target/lint-tsconfig-checkers");
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["capped", "small"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    let options = r#""noLib":true,"types":[]"#;
    std::fs::write(
        root.join("capped/tsconfig.json"),
        format!(r#"{{"compilerOptions":{{"checkers":2,{options}}},"include":["*.ts"]}}"#),
    )
    .unwrap();
    std::fs::write(
        root.join("small/tsconfig.json"),
        format!(r#"{{"compilerOptions":{{{options}}},"include":["*.ts"]}}"#),
    )
    .unwrap();
    let mut capped = Vec::new();
    for index in 0..8 {
        let path = root.join(format!("capped/{index}.ts"));
        std::fs::write(&path, format!("export const value{index} = {index};\n")).unwrap();
        capped.push(Value::String(path.to_string_lossy().into_owned()));
    }
    let small = root.join("small/only.ts");
    std::fs::write(&small, "export const only = 0;\n").unwrap();
    let two_programs =
        [capped.clone(), vec![Value::String(small.to_string_lossy().into_owned())]].concat();
    let dump = root.join("assignment").to_string_lossy().into_owned();
    let dump_files = format!("{dump}.files.tsv");
    for (programs, files) in [("one", capped), ("two", two_programs)] {
        let input = json::marshal(&protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(files)),
                    (
                        "rules",
                        Value::Array(vec![protocol::object([(
                            "name",
                            Value::String("no-floating-promises".into()),
                        )])]),
                    ),
                ])]),
            ),
        ]))
        .unwrap();
        for fast in ["0", "1"] {
            let _ = std::fs::remove_file(&dump_files);
            let (status, frames) = run_raw_with_env(
                &input,
                &[],
                &[("RAYON_NUM_THREADS", "8"), ("TSRS_FAST", fast), ("TSRS_ASSIGNMENT_DUMP", &dump)],
            );
            assert_eq!(status, 0, "{frames:?}");
            let checkers: std::collections::BTreeSet<usize> = std::fs::read_to_string(&dump_files)
                .unwrap()
                .lines()
                .map(|line| line.split('\t').nth(6).unwrap().parse().unwrap())
                .collect();
            assert_eq!(checkers, [0, 1].into(), "{programs} program(s), fast={fast}");
        }
    }
}

#[test]
fn source_overrides_resolve_virtual_package_directories_and_glob_roots() {
    let base = std::env::current_dir().unwrap().join("target/lint-virtual-package-resolution");
    let file = base.join("src/a/b/c/d/file.ts").to_string_lossy().into_owned();
    let source = "import type { Fn } from 'virtual-return-types'; export const foo: Fn = () => new Set<any>();";
    let mut overrides = JsonMap::default();
    for (path, text) in [
        ("src/a/b/c/d/file.ts", source),
        (
            "node_modules/return-types/package.json",
            r#"{"name":"return-types","types":"index.d.ts"}"#,
        ),
        ("node_modules/return-types/index.d.ts", "export type Fn = () => Set<string>;"),
        (
            "tsconfig.json",
            r#"{"compilerOptions":{"strict":true,"target":"ES2020","types":[],"paths":{"virtual-return-types":["./node_modules/return-types/index.d.ts"]}},"include":["src/**/*.ts"]}"#,
        ),
    ] {
        overrides
            .insert(base.join(path).to_string_lossy().into_owned(), Value::String(text.into()));
    }
    for index in 0..7 {
        overrides.insert(
            base.join(format!("src/a/b/c/d/control-{index}.ts")).to_string_lossy().into_owned(),
            Value::String("export {};".into()),
        );
    }
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        ("report_semantic", Value::Bool(true)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![protocol::object([(
                        "name",
                        Value::String("no-unsafe-return".into()),
                    )])]),
                ),
            ])]),
        ),
        ("source_overrides", Value::Object(overrides)),
    ]);
    for flags in [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
    {
        let (status, frames) = run(&payload, &flags);
        assert_eq!(status, 0, "{frames:?}");
        assert_eq!(frames.len(), 1, "{frames:?}");
        let Value::Object(diagnostic) = &frames[0].1 else { panic!() };
        assert_eq!(diagnostic["file_path"], Value::String(file.clone()));
        assert_eq!(diagnostic["rule"], Value::String("no-unsafe-return".into()));
        let Value::Object(message) = &diagnostic["message"] else { panic!() };
        assert_eq!(message["id"], Value::String("unsafeReturnAssignment".into()));
    }
}

#[test]
fn unbound_method_accepts_untyped_this_without_panicking() {
    let base = std::env::current_dir().unwrap().join("target/lint-untyped-this");
    let file = base.join("file.ts").to_string_lossy().into_owned();
    for strict in [false, true] {
        for parameter in ["this", "this: any"] {
            let source = format!(
                "export {{}}; class C {{ property = function({parameter}) {{}}; method({parameter}) {{}} }} const c = new C(); const a = c.property; const b = c.method;"
            );
            let overrides = [
                (file.clone(), Value::String(source)),
                (base.join("tsconfig.json").to_string_lossy().into_owned(), Value::String(format!(r#"{{"compilerOptions":{{"strict":{strict},"noLib":true,"types":[]}},"files":["file.ts"]}}"#))),
            ].into_iter().collect();
            let payload = protocol::object([
                ("version", Value::Integer(2)),
                (
                    "configs",
                    Value::Array(vec![protocol::object([
                        ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                        (
                            "rules",
                            Value::Array(vec![protocol::object([(
                                "name",
                                Value::String("unbound-method".into()),
                            )])]),
                        ),
                    ])]),
                ),
                ("source_overrides", Value::Object(overrides)),
            ]);
            for flags in
                [vec![], vec!["-fix"], vec!["-fix-suggestions"], vec!["-fix", "-fix-suggestions"]]
            {
                let (status, frames) = run(&payload, &flags);
                assert_eq!(status, 0, "strict={strict}, parameter={parameter}: {frames:?}");
                assert_eq!(frames.len(), 2, "{frames:?}");
                for (kind, value) in frames {
                    assert_eq!(kind, 1);
                    let Value::Object(diagnostic) = value else { panic!() };
                    assert_eq!(diagnostic["rule"], Value::String("unbound-method".into()));
                    let Value::Object(message) = &diagnostic["message"] else { panic!() };
                    assert_eq!(message["id"], Value::String("unbound".into()));
                }
            }
        }
    }
}

// Sorted "<file under the fixture> <rule or TS code>" for each frame of a run with `env`.
fn reported_ids(input: &str, env: &[(&str, &str)], fixture: &str) -> Vec<String> {
    let (status, frames) = run_raw_with_env(input, &[], env);
    assert_eq!(status, 0);
    let mut found: Vec<String> = frames
        .iter()
        .map(|(_, frame)| {
            let Value::Object(diagnostic) = frame else { panic!() };
            let Value::String(path) = &diagnostic["file_path"] else { panic!() };
            let name = path.rsplit_once(&format!("{fixture}/")).unwrap().1;
            let id = if let Some(Value::String(rule)) = diagnostic.get("rule") {
                rule.clone()
            } else {
                let Value::Object(message) = &diagnostic["message"] else { panic!() };
                let Value::String(id) = &message["id"] else { panic!() };
                id.clone()
            };
            format!("{name} {id}")
        })
        .collect();
    found.sort();
    found
}

fn type_check_payload(files: Vec<Value>) -> String {
    type_check_payload_with_rule(files, "no-floating-promises")
}

fn type_check_payload_with_rule(files: Vec<Value>, rule: &str) -> String {
    json::marshal(&protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(files)),
                (
                    "rules",
                    Value::Array(vec![protocol::object([("name", Value::String(rule.into()))])]),
                ),
            ])]),
        ),
        ("report_syntactic", Value::Bool(true)),
        ("report_semantic", Value::Bool(true)),
    ]))
    .unwrap()
}

fn project_reference_type_check_payload(selected: &[&str]) -> String {
    let root =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/project_references");
    json::marshal(&protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                (
                    "file_paths",
                    Value::Array(
                        selected
                            .iter()
                            .map(|file| {
                                Value::String(root.join(file).to_string_lossy().into_owned())
                            })
                            .collect(),
                    ),
                ),
                ("rules", Value::Array(Vec::new())),
            ])]),
        ),
        ("report_syntactic", Value::Bool(true)),
        ("report_semantic", Value::Bool(true)),
    ]))
    .unwrap()
}

#[test]
fn type_check_uses_transitive_custom_project_options_without_rules() {
    for selected in [
        vec!["app/index.ts", "lib/index.ts"],
        vec!["core/index.ts"],
        vec!["app/index.ts", "tool/index.ts", "lib/index.ts", "core/index.ts"],
    ] {
        let input = project_reference_type_check_payload(&selected);
        let mut expected: Vec<_> = selected.iter().map(|file| format!("{file} TS2322")).collect();
        expected.sort();
        for fast in ["0", "1"] {
            assert_eq!(
                reported_ids(&input, &[("TSRS_FAST", fast)], "project_references"),
                expected,
                "fast={fast}, selected={selected:?}",
            );
        }
    }
}

#[test]
fn type_check_uses_inferred_options_for_files_outside_referenced_configs() {
    let input = project_reference_type_check_payload(&["loose.ts", "lib/excluded.ts"]);
    for fast in ["0", "1"] {
        assert_eq!(
            reported_ids(&input, &[("TSRS_FAST", fast)], "project_references"),
            vec!["lib/excluded.ts TS2322", "loose.ts TS2322"],
            "fast={fast}",
        );
    }
}

// A listed file the program does not type-check (`skipLibCheck` for a declaration file, `noCheck`, `// @ts-nocheck`)
// still reports its syntax errors but no semantic ones, as in tsgolint and `tsrs --noEmit`.
#[test]
fn type_check_skips_files_the_program_options_skip() {
    for (case, option, expected) in [
        ("skip-lib-check", r#""skipLibCheck":true"#, vec!["broken.d.ts TS1138", "index.ts TS2322"]),
        (
            "no-skip-lib-check",
            r#""skipLibCheck":false"#,
            vec!["broken.d.ts TS1138", "index.ts TS2322", "shim.d.ts TS2309"],
        ),
        ("no-check", r#""noCheck":true"#, vec!["broken.d.ts TS1138"]),
    ] {
        let fixture = format!("lint-type-check-skipped-{case}");
        let root = std::env::current_dir().unwrap().join("target").join(&fixture);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("tsconfig.json"),
            format!(
                r#"{{"compilerOptions":{{"module":"commonjs","strict":true,"noEmit":true,"types":[],{option}}}}}"#
            ),
        )
        .unwrap();
        // TS2309: `export =` beside other exports.
        std::fs::write(
            root.join("shim.d.ts"),
            "declare module \"some-lib\" {\n  export interface Options { retries?: number }\n  export default class \
             Lock { constructor(options?: Options) }\n  export = Lock;\n}\n",
        )
        .unwrap();
        std::fs::write(
            root.join("broken.d.ts"),
            "declare function f(a: number,, b: number): void;\n",
        )
        .unwrap();
        std::fs::write(root.join("index.ts"), "export const n: number = \"one\";\n").unwrap();
        std::fs::write(root.join("nocheck.ts"), "// @ts-nocheck\nexport const s: string = 1;\n")
            .unwrap();
        let file = |name: &str| Value::String(root.join(name).to_string_lossy().into_owned());
        let input = type_check_payload(vec![
            file("shim.d.ts"),
            file("broken.d.ts"),
            file("index.ts"),
            file("nocheck.ts"),
        ]);
        for fast in ["0", "1"] {
            assert_eq!(
                reported_ids(&input, &[("TSRS_FAST", fast)], &fixture),
                expected,
                "case={case}, fast={fast}",
            );
        }
    }
}

// With or without the fast preset, semantic reporting covers only the files the payload lists, including a listed
// file outside every tsconfig, as tsgolint does.
#[test]
fn type_check_reports_only_listed_files() {
    let root = std::env::current_dir().unwrap().join("target/lint-check-program");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(
        root.join("tsconfig.json"),
        r#"{"compilerOptions":{"strict":true,"noEmit":true},"include":["*.ts"]}"#,
    )
    .unwrap();
    std::fs::write(root.join("listed.ts"), "export async function f() {}\nf();\n").unwrap();
    std::fs::write(root.join("unlisted.ts"), "export const n: number = 'x';\n").unwrap();
    std::fs::write(root.join("sub/outside.ts"), "export const s: string = 1;\n").unwrap();
    let file = |name: &str| Value::String(root.join(name).to_string_lossy().into_owned());
    let input = type_check_payload(vec![file("listed.ts"), file("sub/outside.ts")]);
    for fast in ["0", "1"] {
        assert_eq!(
            reported_ids(&input, &[("TSRS_FAST", fast)], "lint-check-program"),
            vec!["listed.ts no-floating-promises", "sub/outside.ts TS2322"]
        );
    }
}

// Each listed file's type errors are reported once, though the root program imports every file here: by the program
// it maps to, `sub/b.ts` by `sub/tsconfig.json` and `other/loose.ts`, which no tsconfig includes, by the inferred
// program. The unlisted `lib/u.ts`, which both tsconfig programs import, is not reported.
#[test]
fn type_check_reports_each_file_once() {
    let root = std::env::current_dir().unwrap().join("target/lint-check-program-once");
    for dir in ["sub", "other", "lib"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    let config = r#"{"compilerOptions":{"strict":true,"noEmit":true},"include":["*.ts"]}"#;
    std::fs::write(root.join("tsconfig.json"), config).unwrap();
    std::fs::write(root.join("sub/tsconfig.json"), config).unwrap();
    std::fs::write(
        root.join("listed.ts"),
        "import { b } from './sub/b';\nimport { l } from './other/loose';\nexport const all = [b, l];\n",
    )
    .unwrap();
    std::fs::write(
        root.join("sub/b.ts"),
        "import { u } from '../lib/u';\nexport const b: string = 1;\nexport const c = u;\n",
    )
    .unwrap();
    std::fs::write(root.join("other/loose.ts"), "export const l: string = 1;\n").unwrap();
    std::fs::write(root.join("lib/u.ts"), "export const u: string = 1;\n").unwrap();
    let file = |name: &str| Value::String(root.join(name).to_string_lossy().into_owned());
    let input =
        type_check_payload(vec![file("listed.ts"), file("sub/b.ts"), file("other/loose.ts")]);
    for fast in ["0", "1"] {
        assert_eq!(
            reported_ids(&input, &[("TSRS_FAST", fast)], "lint-check-program-once"),
            vec!["other/loose.ts TS2322", "sub/b.ts TS2322"]
        );
        assert_eq!(
            run_raw_with_env(&input, &[], &[("TSRS_FAST", fast)]),
            run_raw_with_env(&input, &[], &[("TSRS_FAST", fast), ("RAYON_NUM_THREADS", "1")]),
            "fast={fast}"
        );
    }
}

// The program's global diagnostics (here `noLib`'s missing global types) are reported once on its tsconfig, without a
// range, and declaration diagnostics only for the listed files.
#[test]
fn type_check_reports_global_and_declaration_diagnostics() {
    let root = std::env::current_dir().unwrap().join("target/lint-check-program-global");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("tsconfig.json"),
        r#"{"compilerOptions":{"noLib":true,"types":[],"noEmit":true},"include":["*.ts"]}"#,
    )
    .unwrap();
    std::fs::write(root.join("a.ts"), "export const x = 1;\n").unwrap();
    let input =
        type_check_payload(vec![Value::String(root.join("a.ts").to_string_lossy().into_owned())]);
    for fast in ["0", "1"] {
        assert_eq!(
            reported_ids(&input, &[("TSRS_FAST", fast)], "lint-check-program-global"),
            vec!["tsconfig.json TS2318"; 10]
        );
    }

    let root = std::env::current_dir().unwrap().join("target/lint-check-program-declarations");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("tsconfig.json"),
        r#"{"compilerOptions":{"declaration":true,"noEmit":true,"types":[]},"include":["*.ts"]}"#,
    )
    .unwrap();
    let source = "export const make = () => new class {\n  private value = 1;\n};\n";
    std::fs::write(root.join("a.ts"), source).unwrap();
    std::fs::write(root.join("b.ts"), source).unwrap();
    let input =
        type_check_payload(vec![Value::String(root.join("a.ts").to_string_lossy().into_owned())]);
    for fast in ["0", "1"] {
        assert_eq!(
            reported_ids(&input, &[("TSRS_FAST", fast)], "lint-check-program-declarations"),
            vec!["a.ts TS4094"]
        );
    }
}

// Every file is type-checked before rules run on its checker. Comparing `a.ts`'s assignment, the rule resolves the
// union's `take` signatures, whose too-complex parameter union `tsrs --noEmit` reports at `b.ts`'s call. Were the
// rule's query first, the error would have no location and would not be reported.
#[test]
fn type_check_reports_errors_before_rule_queries() {
    let root = std::env::current_dir().unwrap().join("target/lint-check-before-rules");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("tsconfig.json"),
        r#"{"compilerOptions":{"strict":true,"noEmit":true},"include":["*.ts"]}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("a.ts"),
        "interface Box<T> {\n  take(value: { a: T } | { b: T }): void;\n}\nexport type AnyBox =\n  | Box<1> | Box<2> \
         | Box<3> | Box<4> | Box<5> | Box<6> | Box<7> | Box<8> | Box<9>\n  | Box<10> | Box<11> | Box<12> | Box<13> \
         | Box<14> | Box<15> | Box<16> | Box<17>;\nexport declare const box: AnyBox;\nexport const wide: Box<unknown> = \
         box;\n",
    )
    .unwrap();
    std::fs::write(root.join("b.ts"), "import { box } from './a';\nbox.take({ a: 1 } as never);\n")
        .unwrap();
    let file = |name: &str| Value::String(root.join(name).to_string_lossy().into_owned());
    let input =
        type_check_payload_with_rule(vec![file("a.ts"), file("b.ts")], "no-unsafe-enum-assignment");
    for fast in ["0", "1"] {
        for threads in ["1", "4"] {
            assert_eq!(
                reported_ids(
                    &input,
                    &[("TSRS_FAST", fast), ("RAYON_NUM_THREADS", threads)],
                    "lint-check-before-rules"
                ),
                vec!["b.ts TS2590"],
                "fast={fast} threads={threads}",
            );
        }
    }

    // With `noCheck: true`, global diagnostics must still be collected before any rule runs so a rule's type query
    // cannot surface a bogus global TS2590 on `tsconfig.json`.
    let nocheck_root =
        std::env::current_dir().unwrap().join("target/lint-check-before-rules-nocheck");
    std::fs::create_dir_all(&nocheck_root).unwrap();
    std::fs::write(
        nocheck_root.join("tsconfig.json"),
        r#"{"compilerOptions":{"strict":true,"noCheck":true,"noEmit":true},"include":["*.ts"]}"#,
    )
    .unwrap();
    std::fs::copy(root.join("a.ts"), nocheck_root.join("a.ts")).unwrap();
    std::fs::copy(root.join("b.ts"), nocheck_root.join("b.ts")).unwrap();
    let nc_file =
        |name: &str| Value::String(nocheck_root.join(name).to_string_lossy().into_owned());
    for rule in ["no-misused-promises", "no-unsafe-enum-assignment"] {
        let nc_input = type_check_payload_with_rule(vec![nc_file("a.ts"), nc_file("b.ts")], rule);
        for fast in ["0", "1"] {
            for threads in ["1", "4"] {
                assert_eq!(
                    reported_ids(
                        &nc_input,
                        &[("TSRS_FAST", fast), ("RAYON_NUM_THREADS", threads)],
                        "lint-check-before-rules-nocheck"
                    ),
                    Vec::<String>::new(),
                    "rule={rule} fast={fast} threads={threads}",
                );
            }
        }
    }
}

#[test]
fn multi_checker_stealing_and_declarations_match_single_threaded_output() {
    for declaration in [false, true] {
        let dir_name = if declaration {
            "target/lint-multi-checker-parity-decl"
        } else {
            "target/lint-multi-checker-parity"
        };
        let root = std::env::current_dir().unwrap().join(dir_name);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("tsconfig.json"),
            format!(
                r#"{{"compilerOptions":{{"strict":true,"declaration":{declaration},"noEmit":true,"types":[]}},"include":["*.ts"]}}"#
            ),
        )
        .unwrap();
        let mut files_with_rules = Vec::new();
        let mut files_without_rules = Vec::new();
        // Listed declaration file heavy enough to spread files across checkers so `TSRS_SPLIT_FILES=force:2`
        // splits it in both normal and `declaration: true` modes.
        let mut dts_body = String::new();
        for i in 0..1000 {
            std::fmt::Write::write_fmt(
                &mut dts_body,
                format_args!(
                    "export declare const decl{i}: number;\nexport interface DeclI{i} {{ x: number; }}\n"
                ),
            )
            .unwrap();
        }
        std::fs::write(root.join("types.d.ts"), dts_body).unwrap();
        files_without_rules
            .push(Value::String(root.join("types.d.ts").to_string_lossy().into_owned()));
        for i in 0..16 {
            let name = format!("f{i}.ts");
            let body = if i % 4 == 0 {
                format!(
                    "export const make{i} = () => new class {{ private v = {i}; }};\n\
                     export async function run{i}() {{ await {i}; }}\n"
                )
            } else if i % 4 == 1 {
                format!(
                    "export const bad{i}: string = {i};\nexport async function ok{i}() {{ await {i}; }}\n"
                )
            } else {
                format!(
                    "export const plain{i}: number = {i};\nexport const err{i}: boolean = {i};\n"
                )
            };
            std::fs::write(root.join(&name), body).unwrap();
            let path = Value::String(root.join(&name).to_string_lossy().into_owned());
            if i % 2 == 0 {
                files_with_rules.push(path);
            } else {
                files_without_rules.push(path);
            }
        }
        let obj = |entries: Vec<(&str, Value)>| {
            Value::Object(entries.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
        };
        let payload = json::marshal(&obj(vec![
            ("version", Value::Number(2.0)),
            ("report_syntactic", Value::Bool(true)),
            ("report_semantic", Value::Bool(true)),
            (
                "configs",
                Value::Array(vec![
                    obj(vec![
                        ("file_paths", Value::Array(files_with_rules)),
                        (
                            "rules",
                            Value::Array(vec![obj(vec![(
                                "name",
                                Value::String("await-thenable".into()),
                            )])]),
                        ),
                    ]),
                    obj(vec![
                        ("file_paths", Value::Array(files_without_rules)),
                        ("rules", Value::Array(Vec::new())),
                    ]),
                ]),
            ),
        ]))
        .unwrap();
        let stats_path = root.join("split-stats.txt");
        for fast in ["0", "1"] {
            let (status1, frames1) =
                run_raw_with_env(&payload, &[], &[("TSRS_FAST", fast), ("RAYON_NUM_THREADS", "1")]);
            assert_eq!(status1, 0, "declaration={declaration} fast={fast}: {frames1:?}");
            assert!(
                frames1.len() >= 16,
                "declaration={declaration} expected semantic/lint frames: {frames1:?}"
            );
            let _ = std::fs::remove_file(&stats_path);
            let split_env = if fast == "1" {
                format!("force:2,stats:{}", stats_path.display())
            } else {
                "force:2".to_owned()
            };
            for rep in 0..3 {
                let (status4, frames4) = run_raw_with_env(
                    &payload,
                    &[],
                    &[
                        ("TSRS_FAST", fast),
                        ("RAYON_NUM_THREADS", "4"),
                        ("TSRS_SPLIT_FILES", split_env.as_str()),
                    ],
                );
                assert_eq!(
                    status4, 0,
                    "declaration={declaration} fast={fast} rep={rep}: {frames4:?}"
                );
                assert_eq!(frames4, frames1, "declaration={declaration} fast={fast} rep={rep}");
            }
            if fast == "1" {
                let stats = std::fs::read_to_string(&stats_path).unwrap_or_else(|e| {
                    panic!("declaration={declaration}: expected split stats at {stats_path:?}: {e}")
                });
                let split_lines = stats
                    .lines()
                    .filter(|line| line.contains("split check: 1 files, 2 pieces"))
                    .count();
                assert_eq!(
                    split_lines, 3,
                    "declaration={declaration}: expected 3 split check lines, got:\n{stats}"
                );
            }
        }
    }
}

#[test]
fn one_shot_cli_with_unmatched_imports_matches_poison_mode_output() {
    let root = std::env::current_dir().unwrap().join("target/lint-oneshot-unmatched");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("tests")).unwrap();
    std::fs::write(
        root.join("tsconfig.json"),
        r#"{"compilerOptions":{"strict":true,"module":"esnext","moduleResolution":"bundler","noEmit":true,"types":[]},"include":["src/**/*.ts"]}"#,
    )
    .unwrap();
    let app = root.join("src/app.ts");
    let excluded_test = root.join("tests/app.test.ts");
    std::fs::write(
        &app,
        "export const n: number = 1;\nexport const bad: string = n;\nexport async function f() { await n; }\n",
    )
    .unwrap();
    std::fs::write(
        &excluded_test,
        "import { n } from '../src/app';\nexport async function t() { await n; }\n",
    )
    .unwrap();
    let obj = |entries: Vec<(&str, Value)>| {
        Value::Object(entries.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
    };
    let payload = json::marshal(&obj(vec![
        ("version", Value::Number(2.0)),
        ("report_syntactic", Value::Bool(true)),
        ("report_semantic", Value::Bool(true)),
        (
            "configs",
            Value::Array(vec![obj(vec![
                (
                    "file_paths",
                    Value::Array(vec![
                        Value::String(app.to_string_lossy().into_owned()),
                        Value::String(excluded_test.to_string_lossy().into_owned()),
                    ]),
                ),
                (
                    "rules",
                    Value::Array(vec![obj(vec![("name", Value::String("await-thenable".into()))])]),
                ),
            ])]),
        ),
    ]))
    .unwrap();
    let (status_oneshot, frames_oneshot) =
        run_raw_with_env(&payload, &[], &[("TSRS_ARENA_POISON", "0"), ("RAYON_NUM_THREADS", "4")]);
    let (status_poison, frames_poison) =
        run_raw_with_env(&payload, &[], &[("TSRS_ARENA_POISON", "1"), ("RAYON_NUM_THREADS", "4")]);
    assert_eq!(status_oneshot, 0, "{frames_oneshot:?}");
    assert_eq!(status_poison, 0, "{frames_poison:?}");
    assert_eq!(frames_oneshot, frames_poison);
    assert_eq!(
        frames_oneshot.len(),
        3,
        "expected TS2322 + 2 await-thenable frames: {frames_oneshot:?}"
    );
}

#[test]
fn no_floating_promises_allow_for_known_safe_calls_checks_promises_only() {
    let root = std::env::current_dir().unwrap().join("target/lint-floating-safe-calls");
    std::fs::create_dir_all(root.join("node_modules/safe-pkg")).unwrap();
    std::fs::create_dir_all(root.join("node_modules/other-pkg")).unwrap();
    std::fs::write(
        root.join("tsconfig.json"),
        r#"{"compilerOptions":{"strict":true,"module":"esnext","moduleResolution":"bundler","noEmit":true}}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("node_modules/safe-pkg/package.json"),
        r#"{"name":"safe-pkg","types":"./index.d.ts"}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("node_modules/safe-pkg/index.d.ts"),
        "export declare function run(): Promise<void>;\nexport declare function sync(): void;\n",
    )
    .unwrap();
    std::fs::write(
        root.join("node_modules/other-pkg/package.json"),
        r#"{"name":"other-pkg","types":"./index.d.ts"}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("node_modules/other-pkg/index.d.ts"),
        "export declare function run(): Promise<void>;\nexport declare function sync(): void;\n",
    )
    .unwrap();
    let file = root.join("index.ts");
    std::fs::write(
        &file,
        "import { run as safeRun, sync as safeSync } from 'safe-pkg';\n\
         import { run as otherRun, sync as otherSync } from 'other-pkg';\n\
         safeSync();\n\
         otherSync();\n\
         safeRun();\n\
         otherRun();\n",
    )
    .unwrap();
    let obj = |entries: Vec<(&str, Value)>| {
        Value::Object(entries.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
    };
    let payload = json::marshal(&obj(vec![
        ("version", Value::Number(2.0)),
        (
            "configs",
            Value::Array(vec![obj(vec![
                (
                    "file_paths",
                    Value::Array(vec![Value::String(file.to_string_lossy().into_owned())]),
                ),
                (
                    "rules",
                    Value::Array(vec![obj(vec![
                        ("name", Value::String("no-floating-promises".into())),
                        (
                            "options",
                            json::unmarshal(
                                r#"{"allowForKnownSafeCalls":[{"from":"package","name":["run","sync"],"package":"safe-pkg"}]}"#,
                            )
                            .unwrap(),
                        ),
                    ])]),
                ),
            ])]),
        ),
    ]))
    .unwrap();
    let (status, frames) = run_raw_with_env(&payload, &[], &[]);
    assert_eq!(status, 0, "{frames:?}");
    let reported = frames
        .iter()
        .filter(|(_, value)| {
            let Value::Object(diag) = value else { return false };
            diag.get("rule") == Some(&Value::String("no-floating-promises".into()))
        })
        .count();
    assert_eq!(reported, 1, "only otherRun() should report: {frames:?}");
}

#[test]
fn enum_assignments_keep_primitive_augmentations_and_enum_identities() {
    let root = std::env::current_dir().unwrap().join("target/lint-enum-primitive-members");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("tsconfig.json"),
        r#"{"compilerOptions":{"strict":true,"target":"esnext","types":[],"noEmit":true},"include":["*.ts"]}"#,
    )
    .unwrap();
    let file = root.join("a.ts");
    let source = "enum First { One = 'one' }\n\
        enum Second { One = 'one' }\n\
        enum NumberFirst { One = 1 }\n\
        enum NumberSecond { One = 1 }\n\
        interface Number { readonly marker: First; }\n\
        interface String { readonly marker: Second; }\n\
        declare const n: number;\n\
        const cross: string = n;\n\
        const first: First = Second.One;\n\
        const numeric: NumberFirst = NumberSecond.One;\n\
        const stringLiteral: 'a' = 'b';\n\
        const numberLiteral: 1 = 2;\n\
        const booleanLiteral: true = false;\n\
        const bigintLiteral: 1n = 2n;\n\
        declare const symbolValue: unique symbol;\n\
        const symbolTarget: unique symbol = symbolValue;\n";
    std::fs::write(&file, source).unwrap();
    for fast in ["0", "1"] {
        for semantic in [false, true] {
            let mut payload = json::unmarshal(&type_check_payload_with_rule(
                vec![Value::String(file.to_string_lossy().into_owned())],
                "no-unsafe-enum-assignment",
            ))
            .unwrap();
            let Value::Object(fields) = &mut payload else { panic!() };
            fields.insert("report_semantic", Value::Bool(semantic));
            let (status, frames) =
                run_raw_with_env(&json::marshal(&payload).unwrap(), &[], &[("TSRS_FAST", fast)]);
            assert_eq!(status, 0, "{frames:?}");
            let diagnostics: Vec<_> = frames
                .iter()
                .filter_map(|(_, value)| {
                    let Value::Object(diagnostic) = value else { panic!() };
                    (diagnostic.get("rule")
                        == Some(&Value::String("no-unsafe-enum-assignment".into())))
                    .then_some(diagnostic)
                })
                .collect();
            assert_eq!(diagnostics.len(), 3, "fast={fast}, semantic={semantic}: {frames:?}");
            for (diagnostic, text) in diagnostics.iter().zip([
                "cross: string = n",
                "first: First = Second.One",
                "numeric: NumberFirst = NumberSecond.One",
            ]) {
                let start = source.find(text).unwrap();
                let end = start + text.len();
                assert_eq!(
                    diagnostic["range"],
                    json::unmarshal(&format!(r#"{{"pos":{start},"end":{end}}}"#)).unwrap(),
                );
                let Value::Object(message) = &diagnostic["message"] else { panic!() };
                assert_eq!(message["id"], Value::String("unsafeEnumAssignment".into()));
            }
        }
    }
}

#[test]
fn run_external_code_lints_content_mapped_projects() {
    // testdata/contentmapper/types with its mapper installed, as tools/contentmapper-e2e.sh runs it. The mapper puts a
    // synthesized header before a.vue's text, so a.vue's error has another position in the virtual text, and
    // index.ts's error needs the types a.vue exports. tsgo reports `src/a.vue(1,14)` and `src/index.ts(2,7)`.
    let fixtures =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/contentmapper");
    let base = std::env::current_dir().unwrap().join("target/lint-content-mappers");
    for (from, to) in [
        ("types/tsconfig.json", "tsconfig.json"),
        ("types/src/a.vue", "src/a.vue"),
        ("types/src/index.ts", "src/index.ts"),
        ("header-mapper/package.json", "node_modules/header-mapper/package.json"),
        ("header-mapper/mapper.mjs", "node_modules/header-mapper/mapper.mjs"),
    ] {
        let to = base.join(to);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(fixtures.join(from), to).unwrap();
    }
    let files =
        ["src/a.vue", "src/index.ts"].map(|file| base.join(file).to_string_lossy().into_owned());
    let input = json::marshal(&protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(files.iter().cloned().map(Value::String).collect())),
                ("rules", Value::Array(Vec::new())),
            ])]),
        ),
        ("report_semantic", Value::Bool(true)),
    ]))
    .unwrap();
    let diagnostics = |flags: &[&str], env: &[(&str, &str)]| {
        let (status, frames) = run_raw_with_env(&input, flags, env);
        assert_eq!(status, 0, "{frames:?}");
        frames
            .into_iter()
            .map(|(_, value)| {
                let Value::Object(diagnostic) = value else { panic!("{value:?}") };
                diagnostic
            })
            .collect::<Vec<_>>()
    };

    // Without the flag TypeScript drops the mappers and reports TS18068. tsrs-lint does not report that error and lints
    // the program without the mappers: index.ts is checked (it cannot resolve a.vue), and a.vue, which no mapper
    // transforms, is not linted.
    let without = diagnostics(&[], &[]);
    assert!(
        without.iter().all(|diagnostic| {
            let Value::Object(message) = &diagnostic["message"] else { panic!("{diagnostic:?}") };
            message["id"] != Value::String("tsconfig-error".into())
        }),
        "{without:?}"
    );
    assert!(
        without.iter().all(|diagnostic| diagnostic["file_path"] != Value::String(files[0].clone())),
        "{without:?}"
    );
    assert!(
        without.iter().any(|diagnostic| diagnostic["file_path"] == Value::String(files[1].clone())),
        "{without:?}"
    );

    let expected = [(0, "count"), (1, "total")].map(|(index, name)| {
        let text = std::fs::read_to_string(&files[index]).unwrap();
        let pos = text.find(name).unwrap();
        (Value::String(files[index].clone()), (pos, pos + name.len()))
    });
    for (flags, env) in
        [(&["--runExternalCode"][..], &[][..]), (&[], &[("TSRS_LINT_RUN_EXTERNAL_CODE", "1")])]
    {
        let actual = diagnostics(flags, env)
            .iter()
            .map(|diagnostic| {
                let Value::Object(message) = &diagnostic["message"] else {
                    panic!("{diagnostic:?}")
                };
                assert_eq!(message["id"], Value::String("TS2322".into()), "{diagnostic:?}");
                let Value::Object(range) = &diagnostic["range"] else { panic!("{diagnostic:?}") };
                let [Value::Number(pos), Value::Number(end)] = [&range["pos"], &range["end"]]
                else {
                    panic!("{diagnostic:?}")
                };
                (diagnostic["file_path"].clone(), (*pos as usize, *end as usize))
            })
            .collect::<Vec<_>>();
        assert_eq!(actual, expected, "{flags:?} {env:?}");
    }
}

// Writes `files` under `target/<name>`, with testdata/contentmapper/header-mapper installed beside them.
fn write_header_mapper_project(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
    let mapper = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/contentmapper/header-mapper");
    let base = std::env::current_dir().unwrap().join("target").join(name);
    let _ = std::fs::remove_dir_all(&base);
    for file in ["package.json", "mapper.mjs"] {
        let to = base.join("node_modules/header-mapper").join(file);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(mapper.join(file), to).unwrap();
    }
    for (to, text) in files {
        let to = base.join(to);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::write(to, text).unwrap();
    }
    base
}

// The semantic diagnostics of `files` as (file under `base`, id, the text of the range, or a tsconfig error's help).
fn semantic_diagnostics_under(
    base: &std::path::Path,
    files: &[&str],
    flags: &[&str],
    env: &[(&str, &str)],
) -> Vec<(String, String, String)> {
    let base = tsrs_core::tspath::normalize_slashes(&base.to_string_lossy());
    let input = json::marshal(&protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                (
                    "file_paths",
                    Value::Array(
                        files.iter().map(|file| Value::String(format!("{base}/{file}"))).collect(),
                    ),
                ),
                ("rules", Value::Array(Vec::new())),
            ])]),
        ),
        ("report_semantic", Value::Bool(true)),
    ]))
    .unwrap();
    let (status, frames) = run_raw_with_env(&input, flags, env);
    assert_eq!(status, 0, "{frames:?}");
    frames
        .into_iter()
        .map(|(_, value)| {
            let Value::Object(diagnostic) = value else { panic!("{value:?}") };
            let Value::String(path) = &diagnostic["file_path"] else { panic!("{diagnostic:?}") };
            let Value::Object(message) = &diagnostic["message"] else { panic!("{diagnostic:?}") };
            let Value::String(id) = &message["id"] else { panic!("{diagnostic:?}") };
            let detail = if let Some(Value::String(help)) = message.get("help") {
                help.clone()
            } else {
                let Value::Object(range) = &diagnostic["range"] else { panic!("{diagnostic:?}") };
                let [Value::Number(pos), Value::Number(end)] = [&range["pos"], &range["end"]]
                else {
                    panic!("{diagnostic:?}")
                };
                std::fs::read_to_string(path).unwrap()[*pos as usize..*end as usize].to_owned()
            };
            let file = path.strip_prefix(&format!("{base}/")).unwrap_or(path).to_owned();
            (file, id.clone(), detail)
        })
        .collect()
}

#[test]
fn run_external_code_maps_a_referenced_projects_files_with_its_own_content_mappers() {
    // #1429: the root tsconfig has no content mappers of its own and includes app/main.ts, which imports a file that
    // `app`'s mappers map. Linting a root file reported `app`'s mappers as needing `--runExternalCode` even with the
    // flag, as only the root's mappers were opened. uses.ts needs the types the mapped App.vue exports.
    let base = write_header_mapper_project(
        "lint-referenced-content-mappers",
        &[
            (
                "tsconfig.json",
                r#"{ "compilerOptions": { "strict": true, "types": [] }, "references": [{ "path": "./app" }] }"#,
            ),
            (
                "app/tsconfig.json",
                r#"{
  "compilerOptions": { "composite": true, "strict": true, "types": [] },
  "contentMappers": [{ "package": "header-mapper", "extensions": [".vue"] }]
}"#,
            ),
            ("app/main.ts", "import './App.vue'\n"),
            ("app/App.vue", "export const count = 3\n"),
            ("test.ts", "export const x = 1\n"),
            (
                "uses.ts",
                "import { count } from './app/App.vue'\nexport const total: string = count\n",
            ),
        ],
    );
    let files = ["test.ts", "uses.ts"];

    // Without the flag, `app/App.vue` gets an empty placeholder and TS18068 does not stop the program: `test.ts` is
    // clean, and `uses.ts` sees the empty non-module placeholder.
    assert_eq!(semantic_diagnostics_under(&base, &["test.ts"], &[], &[]), []);
    assert_eq!(
        semantic_diagnostics_under(&base, &files, &[], &[]),
        [("uses.ts".into(), "TS2306".into(), "'./app/App.vue'".into())],
    );
    for (flags, env) in
        [(&["--runExternalCode"][..], &[][..]), (&[], &[("TSRS_LINT_RUN_EXTERNAL_CODE", "1")])]
    {
        assert_eq!(
            semantic_diagnostics_under(&base, &["test.ts"], flags, env),
            [],
            "test.ts only {flags:?} {env:?}"
        );
        assert_eq!(
            semantic_diagnostics_under(&base, &files, flags, env),
            [("uses.ts".into(), "TS2322".into(), "total".into())],
            "{flags:?} {env:?}"
        );
    }
}

#[test]
fn run_external_code_maps_files_with_the_mappers_of_the_root_and_its_transitive_references() {
    // The root maps `.bar` files with its own mapper and reaches `app`, whose mapper maps `.vue`, through `mid`,
    // which `app` references back. Disjoint extensions ensure `app/App.vue` is routed to `app`'s mapper project.
    let base = write_header_mapper_project(
        "lint-transitive-referenced-content-mappers",
        &[
            (
                "tsconfig.json",
                r#"{
  "compilerOptions": { "strict": true, "types": [] },
  "files": ["uses.ts"],
  "contentMappers": [{ "package": "header-mapper", "extensions": [".bar"] }],
  "references": [{ "path": "./mid" }]
}"#,
            ),
            (
                "mid/tsconfig.json",
                r#"{ "compilerOptions": { "composite": true, "types": [] }, "files": ["mid.ts"], "references": [{ "path": "../app" }] }"#,
            ),
            ("mid/mid.ts", "export const m = 1\n"),
            (
                "app/tsconfig.json",
                r#"{
  "compilerOptions": { "composite": true, "strict": true, "types": [] },
  "contentMappers": [{ "package": "header-mapper", "extensions": [".vue"] }],
  "references": [{ "path": "../mid" }]
}"#,
            ),
            ("app/App.vue", "export const count = 3\n"),
            ("root.bar", "export const label = 'items'\n"),
            (
                "uses.ts",
                "import { count } from './app/App.vue'\nimport { label } from './root.bar'\n\
                 export const a: string = count\nexport const b: number = label\n",
            ),
        ],
    );

    assert_eq!(
        semantic_diagnostics_under(&base, &["uses.ts"], &["--runExternalCode"], &[]),
        [
            ("uses.ts".into(), "TS2322".into(), "a".into()),
            ("uses.ts".into(), "TS2322".into(), "b".into())
        ]
    );
}

#[test]
fn run_external_code_maps_root_files_when_a_reference_cycles_back_to_root() {
    // A referenced project cycling back to the root config must reuse the root's own command line rather than
    // parsing a second copy whose mappers are skipped by `new_content_mapper_projects`.
    let base = write_header_mapper_project(
        "lint-root-cycle-content-mappers",
        &[
            (
                "tsconfig.json",
                r#"{
  "compilerOptions": { "composite": true, "strict": true, "types": [] },
  "contentMappers": [{ "package": "header-mapper", "extensions": [".bar"] }],
  "include": ["uses.ts", "root.bar"],
  "references": [{ "path": "./app" }]
}"#,
            ),
            (
                "app/tsconfig.json",
                r#"{
  "compilerOptions": { "composite": true, "strict": true, "types": [] },
  "contentMappers": [{ "package": "header-mapper", "extensions": [".vue"] }],
  "references": [{ "path": ".." }]
}"#,
            ),
            ("app/App.vue", "export const count = 3\n"),
            ("root.bar", "export const label = 'items'\n"),
            (
                "uses.ts",
                "import { count } from './app/App.vue'\nimport { label } from './root.bar'\n\
                 export const a: string = count\nexport const b: number = label\n",
            ),
        ],
    );

    assert_eq!(
        semantic_diagnostics_under(&base, &["uses.ts"], &["--runExternalCode"], &[]),
        [
            ("uses.ts".into(), "TS2322".into(), "a".into()),
            ("uses.ts".into(), "TS2322".into(), "b".into())
        ]
    );
}

#[test]
fn a_content_mapper_that_cannot_be_initialized_is_reported_with_the_reason() {
    // The help of TS18099 had only its first line, "could not be initialized", so a mapper process that exited
    // looked like a mapper that timed out. The help has the message chain, as `tsc` prints it. A command that is not
    // in PATH gives the same reason in each run; a process that exits races with the close that records its exit
    // code. Needs no `node`: the mapper never starts.
    let fixtures =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/contentmapper");
    let base = std::env::current_dir().unwrap().join("target/lint-uninitialized-content-mapper");
    let _ = std::fs::remove_dir_all(&base);
    let tsconfig = std::fs::read_to_string(fixtures.join("types/tsconfig.json"))
        .unwrap()
        .replace("header-mapper", "missing-command-mapper");
    let package = r#"{"name":"missing-command-mapper","version":"1.0.0","typescript":{"contentMapper":{"exec":["tsrs-lint-test-missing-command"]}}}"#;
    for (to, text) in [
        ("tsconfig.json", tsconfig),
        ("src/a.vue", std::fs::read_to_string(fixtures.join("types/src/a.vue")).unwrap()),
        ("src/index.ts", std::fs::read_to_string(fixtures.join("types/src/index.ts")).unwrap()),
        ("node_modules/missing-command-mapper/package.json", package.to_owned()),
    ] {
        let to = base.join(to);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::write(to, text).unwrap();
    }
    let files = ["src/a.vue", "src/index.ts"]
        .map(|file| Value::String(base.join(file).to_string_lossy().into_owned()));
    let input = json::marshal(&protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(files.to_vec())),
                ("rules", Value::Array(Vec::new())),
            ])]),
        ),
    ]))
    .unwrap();
    let (status, frames) = run_raw(&input, &["--runExternalCode"]);
    assert_eq!(status, 0, "{frames:?}");
    let [(_, Value::Object(diagnostic))] = frames.as_slice() else { panic!("{frames:?}") };
    let Value::Object(message) = &diagnostic["message"] else { panic!("{diagnostic:?}") };
    assert_eq!(message["id"], Value::String("tsconfig-error".into()));
    let path = if cfg!(windows) { "%PATH%" } else { "$PATH" };
    assert_eq!(
        message["help"],
        Value::String(format!(
            "The content mapper 'missing-command-mapper' could not be initialized.\n  \
             The content mapper command 'tsrs-lint-test-missing-command' could not be started: \
             exec: \"tsrs-lint-test-missing-command\": executable file not found in {path}"
        ))
    );
}

#[test]
fn type_directive_declarations_use_the_configured_program_without_capturing_loose_files() {
    let fixture = "lint-type-directive-declarations";
    let root = std::env::current_dir().unwrap().join("target").join(fixture);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("tsconfig.json"),
        r#"{
            "compilerOptions": {
                "lib": ["ES2023"],
                "types": ["./worker-configuration.d.ts", "./ambient"],
                "skipLibCheck": true,
                "noEmit": true
            },
            "include": ["src"]
        }"#,
    )
    .unwrap();
    std::fs::write(root.join("src/index.ts"), "export {};").unwrap();
    std::fs::write(root.join("worker-configuration.d.ts"), "declare var onmessage: never;")
        .unwrap();
    std::fs::write(root.join("ambient.d.ts"), "declare var onerror: never;").unwrap();
    std::fs::write(root.join("loose.d.ts"), "declare var onload: never;").unwrap();
    let file = |name: &str| Value::String(root.join(name).to_string_lossy().into_owned());
    let worker = file("worker-configuration.d.ts");
    let alone = type_check_payload(vec![worker.clone()]);
    let together = type_check_payload(vec![
        worker,
        file("src/index.ts"),
        file("ambient.d.ts"),
        file("loose.d.ts"),
    ]);
    for fast in ["0", "1"] {
        let env = &[("TSRS_FAST", fast)];
        assert_eq!(reported_ids(&alone, env, fixture), Vec::<String>::new());
        assert_eq!(reported_ids(&together, env, fixture), vec!["loose.d.ts TS2403"]);
    }
}

#[test]
fn type_directives_follow_project_references_but_explicit_roots_take_precedence() {
    let fixture = "lint-type-directive-references";
    let root = std::env::current_dir().unwrap().join("target").join(fixture);
    std::fs::create_dir_all(root.join("types")).unwrap();
    std::fs::write(
        root.join("tsconfig.json"),
        r#"{"files":[],"references":[{"path":"./worker.json"},{"path":"./browser.json"}]}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("worker.json"),
        r#"{
            "compilerOptions": {
                "lib": ["ES2023"],
                "typeRoots": ["./types"],
                "types": ["worker", "browser"],
                "noEmit": true
            },
            "files": ["index.ts"]
        }"#,
    )
    .unwrap();
    std::fs::write(root.join("index.ts"), "export {};").unwrap();
    std::fs::write(root.join("browser.json"), r#"{"files":["types/browser.d.ts"]}"#).unwrap();
    for name in ["worker", "browser"] {
        std::fs::write(root.join(format!("types/{name}.d.ts")), "export type Host = Window;")
            .unwrap();
    }
    let file = |name: &str| Value::String(root.join(name).to_string_lossy().into_owned());
    let input = type_check_payload(vec![file("types/worker.d.ts"), file("types/browser.d.ts")]);
    assert_eq!(reported_ids(&input, &[], fixture), vec!["types/worker.d.ts TS2304"]);
}

#[test]
fn extension_shadowed_imported_file_uses_configured_program_and_unimported_falls_back() {
    let root = std::env::current_dir().unwrap().join("target/lint-extension-shadowed-tsx");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("tsconfig.json"),
        r#"{
  "compilerOptions": {
    "target": "ES2022",
    "module": "Preserve",
    "moduleResolution": "bundler",
    "jsx": "react-jsx",
    "strict": true,
    "noEmit": true,
    "allowImportingTsExtensions": true,
    "noUncheckedIndexedAccess": true
  },
  "include": ["src"]
}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("src/router.ts"),
        "export interface Register {}\n\
         type SearchFn = Register extends { readonly search: infer S } ? (prev: S) => S : unknown;\n\
         export const navigate = (_opts: { readonly search: SearchFn }): void => {};\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/register.ts"),
        "declare module \"./router.ts\" {\n  interface Register {\n    readonly search: { readonly q: string };\n  }\n}\nexport {};\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/entry.ts"),
        "import { view } from \"./widget.tsx\";\nexport const run = (): void => { view(); };\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/widget.ts"),
        "export const helper = (s: { readonly q: string }) => s;\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/widget.tsx"),
        "import { navigate } from \"./router.ts\";\n\
         import { helper } from \"./widget.ts\";\n\
         export const view = (): void => {\n  navigate({ search: (prev) => helper(prev) });\n};\n\
         const arr: string[] = [];\n\
         export const first: string = arr[0];\n",
    )
    .unwrap();
    // Same-stem `.tsx` sibling that is NOT imported by the program: must fall back to the
    // inferred program (where `noUncheckedIndexedAccess` is off, so `arr[0]` is not TS2322).
    std::fs::write(root.join("src/orphan.ts"), "export const keep = 1;\n").unwrap();
    std::fs::write(
        root.join("src/orphan.tsx"),
        "const arr: string[] = [];\nexport const first: string = arr[0];\n",
    )
    .unwrap();

    let file = |name: &str| Value::String(root.join(name).to_string_lossy().into_owned());
    let payload_for = |files: Vec<Value>| {
        json::marshal(&protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(files)),
                    ("rules", Value::Array(Vec::new())),
                ])]),
            ),
            ("report_syntactic", Value::Bool(true)),
            ("report_semantic", Value::Bool(true)),
        ]))
        .unwrap()
    };

    let all_files = vec![
        file("src/entry.ts"),
        file("src/orphan.ts"),
        file("src/orphan.tsx"),
        file("src/register.ts"),
        file("src/router.ts"),
        file("src/widget.ts"),
        file("src/widget.tsx"),
    ];
    for input in [payload_for(all_files), payload_for(vec![file("src/widget.tsx")])] {
        for fast in ["0", "1"] {
            assert_eq!(
                reported_ids(&input, &[("TSRS_FAST", fast)], "lint-extension-shadowed-tsx"),
                vec!["src/widget.tsx TS2322"],
                "fast={fast}"
            );
        }
    }
    for fast in ["0", "1"] {
        assert_eq!(
            reported_ids(
                &payload_for(vec![file("src/orphan.tsx")]),
                &[("TSRS_FAST", fast)],
                "lint-extension-shadowed-tsx",
            ),
            Vec::<String>::new(),
            "fast={fast}"
        );
    }
}

#[test]
fn extension_shadowed_unimported_file_falls_back_when_config_or_program_has_diagnostics() {
    let payload_for = |files: Vec<Value>| {
        json::marshal(&protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    ("file_paths", Value::Array(files)),
                    ("rules", Value::Array(Vec::new())),
                ])]),
            ),
            ("report_semantic", Value::Bool(true)),
        ]))
        .unwrap()
    };

    // Config error (unknown compiler option): linting only the unimported shadowed file falls back
    // to the inferred program without surfacing a tsconfig-error; linting a direct file too still
    // reports the config error without dropping the shadowed file.
    let bad_config = std::env::current_dir().unwrap().join("target/lint-shadowed-bad-config");
    let _ = std::fs::remove_dir_all(&bad_config);
    std::fs::create_dir_all(bad_config.join("src")).unwrap();
    std::fs::write(
        bad_config.join("tsconfig.json"),
        r#"{"compilerOptions":{"unknownOption":true},"include":["src"]}"#,
    )
    .unwrap();
    std::fs::write(bad_config.join("src/orphan.ts"), "export const keep = 1;\n").unwrap();
    std::fs::write(bad_config.join("src/orphan.tsx"), "export const n: number = \"x\";\n").unwrap();
    let bad_file = |name: &str| Value::String(bad_config.join(name).to_string_lossy().into_owned());
    assert_eq!(
        reported_ids(
            &payload_for(vec![bad_file("src/orphan.tsx")]),
            &[],
            "lint-shadowed-bad-config"
        ),
        vec!["src/orphan.tsx TS2322"],
    );
    assert_eq!(
        reported_ids(
            &payload_for(vec![bad_file("src/orphan.ts"), bad_file("src/orphan.tsx")]),
            &[],
            "lint-shadowed-bad-config",
        ),
        vec!["src/orphan.tsx TS2322", "tsconfig.json tsconfig-error"],
    );

    // Program diagnostic (composite project importing a shadowed file triggers TS6307):
    // linting only an unimported shadowed sibling must not emit the program diagnostic and must
    // still check the file in the inferred program; linting both still reports both.
    let composite = std::env::current_dir().unwrap().join("target/lint-shadowed-composite-diag");
    let _ = std::fs::remove_dir_all(&composite);
    std::fs::create_dir_all(composite.join("src")).unwrap();
    std::fs::write(
        composite.join("tsconfig.json"),
        r#"{"compilerOptions":{"composite":true,"jsx":"react-jsx","allowImportingTsExtensions":true,"emitDeclarationOnly":true},"include":["src"]}"#,
    )
    .unwrap();
    std::fs::write(
        composite.join("src/entry.ts"),
        "import { x } from \"./widget.tsx\";\nexport const y = x;\n",
    )
    .unwrap();
    std::fs::write(composite.join("src/widget.ts"), "export const w = 1;\n").unwrap();
    std::fs::write(composite.join("src/widget.tsx"), "export const x = 2;\n").unwrap();
    std::fs::write(composite.join("src/orphan.ts"), "export const keep = 1;\n").unwrap();
    std::fs::write(composite.join("src/orphan.tsx"), "export const n: number = \"x\";\n").unwrap();
    let comp_file = |name: &str| Value::String(composite.join(name).to_string_lossy().into_owned());
    assert_eq!(
        reported_ids(
            &payload_for(vec![comp_file("src/orphan.tsx")]),
            &[],
            "lint-shadowed-composite-diag",
        ),
        vec!["src/orphan.tsx TS2322"],
    );
    let both = reported_ids(
        &payload_for(vec![comp_file("src/entry.ts"), comp_file("src/orphan.tsx")]),
        &[],
        "lint-shadowed-composite-diag",
    );
    assert!(both.iter().any(|entry| entry == "src/orphan.tsx TS2322"), "{both:?}");
    assert!(both.iter().any(|entry| entry.ends_with(" tsconfig-error")), "{both:?}");
}

#[test]
fn content_mapper_diagnostics_use_the_mapper_diagnostic_source_prefix() {
    let fixtures =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/contentmapper");
    let collect_reported = |files: &[String]| {
        let input = json::marshal(&protocol::object([
            ("version", Value::Integer(2)),
            (
                "configs",
                Value::Array(vec![protocol::object([
                    (
                        "file_paths",
                        Value::Array(files.iter().cloned().map(Value::String).collect()),
                    ),
                    ("rules", Value::Array(Vec::new())),
                ])]),
            ),
            ("report_syntactic", Value::Bool(true)),
            ("report_semantic", Value::Bool(true)),
        ]))
        .unwrap();
        let (status, frames) = run_raw(&input, &["--runExternalCode"]);
        assert_eq!(status, 0, "{frames:?}");
        frames
            .into_iter()
            .map(|(_, value)| {
                let Value::Object(diagnostic) = value else { panic!("{value:?}") };
                let Value::String(file_path) = &diagnostic["file_path"] else {
                    panic!("{diagnostic:?}")
                };
                let Value::String(category) = &diagnostic["category"] else {
                    panic!("{diagnostic:?}")
                };
                assert_eq!(category, "error", "{diagnostic:?}");
                let Value::Object(message) = &diagnostic["message"] else {
                    panic!("{diagnostic:?}")
                };
                let Value::String(id) = &message["id"] else { panic!("{diagnostic:?}") };
                let Value::String(description) = &message["description"] else {
                    panic!("{diagnostic:?}")
                };
                let Value::Object(range) = &diagnostic["range"] else { panic!("{diagnostic:?}") };
                let [Value::Number(pos), Value::Number(end)] = [&range["pos"], &range["end"]]
                else {
                    panic!("{diagnostic:?}")
                };
                (file_path.clone(), id.clone(), description.clone(), (*pos as usize, *end as usize))
            })
            .collect::<Vec<_>>()
    };
    let span_in = |file: &str, needle: &str| {
        let text = std::fs::read_to_string(file).unwrap();
        let pos = text.find(needle).unwrap();
        (pos, pos + needle.len())
    };

    // testdata/contentmapper/mapper-diagnostic (`expected.txt`: `src/a.vue(3,1): error header7: The mapper rejected this line.`).
    let header_base =
        std::env::current_dir().unwrap().join("target/lint-content-mapper-header-diagnostic");
    let _ = std::fs::remove_dir_all(&header_base);
    for (from, to) in [
        ("mapper-diagnostic/tsconfig.json", "tsconfig.json"),
        ("mapper-diagnostic/src/a.vue", "src/a.vue"),
        ("mapper-diagnostic/src/index.ts", "src/index.ts"),
        ("header-mapper/package.json", "node_modules/header-mapper/package.json"),
        ("header-mapper/mapper.mjs", "node_modules/header-mapper/mapper.mjs"),
    ] {
        let to = header_base.join(to);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(fixtures.join(from), to).unwrap();
    }
    let header_files = ["src/a.vue", "src/index.ts"].map(|file| {
        tsrs_core::tspath::normalize_slashes(&header_base.join(file).to_string_lossy())
    });
    assert_eq!(
        collect_reported(&header_files),
        vec![
            (
                header_files[0].clone(),
                "header7".into(),
                "The mapper rejected this line.".into(),
                span_in(&header_files[0], "//!mapper-error"),
            ),
            (
                header_files[1].clone(),
                "TS2322".into(),
                "Type 'number' is not assignable to type 'string'.".into(),
                span_in(&header_files[1], "total"),
            ),
        ],
    );

    // A mapper with `diagnosticSource: "reylo"` reporting both a transform diagnostic (`reylo6`) and an unused expect
    // directive (`reylo2578`), beside TypeScript syntactic (`TS1109`) and semantic (`TS2322`) diagnostics.
    let reylo_base =
        std::env::current_dir().unwrap().join("target/lint-content-mapper-reylo-diagnostic");
    let _ = std::fs::remove_dir_all(&reylo_base);
    let reylo_mapper = r#"import process from 'node:process'

const HEADER = '// synthesized by reylo-mapper\nexport {};\n'

function respond(message) {
  const body = Buffer.from(JSON.stringify({ jsonrpc: '2.0', ...message }))
  process.stdout.write(`Content-Length: ${body.length}\r\n\r\n`)
  process.stdout.write(body)
}

function transform(params) {
  const content = params.content
  const text = HEADER + content
  const diagnostics = []
  const errorMarker = '//!reylo-error'
  const errorIndex = content.indexOf(errorMarker)
  if (errorIndex !== -1) {
    diagnostics.push({
      messageText: 'Unknown attribute.',
      start: errorIndex,
      length: errorMarker.length,
      code: 6,
    })
  }
  let diagnosticDirectives
  const expectMarker = '//!reylo-expect-error'
  const expectIndex = content.indexOf(expectMarker)
  if (expectIndex !== -1) {
    diagnosticDirectives = {
      unusedExpectDirectiveDiagnostics: [
        { code: 2578, messageText: "Unused '@reylo-expect-error' directive." },
      ],
      directives: [
        [
          expectIndex,
          expectMarker.length,
          HEADER.length + expectIndex,
          HEADER.length + expectIndex + expectMarker.length,
          1,
        ],
      ],
    }
  }
  return {
    text,
    extension: '.ts',
    mappings: content.length ? [[HEADER.length, content.length, 0, content.length, 0]] : [],
    diagnostics,
    ...(diagnosticDirectives ? { diagnosticDirectives } : {}),
  }
}

function handle(request) {
  if (request.id === undefined) return
  switch (request.method) {
    case 'initialize':
      respond({ id: request.id, result: { positionEncoding: 'utf-8', diagnosticSource: 'reylo' } })
      break
    case 'openProject':
      respond({ id: request.id, result: {} })
      break
    case 'closeProject':
      respond({ id: request.id, result: null })
      break
    case 'transform':
      respond({ id: request.id, result: transform(request.params) })
      break
    default:
      respond({ id: request.id, error: { code: -32601, message: `Unknown method: ${request.method}` } })
  }
}

let pending = Buffer.alloc(0)
process.stdin.on('data', (chunk) => {
  pending = Buffer.concat([pending, chunk])
  for (;;) {
    const headerEnd = pending.indexOf('\r\n\r\n')
    if (headerEnd === -1) return
    const match = /Content-Length:\s*(\d+)/i.exec(pending.subarray(0, headerEnd).toString())
    if (!match) throw new Error('missing Content-Length')
    const length = Number(match[1])
    const start = headerEnd + 4
    if (pending.length < start + length) return
    const body = pending.subarray(start, start + length).toString()
    pending = pending.subarray(start + length)
    handle(JSON.parse(body))
  }
})
process.stdin.on('end', () => process.exit(0))
"#;
    for (to, text) in [
        (
            "tsconfig.json",
            r#"{
  "compilerOptions": { "strict": true, "noEmit": true, "module": "esnext", "target": "es2022", "types": [] },
  "contentMappers": [{ "package": "reylo-mapper", "extensions": [".vue"] }],
  "include": ["src"]
}"#,
        ),
        (
            "node_modules/reylo-mapper/package.json",
            r#"{
  "name": "reylo-mapper",
  "version": "1.0.0",
  "typescript": { "contentMapper": { "exec": ["node", "mapper.mjs"] } }
}"#,
        ),
        ("node_modules/reylo-mapper/mapper.mjs", reylo_mapper),
        (
            "src/a.vue",
            "export const count: string = 1\nexport const label = 'items'\n//!reylo-error\n//!reylo-expect-error\n",
        ),
        ("src/b.vue", "export const broken = ;\n"),
        (
            "src/index.ts",
            "import { label } from './a.vue'\nconst total: number = label\nexport { total }\n",
        ),
    ] {
        let to = reylo_base.join(to);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::write(to, text).unwrap();
    }
    let reylo_files = ["src/a.vue", "src/b.vue", "src/index.ts"]
        .map(|file| tsrs_core::tspath::normalize_slashes(&reylo_base.join(file).to_string_lossy()));
    assert_eq!(
        collect_reported(&reylo_files),
        vec![
            (
                reylo_files[0].clone(),
                "reylo6".into(),
                "Unknown attribute.".into(),
                span_in(&reylo_files[0], "//!reylo-error"),
            ),
            (
                reylo_files[0].clone(),
                "TS2322".into(),
                "Type 'number' is not assignable to type 'string'.".into(),
                span_in(&reylo_files[0], "count"),
            ),
            (
                reylo_files[0].clone(),
                "reylo2578".into(),
                "Unused '@reylo-expect-error' directive.".into(),
                span_in(&reylo_files[0], "//!reylo-expect-error"),
            ),
            (
                reylo_files[1].clone(),
                "TS1109".into(),
                "Expression expected.".into(),
                span_in(&reylo_files[1], ";"),
            ),
            (
                reylo_files[2].clone(),
                "TS2322".into(),
                "Type 'string' is not assignable to type 'number'.".into(),
                span_in(&reylo_files[2], "total"),
            ),
        ],
    );
}

/// Rules that ask about the same expressions report the same, in the same order, whether they share the answers
/// (`Checker::remember_types_at_locations`) or not.
#[test]
fn sharing_types_between_rules_changes_no_diagnostic() {
    let base = std::env::current_dir().unwrap().join("target/lint-type-memo");
    let file = base.join("a.ts").to_string_lossy().into_owned();
    let config = base.join("tsconfig.json").to_string_lossy().into_owned();
    let source = r#"
declare const loose: any;
declare function load(id: number): Promise<{ name: string | undefined; tags: string[] }>;
export async function run(value: string | number, item: { a: 1 } | { a: 2 }) {
    const taken = loose.first.second(value);
    load(1);
    const plain = await value;
    if (typeof value === "string") {
        const again = value as string;
        return again + ({} + "");
    }
    const { name } = await load(value as number);
    for (const key in [1, 2]) load(Number(key));
    [1, 2].forEach(async n => { await load(n); });
    const same = { inner: { a: item.a } } as { inner: { a: 1 | 2 } };
    return `${name} ${{ taken }} ${plain} ${same.inner}` + value + 1n;
}
"#;
    let rules = [
        "await-thenable",
        "no-base-to-string",
        "no-floating-promises",
        "no-for-in-array",
        "no-misused-promises",
        "no-unnecessary-type-assertion",
        "no-unsafe-assignment",
        "no-unsafe-call",
        "no-unsafe-member-access",
        "restrict-plus-operands",
        "restrict-template-expressions",
    ]
    .map(|name| protocol::object([("name", Value::String(name.into()))]));
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                ("rules", Value::Array(rules.into())),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(
                [
                    (file, Value::String(source.into())),
                    (
                        config,
                        Value::String(
                            r#"{"compilerOptions":{"strict":true,"target":"esnext","types":[]},"files":["a.ts"]}"#
                                .into(),
                        ),
                    ),
                ]
                .into_iter()
                .collect(),
            ),
        ),
    ]);
    let input = json::marshal(&payload).unwrap();
    let (status, shared) = run_raw_with_env(&input, &[], &[("TSRS_LINT_TYPE_MEMO", "1")]);
    assert_eq!(status, 0, "{shared:?}");
    let reported: std::collections::BTreeSet<String> = shared
        .iter()
        .map(|(_, frame)| {
            let Value::Object(diagnostic) = frame else { panic!("{frame:?}") };
            let Value::String(rule) = &diagnostic["rule"] else { panic!("{frame:?}") };
            rule.clone()
        })
        .collect();
    assert_eq!(reported.len(), 11, "every rule reports something: {reported:?}");
    let alone = run_raw_with_env(&input, &[], &[("TSRS_LINT_TYPE_MEMO", "0")]);
    assert_eq!((status, shared), alone);
}

use std::io::Cursor;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tsrs_ast::{Kind, Node};
use tsrs_checker::TypeFlags;
use tsrs_core::P;
use tsrs_core::json::{self, Value};
use tsrs_lint::cli;
use tsrs_lint::payload::ConfiguredRule;
use tsrs_lint::protocol::{self, MessageType, Range, RuleMessage};
use tsrs_lint::provider::RuleProvider;
use tsrs_lint::rule::{Listener, Rule, RuleContext, replace_node};

use super::headless::parse_frames;

#[derive(Default)]
struct SkipVisitCounters {
    wants_visit_calls: AtomicUsize,
    listens_to_calls: AtomicUsize,
    visit_calls: AtomicUsize,
}

struct FakeProvider {
    skip_visit: Arc<SkipVisitCounters>,
}

impl FakeProvider {
    fn new() -> (Self, Arc<SkipVisitCounters>) {
        let skip_visit = Arc::new(SkipVisitCounters::default());
        (Self { skip_visit: Arc::clone(&skip_visit) }, skip_visit)
    }
}

impl RuleProvider for FakeProvider {
    fn list_rules(&self) -> &[&'static str] {
        &["custom/no-number-ident", "custom/skip-visit", "@scope/pkg/report-on-finalize"]
    }

    fn create_rule(&self, config: &ConfiguredRule) -> Result<Box<dyn Rule>, String> {
        match config.name.as_str() {
            "custom/no-number-ident" => {
                let forbidden = match &config.options {
                    Value::Array(items) => items
                        .first()
                        .and_then(|v| match v {
                            Value::Object(map) => match map.get("name") {
                                Some(Value::String(s)) => Some(s.clone()),
                                _ => None,
                            },
                            _ => None,
                        })
                        .unwrap_or_else(|| "bad".to_string()),
                    _ => "bad".to_string(),
                };
                Ok(Box::new(NoNumberIdent { forbidden }))
            }
            "custom/skip-visit" => {
                Ok(Box::new(SkipVisitRule { counters: Arc::clone(&self.skip_visit), skip: false }))
            }
            "@scope/pkg/report-on-finalize" => Ok(Box::new(ReportOnFinalize { seen: 0 })),
            _ => Err(format!("unknown rule: {}", config.name)),
        }
    }
}

struct NoNumberIdent {
    forbidden: String,
}

impl Rule for NoNumberIdent {
    fn listens_to(&self, listener: Listener) -> bool {
        listener == Listener::Enter(Kind::Identifier)
    }

    fn visit(&mut self, _listener: Listener, node: P<Node>, context: &mut RuleContext<'_>) {
        if node.text() != self.forbidden {
            return;
        }
        let ty = context.checker.get_type_at_location(node);
        if ty.flags().intersects(TypeFlags::NumberLike) {
            let source_file = context.source_file;
            context.report_node_with_fixes(
                node,
                RuleMessage {
                    id: "forbidden-number-ident".into(),
                    description: format!("Avoid numeric identifier `{}`", self.forbidden),
                    help: "Rename it.".into(),
                },
                || vec![replace_node(source_file, node, "safe".into())],
            );
        }
    }
}

struct SkipVisitRule {
    counters: Arc<SkipVisitCounters>,
    skip: bool,
}

impl Rule for SkipVisitRule {
    fn initialize(&mut self, context: &mut RuleContext<'_>) {
        self.skip = context.source_file.text().contains("// skip-visit");
    }

    fn wants_visit(&self) -> bool {
        self.counters.wants_visit_calls.fetch_add(1, Ordering::SeqCst);
        !self.skip
    }

    fn listens_to(&self, listener: Listener) -> bool {
        self.counters.listens_to_calls.fetch_add(1, Ordering::SeqCst);
        listener == Listener::Enter(Kind::Identifier)
    }

    fn visit(&mut self, _listener: Listener, _node: P<Node>, _context: &mut RuleContext<'_>) {
        self.counters.visit_calls.fetch_add(1, Ordering::SeqCst);
    }

    fn finalize(&mut self, context: &mut RuleContext<'_>) {
        if self.skip {
            context.report_range(
                Range { pos: 0, end: 1 },
                RuleMessage {
                    id: "skipped".into(),
                    description: "Finalized after skipping visit".into(),
                    help: String::new(),
                },
            );
        }
    }
}

struct ReportOnFinalize {
    seen: usize,
}

impl Rule for ReportOnFinalize {
    fn listens_to(&self, listener: Listener) -> bool {
        listener == Listener::Enter(Kind::VariableDeclaration)
    }

    fn visit(&mut self, _listener: Listener, _node: P<Node>, _context: &mut RuleContext<'_>) {
        self.seen += 1;
    }

    fn finalize(&mut self, context: &mut RuleContext<'_>) {
        if self.seen > 0 {
            context.report_range(
                Range { pos: 0, end: 1 },
                RuleMessage {
                    id: "var-count".into(),
                    description: format!("Found {} declarations", self.seen),
                    help: String::new(),
                },
            );
        }
    }
}

struct ShadowAttemptProvider {
    create_calls: Arc<AtomicUsize>,
}

impl RuleProvider for ShadowAttemptProvider {
    fn list_rules(&self) -> &[&'static str] {
        &["no-floating-promises"]
    }

    fn create_rule(&self, config: &ConfiguredRule) -> Result<Box<dyn Rule>, String> {
        self.create_calls.fetch_add(1, Ordering::SeqCst);
        Err(format!("should not be called for built-in rule: {}", config.name))
    }
}

#[test]
fn stock_binary_list_rules_returns_empty_v1_json() {
    for args in [&["list-rules"][..], &["headless", "--list-rules"][..]] {
        let output = Command::new(env!("CARGO_BIN_EXE_tsrs-lint")).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(0), "args={args:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            "{\"version\":1,\"rules\":[]}\n",
            "args={args:?}"
        );
    }
}

#[test]
fn run_with_provider_list_rules_outputs_json_and_rejects_extra_args() {
    let (provider, _) = FakeProvider::new();
    let expected = "{\"version\":1,\"rules\":[{\"name\":\"custom/no-number-ident\"},{\"name\":\"custom/skip-visit\"},{\"name\":\"@scope/pkg/report-on-finalize\"}]}\n";

    for args in [vec!["list-rules"], vec!["headless", "--list-rules"]] {
        let mut out = Vec::new();
        let code = cli::run_with_provider(
            args.iter().copied().map(str::to_string),
            &mut Cursor::new(""),
            &mut out,
            &provider,
        );
        assert_eq!(code, 0, "args={args:?}");
        assert_eq!(String::from_utf8(out).unwrap(), expected, "args={args:?}");
    }

    for bad_args in [vec!["list-rules", "--unknown"], vec!["headless", "--list-rules", "--unknown"]]
    {
        let mut bad_out = Vec::new();
        let bad_code = cli::run_with_provider(
            bad_args.iter().copied().map(str::to_string),
            &mut Cursor::new(""),
            &mut bad_out,
            &provider,
        );
        assert_eq!(bad_code, 1, "bad_args={bad_args:?}");
        assert_eq!(bad_out, b"", "bad_args={bad_args:?}");
    }
}

#[test]
fn provider_runs_typed_rule_options_fixes_finalize_wants_visit_and_timings() {
    let (provider, skip_visit) = FakeProvider::new();
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-provider-test/sample.ts")
        .to_string_lossy()
        .into_owned();
    let source = "// skip-visit\nconst target = 42;\nconst other = 'hi';\n";
    let payload = protocol::object([
        ("version", Value::Integer(2)),
        (
            "configs",
            Value::Array(vec![protocol::object([
                ("file_paths", Value::Array(vec![Value::String(file.clone())])),
                (
                    "rules",
                    Value::Array(vec![
                        protocol::object([
                            ("name", Value::String("custom/no-number-ident".into())),
                            (
                                "options",
                                Value::Array(vec![protocol::object([(
                                    "name",
                                    Value::String("target".into()),
                                )])]),
                            ),
                        ]),
                        protocol::object([("name", Value::String("custom/skip-visit".into()))]),
                        protocol::object([(
                            "name",
                            Value::String("@scope/pkg/report-on-finalize".into()),
                        )]),
                    ]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(std::iter::once((file, Value::String(source.into()))).collect()),
        ),
    ]);
    let input = json::marshal(&payload).unwrap();
    let mut output = Vec::new();
    let code = cli::run_with_provider(
        ["headless", "--fix", "--debug", "timings"].into_iter().map(str::to_string),
        &mut Cursor::new(input),
        &mut output,
        &provider,
    );
    assert_eq!(code, 0);
    assert_eq!(
        skip_visit.visit_calls.load(Ordering::SeqCst),
        0,
        "wants_visit=false must skip visit"
    );

    let frames = parse_frames(&output);
    let mut diagnostics = Vec::new();
    let mut timing_rules = Vec::new();
    for (msg_type, value) in frames {
        if msg_type == MessageType::Diagnostic as u8 {
            diagnostics.push(value);
        } else if msg_type == MessageType::Timing as u8
            && let Value::Object(map) = value
            && let Some(Value::Array(rules)) = map.get("rules")
        {
            for entry in rules {
                if let Value::Object(rule) = entry
                    && let Some(Value::String(name)) = rule.get("rule_name")
                {
                    timing_rules.push(name.clone());
                }
            }
        }
    }

    assert_eq!(diagnostics.len(), 3, "diagnostics: {diagnostics:?}");
    let get_field = |diag: &Value, key: &str| -> String {
        let Value::Object(map) = diag else { panic!() };
        match map.get(key) {
            Some(Value::String(s)) => s.clone(),
            other => panic!("expected string for {key}, got {other:?}"),
        }
    };
    let get_desc = |diag: &Value| -> String {
        let Value::Object(map) = diag else { panic!() };
        let Value::Object(msg) = &map["message"] else { panic!() };
        let Value::String(desc) = &msg["description"] else { panic!() };
        desc.clone()
    };

    assert_eq!(get_field(&diagnostics[0], "rule"), "custom/no-number-ident");
    assert_eq!(get_desc(&diagnostics[0]), "Avoid numeric identifier `target`");
    if let Value::Object(map) = &diagnostics[0] {
        let Value::Array(fixes) = &map["fixes"] else { panic!("expected fixes") };
        assert_eq!(fixes.len(), 1);
    }

    assert_eq!(get_field(&diagnostics[1], "rule"), "custom/skip-visit");
    assert_eq!(get_desc(&diagnostics[1]), "Finalized after skipping visit");

    assert_eq!(get_field(&diagnostics[2], "rule"), "@scope/pkg/report-on-finalize");
    assert_eq!(get_desc(&diagnostics[2]), "Found 2 declarations");

    assert!(timing_rules.contains(&"custom/no-number-ident".to_string()));
    assert!(timing_rules.contains(&"custom/skip-visit".to_string()));
    assert!(timing_rules.contains(&"@scope/pkg/report-on-finalize".to_string()));
}

#[test]
fn provider_skips_ast_walk_when_no_rule_wants_visit() {
    let (provider, skip_visit) = FakeProvider::new();
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-provider-test/skip-only.ts")
        .to_string_lossy()
        .into_owned();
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
                        Value::String("custom/skip-visit".into()),
                    )])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(
                std::iter::once((file, Value::String("// skip-visit\nconst a = 1;\n".into())))
                    .collect(),
            ),
        ),
    ]);
    let mut output = Vec::new();
    let code = cli::run_with_provider(
        ["headless".to_string()],
        &mut Cursor::new(json::marshal(&payload).unwrap()),
        &mut output,
        &provider,
    );
    assert_eq!(code, 0);
    // Called once by the pre-walk check; if the AST walk ran, each distinct listener would re-query it.
    assert_eq!(skip_visit.wants_visit_calls.load(Ordering::SeqCst), 1);
    assert_eq!(skip_visit.listens_to_calls.load(Ordering::SeqCst), 0);
    assert_eq!(skip_visit.visit_calls.load(Ordering::SeqCst), 0);
    let frames = parse_frames(&output);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].0, MessageType::Diagnostic as u8);
}

#[test]
fn provider_cannot_override_builtin_rule() {
    let create_calls = Arc::new(AtomicUsize::new(0));
    let provider = ShadowAttemptProvider { create_calls: Arc::clone(&create_calls) };
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-provider-test/builtin-precedence.ts")
        .to_string_lossy()
        .into_owned();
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
                        Value::String("no-floating-promises".into()),
                    )])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(
                std::iter::once((file, Value::String("async function f() {}\nf();\n".into())))
                    .collect(),
            ),
        ),
    ]);
    let mut output = Vec::new();
    let code = cli::run_with_provider(
        ["headless".to_string()],
        &mut Cursor::new(json::marshal(&payload).unwrap()),
        &mut output,
        &provider,
    );
    assert_eq!(code, 0);
    assert_eq!(create_calls.load(Ordering::SeqCst), 0);
    let frames = parse_frames(&output);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].0, MessageType::Diagnostic as u8);
    let Value::Object(map) = &frames[0].1 else { panic!() };
    assert_eq!(map.get("rule"), Some(&Value::String("no-floating-promises".into())));
}

#[test]
fn provider_rejects_unknown_rule() {
    let (provider, _) = FakeProvider::new();
    let file = std::env::current_dir()
        .unwrap()
        .join("target/lint-provider-test/unknown.ts")
        .to_string_lossy()
        .into_owned();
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
                        Value::String("custom/does-not-exist".into()),
                    )])]),
                ),
            ])]),
        ),
        (
            "source_overrides",
            Value::Object(
                std::iter::once((file, Value::String("const x = 1;\n".into()))).collect(),
            ),
        ),
    ]);
    let mut output = Vec::new();
    let code = cli::run_with_provider(
        ["headless".to_string()],
        &mut Cursor::new(json::marshal(&payload).unwrap()),
        &mut output,
        &provider,
    );
    assert_eq!(code, 1);
    let frames = parse_frames(&output);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].0, MessageType::Error as u8);
}

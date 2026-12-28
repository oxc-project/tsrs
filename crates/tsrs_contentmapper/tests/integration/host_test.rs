use std::io::{self, Write};
use std::sync::atomic::Ordering::SeqCst;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, Once, PoisonError};
use std::thread;
use std::time::Duration;

use tsrs_ast::MappedDiagnosticDirectivePolicy;
use tsrs_core::context::Context;
use tsrs_core::json::{self, Value};
use tsrs_core::{CompilerOptions, JsxEmit, Locale, ScriptTarget, Tristate, tspath};
use tsrs_ipc::{self as ipc, Closer, Conn, Handler, Protocol, ReadWriteCloser};
use tsrs_spanmap::{Feature, Fidelity, Kind, Segment};
use tsrs_tsoptions::gojson::compiler_options_to_go_json;
use tsrs_tsoptions::{Definition, Manifest, Mapper};

use tsrs_contentmapper::{
    CloseProjectParams, Diagnostic, DiagnosticDirectiveErrorKind, DiagnosticDirectivePolicy,
    DiagnosticDirectives, Error, HostOptions, InitializeErrorKind, InitializeParams,
    InitializeResult, METHOD_CLOSE_PROJECT, METHOD_INITIALIZE, METHOD_OPEN_PROJECT,
    METHOD_TRANSFORM, MappedDiagnosticDirective, MappedOutput, OpenProjectParams,
    OpenProjectResult, OptionDiagnosticResult, PositionEncoding, ProjectErrorKind, ProjectSpec,
    ProtocolJson, Request, SpanMapSegment, Spawner, SpawnerFunc, SupplementalOutput,
    TransformErrorKind, TransformParams, TransformResult, TransformResultFiles,
    UnusedExpectDirectiveDiagnostic, new_host, new_host_with_options, unmarshal,
};

// Go `&contentmapper.Mapper{Package: package, Extensions: extensions, Name: name, Version: version, Exec: exec}`.
fn new_mapper(
    package: &str,
    extensions: &[&str],
    name: &str,
    version: &str,
    exec: &[&str],
) -> Mapper {
    Mapper {
        definition: Definition {
            package: package.to_string(),
            extensions: extensions.iter().map(std::string::ToString::to_string).collect(),
            ..Default::default()
        },
        manifest: Manifest {
            name: name.to_string(),
            version: version.to_string(),
            exec: exec.iter().map(std::string::ToString::to_string).collect(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn request<'a>(file_name: &'a str, content: &'a str) -> Request<'a> {
    Request { file_name, content }
}

fn compiler_options(options: CompilerOptions) -> Arc<CompilerOptions> {
    Arc::new(options)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

// Go's `json.Unmarshal(params, &p)` in a test mapper.
fn params<T: ProtocolJson>(params: Option<&Value>) -> Result<T, ipc::Error> {
    unmarshal(params.cloned()).map_err(ipc::Error::new)
}

// Go `fmt.Errorf("unexpected method %s", method)`.
fn unexpected_method(method: &str) -> ipc::Error {
    ipc::Error::new(format!("unexpected method {method}"))
}

// A mapper of these tests. fakeSpawner wraps one that does not handle openProject and closeProject itself in
// noOpProjectMapper; Go asks with a type assertion for the `handlesProjects` marker method.
trait TestMapper: Handler {
    fn handles_projects(&self) -> bool {
        false
    }
}

// fakeMapper is an in-process mapper that transforms content verbatim and reports one diagnostic.
// host_test.go:28
struct FakeMapper;

// Go `json.Unmarshal(data, &v)` of a protocol value.
fn unmarshal_json<T: ProtocolJson>(data: &str) -> Result<T, String> {
    unmarshal(Some(json::unmarshal(data)?))
}

// host_test.go:30
#[test]
fn test_mapped_output_mappings_json() {
    let output = MappedOutput {
        text: "abcde".to_string(),
        extension: ".ts".to_string(),
        mappings: vec![
            vec![0, 3, 10, 3, Kind::VERBATIM.0],
            vec![3, 2, 20, 2, Kind::ALIAS.0, Feature::None.bits() as i32],
        ],
        ..Default::default()
    };
    let data = json::marshal(&output.marshal_json()).unwrap();
    assert_eq!(
        data,
        r#"{"text":"abcde","extension":".ts","mappings":[[0,3,10,3,0],[3,2,20,2,2,0]]}"#
    );
    let decoded: MappedOutput = unmarshal_json(&data).unwrap();
    assert_eq!(decoded, output);

    for data in [
        r#"{"text":"","extension":".ts"}"#,
        r#"{"text":"","extension":".ts","mappings":null}"#,
        r#"{"text":"","extension":".ts","mappings":[]}"#,
    ] {
        let decoded: MappedOutput = unmarshal_json(data).unwrap();
        assert_eq!(decoded.mappings.len(), 0, "{data}");
    }
    for data in [r#"{"mappings":[[0,1,0,1,"verbatim"]]}"#, r#"{"mappings":[[0,2147483648,0,1,0]]}"#]
    {
        assert!(unmarshal_json::<MappedOutput>(data).is_err(), "{data}");
    }
}

// host_test.go:66
struct ResponseMapper {
    response: Box<dyn Fn(TransformParams) -> Value + Send + Sync>,
}

fn response_mapper(
    response: impl Fn(TransformParams) -> Value + Send + Sync + 'static,
) -> ResponseMapper {
    ResponseMapper { response: Box::new(response) }
}

impl TestMapper for ResponseMapper {}

impl Handler for ResponseMapper {
    // host_test.go:70
    fn handle_request(&self, method: &str, params_: Option<&Value>) -> Result<Value, ipc::Error> {
        match method {
            METHOD_INITIALIZE => Ok(InitializeResult {
                position_encoding: PositionEncoding::UTF8,
                diagnostic_source: "mapper".to_string(),
            }
            .marshal_json()),
            METHOD_TRANSFORM => {
                let p: TransformParams = params(params_)?;
                Ok((self.response)(p))
            }
            _ => Err(unexpected_method(method)),
        }
    }

    // host_test.go:85
    fn handle_notification(
        &self,
        _method: &str,
        _params: Option<&Value>,
    ) -> Result<(), ipc::Error> {
        Ok(())
    }
}

impl TestMapper for FakeMapper {}

impl Handler for FakeMapper {
    // host_test.go:89
    fn handle_request(&self, method: &str, params_: Option<&Value>) -> Result<Value, ipc::Error> {
        match method {
            METHOD_INITIALIZE => Ok(InitializeResult {
                position_encoding: PositionEncoding::UTF8,
                diagnostic_source: "vue".to_string(),
            }
            .marshal_json()),
            METHOD_TRANSFORM => {
                let p: TransformParams = params(params_)?;
                let content_len =
                    u32::try_from(p.content.len()).expect("test content fits in a source position");
                let mappings = tsrs_spanmap::new(&[Segment {
                    virtual_end: content_len,
                    original_end: content_len,
                    kind: Kind::VERBATIM,
                    ..Default::default()
                }])
                .tuples();
                Ok(TransformResult {
                    mapped_output: MappedOutput {
                        text: p.content.clone(),
                        extension: ".ts".to_string(),
                        mappings,
                        ..Default::default()
                    },
                    diagnostics: vec![Diagnostic {
                        message_text: "boom".to_string(),
                        start: 0,
                        length: 3.min(p.content.len()) as i64,
                        code: 9999,
                    }],
                    ..Default::default()
                }
                .marshal_json())
            }
            _ => Err(unexpected_method(method)),
        }
    }

    // host_test.go:216
    fn handle_notification(
        &self,
        _method: &str,
        _params: Option<&Value>,
    ) -> Result<(), ipc::Error> {
        Ok(())
    }
}

// host_test.go:130
struct UnicodeMapper {
    encoding: PositionEncoding,
    source: Option<String>,
}

// host_test.go:122
fn protocol_diagnostic_directives(
    directives: Vec<MappedDiagnosticDirective>,
    unused: Vec<UnusedExpectDirectiveDiagnostic>,
) -> DiagnosticDirectives {
    DiagnosticDirectives { unused_expect_directive_diagnostics: unused, directives }
}

impl TestMapper for UnicodeMapper {}

impl Handler for UnicodeMapper {
    // host_test.go:129
    fn handle_request(&self, method: &str, params_: Option<&Value>) -> Result<Value, ipc::Error> {
        match method {
            METHOD_INITIALIZE => {
                let p: InitializeParams = params(params_)?;
                let offered = p.position_encodings.contains(&self.encoding);
                if !offered
                    && (self.encoding == PositionEncoding::UTF8
                        || self.encoding == PositionEncoding::UTF16)
                {
                    return Err(ipc::Error::new(format!(
                        "position encoding {:?} was not offered",
                        self.encoding.0
                    )));
                }
                let source = self.source.clone().unwrap_or_else(|| "mapper".to_string());
                Ok(InitializeResult {
                    position_encoding: self.encoding.clone(),
                    diagnostic_source: source,
                }
                .marshal_json())
            }
            METHOD_TRANSFORM => {
                let p: TransformParams = params(params_)?;
                let (emoji_length, text_length): (i64, i64) =
                    if self.encoding == PositionEncoding::UTF8 {
                        (2, 3)
                    } else if self.encoding == PositionEncoding::UTF16 {
                        (1, 2)
                    } else {
                        return Ok(TransformResult {
                            mapped_output: MappedOutput {
                                text: p.content,
                                extension: ".ts".to_string(),
                                ..Default::default()
                            },
                            ..Default::default()
                        }
                        .marshal_json());
                    };
                let mappings: Vec<SpanMapSegment> = vec![
                    vec![0, emoji_length as i32, 0, emoji_length as i32, Kind::VERBATIM.0],
                    vec![
                        emoji_length as i32,
                        (text_length - emoji_length) as i32,
                        emoji_length as i32,
                        (text_length - emoji_length) as i32,
                        Kind::VERBATIM.0,
                    ],
                ];
                Ok(TransformResult {
                    mapped_output: MappedOutput {
                        text: p.content,
                        extension: ".ts".to_string(),
                        mappings,
                        diagnostic_directives: Some(protocol_diagnostic_directives(
                            vec![MappedDiagnosticDirective {
                                original_start: emoji_length,
                                original_length: text_length - emoji_length,
                                virtual_start: emoji_length,
                                virtual_end: text_length,
                                policy: DiagnosticDirectivePolicy::IGNORE,
                                ..Default::default()
                            }],
                            Vec::new(),
                        )),
                    },
                    diagnostics: vec![Diagnostic {
                        message_text: "after non-ASCII character".to_string(),
                        start: emoji_length,
                        length: text_length - emoji_length,
                        code: 1001,
                    }],
                    ..Default::default()
                }
                .marshal_json())
            }
            _ => Err(unexpected_method(method)),
        }
    }

    // host_test.go:186
    fn handle_notification(
        &self,
        _method: &str,
        _params: Option<&Value>,
    ) -> Result<(), ipc::Error> {
        Ok(())
    }
}

// host_test.go:190
struct InvalidDiagnosticMapper {
    encoding: PositionEncoding,
}

impl TestMapper for InvalidDiagnosticMapper {}

impl Handler for InvalidDiagnosticMapper {
    // host_test.go:194
    fn handle_request(&self, method: &str, _params: Option<&Value>) -> Result<Value, ipc::Error> {
        match method {
            METHOD_INITIALIZE => Ok(InitializeResult {
                position_encoding: self.encoding.clone(),
                diagnostic_source: "mapper".to_string(),
            }
            .marshal_json()),
            METHOD_TRANSFORM => Ok(TransformResult {
                mapped_output: MappedOutput { extension: ".ts".to_string(), ..Default::default() },
                diagnostics: vec![Diagnostic {
                    message_text: "invalid boundary".to_string(),
                    start: 1,
                    code: 1002,
                    ..Default::default()
                }],
                ..Default::default()
            }
            .marshal_json()),
            _ => Err(unexpected_method(method)),
        }
    }

    // host_test.go:212
    fn handle_notification(
        &self,
        _method: &str,
        _params: Option<&Value>,
    ) -> Result<(), ipc::Error> {
        Ok(())
    }
}

// fakeSpawner serves each spawn request with an in-process mapper over a net.Pipe, counting spawns so
// tests can assert process consolidation. When handler is nil it serves a fakeMapper.
// host_test.go:220
#[derive(Default)]
struct FakeSpawner {
    spawns: AtomicUsize,
    closes: Arc<AtomicUsize>,
    handler: Option<Arc<dyn TestMapper>>,
}

fn fake_spawner(handler: Option<Arc<dyn TestMapper>>) -> Arc<FakeSpawner> {
    Arc::new(FakeSpawner { handler, ..Default::default() })
}

// host_test.go:226 (Go embeds the handler it wraps.)
struct NoOpProjectMapper(Arc<dyn TestMapper>);

impl Handler for NoOpProjectMapper {
    // host_test.go:230
    fn handle_request(&self, method: &str, params: Option<&Value>) -> Result<Value, ipc::Error> {
        match method {
            METHOD_OPEN_PROJECT => Ok(OpenProjectResult::default().marshal_json()),
            METHOD_CLOSE_PROJECT => Ok(Value::Null),
            _ => self.0.handle_request(method, params),
        }
    }

    fn handle_notification(&self, method: &str, params: Option<&Value>) -> Result<(), ipc::Error> {
        self.0.handle_notification(method, params)
    }
}

impl Spawner for FakeSpawner {
    // host_test.go:241
    fn spawn(
        &self,
        _command: &[String],
        _dir: &str,
        _stderr: Option<Box<dyn Write + Send>>,
    ) -> Result<ReadWriteCloser, String> {
        self.spawns.fetch_add(1, SeqCst);
        let handler: Arc<dyn TestMapper> = match &self.handler {
            Some(handler) => Arc::clone(handler),
            None => Arc::new(FakeMapper),
        };
        let handler: Arc<dyn Handler> =
            if handler.handles_projects() { handler } else { Arc::new(NoOpProjectMapper(handler)) };
        let (client, server) = ipc::pipe().map_err(|err| err.to_string())?;
        thread::spawn(move || {
            let _ = ipc::new_async_conn(server, handler).run();
        });
        let closer = Arc::new(CountingReadWriteCloser {
            closer: client.closer,
            closes: Arc::clone(&self.closes),
            once: Once::new(),
        });
        Ok(ReadWriteCloser { reader: client.reader, writer: client.writer, closer })
    }
}

// host_test.go:255
struct CountingReadWriteCloser {
    closer: Arc<dyn Closer>,
    closes: Arc<AtomicUsize>,
    once: Once,
}

impl Closer for CountingReadWriteCloser {
    // host_test.go:261
    fn close(&self) -> io::Result<()> {
        self.once.call_once(|| {
            self.closes.fetch_add(1, SeqCst);
        });
        self.closer.close()
    }
}

// host_test.go:279
#[test]
fn test_runner_transform() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let r = new_host(&Context::background(), fake_spawner(None), Locale::DEFAULT);

    let mapper = &new_mapper("", &[".vue"], "vue", "1.0.0", &["vue-mapper"]);
    let result = r.transform(db, mapper, request("/a.vue", "export const x = 1;")).unwrap();
    assert_eq!(result.text, "export const x = 1;");
    assert_eq!(result.virtual_extension, ".ts");
    assert!(result.mappings.is_some());
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(result.diagnostics[0].code(), 9999);
    assert_eq!(result.diagnostics[0].source(), "vue");
    r.close().unwrap();
}

// host_test.go:295
#[test]
fn test_host_logging() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let logs = Arc::new(Mutex::new(Vec::<String>::new()));
    let logger = {
        let logs = Arc::clone(&logs);
        Arc::new(move |message: &str| lock(&logs).push(message.to_string()))
    };
    let spawner = Arc::new(SpawnerFunc(
        |command: &[String], dir: &str, mut stderr: Option<Box<dyn Write + Send>>| {
            if let Some(stderr) = &mut stderr {
                let _ = stderr.write_all(b"mapper diagnostic\n");
            }
            fake_spawner(None).spawn(command, dir, stderr)
        },
    ));
    let host = new_host_with_options(
        &Context::background(),
        spawner,
        Locale::DEFAULT,
        HostOptions { logger: Some(logger) },
    );
    let mapper = &new_mapper("configured", &[".vue"], "resolved", "1.0.0", &["mapper"]);
    host.transform(db, mapper, request("/a.vue", "export const x = 1;")).unwrap();

    let joined = lock(&logs).join("\n");
    assert!(
        joined.contains(
            r#"[content mapper: resolved] send: {"jsonrpc":"2.0","id":"api1","method":"initialize""#
        ),
        "{joined}"
    );
    assert!(
        joined.contains(
            r#"[content mapper: resolved] receive: {"jsonrpc":"2.0","id":"api1","result":"#
        ),
        "{joined}"
    );
    assert!(joined.contains("[content mapper: resolved] stderr: mapper diagnostic"), "{joined}");
    host.close().unwrap();
}

// host_test.go:325 (Go's io.Discard is None.)
#[test]
fn test_host_discards_stderr_without_logging() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let spawner = Arc::new(SpawnerFunc(
        |command: &[String], dir: &str, stderr: Option<Box<dyn Write + Send>>| {
            assert!(stderr.is_none());
            fake_spawner(None).spawn(command, dir, stderr)
        },
    ));
    let host = new_host(&Context::background(), spawner, Locale::DEFAULT);
    let mapper = &new_mapper("configured", &[".vue"], "resolved", "1.0.0", &["mapper"]);
    host.transform(db, mapper, request("/a.vue", "export const x = 1;")).unwrap();
    host.close().unwrap();
}

// host_test.go:341 TestMapperDiagnosticName is ported with Mapper, in tsrs_tsoptions/src/contentmappers_test.rs.

// host_test.go:356
#[test]
fn test_runner_transform_response_validation() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let mapper = &new_mapper("", &[".vue"], "mapper", "", &["mapper"]);

    // malformed result fails the request
    let host = new_host(
        &Context::background(),
        fake_spawner(Some(Arc::new(response_mapper(|_| {
            json::unmarshal(r#"{"text":1}"#).unwrap()
        })))),
        Locale::DEFAULT,
    );
    assert!(host.transform(db, mapper, request("/a.vue", "a")).is_err());
    host.close().unwrap();
}

// A mapper that answers every request with the raw JSON `result` gives for its method, as a Go mapper returning a
// json.Value does: the number literals reach the host as written.
fn raw_result_spawner(result: impl Fn(&str) -> String + Send + Sync + 'static) -> Arc<dyn Spawner> {
    let result = Arc::new(result);
    Arc::new(SpawnerFunc(move |_: &[String], _: &str, _: Option<Box<dyn Write + Send>>| {
        let (client, server) = ipc::pipe().map_err(|err| err.to_string())?;
        let result = Arc::clone(&result);
        thread::spawn(move || {
            let mut reader = ipc::jsonrpc::new_reader(server.reader);
            let mut writer = ipc::jsonrpc::new_writer(server.writer);
            while let Ok(data) = reader.read() {
                let message = ipc::jsonrpc::Message::unmarshal(&data).unwrap();
                let Some(id) = message.id else { continue };
                let response = format!(
                    r#"{{"jsonrpc":"2.0","id":{},"result":{}}}"#,
                    json::marshal_string(&id.string()),
                    result(&message.method)
                );
                if writer.write(response.as_bytes()).is_err() {
                    return;
                }
            }
        });
        Ok(client)
    }))
}

// Go decodes the transform response's integers from their literals, as encoding/json/v2 does for a Go integer: only
// plain integer syntax within the type's range (`1.0` and `1e0` are invalid syntax even though they are integral),
// exactly (no rounding through a float), and no sign for an unsigned type. A rejected response fails the transform
// as a response error, which the compiler reports as an invalid transform response. The error texts are Go's for
// the same responses at the pinned commit.
#[test]
fn test_runner_transform_reads_integers_from_their_literals() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let directives = |directives: &str| {
        format!(
            r#""mappings":[[0,1,0,1,0]],"diagnosticDirectives":{{"unusedExpectDirectiveDiagnostics":[],"directives":[{directives}]}}"#
        )
    };
    let tuple_error = |err: &str| {
        format!(
            r#"json: cannot unmarshal into Go contentmapper.MappedDiagnosticDirective within "/diagnosticDirectives/directives/0": {err}"#
        )
    };
    let tests: Vec<(String, Result<Vec<i32>, String>)> = vec![
        (r#""mappings":[[0,1,0,1,0]]"#.to_string(), Ok(vec![0, 1, 0, 1, 0])),
        (r#""mappings":[[0,-0,0,1,0]]"#.to_string(), Ok(vec![0, 0, 0, 1, 0])),
        (r#""mappings":[[0,1,0,1,0]],"unknown":1.5"#.to_string(), Ok(vec![0, 1, 0, 1, 0])),
        (
            r#""mappings":[[0,1.0,0,1,0]]"#.to_string(),
            Err(r#"json: cannot unmarshal JSON number 1.0 into Go int32 within "/mappings/0/1": invalid syntax"#.to_string()),
        ),
        (
            r#""mappings":[[0,1e0,0,1,0]]"#.to_string(),
            Err(r#"json: cannot unmarshal JSON number 1e0 into Go int32 within "/mappings/0/1": invalid syntax"#.to_string()),
        ),
        (
            r#""mappings":[[0,1E0,0,1,0]]"#.to_string(),
            Err(r#"json: cannot unmarshal JSON number 1E0 into Go int32 within "/mappings/0/1": invalid syntax"#.to_string()),
        ),
        (
            r#""mappings":[[0,1e10,0,1,0]]"#.to_string(),
            Err(r#"json: cannot unmarshal JSON number 1e10 into Go int32 within "/mappings/0/1": invalid syntax"#.to_string()),
        ),
        (
            r#""mappings":[[0,12345678901234567890,0,1,0]]"#.to_string(),
            Err(r#"json: cannot unmarshal JSON number 12345678901234567890 into Go int32 within "/mappings/0/1": value out of range"#.to_string()),
        ),
        (
            r#""mappings":[[0,1,0,1,0]],"diagnostics":[{"start":0.0,"length":1,"code":1,"messageText":"m"}]"#.to_string(),
            Err(r#"json: cannot unmarshal JSON number 0.0 into Go int within "/diagnostics/0/start": invalid syntax"#.to_string()),
        ),
        (
            r#""mappings":[[0,1,0,1,0]],"diagnostics":[{"start":0,"length":1,"code":1e0,"messageText":"m"}]"#.to_string(),
            Err(r#"json: cannot unmarshal JSON number 1e0 into Go int32 within "/diagnostics/0/code": invalid syntax"#.to_string()),
        ),
        (
            r#""mappings":[[0,1,0,1,0]],"diagnostics":[{"start":9007199254740993,"length":1,"code":1,"messageText":"m"}]"#.to_string(),
            Err("invalid content mapper diagnostic start: position 9007199254740993 exceeds utf-8 length 1".to_string()),
        ),
        (
            r#""mappings":[[0,1,0,1,0]],"diagnosticDirectives":{"unusedExpectDirectiveDiagnostics":[{"code":1.0,"messageText":"m"}],"directives":[]}"#.to_string(),
            Err(r#"json: cannot unmarshal JSON number 1.0 into Go int32 within "/diagnosticDirectives/unusedExpectDirectiveDiagnostics/0/code": invalid syntax"#.to_string()),
        ),
        (
            directives("[0,1,0,1.0,0]"),
            Err(tuple_error("invalid diagnostic directive tuple element 3: json: cannot unmarshal JSON number 1.0 into Go int: invalid syntax")),
        ),
        (
            directives("[0,1,0,1,-1]"),
            Err(tuple_error("invalid diagnostic directive tuple element 4: json: cannot unmarshal JSON number -1 into Go contentmapper.DiagnosticDirectivePolicy: invalid syntax")),
        ),
        (
            directives("[0,1,0,1,-0]"),
            Err(tuple_error("invalid diagnostic directive tuple element 4: json: cannot unmarshal JSON number -0 into Go contentmapper.DiagnosticDirectivePolicy: invalid syntax")),
        ),
        (
            directives("[0,1,0,1,256]"),
            Err(tuple_error("invalid diagnostic directive tuple element 4: json: cannot unmarshal JSON number 256 into Go contentmapper.DiagnosticDirectivePolicy: value out of range")),
        ),
        (
            directives(r#"[0,1,0,"a",0]"#),
            Err(tuple_error("invalid diagnostic directive tuple element 3: json: cannot unmarshal JSON string into Go int")),
        ),
        (
            directives("[0,0,0,0]"),
            Err(tuple_error("diagnostic directive tuple must contain 5 or 6 elements, got 4")),
        ),
        (
            directives(r#""x""#),
            Err(r#"json: cannot unmarshal JSON string into Go []jsontext.Value within "/diagnosticDirectives/directives/0""#.to_string()),
        ),
    ];
    let mapper = &new_mapper("", &[".vue"], "mapper", "", &["mapper"]);
    for (body, want) in tests {
        let response = format!(r#"{{"text":"x","extension":".ts",{body}}}"#);
        let host = new_host(
            &Context::background(),
            raw_result_spawner(move |method| match method {
                METHOD_INITIALIZE => {
                    r#"{"positionEncoding":"utf-8","diagnosticSource":"mapper"}"#.to_string()
                }
                METHOD_OPEN_PROJECT => "{}".to_string(),
                METHOD_TRANSFORM => response.clone(),
                _ => "null".to_string(),
            }),
            Locale::DEFAULT,
        );
        let result = host.transform(db, mapper, request("/a.vue", "x"));
        match want {
            Ok(tuple) => {
                let result = result.unwrap_or_else(|err| panic!("{body}: {err}"));
                assert_eq!(result.mappings.unwrap().tuples(), [tuple], "{body}");
            }
            Err(want) => {
                let err = result.err().unwrap_or_else(|| panic!("{body}: accepted"));
                assert!(
                    matches!(&err, Error::Transform(err) if err.kind == TransformErrorKind::Response),
                    "{body}: {err:?}"
                );
                assert_eq!(
                    err.to_string(),
                    format!("content mapper transform failed: {want}"),
                    "{body}"
                );
            }
        }
        host.close().unwrap();
    }
}

// host_test.go:455
struct CloseSignalReadWriteCloser {
    closer: Arc<dyn Closer>,
    closed: Mutex<Sender<()>>,
    once: Once,
}

impl Closer for CloseSignalReadWriteCloser {
    // host_test.go:460
    fn close(&self) -> io::Result<()> {
        let err = self.closer.close();
        self.once.call_once(|| {
            let _ = lock(&self.closed).send(());
        });
        err
    }
}

// The writer of a pipe end shared by a protocol and the test, which also writes to it directly (Go writes to the
// net.Conn it gave the protocol).
struct SharedWriter(Arc<Mutex<Box<dyn Write + Send>>>);

impl Write for SharedWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        lock(&self.0).write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        lock(&self.0).flush()
    }
}

// host_test.go:372
#[test]
fn test_host_closes_process_when_read_loop_fails() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let (closed_tx, closed) = mpsc::channel();
    let closed_tx = Mutex::new(closed_tx);
    let spawner =
        Arc::new(SpawnerFunc(move |_: &[String], _: &str, _: Option<Box<dyn Write + Send>>| {
            let (client, server) = ipc::pipe().map_err(|err| err.to_string())?;
            thread::spawn(move || {
                let ReadWriteCloser { reader, writer, closer } = server;
                let writer = Arc::new(Mutex::new(writer));
                let protocol = ipc::new_jsonrpc_protocol(reader, SharedWriter(Arc::clone(&writer)));
                let message = protocol.read_message().unwrap();
                assert_eq!(message.method, METHOD_INITIALIZE);
                protocol
                    .write_response(
                        message.id.as_ref().unwrap(),
                        &InitializeResult {
                            position_encoding: PositionEncoding::UTF8,
                            diagnostic_source: "mapper".to_string(),
                        }
                        .marshal_json(),
                    )
                    .unwrap();
                lock(&writer).write_all(b"oops\n").unwrap();
                let _ = closer.close();
            });
            let closer = Arc::new(CloseSignalReadWriteCloser {
                closer: client.closer,
                closed: Mutex::new(lock(&closed_tx).clone()),
                once: Once::new(),
            });
            Ok(ReadWriteCloser { reader: client.reader, writer: client.writer, closer })
        }));
    let host = new_host(&Context::background(), spawner, Locale::DEFAULT);
    let mapper = &new_mapper("", &[], "mapper", "", &["mapper"]);
    assert!(host.transform(db, mapper, request("/a.vue", "")).is_err());
    // Go waits without a deadline in a synctest bubble, which reports a deadlock rather than slowness; the long
    // deadline only keeps a regression from hanging the test.
    closed
        .recv_timeout(Duration::from_secs(10))
        .expect("mapper process was not closed after its read loop failed");
    host.close().unwrap();
}

// host_test.go:440
#[derive(Default)]
struct ExitOnCloseReadWriteCloser {
    closer: Option<Arc<dyn Closer>>,
    exited: AtomicBool,
}

impl Closer for ExitOnCloseReadWriteCloser {
    // host_test.go:445
    fn close(&self) -> io::Result<()> {
        self.exited.store(true, SeqCst);
        self.closer.as_ref().map_or(Ok(()), |closer| closer.close())
    }

    // host_test.go:450
    fn exit_code(&self) -> Option<i32> {
        self.exited.load(SeqCst).then_some(1)
    }
}

// host_test.go:402 (The mapper waits for the end of the test, Go's `<-t.Context().Done()`, which here is the drop of
// `test_done`. The test takes the initialize timeout, ten seconds, where Go's runs on synctest's fake clock.)
#[test]
fn test_host_reports_initialization_timeout_before_closing_process() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let (test_done, done) = mpsc::channel::<()>();
    let done = Arc::new(Mutex::new(done));
    let spawner =
        Arc::new(SpawnerFunc(move |_: &[String], _: &str, _: Option<Box<dyn Write + Send>>| {
            let (client, server) = ipc::pipe().map_err(|err| err.to_string())?;
            let done = Arc::clone(&done);
            thread::spawn(move || {
                let ReadWriteCloser { reader, writer, closer } = server;
                let _ = ipc::new_jsonrpc_protocol(reader, writer).read_message();
                let _ = lock(&done).recv();
                let _ = closer.close();
            });
            let closer = Arc::new(ExitOnCloseReadWriteCloser {
                closer: Some(client.closer),
                ..Default::default()
            });
            Ok(ReadWriteCloser { reader: client.reader, writer: client.writer, closer })
        }));
    let host = new_host(&Context::background(), spawner, Locale::DEFAULT);
    let mapper = &new_mapper("", &[], "mapper", "", &["mapper"]);
    let err = host.transform(db, mapper, request("/a.vue", "")).unwrap_err();
    let initialize_error =
        err.as_initialize_error().unwrap_or_else(|| panic!("expected InitializeError, got {err}"));
    assert_eq!(initialize_error.kind, InitializeErrorKind::NoResponse);
    host.close().unwrap();
    drop(test_done);
}

// host_test.go:431
struct ExitedReadWriteCloser {
    closer: Arc<dyn Closer>,
    exit_code: i32,
}

impl Closer for ExitedReadWriteCloser {
    fn close(&self) -> io::Result<()> {
        self.closer.close()
    }

    // host_test.go:436
    fn exit_code(&self) -> Option<i32> {
        Some(self.exit_code)
    }
}

// host_test.go:424
#[test]
fn test_host_reports_process_exit_before_initialization() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let spawner =
        Arc::new(SpawnerFunc(|_: &[String], _: &str, _: Option<Box<dyn Write + Send>>| {
            let (client, server) = ipc::pipe().map_err(|err| err.to_string())?;
            server.closer.close().unwrap();
            drop(server);
            let closer = Arc::new(ExitedReadWriteCloser { closer: client.closer, exit_code: 42 });
            Ok(ReadWriteCloser { reader: client.reader, writer: client.writer, closer })
        }));
    let host = new_host(&Context::background(), spawner, Locale::DEFAULT);
    let mapper = &new_mapper("", &[], "mapper", "", &["mapper"]);
    let err = host.transform(db, mapper, request("/a.vue", "")).unwrap_err();
    let initialize_error =
        err.as_initialize_error().unwrap_or_else(|| panic!("expected InitializeError, got {err}"));
    assert_eq!(initialize_error.kind, InitializeErrorKind::ProcessExit);
    assert_eq!(initialize_error.exit_code, 42);
    host.close().unwrap();
}

// host_test.go:476
#[test]
fn test_runner_transform_diagnostic_directives() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let mapper = &new_mapper("", &[".vue"], "mapper", "", &["mapper"]);
    let transform = |output: MappedOutput| -> Result<TransformResultFiles, Error> {
        let host = new_host(
            &Context::background(),
            fake_spawner(Some(Arc::new(response_mapper(move |_| {
                TransformResult { mapped_output: output.clone(), ..Default::default() }
                    .marshal_json()
            })))),
            Locale::DEFAULT,
        );
        let result = host.transform(db, mapper, request("/a.vue", "directive\nsource"));
        host.close().unwrap();
        result
    };

    let result = transform(MappedOutput {
        text: "virtual source".to_string(),
        extension: ".ts".to_string(),
        diagnostic_directives: Some(protocol_diagnostic_directives(
            vec![MappedDiagnosticDirective {
                original_start: 0,
                original_length: 9,
                virtual_start: 8,
                virtual_end: 14,
                policy: DiagnosticDirectivePolicy::EXPECT,
                ..Default::default()
            }],
            vec![UnusedExpectDirectiveDiagnostic {
                code: 2578,
                message_text: "Unused framework directive.".to_string(),
            }],
        )),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(result.diagnostic_directives.len(), 1);
    let directive = &result.diagnostic_directives[0];
    assert_eq!(directive.original_range.pos().source_offset(), Some(0));
    assert_eq!(directive.original_range.end().source_offset(), Some(9));
    assert_eq!(directive.virtual_range.pos().source_offset(), Some(8));
    assert_eq!(directive.virtual_range.end().source_offset(), Some(14));
    assert_eq!(directive.policy, MappedDiagnosticDirectivePolicy::Expect);
    assert_eq!(directive.unused_code, 2578);
    assert_eq!(directive.unused_message_text, "Unused framework directive.");
    assert_eq!(directive.source.as_ref(), "mapper");
    let result = transform(MappedOutput {
        text: "virtual source".to_string(),
        extension: ".ts".to_string(),
        diagnostic_directives: Some(protocol_diagnostic_directives(
            vec![MappedDiagnosticDirective {
                original_length: 9,
                virtual_start: 8,
                virtual_end: 14,
                policy: DiagnosticDirectivePolicy::EXPECT,
                unused_expect_directive_index: Some(1),
                ..Default::default()
            }],
            vec![
                UnusedExpectDirectiveDiagnostic { code: 1, message_text: "first".to_string() },
                UnusedExpectDirectiveDiagnostic { code: 2, message_text: "second".to_string() },
            ],
        )),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(result.diagnostic_directives[0].unused_code, 2);
    assert_eq!(result.diagnostic_directives[0].unused_message_text, "second");
    transform(MappedOutput {
        text: "x".to_string(),
        extension: ".ts".to_string(),
        diagnostic_directives: Some(protocol_diagnostic_directives(
            vec![MappedDiagnosticDirective {
                original_start: -1,
                policy: DiagnosticDirectivePolicy::IGNORE,
                ..Default::default()
            }],
            vec![UnusedExpectDirectiveDiagnostic::default()],
        )),
        ..Default::default()
    })
    .unwrap();

    let directive = |virtual_start: i64,
                     virtual_end: i64,
                     original_start: i64,
                     policy: DiagnosticDirectivePolicy| {
        MappedDiagnosticDirective {
            original_start,
            virtual_start,
            virtual_end,
            policy,
            ..Default::default()
        }
    };
    let ignore = DiagnosticDirectivePolicy::IGNORE;
    let expect = DiagnosticDirectivePolicy::EXPECT;
    let invalid = [
        (
            "invalid range",
            "x",
            vec![directive(-1, 0, 0, ignore)],
            DiagnosticDirectiveErrorKind::InvalidRange,
        ),
        (
            "unknown policy",
            "x",
            vec![directive(0, 0, 0, DiagnosticDirectivePolicy(2))],
            DiagnosticDirectiveErrorKind::InvalidPolicy,
        ),
        (
            "expect requires unused diagnostic",
            "x",
            vec![directive(0, 0, 0, expect)],
            DiagnosticDirectiveErrorKind::ExpectMissingUnusedDiagnostic,
        ),
        (
            "multiple unused diagnostics require index",
            "x",
            vec![directive(0, 0, 0, expect)],
            DiagnosticDirectiveErrorKind::ExpectMissingUnusedDiagnostic,
        ),
        (
            "original range out of bounds",
            "x",
            vec![directive(0, 0, 99, expect)],
            DiagnosticDirectiveErrorKind::InvalidRange,
        ),
        (
            "virtual range out of bounds",
            "x",
            vec![directive(99, 0, 0, ignore)],
            DiagnosticDirectiveErrorKind::InvalidRange,
        ),
        (
            "overlap",
            "abc",
            vec![directive(0, 2, 0, ignore), directive(1, 3, 0, ignore)],
            DiagnosticDirectiveErrorKind::Overlap,
        ),
    ];
    for (name, text, directives, kind) in invalid {
        let mut diagnostic_directives = protocol_diagnostic_directives(directives, Vec::new());
        if name == "original range out of bounds" {
            diagnostic_directives.unused_expect_directive_diagnostics =
                vec![UnusedExpectDirectiveDiagnostic::default()];
        } else if name == "multiple unused diagnostics require index" {
            diagnostic_directives.unused_expect_directive_diagnostics = vec![
                UnusedExpectDirectiveDiagnostic::default(),
                UnusedExpectDirectiveDiagnostic::default(),
            ];
        }
        let transform_err = transform(MappedOutput {
            text: text.to_string(),
            extension: ".ts".to_string(),
            diagnostic_directives: Some(diagnostic_directives),
            ..Default::default()
        })
        .unwrap_err();
        let directive_error = transform_err
            .as_diagnostic_directive_error()
            .unwrap_or_else(|| panic!("{name}: {transform_err}"));
        assert_eq!(directive_error.kind, kind, "{name}");
    }
}

// host_test.go:619
#[test]
fn test_mapped_diagnostic_directive_json() {
    let directive = |policy: DiagnosticDirectivePolicy| MappedDiagnosticDirective {
        virtual_start: 8,
        virtual_end: 14,
        original_start: 0,
        original_length: 9,
        policy,
        ..Default::default()
    };
    let tests = [
        ("ignore", directive(DiagnosticDirectivePolicy::IGNORE), "[0,9,8,14,0]"),
        ("expect", directive(DiagnosticDirectivePolicy::EXPECT), "[0,9,8,14,1]"),
    ];
    for (name, directive, want) in tests {
        let data = json::marshal(&directive.marshal_json()).unwrap();
        assert_eq!(data, want, "{name}");
        let decoded =
            MappedDiagnosticDirective::unmarshal_json(json::unmarshal(&data).unwrap(), "").unwrap();
        assert_eq!(decoded, directive, "{name}");
    }

    for data in ["[0,0,0,0]", "[0,0,0,0,0,1,2]"] {
        let err = MappedDiagnosticDirective::unmarshal_json(json::unmarshal(data).unwrap(), "")
            .unwrap_err();
        assert!(err.contains("diagnostic directive tuple"), "{err}");
    }

    let diagnostic_directives = DiagnosticDirectives {
        unused_expect_directive_diagnostics: vec![
            UnusedExpectDirectiveDiagnostic { code: 1, message_text: "first".to_string() },
            UnusedExpectDirectiveDiagnostic { code: 2, message_text: "second".to_string() },
        ],
        directives: vec![MappedDiagnosticDirective {
            original_start: 2,
            original_length: 3,
            virtual_start: 5,
            virtual_end: 9,
            policy: DiagnosticDirectivePolicy::EXPECT,
            unused_expect_directive_index: Some(1),
        }],
    };
    let data = json::marshal(&diagnostic_directives.marshal_json()).unwrap();
    assert_eq!(
        data,
        r#"{"unusedExpectDirectiveDiagnostics":[{"code":1,"messageText":"first"},{"code":2,"messageText":"second"}],"directives":[[2,3,5,9,1,1]]}"#
    );
    let decoded =
        DiagnosticDirectives::unmarshal_json(json::unmarshal(&data).unwrap(), "").unwrap();
    assert_eq!(decoded, diagnostic_directives);
}

// host_test.go:686
#[test]
fn test_runner_transform_supplemental_outputs() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let host = new_host(
        &Context::background(),
        fake_spawner(Some(Arc::new(response_mapper(|_| {
            TransformResult {
                mapped_output: MappedOutput {
                    text: "export default 1;".to_string(),
                    extension: ".ts".to_string(),
                    ..Default::default()
                },
                supplemental: vec![
                    SupplementalOutput {
                        mapped_output: MappedOutput {
                            text: "declare const first: string;".to_string(),
                            extension: ".ts".to_string(),
                            diagnostic_directives: Some(protocol_diagnostic_directives(
                                vec![MappedDiagnosticDirective {
                                    virtual_end: 7,
                                    policy: DiagnosticDirectivePolicy::IGNORE,
                                    ..Default::default()
                                }],
                                Vec::new(),
                            )),
                            ..Default::default()
                        },
                    },
                    SupplementalOutput {
                        mapped_output: MappedOutput {
                            text: "declare const second: number;".to_string(),
                            extension: ".mjs".to_string(),
                            ..Default::default()
                        },
                    },
                ],
                ..Default::default()
            }
            .marshal_json()
        })))),
        Locale::DEFAULT,
    );
    let mapper = &new_mapper("", &[".vue"], "mapper", "", &["mapper"]);
    let result = host.transform(db, mapper, request("/component.vue", "component")).unwrap();
    assert_eq!(result.supplemental.len(), 2);
    assert_eq!(result.supplemental[0].text, "declare const first: string;");
    assert_eq!(result.supplemental[0].virtual_extension, ".ts");
    assert!(result.supplemental[0].mappings.is_some());
    assert_eq!(result.supplemental[0].diagnostic_directives.len(), 1);
    assert_eq!(
        result.supplemental[0].diagnostic_directives[0].virtual_range.end().source_offset(),
        Some(7)
    );
    assert_eq!(result.supplemental[1].virtual_extension, ".mjs");
    assert!(result.supplemental[1].mappings.is_some());
    host.close().unwrap();
}

// host_test.go:717
#[test]
fn test_runner_transform_invalid_supplemental_diagnostic_directive() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let host = new_host(
        &Context::background(),
        fake_spawner(Some(Arc::new(response_mapper(|_| {
            let output = |diagnostic_directives| MappedOutput {
                text: "export {};".to_string(),
                extension: ".ts".to_string(),
                diagnostic_directives,
                ..Default::default()
            };
            TransformResult {
                mapped_output: output(None),
                supplemental: vec![
                    SupplementalOutput { mapped_output: output(None) },
                    SupplementalOutput {
                        mapped_output: output(Some(protocol_diagnostic_directives(
                            vec![MappedDiagnosticDirective {
                                policy: DiagnosticDirectivePolicy::EXPECT,
                                ..Default::default()
                            }],
                            Vec::new(),
                        ))),
                    },
                ],
                ..Default::default()
            }
            .marshal_json()
        })))),
        Locale::DEFAULT,
    );
    let mapper = &new_mapper("", &[".vue"], "mapper", "", &["mapper"]);
    let err = host.transform(db, mapper, request("/component.vue", "component")).unwrap_err();
    let directive_error = err.as_diagnostic_directive_error().unwrap_or_else(|| panic!("{err}"));
    assert_eq!(directive_error.kind, DiagnosticDirectiveErrorKind::ExpectMissingUnusedDiagnostic);
    assert_eq!(directive_error.index, 0);
    assert_eq!(directive_error.supplemental_index, Some(1));
    host.close().unwrap();
}

// host_test.go:743
#[test]
fn test_runner_transform_span_map_tuples() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    for supplemental in [false, true] {
        let output = MappedOutput {
            text: "abcde".to_string(),
            extension: ".ts".to_string(),
            mappings: vec![vec![0, 1, 0, 1]],
            ..Default::default()
        };
        let host = new_host(
            &Context::background(),
            fake_spawner(Some(Arc::new(response_mapper(move |_| {
                let canonical = MappedOutput {
                    text: "abcde".to_string(),
                    extension: ".ts".to_string(),
                    ..Default::default()
                };
                if supplemental {
                    return TransformResult {
                        mapped_output: canonical,
                        supplemental: vec![SupplementalOutput { mapped_output: output.clone() }],
                        ..Default::default()
                    }
                    .marshal_json();
                }
                TransformResult { mapped_output: output.clone(), ..Default::default() }
                    .marshal_json()
            })))),
            Locale::DEFAULT,
        );
        let mapper = &new_mapper("", &[], "mapper", "", &["mapper"]);
        let err = host.transform(db, mapper, request("/a.vue", "abcde")).unwrap_err();
        assert!(
            err.to_string().contains("span map segment 0: expected 5 or 6 values, got 4"),
            "supplemental={supplemental}: {err}"
        );
        host.close().unwrap();
    }
}

// host_test.go:772
#[test]
fn test_runner_rejects_invalid_virtual_extension() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    for supplemental in [false, true] {
        for extension in ["", ".coffee"] {
            let host = new_host(
                &Context::background(),
                fake_spawner(Some(Arc::new(response_mapper(move |_| {
                    let mut canonical_extension = extension;
                    let mut supplemental_outputs = Vec::new();
                    if supplemental {
                        canonical_extension = ".ts";
                        supplemental_outputs = vec![SupplementalOutput {
                            mapped_output: MappedOutput {
                                text: "export {};".to_string(),
                                extension: extension.to_string(),
                                ..Default::default()
                            },
                        }];
                    }
                    TransformResult {
                        mapped_output: MappedOutput {
                            text: "export {};".to_string(),
                            extension: canonical_extension.to_string(),
                            ..Default::default()
                        },
                        supplemental: supplemental_outputs,
                        ..Default::default()
                    }
                    .marshal_json()
                })))),
                Locale::DEFAULT,
            );
            let mapper = &new_mapper("", &[".vue"], "mapper", "", &["mapper"]);
            let err =
                host.transform(db, mapper, request("/component.vue", "component")).unwrap_err();
            assert!(
                err.to_string().contains("invalid virtual extension"),
                "supplemental={supplemental}/{extension}: {err}"
            );
            host.close().unwrap();
        }
    }
}

// host_test.go:799
#[test]
fn test_runner_position_encodings() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    for encoding in [PositionEncoding::UTF8, PositionEncoding::UTF16] {
        let r = new_host(
            &Context::background(),
            fake_spawner(Some(Arc::new(UnicodeMapper {
                encoding: encoding.clone(),
                source: None,
            }))),
            Locale::DEFAULT,
        );
        let mapper = &new_mapper("", &[], &encoding.0, "", &["mapper"]);
        let result = r.transform(db, mapper, request("/a.vue", "éx")).unwrap();
        let mappings = result.mappings.unwrap();
        let segments = mappings.segments();
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].virtual_end, 2);
        assert_eq!(segments[0].original_end, 2);
        assert_eq!(segments[1].virtual_start, 2);
        assert_eq!(segments[1].original_start, 2);
        assert_eq!(result.text, "éx");
        let problem = mappings.validate(&result.text, "éx");
        assert!(problem.is_none(), "{problem:?}");
        let (mapped, fidelity) = mappings.virtual_to_original_position(2);
        assert_eq!(mapped, 2);
        assert_eq!(fidelity, Fidelity::Exact);
        assert_eq!(result.diagnostics[0].pos(), Some(2));
        assert_eq!(result.diagnostics[0].end(), Some(3));
        assert_eq!(result.diagnostic_directives[0].original_range.pos().source_offset(), Some(2));
        assert_eq!(result.diagnostic_directives[0].original_range.end().source_offset(), Some(3));
        assert_eq!(result.diagnostic_directives[0].virtual_range.pos().source_offset(), Some(2));
        assert_eq!(result.diagnostic_directives[0].virtual_range.end().source_offset(), Some(3));
        r.close().unwrap();
    }
}

// host_test.go:834
#[test]
fn test_runner_rejects_unsupported_position_encoding() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let encoding = PositionEncoding(std::borrow::Cow::Borrowed("utf-32"));
    let r = new_host(
        &Context::background(),
        fake_spawner(Some(Arc::new(UnicodeMapper { encoding, source: None }))),
        Locale::DEFAULT,
    );
    let mapper = &new_mapper("", &[], "invalid", "", &["mapper"]);
    let err = r.transform(db, mapper, request("/a.vue", "x")).unwrap_err();
    assert!(err.to_string().contains("unsupported position encoding"), "{err}");
    r.close().unwrap();
}

// host_test.go:843
#[test]
fn test_runner_rejects_invalid_diagnostic_source() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    for source in ["", " ", "ts", "TS", "d.ts", "json", "typescript", "TypeScript", "tsc", "TSC"] {
        let handler =
            UnicodeMapper { encoding: PositionEncoding::UTF8, source: Some(source.to_string()) };
        let r = new_host(
            &Context::background(),
            fake_spawner(Some(Arc::new(handler))),
            Locale::DEFAULT,
        );
        let mapper = &new_mapper("", &[], "invalid", "", &["mapper"]);
        let err = r.transform(db, mapper, request("/a.vue", "x")).unwrap_err().to_string();
        if source.trim().is_empty() {
            assert!(err.contains("diagnostic source must not be empty"), "{source:?}: {err}");
        } else {
            assert!(err.contains("is reserved by TypeScript"), "{source:?}: {err}");
        }
        r.close().unwrap();
    }
}

// host_test.go:862
#[test]
fn test_runner_rejects_positions_inside_unicode_characters() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    for (encoding, content) in [(PositionEncoding::UTF8, "é"), (PositionEncoding::UTF16, "😀")] {
        let r = new_host(
            &Context::background(),
            fake_spawner(Some(Arc::new(InvalidDiagnosticMapper { encoding: encoding.clone() }))),
            Locale::DEFAULT,
        );
        let mapper = &new_mapper("", &[], &encoding.0, "", &["mapper"]);
        let err = r.transform(db, mapper, request("/a.vue", content)).unwrap_err();
        assert!(err.to_string().contains("splits a Unicode code point"), "{encoding}: {err}");
        r.close().unwrap();
    }
}

// host_test.go:882
#[test]
fn test_runner_consolidates_by_identity() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let spawner = fake_spawner(None);
    let r =
        new_host(&Context::background(), Arc::clone(&spawner) as Arc<dyn Spawner>, Locale::DEFAULT);

    // Two logically-separate mappers with the same identity share one process.
    let mappers: Arc<[Mapper]> = Arc::from([
        new_mapper("a", &[], "vue", "1.0.0", &["vue-mapper"]),
        new_mapper("b", &[], "vue", "1.0.0", &["vue-mapper"]),
        new_mapper("", &[], "svelte", "2.0.0", &["svelte-mapper"]),
    ]);
    let project = r
        .project(ProjectSpec {
            mappers: Arc::clone(&mappers),
            compiler_options: Some(compiler_options(tsrs_core::CompilerOptions::default())),
            ..Default::default()
        })
        .unwrap();

    for i in [0, 1, 0, 2] {
        project.transform(db, &mappers[i], request("/x", "y")).unwrap();
    }
    assert_eq!(spawner.spawns.load(SeqCst), 2, "expected one process per identity");
    project.close().unwrap();
    r.close().unwrap();
}

#[test]
fn option_diagnostic_keeps_the_original_mapper_after_close() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let mapper_process = RecordingMapper {
        option_diagnostics: vec![OptionDiagnosticResult {
            code: 42,
            message_text: "bad option".to_string(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let host = new_host(
        &Context::background(),
        fake_spawner(Some(Arc::new(mapper_process))),
        Locale::DEFAULT,
    );
    let mappers: Arc<[Mapper]> = Arc::from([
        new_mapper("a", &[], "vue", "1.0.0", &["vue-mapper"]),
        new_mapper("b", &[], "vue", "1.0.0", &["vue-mapper"]),
    ]);
    let weak_mappers = Arc::downgrade(&mappers);
    let project =
        host.project(ProjectSpec { mappers: Arc::clone(&mappers), ..Default::default() }).unwrap();
    project.transform(db, &mappers[1], request("/x", "y")).unwrap();
    let diagnostics = project.diagnostics();
    assert_eq!(diagnostics.len(), 1);
    assert!(std::ptr::eq(std::ptr::from_ref(&mappers[1]), diagnostics[0].mapper()));
    project.close().unwrap();
    drop(project);
    drop(mappers);
    host.close().unwrap();
    assert_eq!(diagnostics[0].mapper().definition.package, "b");
    drop(diagnostics);
    assert!(weak_mappers.upgrade().is_none());
}

#[test]
fn project_handles_release_on_unwind() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let spawner = fake_spawner(None);
    let host =
        new_host(&Context::background(), Arc::clone(&spawner) as Arc<dyn Spawner>, Locale::DEFAULT);
    let weak_host = Arc::downgrade(&host);
    let mappers: Arc<[Mapper]> = Arc::from([new_mapper("", &[], "vue", "1.0.0", &["vue-mapper"])]);
    let weak_mappers = Arc::downgrade(&mappers);
    let spec = ProjectSpec { mappers, ..Default::default() };
    let first = host.project(spec.clone()).unwrap();
    let second = host.project(spec).unwrap();
    let clone = Arc::clone(&second);
    drop(host);
    drop(first);
    drop(second);
    {
        let list = weak_mappers.upgrade().unwrap();
        clone.transform(db, &list[0], request("/x", "y")).unwrap();
    }
    assert_eq!(spawner.closes.load(SeqCst), 0);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _last = clone;
        panic!("unwind the final project handle");
    }));
    assert!(result.is_err());
    assert!(weak_host.upgrade().is_none());
    assert!(weak_mappers.upgrade().is_none());
    assert_eq!(spawner.closes.load(SeqCst), 1);
}

// host_test.go:902
#[test]
fn test_runner_lease_lifecycle() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let spawner = fake_spawner(None);
    let r =
        new_host(&Context::background(), Arc::clone(&spawner) as Arc<dyn Spawner>, Locale::DEFAULT);

    let vue_a = &new_mapper("a", &[], "vue", "1.0.0", &["vue-mapper"]);
    let vue_b = &new_mapper("b", &[], "vue", "1.0.0", &["vue-mapper"]);
    let svelte = &new_mapper("", &[], "svelte", "2.0.0", &["svelte-mapper"]);

    let release_vue_a = r.acquire(&[vue_a, vue_a]);
    let release_vue_b = r.acquire(&[vue_b]);
    let release_svelte = r.acquire(&[svelte]);
    for mapper in [vue_a, svelte] {
        r.transform(db, mapper, request("/x", "y")).unwrap();
    }
    assert_eq!(spawner.spawns.load(SeqCst), 2);

    release_vue_a();
    assert_eq!(spawner.closes.load(SeqCst), 0, "shared vue process should remain owned");
    release_svelte();
    assert_eq!(spawner.closes.load(SeqCst), 1, "final release should close the process");
    release_vue_b();
    release_vue_b();
    assert_eq!(spawner.closes.load(SeqCst), 2, "final vue owner should close once");

    let release_new = r.acquire(&[vue_a]);
    r.transform(db, vue_a, request("/x", "y")).unwrap();
    assert_eq!(spawner.spawns.load(SeqCst), 3, "reacquiring should spawn a fresh process lazily");
    release_new();
    assert_eq!(spawner.closes.load(SeqCst), 3);
    r.close().unwrap();
}

// recordingMapper captures project configuration and lifecycle requests for host protocol tests.
// host_test.go:927 (The fields Go guards with mu; the configuration fields are set before the mapper is used.)
#[derive(Default)]
struct RecordingMapper {
    mu: Mutex<RecordingMapperState>,
    watched_files: Option<Vec<String>>,
    config_identity: Option<String>,
    dynamic_config: bool,
    option_diagnostics: Vec<OptionDiagnosticResult>,
}

#[derive(Default)]
struct RecordingMapperState {
    received: String,
    received_options: String,
    received_locale: String,
    project_handles: Vec<String>,
    closed_handles: Vec<String>,
    transform_handle: String,
    transform_params: String,
}

// host_test.go:953
struct BlockingMapper {
    recording_mapper: RecordingMapper,
    method: &'static str,
    // Go's `close(started)`: dropping the sender.
    started: Mutex<Option<Sender<()>>>,
    // Go's `<-proceed`, which the test's `close(proceed)` releases: the receiver sees the sender dropped.
    proceed: Mutex<Receiver<()>>,
}

// host_test.go:949 handlesProjects
impl TestMapper for RecordingMapper {
    fn handles_projects(&self) -> bool {
        true
    }
}

impl TestMapper for BlockingMapper {
    fn handles_projects(&self) -> bool {
        true
    }
}

impl Handler for BlockingMapper {
    // host_test.go:962
    fn handle_request(&self, method: &str, params: Option<&Value>) -> Result<Value, ipc::Error> {
        if method == self.method {
            drop(lock(&self.started).take());
            let _ = lock(&self.proceed).recv();
        }
        self.recording_mapper.handle_request(method, params)
    }

    fn handle_notification(&self, method: &str, params: Option<&Value>) -> Result<(), ipc::Error> {
        self.recording_mapper.handle_notification(method, params)
    }
}

// Go `string(raw)` of a json.Value: "" when it is empty (absent), else its JSON text.
fn raw_text(raw: Option<&Value>) -> String {
    raw.map_or_default(|value| json::marshal(value).unwrap())
}

impl Handler for RecordingMapper {
    // host_test.go:959
    fn handle_request(&self, method: &str, params_: Option<&Value>) -> Result<Value, ipc::Error> {
        match method {
            METHOD_INITIALIZE => {
                let p: InitializeParams = params(params_)?;
                lock(&self.mu).received_locale = p.locale;
                Ok(InitializeResult {
                    position_encoding: PositionEncoding::UTF8,
                    diagnostic_source: "mapper".to_string(),
                }
                .marshal_json())
            }
            METHOD_OPEN_PROJECT => {
                let p: OpenProjectParams = params(params_)?;
                let raw = raw_text(p.compiler_options.as_ref());
                let mut watched_files = self.watched_files.clone();
                {
                    let mut state = lock(&self.mu);
                    state.project_handles.push(p.project_handle.clone());
                    state.received = raw;
                    state.received_options = raw_text(p.options.as_ref());
                }
                let dynamic_config = self.dynamic_config;
                let config_identity_override = self.config_identity.clone();
                let option_diagnostics = self.option_diagnostics.clone();
                if !dynamic_config
                    && watched_files.is_none()
                    && config_identity_override.is_none()
                    && option_diagnostics.is_empty()
                {
                    return Ok(OpenProjectResult::default().marshal_json());
                }
                if dynamic_config && watched_files.is_none() {
                    watched_files = Some(vec![tspath::combine_paths(
                        &tspath::get_directory_path(&p.config_file_name),
                        &["mapper.config.js"],
                    )]);
                }
                let mut config_identity = String::new();
                if dynamic_config {
                    config_identity = format!("config:{}", raw_text(p.options.as_ref()));
                }
                if let Some(config_identity_override) = config_identity_override {
                    config_identity = config_identity_override;
                }
                Ok(OpenProjectResult {
                    config_identity,
                    watched_files: watched_files.unwrap_or_default(),
                    option_diagnostics,
                }
                .marshal_json())
            }
            METHOD_CLOSE_PROJECT => {
                let p: CloseProjectParams = params(params_)?;
                lock(&self.mu).closed_handles.push(p.project_handle);
                Ok(Value::Null)
            }
            METHOD_TRANSFORM => {
                let p: TransformParams = params(params_)?;
                {
                    let mut state = lock(&self.mu);
                    state.transform_handle.clone_from(&p.project_handle);
                    state.transform_params = raw_text(params_);
                }
                Ok(TransformResult {
                    mapped_output: MappedOutput {
                        text: p.content,
                        extension: ".ts".to_string(),
                        ..Default::default()
                    },
                    ..Default::default()
                }
                .marshal_json())
            }
            _ => Err(unexpected_method(method)),
        }
    }

    // host_test.go:1270
    fn handle_notification(
        &self,
        _method: &str,
        _params: Option<&Value>,
    ) -> Result<(), ipc::Error> {
        Ok(())
    }
}

// Go `&contentmapper.Mapper{Options: options, Name: name, Version: "1.0.0", Exec: []string{"mapper"}, CompilerOptions:
// compiler_options, DynamicConfig: dynamic_config}`.
fn project_mapper(
    options: &str,
    name: &str,
    compiler_options: &[&str],
    dynamic_config: bool,
) -> Mapper {
    let mut mapper = new_mapper("", &[], name, "1.0.0", &["mapper"]);
    mapper.definition.options = options.to_string();
    mapper.manifest.compiler_options =
        compiler_options.iter().map(std::string::ToString::to_string).collect();
    mapper.manifest.dynamic_config = dynamic_config;
    mapper
}

// host_test.go:1041
#[test]
fn test_project_lifecycle() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let mapper_process = Arc::new(RecordingMapper { dynamic_config: true, ..Default::default() });
    let spawner = fake_spawner(Some(Arc::clone(&mapper_process) as Arc<dyn TestMapper>));
    let host =
        new_host(&Context::background(), Arc::clone(&spawner) as Arc<dyn Spawner>, Locale::DEFAULT);

    let static_mapper = project_mapper(r#"{"mode":"static"}"#, "static", &[], false);
    let static_project = host
        .project(ProjectSpec {
            config_file_name: "/repo/tsconfig.json".to_string(),
            mappers: Arc::from([static_mapper]),
            compiler_options: Some(compiler_options(tsrs_core::CompilerOptions::default())),
        })
        .unwrap();
    assert_eq!(spawner.spawns.load(SeqCst), 0, "static identity should not spawn the mapper");
    let static_identities = static_project.identities().unwrap();
    assert_eq!(static_identities.len(), 1);
    static_project.close().unwrap();

    let dynamic_a = project_mapper(r#"{"mode":"a"}"#, "dynamic", &["jsx"], true);
    let dynamic_b = project_mapper(r#"{"mode":"b"}"#, "dynamic", &[], true);
    let mappers: Arc<[Mapper]> = Arc::from([dynamic_a, dynamic_b]);
    let dynamic_a_options = compiler_options(tsrs_core::CompilerOptions::default());
    let project = |config_file_name: &str,
                   mappers: Arc<[Mapper]>,
                   compiler_options: Option<Arc<CompilerOptions>>| {
        host.project(ProjectSpec {
            config_file_name: config_file_name.to_string(),
            mappers,
            compiler_options,
        })
        .unwrap()
    };
    let project_a = project(
        "/repo/a/tsconfig.json",
        Arc::clone(&mappers),
        Some(Arc::clone(&dynamic_a_options)),
    );
    let project_a_reversed = project(
        "/repo/reversed/tsconfig.json",
        Arc::from([mappers[1].clone(), mappers[0].clone()]),
        Some(Arc::clone(&dynamic_a_options)),
    );
    let project_different_options = project(
        "/repo/options/tsconfig.json",
        Arc::from([mappers[0].clone()]),
        Some(compiler_options(CompilerOptions { jsx: JsxEmit::REACT, ..Default::default() })),
    );
    let project_b = project(
        "/repo/b/tsconfig.json",
        Arc::from([mappers[0].clone()]),
        Some(compiler_options(tsrs_core::CompilerOptions::default())),
    );
    let project_a_again = project(
        "/repo/a/tsconfig.json",
        Arc::clone(&mappers),
        Some(Arc::clone(&dynamic_a_options)),
    );
    assert_eq!(
        spawner.spawns.load(SeqCst),
        0,
        "getting dynamic projects should not start the mapper"
    );
    let project_a_identities = project_a.identities().unwrap();
    let project_a_reversed_identities = project_a_reversed.identities().unwrap();
    let project_different_option_identities = project_different_options.identities().unwrap();
    let project_b_identities = project_b.identities().unwrap();
    assert_eq!(project_a_identities.len(), 2);
    assert_eq!(project_a_reversed_identities.len(), 2);
    assert_eq!(project_a_identities[0], project_a_reversed_identities[1]);
    assert_eq!(project_a_identities[1], project_a_reversed_identities[0]);
    assert_ne!(project_a_identities[0], project_different_option_identities[0]);
    assert_eq!(project_b_identities.len(), 1);
    assert_eq!(spawner.spawns.load(SeqCst), 1, "dynamic projects should share one mapper process");
    let project_a_watched_files = project_a.watched_files().unwrap();
    let project_b_watched_files = project_b.watched_files().unwrap();
    assert_eq!(project_a_watched_files.len(), 1);
    assert_eq!(project_b_watched_files.len(), 1);

    project_a.transform(db, &mappers[1], request("/repo/a/file.ext", "x")).unwrap();
    {
        let state = lock(&mapper_process.mu);
        assert!(state.project_handles[..2].contains(&state.transform_handle));
    }

    project_a_again.close().unwrap();
    project_a.close().unwrap();
    project_a_reversed.close().unwrap();
    project_different_options.close().unwrap();
    project_b.close().unwrap();
    let timings = host.timings();
    let dynamic_timings = timings.mappers[&mappers[0].identity()];
    assert_eq!(dynamic_timings.spawn.count, 1);
    assert_eq!(dynamic_timings.initialize.count, 1);
    assert_eq!(dynamic_timings.open_project.count, 6);
    assert_eq!(dynamic_timings.transform.count, 1);
    assert_eq!(dynamic_timings.close_project.count, 6);
    let state = lock(&mapper_process.mu);
    assert_eq!(state.project_handles.len(), 6);
    assert_eq!(state.closed_handles.len(), 6);
    drop(state);
    host.close().unwrap();
}

// host_test.go:1146
#[test]
fn test_project_methods_after_host_close() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let mapper_process = Arc::new(RecordingMapper { dynamic_config: true, ..Default::default() });
    let host =
        new_host(&Context::background(), fake_spawner(Some(mapper_process)), Locale::DEFAULT);
    let mapper = project_mapper("", "dynamic", &[], true);
    let mappers: Arc<[Mapper]> = Arc::from([mapper]);
    let project = host
        .project(ProjectSpec {
            config_file_name: "/repo/tsconfig.json".to_string(),
            mappers: Arc::clone(&mappers),
            compiler_options: Some(compiler_options(tsrs_core::CompilerOptions::default())),
        })
        .unwrap();
    project.transform(db, &mappers[0], request("/repo/file.ext", "x")).unwrap();
    let identity = project.identity(&Mapper::default()).unwrap();
    assert_eq!(identity, "");
    host.close().unwrap();

    project.refresh().unwrap();
    let identities = project.identities().unwrap();
    assert_eq!(identities.len(), 0);
    let identity = project.identity(&mappers[0]).unwrap();
    assert_eq!(identity, "");
    let identity = project.identity(&Mapper::default()).unwrap();
    assert_eq!(identity, "");
    let watched_files = project.watched_files().unwrap();
    assert_eq!(watched_files.len(), 0);
    assert_eq!(project.diagnostics().len(), 0);
    let err = project.transform(db, &mappers[0], request("/repo/file.ext", "x")).unwrap_err();
    assert!(err.to_string().contains("content mapper project is closed"), "{err}");
    let _ = project.close();
}

// host_test.go:1184 (Go's synctest.Wait, then a check that Close has returned, becomes a bounded wait for Close to
// return. The bound is below the ten-second initialize timeout, so a Close that waits for the initialize request
// to time out fails too.)
#[test]
fn test_host_close_cancels_pending_requests() {
    for method in [METHOD_INITIALIZE, METHOD_OPEN_PROJECT, METHOD_TRANSFORM, METHOD_CLOSE_PROJECT] {
        let (started_tx, started) = mpsc::channel::<()>();
        let (proceed, proceed_rx) = mpsc::channel::<()>();
        let mapper = Arc::new(BlockingMapper {
            recording_mapper: RecordingMapper::default(),
            method,
            started: Mutex::new(Some(started_tx)),
            proceed: Mutex::new(proceed_rx),
        });
        let spawner = fake_spawner(Some(mapper));
        let host = new_host(
            &Context::background(),
            Arc::clone(&spawner) as Arc<dyn Spawner>,
            Locale::DEFAULT,
        );
        let definition = new_mapper("", &[], "mapper", "", &["mapper"]);
        let transform_done = {
            let host = Arc::clone(&host);
            thread::spawn(move || {
                host.transform(
                    &tsrs_ast::FileStorage::new(8192),
                    &definition,
                    request("/a.vue", "x"),
                )
                .map(|_| ())
            })
        };
        let _ = started.recv();

        let (close_done_tx, close_done) = mpsc::channel();
        {
            let host = Arc::clone(&host);
            thread::spawn(move || {
                let _ = close_done_tx.send(host.close());
            });
        }
        close_done
            .recv_timeout(Duration::from_secs(3))
            .unwrap_or_else(|_| {
                panic!("{method}: Close blocked waiting for a pending mapper request")
            })
            .unwrap();
        let result = transform_done.join().unwrap();
        if method == METHOD_CLOSE_PROJECT {
            result.unwrap();
        } else {
            assert!(result.is_err(), "{method}");
        }
        assert_eq!(spawner.closes.load(SeqCst), 1, "{method}");
        drop(proceed);
        host.close().unwrap();
    }
}

// Go binds the host to the context it is made with (hostimpl.go:376 `context.AfterFunc(ctx, func() { _ = h.Close() })`):
// cancelling it, as the command line's first SIGINT does, releases a request waiting on a mapper that never answers and
// closes the mapper process, without an explicit Close.
#[test]
fn test_host_context_cancel_cancels_pending_requests() {
    for method in [METHOD_INITIALIZE, METHOD_OPEN_PROJECT, METHOD_TRANSFORM, METHOD_CLOSE_PROJECT] {
        let (started_tx, started) = mpsc::channel::<()>();
        let (proceed, proceed_rx) = mpsc::channel::<()>();
        let mapper = Arc::new(BlockingMapper {
            recording_mapper: RecordingMapper::default(),
            method,
            started: Mutex::new(Some(started_tx)),
            proceed: Mutex::new(proceed_rx),
        });
        let spawner = fake_spawner(Some(mapper));
        let (ctx, cancel) = Context::background().with_cancel();
        let host = new_host(&ctx, Arc::clone(&spawner) as Arc<dyn Spawner>, Locale::DEFAULT);
        let definition = new_mapper("", &[], "mapper", "", &["mapper"]);
        let (transform_done_tx, transform_done) = mpsc::channel();
        {
            let host = Arc::clone(&host);
            thread::spawn(move || {
                let _ = transform_done_tx.send(
                    host.transform(
                        &tsrs_ast::FileStorage::new(8192),
                        &definition,
                        request("/a.vue", "x"),
                    )
                    .map(|_| ()),
                );
            });
        }
        let _ = started.recv();

        cancel.call();
        let result = transform_done.recv_timeout(Duration::from_secs(3)).unwrap_or_else(|_| {
            panic!("{method}: the request kept waiting after the host's context was cancelled")
        });
        if method == METHOD_CLOSE_PROJECT {
            result.unwrap();
        } else {
            assert!(result.is_err(), "{method}");
        }
        // The context's callback closes the host on its own thread.
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while spawner.closes.load(SeqCst) == 0 && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(spawner.closes.load(SeqCst), 1, "{method}");
        drop(proceed);
        host.close().unwrap();
    }
}

// Runs one transform of a project whose mapper is `mapper_process` and returns its error's ProjectError kind (Go's
// errors.AsType of a *TransformError, then of a *ProjectError in it).
fn project_error_kind(
    mapper_process: RecordingMapper,
    project_mapper_: Mapper,
) -> ProjectErrorKind {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let host = new_host(
        &Context::background(),
        fake_spawner(Some(Arc::new(mapper_process))),
        Locale::DEFAULT,
    );
    let mappers: Arc<[Mapper]> = Arc::from([project_mapper_]);
    let project = host
        .project(ProjectSpec {
            config_file_name: "/repo/tsconfig.json".to_string(),
            mappers: Arc::clone(&mappers),
            compiler_options: Some(compiler_options(tsrs_core::CompilerOptions::default())),
        })
        .unwrap();
    let err = project.transform(db, &mappers[0], request("/repo/file.ext", "x")).unwrap_err();
    let transform_error =
        err.as_transform_error().unwrap_or_else(|| panic!("expected TransformError, got {err}"));
    let project_error = Error::Transform(transform_error.clone())
        .as_project_error()
        .copied()
        .unwrap_or_else(|| panic!("expected ProjectError, got {err}"));
    let _ = project.close();
    host.close().unwrap();
    project_error.kind
}

// Go `&contentmapper.Mapper{Package: "dynamic", Name: "dynamic", Version: "1.0.0", Exec: []string{"mapper"}, DynamicConfig: true}`.
fn dynamic_package_mapper() -> Mapper {
    let mut mapper = new_mapper("dynamic", &[], "dynamic", "1.0.0", &["mapper"]);
    mapper.manifest.dynamic_config = true;
    mapper
}

// host_test.go:1233
#[test]
fn test_project_rejects_relative_watched_files() {
    let mapper_process = RecordingMapper {
        watched_files: Some(vec!["mapper.config.js".to_string()]),
        dynamic_config: true,
        ..Default::default()
    };
    assert_eq!(
        project_error_kind(mapper_process, dynamic_package_mapper()),
        ProjectErrorKind::NonAbsoluteWatchedFile
    );
}

// host_test.go:1256
#[test]
fn test_dynamic_project_requires_config_identity() {
    let mapper_process = RecordingMapper {
        config_identity: Some(String::new()),
        dynamic_config: true,
        ..Default::default()
    };
    assert_eq!(
        project_error_kind(mapper_process, dynamic_package_mapper()),
        ProjectErrorKind::MissingConfigIdentity
    );
}

// host_test.go:1280
#[test]
fn test_static_mapper_rejects_dynamic_project_response_fields() {
    let tests = [
        (
            "config identity",
            RecordingMapper { config_identity: Some("dynamic".to_string()), ..Default::default() },
            ProjectErrorKind::UnexpectedConfigIdentity,
        ),
        (
            "watched files",
            RecordingMapper {
                watched_files: Some(vec!["/repo/mapper.config.js".to_string()]),
                ..Default::default()
            },
            ProjectErrorKind::UnexpectedWatchedFiles,
        ),
    ];
    for (name, mapper, kind) in tests {
        let project_mapper = new_mapper("", &[], "static", "1.0.0", &["mapper"]);
        assert_eq!(project_error_kind(mapper, project_mapper), kind, "{name}");
    }
}

// host_test.go:1312
#[test]
fn test_project_rejects_invalid_option_diagnostic_path() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let mapper_process = RecordingMapper {
        option_diagnostics: vec![OptionDiagnosticResult {
            path: vec![Value::Null],
            message_text: "Invalid option.".to_string(),
            code: 123,
        }],
        ..Default::default()
    };
    let host = new_host(
        &Context::background(),
        fake_spawner(Some(Arc::new(mapper_process))),
        Locale::DEFAULT,
    );
    let project_mapper = new_mapper("", &[], "mapper", "1.0.0", &["mapper"]);
    let mappers: Arc<[Mapper]> = Arc::from([project_mapper]);
    let project = host
        .project(ProjectSpec {
            mappers: Arc::clone(&mappers),
            compiler_options: Some(compiler_options(tsrs_core::CompilerOptions::default())),
            ..Default::default()
        })
        .unwrap();
    let err = project.transform(db, &mappers[0], request("/repo/file.ext", "x")).unwrap_err();
    let transform_error =
        err.as_transform_error().unwrap_or_else(|| panic!("expected TransformError, got {err}"));
    let project_error =
        Error::Transform(transform_error.clone()).as_project_error().copied().unwrap();
    assert_eq!(project_error.kind, ProjectErrorKind::MalformedResponse);
    let _ = project.close();
    host.close().unwrap();
}

// host_test.go:1336 (Go `locale.Parse("cs-CZ")`: tsrs ports English only and keeps a locale's tag.)
#[test]
fn test_runner_forwards_project_options() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let mapper = Arc::new(RecordingMapper::default());
    let diagnostic_locale = Locale("cs-CZ".to_string());
    let r = new_host(
        &Context::background(),
        fake_spawner(Some(Arc::clone(&mapper) as Arc<dyn TestMapper>)),
        diagnostic_locale,
    );

    let mapper_definition =
        project_mapper(r#"{"strictTemplates":true}"#, "vue", &["target", "jsx"], false);
    let options = compiler_options(CompilerOptions {
        target: ScriptTarget::ES2020,
        strict: Tristate::True,
        ..Default::default()
    });
    let mappers: Arc<[Mapper]> = Arc::from([mapper_definition]);
    let project = r
        .project(ProjectSpec {
            mappers: Arc::clone(&mappers),
            compiler_options: Some(Arc::clone(&options)),
            ..Default::default()
        })
        .unwrap();
    project.transform(db, &mappers[0], request("/a.vue", "x")).unwrap();

    let want = json::marshal(&compiler_options_to_go_json(&options)).unwrap();
    {
        let state = lock(&mapper.mu);
        assert_eq!(state.received, want);
        assert_eq!(state.received_options, r#"{"strictTemplates":true}"#);
        assert_eq!(state.received_locale, "cs-CZ");
        assert!(!state.transform_params.contains(r#""options""#));
        assert!(!state.transform_params.contains(r#""compilerOptions""#));
    }
    project.close().unwrap();
    r.close().unwrap();
}

// host_test.go:1368
#[test]
fn test_host_set_locale_restarts_mapper() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let mapper = Arc::new(RecordingMapper::default());
    let spawner = fake_spawner(Some(Arc::clone(&mapper) as Arc<dyn TestMapper>));
    let r =
        new_host(&Context::background(), Arc::clone(&spawner) as Arc<dyn Spawner>, Locale::DEFAULT);

    let definition = new_mapper("", &[], "vue", "1.0.0", &["vue-mapper"]);
    let release = r.acquire(&[&definition]);

    r.transform(db, &definition, request("/a.vue", "x")).unwrap();
    assert_eq!(spawner.spawns.load(SeqCst), 1);

    r.set_locale(Locale("fr".to_string()));
    assert_eq!(spawner.closes.load(SeqCst), 1);

    r.transform(db, &definition, request("/a.vue", "x")).unwrap();
    assert_eq!(spawner.spawns.load(SeqCst), 2);
    assert_eq!(lock(&mapper.mu).received_locale, "fr");
    release();
    r.close().unwrap();
}

// host_test.go:1396
#[test]
fn test_host_set_locale_waits_for_transform() {
    let (started_tx, started) = mpsc::channel::<()>();
    let (proceed, proceed_rx) = mpsc::channel::<()>();
    let mapper = Arc::new(BlockingMapper {
        recording_mapper: RecordingMapper::default(),
        method: METHOD_TRANSFORM,
        started: Mutex::new(Some(started_tx)),
        proceed: Mutex::new(proceed_rx),
    });
    let spawner = fake_spawner(Some(mapper));
    let r =
        new_host(&Context::background(), Arc::clone(&spawner) as Arc<dyn Spawner>, Locale::DEFAULT);
    let definition = new_mapper("", &[], "vue", "1.0.0", &["vue-mapper"]);

    let transform_done = {
        let r = Arc::clone(&r);
        thread::spawn(move || {
            r.transform(&tsrs_ast::FileStorage::new(8192), &definition, request("/a.vue", "x"))
                .map(|_| ())
        })
    };
    let _ = started.recv();

    let (set_started_tx, set_started) = mpsc::channel::<()>();
    let (set_done_tx, set_done) = mpsc::channel::<()>();
    {
        let r = Arc::clone(&r);
        thread::spawn(move || {
            drop(set_started_tx);
            r.set_locale(Locale("fr".to_string()));
            drop(set_done_tx);
        });
    }
    let _ = set_started.recv();
    let set_completed = matches!(set_done.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    assert!(!set_completed, "SetLocale completed while a transform was in flight");

    drop(proceed);
    transform_done.join().unwrap().unwrap();
    let _ = set_done.recv();
    assert_eq!(spawner.closes.load(SeqCst), 1);
    r.close().unwrap();
}

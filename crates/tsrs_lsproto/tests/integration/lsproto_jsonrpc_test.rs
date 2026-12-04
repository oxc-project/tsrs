// lsp/lsproto/jsonrpc_test.go (named after src/lsproto_jsonrpc.rs). BenchmarkMarshalCompletionResponse is a benchmark,
// not a test, and is not ported.

use tsrs_lsproto::json::{Json, Value, marshal};
use tsrs_lsproto::jsonrpc::{
    CODE_INTERNAL_ERROR, CODE_INVALID_PARAMS, ResponseError, new_id_int, new_id_string,
};
use tsrs_lsproto::lsp_generated::*;
use tsrs_lsproto::{Message, RequestMessage, ResponseMessage};

// The Go test's `[]any` of message pointers.
enum Inner {
    Response(ResponseMessage),
    Request(RequestMessage),
}

// jsonrpc_test.go:12
#[test]
fn test_marshal_message() {
    // Go's text holds the invalid byte "\xff", which a Rust string cannot; json.Marshal writes it as U+FFFD.
    let text = "invalid \u{FFFD} utf8 <b>&amp; \"quoted\"";
    let hover = Hover {
        contents: MarkupContentOrStringOrMarkedStringWithLanguageOrMarkedStrings {
            markup_content: Some(MarkupContent {
                kind: MarkupKind::MARKDOWN,
                value: text.to_string(),
            }),
            ..Default::default()
        },
        ..Default::default()
    };
    let inner = [
        Inner::Response(ResponseMessage {
            id: Some(new_id_int(1)),
            result: Some(hover.to_json()),
            ..Default::default()
        }),
        Inner::Response(ResponseMessage { id: Some(new_id_string("a")), ..Default::default() }),
        Inner::Response(ResponseMessage {
            id: Some(new_id_int(2)),
            error: Some(ResponseError { code: -32601, message: text.to_string(), data: None }),
            ..Default::default()
        }),
        Inner::Request(RequestMessage {
            id: Some(new_id_string("ts1")),
            method: WORKSPACE_CONFIGURATION_INFO.method,
            params: Some(ConfigurationParams::default().to_json()),
            ..Default::default()
        }),
        Inner::Request(RequestMessage {
            id: None,
            method: WINDOW_LOG_MESSAGE_INFO.method,
            params: Some(
                LogMessageParams { type_: MessageType::INFO, message: text.to_string() }.to_json(),
            ),
            ..Default::default()
        }),
    ];
    // Go's json.Marshal of each inner message, recorded from Go at this commit (not part of the Go test, which only
    // compares the two encodings; tsrs's encoder is separate from Go's, so it is pinned here too).
    let go_expected = [
        r#"{"jsonrpc":"2.0","id":1,"result":{"contents":{"kind":"markdown","value":"invalid � utf8 <b>&amp; \"quoted\""}}}"#,
        r#"{"jsonrpc":"2.0","id":"a"}"#,
        r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32601,"message":"invalid � utf8 <b>&amp; \"quoted\""}}"#,
        r#"{"jsonrpc":"2.0","id":"ts1","method":"workspace/configuration","params":{"items":[]}}"#,
        r#"{"jsonrpc":"2.0","method":"window/logMessage","params":{"type":3,"message":"invalid � utf8 <b>&amp; \"quoted\""}}"#,
    ];
    for (msg, go_expected) in inner.into_iter().zip(go_expected) {
        let (expected, wrapped): (String, Message) = match msg {
            Inner::Response(msg) => (marshal(&msg).unwrap(), msg.message()),
            Inner::Request(msg) => (marshal(&msg).unwrap(), msg.message()),
        };
        let actual = marshal(&wrapped).unwrap();
        assert_eq!(actual, expected);
        assert_eq!(expected, go_expected);
    }
}

// jsonrpc_test.go:39
// Go's "nil receiver" case has no counterpart: a Rust `ResponseError` is never nil. Its "unmarshalable data" (a
// channel) becomes a non-finite number, the value tsrs's encoder cannot marshal.
#[test]
fn test_response_error_string() {
    let mut details = tsrs_core::json::JsonMap::new();
    details.extend([(
        "details".to_string(),
        Value::Array(vec![
            Value::String(r#"expected "name""#.to_string()),
            Value::String("line\nbreak".to_string()),
        ]),
    )]);
    let tests = [
        (
            "JSON details",
            ResponseError {
                code: CODE_INVALID_PARAMS,
                message: "invalid params".to_string(),
                data: Some(Value::Object(details)),
            },
            "[-32602]: invalid params\n".to_string()
                + r#"{"details":["expected \"name\"","line\nbreak"]}"#,
        ),
        (
            "nil data",
            ResponseError { code: CODE_INTERNAL_ERROR, message: "failed".to_string(), data: None },
            "[-32603]: failed".to_string(),
        ),
        (
            "unmarshalable data",
            ResponseError {
                code: CODE_INTERNAL_ERROR,
                message: "failed".to_string(),
                data: Some(Value::Number(f64::NAN)),
            },
            "[-32603]: failed".to_string(),
        ),
    ];
    for (name, err, want) in tests {
        assert_eq!(err.string(), want, "{name}");
        assert_eq!(err.to_string(), want, "{name}");
    }
}

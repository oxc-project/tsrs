// Port of tsc/internal/lsp/server_contentmapper_test.go.

use std::io::Write;
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tsrs_contentmappertest as contentmappertest;
use tsrs_core::json::Value;
use tsrs_lsproto as lsproto;
use tsrs_lsproto::{Json, Method, ResponseMessage};

use crate::lsptestutil::{new_lsp_client, test_server_options};
use crate::server_projectinfo_test::expected_code_action_kinds;

// server_contentmapper_test.go:22
#[test]
fn test_set_content_mapper_contributions_before_did_open() {
    tsrs_compiler::with_session(|db| {
        let component = "<component name=\"ProfileCard\">\n<template><h1>{{ title }}</h1></template>\n<script lang=\"ts\">\nexport const title = \"Profile\";\n</script>";
        let package_json = contentmappertest::package_json(contentmappertest::COMPONENT_MAPPER);
        let files = [
            (
                "/home/project/tsconfig.json",
                r#"{
			"compilerOptions": { "target": "es2020", "module": "esnext", "moduleResolution": "bundler", "strict": true },
			"contentMappers": [ { "package": "mapper", "extensions": [".vue"], "include": ["*.vue"] } ]
		}"#,
            ),
            ("/home/project/node_modules/mapper/package.json", package_json.as_str()),
            ("/home/project/ProfileCard.vue", component),
        ];

        let registrations: Arc<Mutex<Vec<lsproto::Registration>>> = Arc::default();
        let unregistrations: Arc<Mutex<Vec<lsproto::Unregistration>>> = Arc::default();
        let (unregistered_signal, unregistered) = sync_channel::<()>(1);
        let on_server_request = {
            let registrations = Arc::clone(&registrations);
            let unregistrations = Arc::clone(&unregistrations);
            move |req: &lsproto::RequestMessage| match &req.method {
                method if *method == lsproto::WORKSPACE_CONFIGURATION_INFO.method => {
                    Some(ResponseMessage {
                        id: req.id.clone(),
                        result: Some(Value::Array(vec![Value::Null; 4])),
                        ..Default::default()
                    })
                }
                method if *method == Method::CLIENT_REGISTER_CAPABILITY => {
                    let params = req.unmarshal_params::<lsproto::RegistrationParams>().unwrap();
                    registrations.lock().unwrap().extend(params.registrations);
                    Some(ResponseMessage {
                        id: req.id.clone(),
                        result: Some(lsproto::Null.to_json()),
                        ..Default::default()
                    })
                }
                method if *method == Method::CLIENT_UNREGISTER_CAPABILITY => {
                    let params = req.unmarshal_params::<lsproto::UnregistrationParams>().unwrap();
                    unregistrations.lock().unwrap().extend(params.unregisterations);
                    unregistered_signal.send(()).unwrap();
                    Some(ResponseMessage {
                        id: req.id.clone(),
                        result: Some(lsproto::Null.to_json()),
                        ..Default::default()
                    })
                }
                _ => None,
            }
        };

        let mut options = test_server_options("/home/project", &files);
        let fs = Arc::clone(options.fs.as_ref().unwrap());
        let spawner = contentmappertest::new_spawner();
        options.spawn = Some(Arc::new(
            move |command: &[String], dir: &str, stderr: Option<Box<dyn Write + Send>>| {
                spawner.spawn(command, dir, stderr)
            },
        ));
        let (client, close_client) = new_lsp_client(db, options, Some(Box::new(on_server_request)));

        let capabilities = lsproto::unmarshal::<lsproto::ClientCapabilities>(
            br#"{
            "workspace": { "fileOperations": { "dynamicRegistration": true, "willRename": true } },
            "textDocument": {
                "filters": { "relativePatternSupport": true },
                "synchronization": { "dynamicRegistration": true },
                "documentSymbol": { "dynamicRegistration": true },
                "foldingRange": { "dynamicRegistration": true },
                "selectionRange": { "dynamicRegistration": true },
                "inlayHint": { "dynamicRegistration": true },
                "codeLens": { "dynamicRegistration": true },
                "codeAction": { "dynamicRegistration": true },
                "formatting": { "dynamicRegistration": true },
                "rangeFormatting": { "dynamicRegistration": true },
                "onTypeFormatting": { "dynamicRegistration": true },
                "linkedEditingRange": { "dynamicRegistration": true },
                "callHierarchy": { "dynamicRegistration": true },
                "semanticTokens": {
                    "dynamicRegistration": true,
                    "requests": {},
                    "tokenTypes": [],
                    "tokenModifiers": [],
                    "formats": ["relative"]
                }
            }
        }"#,
        )
        .unwrap();
        let (initialize, _) = client.send_request(
            lsproto::INITIALIZE_INFO,
            lsproto::InitializeParams {
                capabilities,
                root_uri: lsproto::DocumentUriOrNull {
                    document_uri: Some(lsproto::DocumentUri::from("file:///home/project")),
                },
                initialization_options: Some(lsproto::InitializationOptionsOrNull {
                    initialization_options: Some(lsproto::InitializationOptions {
                        run_external_code: Some(true),
                        ..Default::default()
                    }),
                }),
                ..Default::default()
            },
        );
        assert!(initialize.error.is_none(), "initialize failed: {:?}", initialize.error);
        client.send_notification(lsproto::INITIALIZED_INFO, lsproto::InitializedParams::default());
        client.server.init_complete().wait();

        let uri = lsproto::DocumentUri::from("file:///home/project/ProfileCard.vue");
        let (response, _) = client.send_request(
            lsproto::CUSTOM_SET_CONTENT_MAPPER_CONTRIBUTIONS_INFO,
            lsproto::SetContentMapperContributionsParams {
                open_documents: vec![lsproto::TextDocumentIdentifier { uri: uri.clone() }],
                contributions: vec![Some(lsproto::ContentMapperContribution {
                    contributor_id: "test".to_string(),
                    extensions: Some(vec![".vue".to_string(), ".svelte".to_string()]),
                    inferred_project_contribution: None,
                })],
            },
        );
        assert!(response.error.is_none(), "{:?}", response.error);

        let registered = registrations.lock().unwrap().clone();
        assert!(!registered.is_empty(), "expected dynamic registrations");
        let mut expected_mapper_registrations: Vec<(&str, bool)> = [
            "content-mapper-did-open",
            "content-mapper-did-change",
            "content-mapper-did-close",
            "content-mapper-semantic-tokens",
            "content-mapper-document-symbol",
            "content-mapper-folding-range",
            "content-mapper-selection-range",
            "content-mapper-inlay-hint",
            "content-mapper-code-lens",
            "content-mapper-code-action",
            "content-mapper-formatting",
            "content-mapper-range-formatting",
            "content-mapper-on-type-formatting",
            "content-mapper-linked-editing",
            "content-mapper-call-hierarchy",
            "content-mapper-will-rename-files",
        ]
        .into_iter()
        .map(|id| (id, false))
        .collect();
        let relative_pattern = |selector: &lsproto::DocumentSelectorOrNull| {
            let selector = selector.document_selector.as_ref().unwrap();
            assert_eq!(selector.len(), 1);
            selector[0].pattern.as_ref().unwrap().pattern.relative_pattern.clone().unwrap()
        };
        for registration in &registered {
            if let Some(found) =
                expected_mapper_registrations.iter_mut().find(|(id, _)| *id == registration.id)
            {
                found.1 = true;
            } else {
                assert!(
                    !registration.id.starts_with("content-mapper-"),
                    "unexpected unsupported content mapper registration {:?}",
                    registration.id
                );
            }
            let options = registration.register_options.as_ref();
            match registration.id.as_str() {
                "content-mapper-did-open" => {
                    let pattern = relative_pattern(
                        &options
                            .unwrap()
                            .text_document_did_open
                            .as_ref()
                            .unwrap()
                            .document_selector,
                    );
                    assert_eq!(pattern.base_uri.uri.unwrap().0, "file:///home/project");
                    assert_eq!(pattern.pattern, "*.vue");
                }
                "content-mapper-semantic-tokens" => {
                    let pattern = relative_pattern(
                        &options
                            .unwrap()
                            .text_document_semantic_tokens
                            .as_ref()
                            .unwrap()
                            .document_selector,
                    );
                    assert_eq!(pattern.base_uri.uri.unwrap().0, "file:///home/project");
                    assert_eq!(pattern.pattern, "*.vue");
                }
                "content-mapper-code-action" => {
                    let code_action = options.unwrap().text_document_code_action.as_ref().unwrap();
                    assert_eq!(
                        code_action.code_action_kinds.as_ref().unwrap(),
                        &expected_code_action_kinds()
                    );
                }
                "content-mapper-will-rename-files" => {
                    // Rename filters deliberately cover the whole extension, even for narrowed selectors.
                    let filters =
                        &options.unwrap().workspace_will_rename_files.as_ref().unwrap().filters;
                    assert_eq!(filters.len(), 1);
                    assert_eq!(filters[0].pattern.glob, "**/*.vue");
                }
                _ => {}
            }
        }
        for (id, found) in &expected_mapper_registrations {
            assert!(found, "expected {id} registration for .vue");
        }

        client.send_notification(
            lsproto::TEXT_DOCUMENT_DID_OPEN_INFO,
            lsproto::DidOpenTextDocumentParams {
                text_document: lsproto::TextDocumentItem {
                    uri: uri.clone(),
                    language_id: lsproto::LanguageKind("vue".into()),
                    version: 1,
                    text: component.to_string(),
                },
            },
        );
        let text_document = lsproto::TextDocumentIdentifier { uri: uri.clone() };
        let position = lsproto::Position { line: 3, character: 15 };
        let hover_params = || lsproto::HoverParams {
            text_document: text_document.clone(),
            position,
            ..Default::default()
        };
        let (hover_msg, hover) =
            client.send_request(lsproto::TEXT_DOCUMENT_HOVER_INFO, hover_params());
        assert!(hover_msg.error.is_none(), "{:?}", hover_msg.error);
        assert!(hover.unwrap().hover.is_some(), "expected hover after first foreign didOpen");

        fs.write_file(
        "/home/project/tsconfig.json",
        r#"{
		"compilerOptions": { "target": "es2020", "module": "esnext", "moduleResolution": "bundler", "strict": true }
	}"#,
    )
    .unwrap();
        client.send_notification(
            lsproto::WORKSPACE_DID_CHANGE_WATCHED_FILES_INFO,
            lsproto::DidChangeWatchedFilesParams {
                changes: vec![lsproto::FileEvent {
                    uri: lsproto::DocumentUri::from("file:///home/project/tsconfig.json"),
                    type_: lsproto::FileChangeType::CHANGED,
                }],
            },
        );
        let (hover_msg, hover) =
            client.send_request(lsproto::TEXT_DOCUMENT_HOVER_INFO, hover_params());
        assert!(
            hover_msg.error.is_none(),
            "request before didClose should return a null result: {:?}",
            hover_msg.error
        );
        assert!(hover.unwrap().hover.is_none());
        let (diagnostic_msg, diagnostics) = client.send_request(
            lsproto::TEXT_DOCUMENT_DIAGNOSTIC_INFO,
            lsproto::DocumentDiagnosticParams {
                text_document: text_document.clone(),
                ..Default::default()
            },
        );
        assert!(
            diagnostic_msg.error.is_none(),
            "diagnostics before didClose should return an empty report: {:?}",
            diagnostic_msg.error
        );
        assert_eq!(diagnostics.unwrap().full_document_diagnostic_report.unwrap().items.len(), 0);
        let (completion_msg, completion) = client.send_request(
            lsproto::TEXT_DOCUMENT_COMPLETION_INFO,
            lsproto::CompletionParams {
                text_document: text_document.clone(),
                position,
                ..Default::default()
            },
        );
        assert!(completion_msg.error.is_none(), "{:?}", completion_msg.error);
        let completion = completion.unwrap();
        assert!(completion.items.is_none() && completion.list.is_none());
        let (references_msg, references) = client.send_request(
            lsproto::TEXT_DOCUMENT_REFERENCES_INFO,
            lsproto::ReferenceParams {
                text_document: text_document.clone(),
                position,
                context: lsproto::ReferenceContext { include_declaration: true },
                ..Default::default()
            },
        );
        assert!(references_msg.error.is_none(), "{:?}", references_msg.error);
        assert!(references.unwrap().locations.is_none());
        // Go builds typed params structs; where some of their fields are private here, the requests are written as
        // the JSON those structs marshal to.
        let text_document_json = format!(r#"{{"uri":"{}"}}"#, uri.0);
        let position_json = r#"{"line":3,"character":15}"#;
        let rename_params = format!(
            r#"{{"textDocument":{text_document_json},"position":{position_json},"newName":"renamed"}}"#
        );
        let (rename_msg, rename) = client.send_request(
            lsproto::TEXT_DOCUMENT_RENAME_INFO,
            lsproto::unmarshal::<lsproto::RenameParams>(rename_params.as_bytes()).unwrap(),
        );
        assert!(rename_msg.error.is_none(), "{:?}", rename_msg.error);
        assert!(rename.unwrap().workspace_edit.is_none());

        let range_json = format!(r#"{{"start":{position_json},"end":{position_json}}}"#);
        let options_json = r#"{"tabSize":4,"insertSpaces":true}"#;
        let item_json = format!(
            r#"{{"name":"stale","kind":12,"uri":"{}","range":{range_json},"selectionRange":{range_json}}}"#,
            uri.0
        );
        let at_position =
            format!(r#"{{"textDocument":{text_document_json},"position":{position_json}}}"#);
        let document = format!(r#"{{"textDocument":{text_document_json}}}"#);
        let in_range = format!(r#"{{"textDocument":{text_document_json},"range":{range_json}}}"#);
        for (method, params) in [
            (Method::TEXT_DOCUMENT_SIGNATURE_HELP, at_position.clone()),
            (Method::TEXT_DOCUMENT_DEFINITION, at_position.clone()),
            (Method::TEXT_DOCUMENT_TYPE_DEFINITION, at_position.clone()),
            (Method::TEXT_DOCUMENT_IMPLEMENTATION, at_position.clone()),
            (Method::TEXT_DOCUMENT_DOCUMENT_HIGHLIGHT, at_position.clone()),
            (
                Method::TEXT_DOCUMENT_CODE_ACTION,
                format!(
                    r#"{{"textDocument":{text_document_json},"range":{range_json},"context":{{"diagnostics":[]}}}}"#
                ),
            ),
            (Method::TEXT_DOCUMENT_SEMANTIC_TOKENS_FULL, document.clone()),
            (Method::TEXT_DOCUMENT_SEMANTIC_TOKENS_RANGE, in_range.clone()),
            (Method::TEXT_DOCUMENT_DOCUMENT_SYMBOL, document.clone()),
            (Method::TEXT_DOCUMENT_FOLDING_RANGE, document.clone()),
            (
                Method::TEXT_DOCUMENT_SELECTION_RANGE,
                format!(r#"{{"textDocument":{text_document_json},"positions":[{position_json}]}}"#),
            ),
            (Method::TEXT_DOCUMENT_INLAY_HINT, in_range),
            (Method::TEXT_DOCUMENT_CODE_LENS, document),
            (
                Method::TEXT_DOCUMENT_FORMATTING,
                format!(r#"{{"textDocument":{text_document_json},"options":{options_json}}}"#),
            ),
            (
                Method::TEXT_DOCUMENT_RANGE_FORMATTING,
                format!(
                    r#"{{"textDocument":{text_document_json},"range":{range_json},"options":{options_json}}}"#
                ),
            ),
            (
                Method::TEXT_DOCUMENT_ON_TYPE_FORMATTING,
                format!(
                    r#"{{"textDocument":{text_document_json},"position":{position_json},"ch":";","options":{options_json}}}"#
                ),
            ),
            (Method::TEXT_DOCUMENT_LINKED_EDITING_RANGE, at_position.clone()),
            (Method::TEXT_DOCUMENT_PREPARE_CALL_HIERARCHY, at_position.clone()),
            (Method::TEXT_DOCUMENT_PREPARE_RENAME, at_position),
            (Method::CALL_HIERARCHY_INCOMING_CALLS, format!(r#"{{"item":{item_json}}}"#)),
            (Method::CALL_HIERARCHY_OUTGOING_CALLS, format!(r#"{{"item":{item_json}}}"#)),
            (
                Method::WORKSPACE_WILL_RENAME_FILES,
                format!(
                    r#"{{"files":[{{"oldUri":"{}","newUri":"file:///home/project/Renamed.vue"}}]}}"#,
                    uri.0
                ),
            ),
        ] {
            let params = lsproto::unmarshal::<Value>(params.as_bytes()).unwrap();
            let (response, result) = client
                .send_request(lsproto::RequestInfo::<Value, Value>::new(method.clone()), params);
            assert!(
                response.error.is_none(),
                "{method}: expected null fallback, got {:?}",
                response.error
            );
            assert_eq!(result, Some(Value::Null), "{method}: expected null fallback");
        }
        let stale_completion_item = lsproto::CompletionItem {
            label: "stale".to_string(),
            data: Some(lsproto::CompletionItemData {
                file_name: "/home/project/ProfileCard.vue".to_string(),
                position: 0,
                name: "stale".to_string(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let (completion_resolve_msg, completion_item) = client
            .send_request(lsproto::COMPLETION_ITEM_RESOLVE_INFO, stale_completion_item.clone());
        assert!(completion_resolve_msg.error.is_none(), "{:?}", completion_resolve_msg.error);
        assert_eq!(completion_item, Some(stale_completion_item));
        // Go answers with the request's raw params json.Value: fields the server does not know come back with their numbers
        // as the client wrote them, compacted as Go's encoder writes a raw value (recorded from Go at this commit).
        let completion_resolve_msg = client.send_raw_request(
        Method::COMPLETION_ITEM_RESOLVE,
        r#"{ "label" : "stale", "data": {"fileName":"/home/project/ProfileCard.vue","position":0,"name":"stale"}, "opaque": 9007199254740993, "f": 1.0, "e": 1E2, "s": "\u00e9\/x" }"#,
    );
        assert!(completion_resolve_msg.error.is_none(), "{:?}", completion_resolve_msg.error);
        assert_eq!(
            completion_resolve_msg.result_lexemes.get("/opaque").map(String::as_str),
            Some("9007199254740993")
        );
        assert_eq!(
            tsrs_core::json::marshal_with_lexemes(
                completion_resolve_msg.result.as_ref().unwrap(),
                &completion_resolve_msg.result_lexemes
            )
            .unwrap(),
            r#"{"label":"stale","data":{"fileName":"/home/project/ProfileCard.vue","position":0,"name":"stale"},"opaque":9007199254740993,"f":1.0,"e":1E2,"s":"é/x"}"#
        );
        let range = lsproto::Range { start: position, end: position };
        let (code_lens_msg, _) = client.send_request(
            lsproto::CODE_LENS_RESOLVE_INFO,
            lsproto::CodeLens {
                range,
                data: Some(lsproto::CodeLensData {
                    uri: uri.clone(),
                    kind: lsproto::CodeLensKind::REFERENCES,
                    position: 0,
                    ..Default::default()
                }),
                ..Default::default()
            },
        );
        assert_eq!(code_lens_msg.error.unwrap().code, lsproto::ErrorCode::CONTENT_MODIFIED.0);
        unregistered
            .recv_timeout(Duration::from_secs(120))
            .expect("expected a content mapper unregistration");
        let unregistered = unregistrations.lock().unwrap().clone();
        assert!(!unregistered.is_empty(), "expected dynamic unregistration");
        let mut expected_unregistrations: Vec<(&str, bool)> =
            expected_mapper_registrations.iter().map(|(id, _)| (*id, false)).collect();
        for unregistration in &unregistered {
            if let Some(found) =
                expected_unregistrations.iter_mut().find(|(id, _)| *id == unregistration.id)
            {
                found.1 = true;
            } else {
                assert!(
                    !unregistration.id.starts_with("content-mapper-"),
                    "unexpected unsupported content mapper unregistration {:?}",
                    unregistration.id
                );
            }
        }
        for (id, found) in &expected_unregistrations {
            assert!(found, "expected {id} unregistration");
        }

        client.send_notification(
            lsproto::TEXT_DOCUMENT_DID_CLOSE_INFO,
            lsproto::DidCloseTextDocumentParams {
                text_document: lsproto::TextDocumentIdentifier { uri },
            },
        );
        let _ = close_client.close();
    });
}

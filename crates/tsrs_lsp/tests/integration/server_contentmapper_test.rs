// Port of tsc/internal/lsp/server_contentmapper_test.go: the registration checks of
// TestSetContentMapperContributionsBeforeDidOpen. The rest of that test (opening, hovering and closing the mapped
// document) needs the in-process test mapper, which this crate's tests do not spawn.

use std::sync::{Arc, Mutex};

use tsrs_lsproto as lsproto;
use tsrs_lsproto::{Json, Method, ResponseMessage};

use crate::lsptestutil::{new_lsp_client, test_server_options};

// server_contentmapper_test.go:22
#[test]
fn test_set_content_mapper_contributions_before_did_open() {
    let files = [
        (
            "/home/project/tsconfig.json",
            r#"{
                "compilerOptions": { "target": "es2020", "module": "esnext", "moduleResolution": "bundler", "strict": true },
                "contentMappers": [ { "package": "mapper", "extensions": [".vue"], "include": ["*.vue"] } ]
            }"#,
        ),
        (
            "/home/project/node_modules/mapper/package.json",
            r#"{ "name": "mapper", "version": "1.0.0", "typescript": { "contentMapper": { "exec": ["component-mapper"] } } }"#,
        ),
        (
            "/home/project/ProfileCard.vue",
            "<component name=\"ProfileCard\">\n<template><h1>{{ title }}</h1></template>\n<script lang=\"ts\">\nexport const title = \"Profile\";\n</script>",
        ),
    ];

    let registrations: Arc<Mutex<Vec<lsproto::Registration>>> = Arc::default();
    let recorded = Arc::clone(&registrations);
    let (client, close_client) = new_lsp_client(
        test_server_options("/home/project", &files),
        Some(Box::new(move |req| match req.method {
            Method::CLIENT_REGISTER_CAPABILITY => {
                let params = req.unmarshal_params::<lsproto::RegistrationParams>().unwrap();
                recorded.lock().unwrap().extend(params.registrations);
                Some(ResponseMessage {
                    id: req.id.clone(),
                    result: Some(lsproto::Null.to_json()),
                    ..Default::default()
                })
            }
            Method::CLIENT_UNREGISTER_CAPABILITY | Method::WINDOW_WORK_DONE_PROGRESS_CREATE => {
                Some(ResponseMessage {
                    id: req.id.clone(),
                    result: Some(lsproto::Null.to_json()),
                    ..Default::default()
                })
            }
            _ => None,
        })),
    );

    let capabilities = lsproto::unmarshal::<lsproto::ClientCapabilities>(
        br#"{
            "workspace": { "fileOperations": { "dynamicRegistration": true, "willRename": true } },
            "textDocument": {
                "filters": { "relativePatternSupport": true },
                "synchronization": { "dynamicRegistration": true },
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

    let (response, _) = client.send_request(
        lsproto::CUSTOM_SET_CONTENT_MAPPER_CONTRIBUTIONS_INFO,
        lsproto::SetContentMapperContributionsParams {
            open_documents: vec![lsproto::TextDocumentIdentifier {
                uri: lsproto::DocumentUri::from("file:///home/project/ProfileCard.vue"),
            }],
            contributions: vec![Some(lsproto::ContentMapperContribution {
                contributor_id: "test".to_string(),
                extensions: Some(vec![".vue".to_string(), ".svelte".to_string()]),
                inferred_project_contribution: None,
            })],
        },
    );
    assert!(response.error.is_none(), "{:?}", response.error);

    let registered = registrations.lock().unwrap().clone();
    let relative_pattern = |selector: &lsproto::DocumentSelectorOrNull| {
        let selector = selector.document_selector.as_ref().unwrap();
        assert_eq!(selector.len(), 1);
        selector[0].pattern.as_ref().unwrap().pattern.relative_pattern.clone().unwrap()
    };
    let mut found = [false; 3];
    for registration in &registered {
        let options = registration.register_options.as_ref().unwrap();
        match registration.id.as_str() {
            // server_contentmapper_test.go:164
            "content-mapper-did-open" => {
                let pattern = relative_pattern(
                    &options.text_document_did_open.as_ref().unwrap().document_selector,
                );
                assert_eq!(pattern.base_uri.uri.unwrap().0, "file:///home/project");
                assert_eq!(pattern.pattern, "*.vue");
                found[0] = true;
            }
            // server_contentmapper_test.go:173
            "content-mapper-semantic-tokens" => {
                let pattern = relative_pattern(
                    &options.text_document_semantic_tokens.as_ref().unwrap().document_selector,
                );
                assert_eq!(pattern.base_uri.uri.unwrap().0, "file:///home/project");
                assert_eq!(pattern.pattern, "*.vue");
                found[1] = true;
            }
            // server_contentmapper_test.go:183: rename filters deliberately cover the whole extension, even for
            // narrowed selectors.
            "content-mapper-will-rename-files" => {
                let filters = &options.workspace_will_rename_files.as_ref().unwrap().filters;
                assert_eq!(filters.len(), 1);
                assert_eq!(filters[0].pattern.glob, "**/*.vue");
                found[2] = true;
            }
            _ => {}
        }
    }
    assert_eq!(found, [true; 3], "registrations: {registered:?}");
    let _ = close_client.close();
}

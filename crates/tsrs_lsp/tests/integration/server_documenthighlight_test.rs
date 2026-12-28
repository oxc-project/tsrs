use std::sync::Arc;

use tsrs_lsproto as lsproto;

use crate::lsptestutil::{acknowledge_registrations, new_lsp_client, test_server_options};

// server_documenthighlight_test.go:17
#[test]
fn test_document_highlights_with_equivalent_file_uris() {
    tsrs_compiler::with_session(|db| {
        for (name, root, uri, use_case_sensitive_file_names) in [
            ("Windows drive", "c:/Project", "file:///C:/Project/main.ts", false),
            ("escaped filename", "/Project", "file:///Project/%6Dain.ts", true),
            ("unescaped @ in directory", "/tmp/a@b/proj", "file:///tmp/a@b/proj/main.ts", true),
        ] {
            const CONTENTS: &str =
                "import { greet } from './library';\ngreet('Ada');\ngreet('Lin');\n";
            let files = [
                (format!("{root}/tsconfig.json"), r#"{"compilerOptions":{"noLib":true}}"#),
                (
                    format!("{root}/library.ts"),
                    "export function greet(name: string) { return name; }",
                ),
                (format!("{root}/main.ts"), CONTENTS),
            ];
            let mut options = test_server_options(root, &[]);
            options.fs =
                Some(Arc::new(tsrs_vfs::vfstest::from_map(files, use_case_sensitive_file_names)));
            let (client, close_client) =
                new_lsp_client(db, options, Some(acknowledge_registrations()));

            let (msg, _) =
                client.send_request(lsproto::INITIALIZE_INFO, lsproto::InitializeParams::default());
            assert!(msg.error.is_none(), "{name}: Initialize failed");
            client.send_notification(
                lsproto::INITIALIZED_INFO,
                lsproto::InitializedParams::default(),
            );
            client.server.init_complete().wait();

            client.send_notification(
                lsproto::TEXT_DOCUMENT_DID_OPEN_INFO,
                lsproto::DidOpenTextDocumentParams {
                    text_document: lsproto::TextDocumentItem {
                        uri: lsproto::DocumentUri::from(uri),
                        language_id: lsproto::LanguageKind::TYPE_SCRIPT,
                        version: 0,
                        text: CONTENTS.to_string(),
                    },
                },
            );
            let mut params = lsproto::DocumentHighlightParams::default();
            params.text_document.uri = lsproto::DocumentUri::from(uri);
            params.position = lsproto::Position { line: 1, character: 2 };
            let (msg, result) =
                client.send_request(lsproto::TEXT_DOCUMENT_DOCUMENT_HIGHLIGHT_INFO, params);
            assert!(msg.error.is_none(), "{name}: Document highlight request failed");
            let highlights = result
                .unwrap()
                .document_highlights
                .unwrap_or_else(|| panic!("{name}: no document highlights"));

            let mut ranges: Vec<lsproto::Range> = highlights.iter().map(|h| h.range).collect();
            ranges.sort_by(|a, b| lsproto::compare_ranges(*a, *b));
            let range = |line, start, end| lsproto::Range {
                start: lsproto::Position { line, character: start },
                end: lsproto::Position { line, character: end },
            };
            assert_eq!(ranges, vec![range(0, 9, 14), range(1, 0, 5), range(2, 0, 5)], "{name}");
            let _ = close_client.close();
        }
    });
}

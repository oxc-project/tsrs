// The PnP auto-import case from microsoft/TypeScript#63919, with an actual archive
// and only the importing file open. No declaration files are preloaded in the editor.
use std::io::{Cursor, Write};
use std::sync::Arc;

use tsrs_lsproto as lsproto;
use tsrs_vfs::{bundled, vfstest};

use crate::lsptestutil::{acknowledge_registrations, new_lsp_client, test_server_options};

const MANIFEST: &str = r#"{
    "dependencyTreeRoots": [{"name":"app","reference":"workspace:."}],
    "packageRegistryData": [
        ["app", [["workspace:.", {"packageLocation":"./", "packageDependencies":[
            ["package-a", "npm:1"], ["workspace-lib", "workspace:lib"]
        ]}]]],
        ["package-a", [["npm:1", {"packageLocation":"./cache/a.zip/node_modules/package-a/"}]]],
        ["package-b", [["npm:1", {"packageLocation":"./cache/b/"}]]],
        ["workspace-lib", [["workspace:lib", {"packageLocation":"./lib/"}]]]
    ]
}"#;

const SOURCE: &str = "import { aValue } from 'package-a';\naValue;\n\n";

fn archive() -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in [
        (
            "package.json",
            r#"{"name":"package-a","version":"1.0.0","types":"index.d.ts","exports":{".":"./index.d.ts","./subpath":"./helper.d.ts"}}"#,
        ),
        ("index.d.ts", "export declare const aValue: string;"),
        ("helper.d.ts", "export declare function helperA(): string;"),
    ] {
        writer
            .start_file(
                format!("node_modules/package-a/{name}"),
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
        writer.write_all(text.as_bytes()).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

#[test]
fn yarn_pnp_definitions_and_auto_imports() {
    let mut options = test_server_options("/app", &[]);
    let files = [
        ("/app/.pnp.data.json", MANIFEST.as_bytes().to_vec()),
        (
            "/app/package.json",
            br#"{"name":"app","dependencies":{"package-a":"1","workspace-lib":"workspace:*"}}"#
                .to_vec(),
        ),
        ("/app/src/index.ts", SOURCE.as_bytes().to_vec()),
        ("/app/cache/a.zip", archive()),
        ("/app/cache/b/package.json", br#"{"name":"package-b","types":"index.d.ts"}"#.to_vec()),
        ("/app/cache/b/index.d.ts", b"export declare function helperB(): void;".to_vec()),
        ("/app/lib/package.json", br#"{"name":"workspace-lib","types":"index.d.ts"}"#.to_vec()),
        ("/app/lib/index.d.ts", b"export declare function workspaceHelper(): string;".to_vec()),
    ];
    options.fs = Some(Arc::new(bundled::wrap_fs(vfstest::from_map(files, true))));
    let (client, close_client) = new_lsp_client(options, Some(acknowledge_registrations()));
    let (init, _) =
        client.send_request(lsproto::INITIALIZE_INFO, lsproto::InitializeParams::default());
    assert!(init.error.is_none(), "{:?}", init.error);
    client.send_notification(lsproto::INITIALIZED_INFO, lsproto::InitializedParams::default());
    client.server.init_complete().wait();

    let uri = lsproto::DocumentUri::from("file:///app/src/index.ts");
    client.send_notification(
        lsproto::TEXT_DOCUMENT_DID_OPEN_INFO,
        lsproto::DidOpenTextDocumentParams {
            text_document: lsproto::TextDocumentItem {
                uri: uri.clone(),
                language_id: lsproto::LanguageKind::TYPE_SCRIPT,
                version: 1,
                text: SOURCE.to_string(),
            },
        },
    );
    let definition = client.send_raw_request(
        lsproto::Method::TEXT_DOCUMENT_DEFINITION,
        r#"{"textDocument":{"uri":"file:///app/src/index.ts"},"position":{"line":1,"character":2}}"#,
    );
    assert!(definition.error.is_none(), "{:?}", definition.error);
    let target = "zip:///app/cache/a.zip/node_modules/package-a/index.d.ts";
    assert!(lsproto::marshal(&definition.result.unwrap()).unwrap().contains(target));
    let hover = client.send_raw_request(
        lsproto::Method::TEXT_DOCUMENT_HOVER,
        &format!(
            r#"{{"textDocument":{{"uri":"{target}"}},"position":{{"line":0,"character":23}}}}"#
        ),
    );
    assert!(hover.error.is_none(), "{:?}", hover.error);
    assert!(lsproto::marshal(&hover.result.unwrap()).unwrap().contains("aValue"));

    let (msg, list) = client.send_request(
        lsproto::TEXT_DOCUMENT_COMPLETION_INFO,
        lsproto::CompletionParams {
            text_document: lsproto::TextDocumentIdentifier { uri },
            position: lsproto::Position { line: 2, character: 0 },
            ..Default::default()
        },
    );
    assert!(msg.error.is_none(), "{:?}", msg.error);
    let list = list.unwrap();
    let items = list.list.map(|list| list.items).or(list.items).unwrap();
    assert!(!items.iter().any(|item| item.label == "helperB"));
    for (label, expected) in
        [("helperA", "package-a/subpath"), ("workspaceHelper", "workspace-lib")]
    {
        let item = items
            .iter()
            .find(|item| item.label == label)
            .unwrap_or_else(|| panic!("missing {label}"));
        assert_eq!(
            item.data.as_ref().unwrap().auto_import.as_ref().unwrap().module_specifier,
            expected
        );
        let (msg, resolved) =
            client.send_request(lsproto::COMPLETION_ITEM_RESOLVE_INFO, item.clone());
        assert!(msg.error.is_none(), "{:?}", msg.error);
        let edits = resolved.unwrap().additional_text_edits.unwrap();
        assert!(
            edits
                .iter()
                .any(|edit| edit.new_text.contains(label) && edit.new_text.contains(expected))
        );
    }
    let _ = close_client.close();
}

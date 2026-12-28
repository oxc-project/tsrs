// The scenario of fix.go isFixPossiblyReExportingImportingFile, through the server as fourslash's
// VerifyImportFixModuleSpecifiers drives it: an import fix from a barrel (`index.ts` re-exporting `./a`) in the
// importing file's own directory ranks after the direct one. On a case-insensitive file system `/Repo/src` is that
// directory too; on a case-sensitive one it is another directory, and the barrel ranks first. Expected orders from
// Go's fourslash at the pinned commit.

use std::sync::Arc;

use tsrs_core::{CompilerOptions, JsxEmit, ModuleKind, P, ScriptTarget, Tristate};
use tsrs_lsproto as lsproto;

use crate::lsptestutil::{acknowledge_registrations, new_lsp_client, test_server_options};

// fourslash.go extractModuleSpecifier.
fn module_specifier(text: &str) -> Option<&str> {
    for open in ["from \"", "from '", "require(\"", "require('"] {
        if let Some(start) = text.find(open).map(|i| i + open.len()) {
            let close = &open[open.len() - 1..];
            if let Some(end) = text[start..].find(close) {
                return Some(&text[start..start + end]);
            }
        }
    }
    None
}

#[test]
fn import_fix_order_follows_the_file_system_case_sensitivity() {
    for (case_sensitive, expected) in
        [(false, ["./a", "."]), (true, ["../../repo/src", "../../repo/src/a"])]
    {
        import_fix_module_specifiers(case_sensitive, &expected);
    }
}

fn import_fix_module_specifiers(case_sensitive: bool, expected: &[&str]) {
    tsrs_compiler::with_session(|db| {
        let files = [
            ("/repo/src/a.ts", "export const A = 0;"),
            ("/repo/src/index.ts", "export * from \"./a\";"),
            ("/Repo/src/b.ts", "export {};\nA"),
        ];
        let mut options = test_server_options("/", &[]);
        options.fs = Some(Arc::new(tsrs_vfs::bundled::wrap_fs(tsrs_vfs::vfstest::from_map(
            files.iter().copied(),
            case_sensitive,
        ))));
        let (client, close_client) = new_lsp_client(db, options, Some(acknowledge_registrations()));
        // fourslash.go's inferred-project options, with the test's `// @module: commonjs`.
        client.set_compiler_options_for_inferred_projects(Some(P::new_owned(
            db,
            CompilerOptions {
                skip_default_lib_check: Tristate::True,
                target: ScriptTarget::LATEST_STANDARD,
                jsx: JsxEmit::PRESERVE,
                module: ModuleKind::COMMON_JS,
                ..Default::default()
            },
        )));
        let (init_msg, _) =
            client.send_request(lsproto::INITIALIZE_INFO, lsproto::InitializeParams::default());
        assert!(init_msg.error.is_none(), "Initialize failed");
        client.send_notification(lsproto::INITIALIZED_INFO, lsproto::InitializedParams::default());
        client.server.init_complete().wait();

        // Fourslash opens every file of the test, in order.
        for (name, text) in files {
            client.send_notification(
                lsproto::TEXT_DOCUMENT_DID_OPEN_INFO,
                lsproto::DidOpenTextDocumentParams {
                    text_document: lsproto::TextDocumentItem {
                        uri: lsproto::DocumentUri::from(format!("file://{name}").as_str()),
                        language_id: lsproto::LanguageKind::TYPE_SCRIPT,
                        version: 1,
                        text: text.to_string(),
                    },
                },
            );
        }
        let uri = lsproto::DocumentUri::from("file:///Repo/src/b.ts");
        let (msg, report) = client.send_request(
            lsproto::TEXT_DOCUMENT_DIAGNOSTIC_INFO,
            lsproto::DocumentDiagnosticParams {
                text_document: lsproto::TextDocumentIdentifier { uri: uri.clone() },
                ..Default::default()
            },
        );
        assert!(msg.error.is_none(), "{:?}", msg.error);
        let diagnostics = report.unwrap().full_document_diagnostic_report.unwrap().items;
        let caret = r#"{"line":1,"character":1}"#;
        let params = format!(
            r#"{{"textDocument":{{"uri":"{}"}},"range":{{"start":{caret},"end":{caret}}},"context":{{"diagnostics":{}}}}}"#,
            uri.0,
            lsproto::marshal(&diagnostics).unwrap()
        );
        let (msg, actions) = client.send_request(
            lsproto::TEXT_DOCUMENT_CODE_ACTION_INFO,
            lsproto::unmarshal::<lsproto::CodeActionParams>(params.as_bytes()).unwrap(),
        );
        assert!(msg.error.is_none(), "{:?}", msg.error);

        let mut specifiers: Vec<String> = Vec::new();
        for action in actions.unwrap().command_or_code_action_array.unwrap_or_default() {
            let Some(action) = action.code_action else { continue };
            if action.kind != Some(lsproto::CodeActionKind::QUICK_FIX) {
                continue;
            }
            let Some(changes) = action.edit.and_then(|edit| edit.changes) else { continue };
            for (_, edits) in &changes {
                for edit in edits {
                    if let Some(specifier) = module_specifier(&edit.new_text)
                        && !specifiers.iter().any(|s| s == specifier)
                    {
                        specifiers.push(specifier.to_string());
                    }
                }
            }
        }
        assert_eq!(specifiers, expected, "case_sensitive={case_sensitive}");
        let _ = close_client.close();
    });
}

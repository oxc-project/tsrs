use std::fmt::Write as _;
use std::sync::{Arc, Weak};

use tsrs_lsproto as lsproto;

use crate::lsptestutil::{
    CloseClient, LSPClient, acknowledge_registrations, new_lsp_client, test_server_options,
};

const CONSUMER: &str = "import \"../a/a\";\nimport \"../b/b\";\nlet value: Shared;\n";
const FILES: &[(&str, &str)] = &[
    (
        "/home/projects/tsconfig.json",
        r#"{"files":[],"references":[{"path":"a"},{"path":"b"},{"path":"p0"},{"path":"p1"},{"path":"q"}]}"#,
    ),
    (
        "/home/projects/a/tsconfig.json",
        r#"{"compilerOptions":{"composite":true,"declaration":true,"declarationMap":true,"outDir":"dist","noLib":true},"files":["a.ts"]}"#,
    ),
    (
        "/home/projects/b/tsconfig.json",
        r#"{"compilerOptions":{"composite":true,"declaration":true,"declarationMap":true,"outDir":"dist","noLib":true},"files":["b.ts"]}"#,
    ),
    ("/home/projects/a/a.ts", "interface Shared { a: string; }\n"),
    ("/home/projects/b/b.ts", "interface Shared { b: number; }\n"),
    (
        "/home/projects/p0/tsconfig.json",
        r#"{"compilerOptions":{"composite":true,"declaration":true,"declarationMap":true,"outDir":"dist","noLib":true},"files":["index.ts"],"references":[{"path":"../a"},{"path":"../b"}]}"#,
    ),
    (
        "/home/projects/p1/tsconfig.json",
        r#"{"compilerOptions":{"composite":true,"declaration":true,"declarationMap":true,"outDir":"dist","noLib":true},"files":["index.ts"],"references":[{"path":"../a"},{"path":"../b"}]}"#,
    ),
    (
        "/home/projects/q/tsconfig.json",
        r#"{"compilerOptions":{"composite":true,"declaration":true,"declarationMap":true,"outDir":"dist","noLib":true},"files":["index.ts"],"references":[{"path":"../b"}]}"#,
    ),
    ("/home/projects/p0/index.ts", CONSUMER),
    ("/home/projects/p1/index.ts", CONSUMER),
    ("/home/projects/q/index.ts", "import \"../b/b\";\nlet other: Shared;\n"),
];

#[test]
fn references_include_late_projects_of_each_merged_declaration() {
    check_merged_declarations(false);
}

#[test]
fn rename_includes_late_projects_of_each_merged_declaration() {
    check_merged_declarations(true);
}

// Initializes a server on `files` and opens `/home/projects/<file>` for each of `open`.
fn start<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    files: &[(&str, &str)],
    open: &[&str],
) -> (Arc<LSPClient<'db>>, CloseClient) {
    let (client, close_client) = new_lsp_client(
        db,
        test_server_options("/home/projects", files),
        Some(acknowledge_registrations()),
    );
    let init = lsproto::InitializeParams {
        root_uri: lsproto::DocumentUriOrNull {
            document_uri: Some(lsproto::DocumentUri::from("file:///home/projects")),
        },
        ..Default::default()
    };
    let (msg, _) = client.send_request(lsproto::INITIALIZE_INFO, init);
    assert!(msg.error.is_none(), "{:?}", msg.error);
    client.send_notification(lsproto::INITIALIZED_INFO, lsproto::InitializedParams::default());
    client.server.init_complete().wait();
    for file in open {
        let name = format!("/home/projects/{file}");
        let text = files.iter().find(|(path, _)| *path == name).unwrap().1;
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
    (client, close_client)
}

// The locations a rename (or a references request) of `Shared` in p0/index.ts returns.
fn find_shared(client: &LSPClient, rename: bool) -> Vec<(String, lsproto::Range)> {
    let uri = lsproto::DocumentUri::from("file:///home/projects/p0/index.ts");
    let position = lsproto::Position { line: 2, character: 12 };
    let mut actual = Vec::new();
    if rename {
        let mut params = lsproto::RenameParams::default();
        params.text_document.uri = uri;
        params.position = position;
        params.new_name = "Renamed".to_string();
        let (msg, result) = client.send_request(lsproto::TEXT_DOCUMENT_RENAME_INFO, params);
        assert!(msg.error.is_none(), "{:?}", msg.error);
        for (uri, edits) in result.unwrap().workspace_edit.unwrap().changes.unwrap() {
            for edit in edits {
                assert_eq!(edit.new_text, "Renamed");
                actual.push((uri.to_string(), edit.range));
            }
        }
    } else {
        let params = lsproto::ReferenceParams {
            text_document: lsproto::TextDocumentIdentifier { uri },
            position,
            context: lsproto::ReferenceContext { include_declaration: true },
            ..Default::default()
        };
        let (msg, result) = client.send_request(lsproto::TEXT_DOCUMENT_REFERENCES_INFO, params);
        assert!(msg.error.is_none(), "{:?}", msg.error);
        actual.extend(
            result.unwrap().locations.unwrap().into_iter().map(|l| (l.uri.to_string(), l.range)),
        );
    }
    actual.sort_by(|a, b| a.0.cmp(&b.0));
    actual
}

fn check_merged_declarations(rename: bool) {
    tsrs_compiler::with_session(|db| {
        let (client, close_client) = start(db, FILES, &["p0/index.ts"]);
        let actual = find_shared(&client, rename);
        close_client.close().unwrap();
        let expected = [
            ("a/a.ts", 0, 10),
            ("b/b.ts", 0, 10),
            ("p0/index.ts", 2, 11),
            ("p1/index.ts", 2, 11),
            ("q/index.ts", 1, 11),
        ]
        .map(|(file, line, character)| {
            (
                format!("file:///home/projects/{file}"),
                lsproto::Range {
                    start: lsproto::Position { line, character },
                    end: lsproto::Position { line, character: character + 6 },
                },
            )
        });
        assert_eq!(actual, expected);
    });
}

// #1115: the default project of a file that several projects include directly is found by a breadth-first search,
// which used to keep a strong reference to every project it visited. A references or rename search looks that up for
// each location it finds, so the project versions (programs, checkers) each edit replaced were never freed.
#[test]
fn searches_between_edits_release_the_project_versions_an_edit_replaces() {
    tsrs_compiler::with_session(|db| {
        // b.ts is also a root of a second project, so its default project takes the search.
        let mut files = FILES.to_vec();
        files[0].1 = r#"{"files":[],"references":[{"path":"a"},{"path":"b"},{"path":"bt"},{"path":"p0"},{"path":"p1"},{"path":"q"}]}"#;
        files.push((
        "/home/projects/bt/tsconfig.json",
        r#"{"compilerOptions":{"composite":true,"declaration":true,"noLib":true,"outDir":"dist"},"files":["../b/b.ts"]}"#,
    ));
        let (client, close_client) = start(db, &files, &["p0/index.ts", "b/b.ts"]);
        let session = Arc::clone(client.server.session());
        // Loads every project tree, bt's too.
        let mut params = lsproto::WorkspaceSymbolParams::default();
        params.query = "Shared".to_string();
        let (msg, _) = client.send_request(lsproto::WORKSPACE_SYMBOL_INFO, params);
        assert!(msg.error.is_none(), "{:?}", msg.error);
        let b_uri = lsproto::DocumentUri::from("file:///home/projects/b/b.ts");
        let mut b_text = FILES[4].1.to_string();
        let first = find_shared(&client, false);
        assert!(first.iter().any(|(uri, _)| uri.ends_with("/b/b.ts")), "{first:?}");
        let mut replaced: Vec<Weak<tsrs_project::Project>> = Vec::new();
        for version in 2..5 {
            assert_eq!(find_shared(&client, false), first);
            assert_eq!(find_shared(&client, true), first);
            replaced.extend(
                session
                    .snapshot()
                    .project_collection
                    .projects()
                    .iter()
                    .map(|p| Arc::downgrade(p.arc())),
            );
            writeln!(b_text, "// edit {version}").unwrap();
            client.send_notification(
                lsproto::TEXT_DOCUMENT_DID_CHANGE_INFO,
                lsproto::DidChangeTextDocumentParams {
                    text_document: lsproto::VersionedTextDocumentIdentifier {
                        uri: b_uri.clone(),
                        version,
                    },
                    content_changes: vec![
                        lsproto::TextDocumentContentChangePartialOrWholeDocument {
                            whole_document: Some(lsproto::TextDocumentContentChangeWholeDocument {
                                text: b_text.clone(),
                            }),
                            ..Default::default()
                        },
                    ],
                },
            );
        }
        assert_eq!(find_shared(&client, false), first);
        session.wait_for_background_tasks();

        let current = session.snapshot().project_collection.projects();
        let retained: Vec<String> = replaced
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|project| !current.iter().any(|c| Arc::ptr_eq(c.arc(), project)))
            .map(|project| tsrs_ls::Project::id(&*project))
            .collect();
        close_client.close().unwrap();
        assert!(retained.is_empty(), "replaced project versions still alive: {retained:?}");
    });
}

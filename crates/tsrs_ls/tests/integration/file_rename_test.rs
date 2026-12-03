use tsrs_ls::WorkspaceFolder;
use tsrs_ls::callhierarchy::get_containing_workspace_folder;

// Each Kelvin sign 'K' below case-folds to 'k', so the outer folder contains the directory case-insensitively, and the
// inner folder, nested in it, is the closer match.
// file_rename_test.go:77
#[test]
fn test_get_containing_workspace_folder_case_folding() {
    let workspace_folders = [
        WorkspaceFolder {
            path: "/repo/\u{212A}\u{212A}\u{212A}\u{212A}".to_string(),
            name: "outer".to_string(),
        },
        WorkspaceFolder { path: "/repo/kkkk/sub".to_string(), name: "inner".to_string() },
    ];

    let folder = get_containing_workspace_folder(
        "/repo/kkkk/sub/src",
        &workspace_folders,
        false, /*useCaseSensitiveFileNames*/
    );

    let Some(folder) = folder else {
        panic!("expected a containing workspace folder");
    };
    assert_eq!(folder.name, "inner");
}

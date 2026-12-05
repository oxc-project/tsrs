use tsrs_ls::WorkspaceFolder;
use tsrs_ls::callhierarchy::get_containing_workspace_folder;
use tsrs_ls::try_remove_index_file_name;

// file_rename_test.go:50
#[test]
fn test_try_remove_index_file_name() {
    assert_eq!(try_remove_index_file_name("/project/index.ts"), "/project");
    assert_eq!(try_remove_index_file_name("/index.ts"), "");
    assert_eq!(try_remove_index_file_name("c:/index.ts"), "c:/");
    assert_eq!(try_remove_index_file_name("^/index.ts"), "");
}

// Go's TestCreatePathUpdaterCaseFoldingShrinksOldPath (file_rename_test.go:61) is not ported: it calls the
// unexported createPathUpdater on a LanguageService built from a bare host, and tsrs's create_path_updater is
// private and needs a Program. The updater's directory case trims with `tspath::trim_file_path_prefix`
// (`rename_inside_directory` in file_rename.rs), whose Kelvin-sign case is tested in tsrs_core's tspath/path_test.rs.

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

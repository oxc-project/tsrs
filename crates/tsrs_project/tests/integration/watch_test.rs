use std::sync::Arc;

use tsrs_core::collections::SyncMap;
use tsrs_core::tspath::{self, Path};

use tsrs_project::watch::{
    self, create_resolution_lookup_glob_mapper, file_system_watcher_glob_string,
    new_recursive_directory_watcher, new_watched_files_for_paths,
};

// watch_test.go:13 TestGetPathComponentsForWatching
#[test]
fn get_path_components_for_watching() {
    // Go's tspath.ToRootedDirectoryPath(path, "").
    let components = |path: &str| {
        watch::get_path_components_for_watching(&tspath::get_normalized_absolute_path(path, ""), "")
    };
    assert_eq!(components("/project"), ["/", "project"]);
    assert_eq!(components("C:\\project"), ["C:/", "project"]);
    assert_eq!(
        components("//server/share/project/tsconfig.json"),
        ["//server/share", "project", "tsconfig.json"]
    );
    assert_eq!(
        components(r"\\server\share\project\tsconfig.json"),
        ["//server/share", "project", "tsconfig.json"]
    );
    assert_eq!(components("C:\\Users"), ["C:/Users"]);
    assert_eq!(components("C:\\Users\\andrew\\project"), ["C:/Users/andrew", "project"]);
    assert_eq!(components("/home"), ["/home"]);
    assert_eq!(components("/home/andrew/project"), ["/home/andrew", "project"]);
    assert_eq!(components("/Users"), ["/Users"]);
    assert_eq!(components("/Users/andrew"), ["/Users/andrew"]);
    assert_eq!(components("/Users/andrew/project"), ["/Users/andrew", "project"]);
}

// watch_test.go:29 TestResolutionLookupWatcherOmitsMacOSHomeDirectories
#[test]
fn resolution_lookup_watcher_omits_macos_home_directories() {
    for case_sensitive in [true, false] {
        let users_directory = if case_sensitive { "/Users" } else { "/users" };

        let file_names = [
            format!("{users_directory}/package.json"),
            format!("{users_directory}/andrew/package.json"),
            format!("{users_directory}/andrew/project/package.json"),
            format!("{users_directory}/andrew/other/package.json"),
        ];
        let files = Some(watched_files(&file_names.each_ref().map(String::as_str), case_sensitive));

        let result = create_resolution_lookup_glob_mapper(
            &format!("{users_directory}/andrew/project"),
            "/lib",
            "/dev/null",
            case_sensitive,
        )(&files);

        assert_eq!(
            result.patterns_inside_workspace,
            [format!("{users_directory}/andrew/project/**/*")]
        );
        assert_eq!(
            result.directories_outside_workspace,
            [format!("{users_directory}/andrew/other")]
        );
        let mut ignored: Vec<&str> = result.ignored.iter().map(String::as_str).collect();
        ignored.sort_unstable();
        assert_eq!(ignored, [users_directory.to_string(), format!("{users_directory}/andrew")]);
        let watcher = new_recursive_directory_watcher(
            &result.directories_outside_workspace[0],
            tsrs_lsproto::WatchKind::CREATE,
            true,
        );
        let base_uri = watcher.glob_pattern.relative_pattern.unwrap().base_uri.uri.unwrap();
        assert_eq!(base_uri.0, format!("file://{users_directory}/andrew/other"));
    }
}

// watch_test.go:33 TestWatchedFilesOmitsNetworkPaths
#[test]
fn watched_files_omits_network_paths() {
    let files =
        ["/workspace/a.ts", "/external/b.ts", "//server/share/c.ts", "/??/UNC/server/share/d.ts"];
    for (workspace, expected) in [
        ("/workspace", &["/workspace/a.ts", "file:///external/**/*"][..]),
        ("//server/share", &["file:///external/**/*", "file:///workspace/**/*"][..]),
    ] {
        let watcher = new_watched_files_for_paths(
            "test".to_string(),
            tsrs_lsproto::WatchKind::CREATE,
            true,
            workspace,
            "/",
            true,
        )
        .clone_with(files.iter().map(|file| (*file).to_string()).collect());
        let watchers = watcher.watchers();
        let globs: Vec<String> = watchers
            .workspace_watchers
            .iter()
            .chain(&watchers.outside_workspace_watchers)
            .map(file_system_watcher_glob_string)
            .collect();
        assert_eq!(globs, expected);
    }
}

fn watched_files(file_names: &[&str], case_sensitive: bool) -> Arc<SyncMap<Path, String>> {
    let files = Arc::new(SyncMap::default());
    for file_name in file_names {
        files.store(tspath::to_path(file_name, "/", case_sensitive), (*file_name).to_string());
    }
    files
}

// watch_test.go:31 TestResolutionLookupWatcherPreservesIncludedDirectorySpelling
#[test]
fn resolution_lookup_watcher_preserves_included_directory_spelling() {
    let files = Some(watched_files(
        &["/Workspace/src/index.ts", "/Project/src/index.ts", "/Lib/lib.d.ts"],
        false,
    ));
    let patterns =
        create_resolution_lookup_glob_mapper("/Workspace", "/Lib", "/Project", false)(&files)
            .patterns_inside_workspace;
    assert_eq!(patterns, ["/Workspace/**/*", "/Project/**/*", "/Lib/**/*"]);
}

// watch_test.go:54 TestResolutionLookupWatcherPreservesNodeModulesSpelling
#[test]
fn resolution_lookup_watcher_preserves_node_modules_spelling() {
    let files = Some(watched_files(&["/External/Node_Modules/pkg/index.ts"], false));
    let patterns =
        create_resolution_lookup_glob_mapper("/Workspace", "/Lib", "/Project", false)(&files)
            .patterns_inside_workspace;
    assert_eq!(patterns, ["/External/Node_Modules/**/*"]);
}

// watch_test.go:70 TestResolutionLookupWatcherAggregatesUsingHostCaseSensitivity
#[test]
fn resolution_lookup_watcher_aggregates_using_host_case_sensitivity() {
    let file_names = ["/External/Lib/src/a.ts", "/external/LIB/test/b.ts"];
    for case_sensitive in [true, false] {
        let files = Some(watched_files(&file_names, case_sensitive));
        let directories =
            create_resolution_lookup_glob_mapper("/Workspace", "/Lib", "/Project", case_sensitive)(
                &files,
            )
            .directories_outside_workspace;
        if case_sensitive {
            assert_eq!(directories, ["/External/Lib/src", "/external/LIB/test"]);
        } else {
            assert_eq!(directories.len(), 1);
            assert!(directories[0] == "/External/Lib" || directories[0] == "/external/LIB");
        }
    }
}

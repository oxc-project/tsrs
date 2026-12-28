// Port of project/configfileregistry_test.go: the client selectors for content mappers with `include` filters.

use tsrs_core::{CompilerOptions, Tristate};
use tsrs_project::client::ContentMapperSelector;
use tsrs_project::configfileregistry::{
    collect_configured_content_mappers, content_mapper_selector_pattern,
};
use tsrs_tsoptions::get_parsed_command_line_of_config_file;
use tsrs_tsoptions::tsoptionstest::new_vfs_parse_config_host;

// configfileregistry_test.go:13
#[test]
fn test_content_mapper_selector_pattern_intersection() {
    for (include, want) in [
        ("**/foo*", "**/foo*.vue"),
        ("**/*.v*", "**/*.v*"),
        ("**/fo?", "**/fo?"),
        ("**/*oml", "**/*oml"),
        ("*v*", "*v*"),
        ("**/[page].vue", "**/?page?.vue"),
        ("**/{page}.vue", "**/?page?.vue"),
        ("[page]", "?page?/**/*.vue"),
    ] {
        assert_eq!(
            content_mapper_selector_pattern(include, ".vue").as_deref(),
            Some(want),
            "{include}"
        );
    }
}

// configfileregistry_test.go:33
#[test]
fn test_content_mapper_selector_includes() {
    tsrs_compiler::with_session(|db| {
        struct Case {
            name: &'static str,
            directory: &'static str,
            include: &'static str,
            base: &'static str,
            extended: bool,
            without_source_file: bool,
        }
        let case = |name, directory, include, base| Case {
            name,
            directory,
            include,
            base,
            extended: false,
            without_source_file: false,
        };
        for test in [
            case("configDir", "/project", "${configDir}/local", "/project/local"),
            Case { extended: true, ..case("inherited", "/project", "src", "/shared/src") },
            case("rooted", "/project", "/shared/src", "/shared/src"),
            Case {
                without_source_file: true,
                ..case("without source file", "/project", "src", "/project/src")
            },
            case("Windows", "c:/project", "../shared/src", "c:/shared/src"),
            case("Windows separators", "c:/project", r"c:\\shared\\src", "c:/shared/src"),
            case("current directory", "/project", ".", "/project"),
            case("trailing current directory", "/project", "src/.", "/project/src"),
            case("filesystem root", "/project", "/", "/"),
        ] {
            let name = test.name;
            let config_text = format!(
                r#"{{"contentMappers": [{{"package": "mapper", "include": ["{}"]}}]}}"#,
                test.include
            );
            let manifest = r#"{
					"name": "mapper", "typescript": {"contentMapper": {"exec": ["run"], "extensions": [".toml"]}}
				}"#;
            let config_path = format!("{}/tsconfig.json", test.directory);
            let index_path = format!("{}/index.ts", test.directory);
            let manifest_path = format!("{}/node_modules/mapper/package.json", test.directory);
            let mut files: Vec<(&str, &str)> =
                vec![(&config_path, &config_text), (&index_path, ""), (&manifest_path, manifest)];
            if test.extended {
                // Inherited includes stay relative to the base config, not the extending project.
                files[0] = (&config_path, r#"{"extends": "../shared/base.json"}"#);
                files.push(("/shared/base.json", &config_text));
                files.push(("/shared/node_modules/mapper/package.json", manifest));
            }
            let host =
                new_vfs_parse_config_host(&files, "/", true /*useCaseSensitiveFileNames*/);
            let (config, errors) = get_parsed_command_line_of_config_file(
                db,
                &config_path,
                Some(&CompilerOptions { run_external_code: Tristate::True, ..Default::default() }),
                None,
                &host,
                None,
            );
            let mut config = config.unwrap();
            assert_eq!(errors.len(), 0, "{name}");
            assert_eq!(config.errors.len(), 0, "{name}: {:?}", config.errors);
            if test.without_source_file {
                config.config_file = None;
            }
            let got = collect_configured_content_mappers(&[db.store_config(config)]);
            assert_eq!(
                got.selectors,
                [ContentMapperSelector {
                    base: test.base.to_string(),
                    pattern: "**/*.toml".to_string(),
                    extension: ".toml".to_string(),
                }],
                "{name}"
            );
        }
    });
}

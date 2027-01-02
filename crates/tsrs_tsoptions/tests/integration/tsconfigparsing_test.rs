use std::fmt::Write as _;
use tsrs_ast::{Diagnostic, SourceFileParseOptions};
use tsrs_core::collections::OrderedMap;
use tsrs_core::json;
use tsrs_core::tspath::{self, ComparePathsOptions, Path};
use tsrs_core::{
    CompilerOptions, ModuleKind, ModuleResolutionKind, P, ScriptKind, ScriptTarget, Tristate,
};
use tsrs_diagnostics as diagnostics;
use tsrs_vfs::{FS, walk_dir};

use crate::commandlineparser_test::{check_baseline, repo_root};
use crate::testutil::{
    compiler_options_to_json, format_diagnostics_with_color_and_context, option_value_to_json,
    type_acquisition_to_json,
};
use tsrs_tsoptions::commandlineoption::CompilerOptionsValue;
use tsrs_tsoptions::commandlineparser::parse_command_line;
use tsrs_tsoptions::contentmappers::OptionPathSegment;
use tsrs_tsoptions::parsedcommandline::ParsedCommandLine;
use tsrs_tsoptions::tsconfigparsing::{
    ExtendedConfigCache, ExtendedConfigCacheEntry, ParseConfigHost, TsConfigSourceFile,
    get_content_mapper_option_diagnostic_location, get_parsed_command_line_of_config_file,
    new_tsconfig_source_file_from_file_path, parse_config_file_text_to_json, parse_extended_config,
    parse_json_config_file_content, parse_json_source_file_config_file_content,
};
use tsrs_tsoptions::tsoptionstest::{
    VfsParseConfigHost, get_parsed_command_line, new_vfs_parse_config_host,
};

#[derive(Default)]
struct TestConfig {
    json_text: &'static str,
    config_file_name: &'static str,
    base_path: &'static str,
    all_file_list: &'static [(&'static str, &'static str)],
    existing_options: Option<CompilerOptions>,
}

#[derive(Default)]
struct ParseJsonConfigTestCase {
    title: &'static str,
    include_compiler_options: bool,
    input: Vec<TestConfig>,
}

const PARSE_CONFIG_FILE_TEXT_TO_JSON_TESTS: &[(&str, &[&str])] = &[
    ("returns empty config for file with only whitespaces", &["", " "]),
    ("returns empty config for file with comments only", &["// Comment", "/* Comment*/"]),
    ("returns empty config when config is empty object", &["{}"]),
    (
        "returns config object without comments",
        &[
            r#"{ // Excluded files
            "exclude": [
                // Exclude d.ts
                "file.d.ts"
            ]
        }"#,
            r#"{
            /* Excluded
                    Files
            */
            "exclude": [
                /* multiline comments can be in the middle of a line */"file.d.ts"
            ]
        }"#,
        ],
    ),
    (
        "keeps string content untouched",
        &[
            r#"{
            "exclude": [
                "xx//file.d.ts"
            ]
        }"#,
            r#"{
            "exclude": [
                "xx/*file.d.ts*/"
            ]
        }"#,
        ],
    ),
    (
        "handles escaped characters in strings correctly",
        &[
            r#"{
            "exclude": [
                "xx\"//files"
            ]
        }"#,
            r#"{
            "exclude": [
                "xx\\" // end of line comment
            ]
        }"#,
        ],
    ),
    (
        "returns object when users correctly specify library",
        &[
            r#"{
            "compilerOptions": {
                "lib": ["es5"]
            }
        }"#,
            r#"{
            "compilerOptions": {
                "lib": ["es5", "es6"]
            }
        }"#,
        ],
    ),
];

#[test]
fn test_parse_config_file_text_to_json() {
    let mut failures = Vec::new();
    for (title, input) in PARSE_CONFIG_FILE_TEXT_TO_JSON_TESTS {
        let mut baseline_content = String::new();
        for (i, json_text) in input.iter().enumerate() {
            baseline_content.push_str("Input::\n");
            baseline_content.push_str(json_text);
            baseline_content.push('\n');
            let (parsed, errors) = parse_config_file_text_to_json(
                "/apath/tsconfig.json",
                Path::new("/apath"),
                json_text,
            );
            baseline_content.push_str("Config::\n");
            baseline_content
                .push_str(&json::marshal_indent(&option_value_to_json(&parsed), "", "  ").unwrap());
            baseline_content.push('\n');
            baseline_content.push_str("Errors::\n");
            baseline_content.push_str(&format_diagnostics_with_color_and_context(
                &errors,
                "\n",
                &ComparePathsOptions {
                    current_directory: "/".to_string(),
                    use_case_sensitive_file_names: true,
                },
            ));
            baseline_content.push('\n');
            if i != input.len() - 1 {
                baseline_content.push('\n');
            }
        }
        check_baseline(
            &mut failures,
            "config/tsconfigParsing",
            &format!("{title} jsonParse.js"),
            &baseline_content,
        );
    }
    assert!(failures.is_empty(), "baseline mismatches: {failures:#?}");
}

// BEGIN GENERATED
const TSCONFIG_WITH_EXTENDS: &str = r#"{
  "files": ["/src/index.ts", "/src/app.ts"],
  "include": ["/src/**/*"],
  "exclude": [],
  "ts-node": {
    "compilerOptions": {
      "module": "commonjs"
    },
    "transpileOnly": true
  }
}"#;
const TSCONFIG_WITHOUT_CONFIG_DIR: &str = r#"{
  "compilerOptions": {
    "outDir": "bin"
  }
}"#;
const TSCONFIG_WITH_CONFIG_DIR: &str = r#"{
  "compilerOptions": {
    "outDir": "${configDir}/bin"
  }
}"#;
const TSCONFIG_WITH_EXTENDS_AND_CONFIG_DIR: &str = r#"{
  "compilerOptions": {
    "outFile": "${configDir}/outFile",
    "outDir": "${configDir}/outDir",
    "rootDir": "${configDir}/rootDir",
    "tsBuildInfoFile": "${configDir}/tsBuildInfoFile",
    "baseUrl": "${configDir}/baseUrl",
    "declarationDir": "${configDir}/declarationDir",
  }
}"#;

fn parse_json_config_file_tests() -> Vec<ParseJsonConfigTestCase> {
    vec![
        ParseJsonConfigTestCase {
            title: "ignore dotted files and folders",
            input: vec![TestConfig {
                json_text: "{}",
                config_file_name: "tsconfig.json",
                base_path: "/apath",
                all_file_list: &[
                    ("/apath/test.ts", ""),
                    ("/apath/.git/a.ts", ""),
                    ("/apath/.b.ts", ""),
                    ("/apath/..c.ts", ""),
                ],
                ..Default::default()
            }],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "allow dotted files and folders when explicitly requested",
            input: vec![TestConfig {
                json_text: r#"{
                    "files": ["/apath/.git/a.ts", "/apath/.b.ts", "/apath/..c.ts"]
                }"#,
                config_file_name: "tsconfig.json",
                base_path: "/apath",
                all_file_list: &[
                    ("/apath/test.ts", ""),
                    ("/apath/.git/a.ts", ""),
                    ("/apath/.b.ts", ""),
                    ("/apath/..c.ts", ""),
                ],
                ..Default::default()
            }],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "implicitly exclude common package folders",
            input: vec![TestConfig {
                json_text: "{}",
                config_file_name: "tsconfig.json",
                base_path: "/",
                all_file_list: &[
                    ("/node_modules/a.ts", ""),
                    ("/bower_components/b.ts", ""),
                    ("/jspm_packages/c.ts", ""),
                    ("/d.ts", ""),
                    ("/folder/e.ts", ""),
                ],
                ..Default::default()
            }],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "generates errors for empty files list",
            input: vec![TestConfig {
                json_text: r#"{
                "files": []
            }"#,
                config_file_name: "/apath/tsconfig.json",
                base_path: "/apath",
                all_file_list: &[("/apath/a.ts", "")],
                ..Default::default()
            }],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "handles empty file name in files list",
            input: vec![TestConfig {
                json_text: r#"{
                "files": [""]
            }"#,
                config_file_name: "/apath/tsconfig.json",
                base_path: "/apath",
                all_file_list: &[("/apath/a.ts", "")],
                ..Default::default()
            }],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "generates errors for empty files list when no references are provided",
            input: vec![TestConfig {
                json_text: r#"{
                "files": [],
                "references": []
            }"#,
                config_file_name: "/apath/tsconfig.json",
                base_path: "/apath",
                all_file_list: &[("/apath/a.ts", "")],
                ..Default::default()
            }],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "generates errors for directory with no .ts files",
            input: vec![TestConfig {
                json_text: "{
            }",
                config_file_name: "/apath/tsconfig.json",
                base_path: "/apath",
                all_file_list: &[("/apath/a.js", "")],
                ..Default::default()
            }],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "generates errors for empty include",
            input: vec![TestConfig {
                json_text: r#"{
                "include": []
            }"#,
                config_file_name: "/apath/tsconfig.json",
                base_path: "/tests/cases/unittests",
                all_file_list: &[("/apath/a.ts", "")],
                ..Default::default()
            }],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "generates errors for include with parent directory after recursive wildcard",
            input: vec![TestConfig {
                json_text: r#"{
                "include": ["**/../*.ts"]
            }"#,
                config_file_name: "/apath/tsconfig.json",
                base_path: "/apath",
                all_file_list: &[("/apath/main.ts", "")],
                ..Default::default()
            }],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "reports errors for network paths",
            include_compiler_options: true,
            input: vec![TestConfig {
                json_text: r#"{
                "extends": ["//server/share/base.json", "\\\\?\\UNC\\server\\share\\base.json"],
                "compilerOptions": {
                    "outDir": "\\\\server\\share\\out",
                    "rootDir": "./src",
                    "typeRoots": ["./types", "\\??\\UNC\\server\\share\\types"],
                    "mapRoot": "//server/share/maps",
                    "declarationDir": "/x/../??/UNC/server/share/decl",
                    "baseUrl": "/??/../apath"
                },
                "files": ["main.ts", "//server/share/a.ts", "../??/UNC/server/share/b.ts"],
                "include": ["src", "\\\\.\\GLOBALROOT\\Device\\Mup\\server\\share"],
                "exclude": ["//server/share/excluded", "../??/*.ts"],
                "references": [{ "path": "//server/share/project" }]
            }"#,
                config_file_name: "/apath/tsconfig.json",
                base_path: "/apath",
                all_file_list: &[("/apath/main.ts", ""), ("/apath/src/index.ts", "")],
                ..Default::default()
            }],
        },
        ParseJsonConfigTestCase {
            title: "reports errors for network path in string extends",
            input: vec![TestConfig {
                json_text: r#"{ "extends": "\\\\server\\share\\base.json" }"#,
                config_file_name: "/apath/tsconfig.json",
                base_path: "/apath",
                all_file_list: &[("/apath/main.ts", "")],
                ..Default::default()
            }],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "reports errors for normalized network path in string extends",
            input: vec![TestConfig {
                json_text: r#"{ "extends": "/x/../??/UNC/server/share/base.json" }"#,
                config_file_name: "/apath/tsconfig.json",
                base_path: "/apath",
                all_file_list: &[("/apath/main.ts", "")],
                ..Default::default()
            }],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "parses tsconfig with compilerOptions, files, include, and exclude",
            include_compiler_options: true,
            input: vec![TestConfig {
                json_text: r#"{
  "compilerOptions": {
    "outDir": "./dist",
    "strict": true,
    "noImplicitAny": true,
    "target": "ES2017",
    "module": "ESNext",
    "moduleResolution": "bundler",
    "moduleDetection": "auto",
    "jsx": "react",
	"maxNodeModuleJsDepth": 1,
	"paths": {
      "jquery": ["./vendor/jquery/dist/jquery"]
    }
  },
  "files": ["/apath/src/index.ts", "/apath/src/app.ts"],
  "include": ["/apath/src/**/*"],
  "exclude": ["/apath/node_modules", "/apath/dist"]
}"#,
                config_file_name: "/apath/tsconfig.json",
                base_path: "/apath",
                all_file_list: &[
                    ("/apath/src/index.ts", ""),
                    ("/apath/src/app.ts", ""),
                    ("/apath/node_modules/module.ts", ""),
                    ("/apath/dist/output.js", ""),
                ],
                ..Default::default()
            }],
        },
        ParseJsonConfigTestCase {
            title: "generates errors when commandline option is in tsconfig",
            input: vec![TestConfig {
                json_text: r#"{
  "compilerOptions": {
    "help": true
  }
}"#,
                config_file_name: "/apath/tsconfig.json",
                base_path: "/apath",
                all_file_list: &[("/apath/a.ts", "")],
                ..Default::default()
            }],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "does not generate errors for empty files list when one or more references are provided",
            input: vec![TestConfig {
                json_text: r#"{
                "files": [],
                "references": [{ "path": "/apath" }]
            }"#,
                config_file_name: "/apath/tsconfig.json",
                base_path: "/apath",
                all_file_list: &[("/apath/a.ts", "")],
                ..Default::default()
            }],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "exclude outDir unless overridden",
            input: vec![
                TestConfig {
                    json_text: r#"{
                "compilerOptions": {
                    "outDir": "bin"
                }
            }"#,
                    config_file_name: "tsconfig.json",
                    base_path: "/",
                    all_file_list: &[("/bin/a.ts", ""), ("/b.ts", "")],
                    ..Default::default()
                },
                TestConfig {
                    json_text: r#"{
                "compilerOptions": {
                    "outDir": "bin"
                },
                "exclude": [ "obj" ]
            }"#,
                    config_file_name: "tsconfig.json",
                    base_path: "/",
                    all_file_list: &[("/bin/a.ts", ""), ("/b.ts", "")],
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "exclude declarationDir unless overridden",
            input: vec![
                TestConfig {
                    json_text: r#"{
                "compilerOptions": {
                    "declarationDir": "declarations"
                }
            }"#,
                    config_file_name: "tsconfig.json",
                    base_path: "/",
                    all_file_list: &[("/declarations/a.d.ts", ""), ("/a.ts", "")],
                    ..Default::default()
                },
                TestConfig {
                    json_text: r#"{
                "compilerOptions": {
                    "declarationDir": "declarations"
                },
                "exclude": [ "types" ]
            }"#,
                    config_file_name: "tsconfig.json",
                    base_path: "/",
                    all_file_list: &[("/declarations/a.d.ts", ""), ("/a.ts", "")],
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "generates errors for empty directory",
            input: vec![TestConfig {
                json_text: r#"{
                "compilerOptions": {
                    "allowJs": true
                }
            }"#,
                config_file_name: "/apath/tsconfig.json",
                base_path: "/apath",
                all_file_list: &[],
                ..Default::default()
            }],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "generates errors for includes with outDir",
            input: vec![TestConfig {
                json_text: r#"{
                "compilerOptions": {
                    "outDir": "./"
                },
                "include": ["**/*"]
            }"#,
                config_file_name: "/apath/tsconfig.json",
                base_path: "/apath",
                all_file_list: &[("/apath/a.ts", "")],
                ..Default::default()
            }],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "generates errors when include is not string",
            input: vec![TestConfig {
                json_text: r#"{
  "include": [
    [
      "./**/*.ts"
    ]
  ]
}"#,
                config_file_name: "/apath/tsconfig.json",
                base_path: "/apath",
                all_file_list: &[("/apath/a.ts", "")],
                ..Default::default()
            }],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "generates errors when files is not string",
            input: vec![TestConfig {
                json_text: r#"{
  "files": [
    {
      "compilerOptions": {
        "experimentalDecorators": true,
        "allowJs": true
      }
    }
  ]
}"#,
                config_file_name: "/apath/tsconfig.json",
                base_path: "/apath",
                all_file_list: &[("/apath/a.ts", "")],
                ..Default::default()
            }],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "with outDir from base tsconfig",
            input: vec![
                TestConfig {
                    json_text: r#"{
  "extends": "./tsconfigWithoutConfigDir.json"
}"#,
                    config_file_name: "tsconfig.json",
                    base_path: "/",
                    all_file_list: &[
                        ("/tsconfigWithoutConfigDir.json", TSCONFIG_WITHOUT_CONFIG_DIR),
                        ("/bin/a.ts", ""),
                        ("/b.ts", ""),
                    ],
                    ..Default::default()
                },
                TestConfig {
                    json_text: r#"{
  "extends": "./tsconfigWithConfigDir.json"
}"#,
                    config_file_name: "tsconfig.json",
                    base_path: "/",
                    all_file_list: &[
                        ("/tsconfigWithConfigDir.json", TSCONFIG_WITH_CONFIG_DIR),
                        ("/bin/a.ts", ""),
                        ("/b.ts", ""),
                    ],
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "returns error when tsconfig have excludes",
            input: vec![TestConfig {
                json_text: r#"{
                    "compilerOptions": {
                        "lib": ["es5"]
                    },
                    "excludes": [
                        "foge.ts"
                    ]
                }"#,
                config_file_name: "tsconfig.json",
                base_path: "/apath",
                all_file_list: &[("/apath/test.ts", ""), ("/apath/foge.ts", "")],
                ..Default::default()
            }],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "parses tsconfig with extends, files, include and other options",
            include_compiler_options: true,
            input: vec![TestConfig {
                json_text: r#"{
				"extends": "./tsconfigWithExtends.json",
				"compilerOptions": {
				    "outDir": "./dist",
    				"strict": true,
    				"noImplicitAny": true,
					"baseUrl": "",
				},
			}"#,
                config_file_name: "tsconfig.json",
                base_path: "/",
                all_file_list: &[
                    ("/tsconfigWithExtends.json", TSCONFIG_WITH_EXTENDS),
                    ("/src/index.ts", ""),
                    ("/src/app.ts", ""),
                    ("/node_modules/module.ts", ""),
                    ("/dist/output.js", ""),
                ],
                ..Default::default()
            }],
        },
        ParseJsonConfigTestCase {
            title: "parses tsconfig with extends and configDir",
            include_compiler_options: true,
            input: vec![TestConfig {
                json_text: r#"{
				"extends": "./tsconfig.base.json"
			}"#,
                config_file_name: "tsconfig.json",
                base_path: "/",
                all_file_list: &[
                    ("/tsconfig.base.json", TSCONFIG_WITH_EXTENDS_AND_CONFIG_DIR),
                    ("/src/index.ts", ""),
                    ("/src/app.ts", ""),
                    ("/node_modules/module.ts", ""),
                    ("/dist/output.js", ""),
                ],
                ..Default::default()
            }],
        },
        ParseJsonConfigTestCase {
            title: "reports error for an unknown option",
            input: vec![TestConfig {
                json_text: r#"{
			    "compilerOptions": {
				"unknown": true
			    }
			}"#,
                config_file_name: "tsconfig.json",
                base_path: "/",
                all_file_list: &[("/app.ts", "")],
                ..Default::default()
            }],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "reports spelling suggestion for an unknown option",
            input: vec![TestConfig {
                json_text: r#"{
			    "compilerOptions": {
				"targt": 1
			    }
			}"#,
                config_file_name: "tsconfig.json",
                base_path: "/",
                all_file_list: &[("/app.ts", "")],
                ..Default::default()
            }],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "reports errors for wrong type option and invalid enum value",
            input: vec![TestConfig {
                json_text: r#"{
			    "compilerOptions": {
				"target": "invalid value",
				"removeComments": "should be a boolean",
				"moduleResolution": "invalid value"
			    }
			}"#,
                config_file_name: "tsconfig.json",
                base_path: "/",
                all_file_list: &[("/app.ts", "")],
                ..Default::default()
            }],
            ..Default::default()
        },
        ParseJsonConfigTestCase {
            title: "reports errors for incorrectly cased option names",
            include_compiler_options: true,
            input: vec![TestConfig {
                json_text: r#"{
			    "compilerOptions": {
				"sourcemap": true,
				"declarationmap": true,
				"nouncheckedindexedaccess": true,
				"exactoptionalpropertytypes": true,
				"verbatimmodulesyntax": true,
				"isolatedmodules": true,
				"nouncheckedsideeffectimports": true,
				"moduledetection": "force",
				"skiplibcheck": true,
				"checkjs": true
			    }
			}"#,
                config_file_name: "tsconfig.json",
                base_path: "/",
                all_file_list: &[("/app.ts", "")],
                ..Default::default()
            }],
        },
        ParseJsonConfigTestCase {
            title: "handles empty types array",
            include_compiler_options: true,
            input: vec![TestConfig {
                json_text: r#"{
			    "compilerOptions": {
					"types": []
				}
			}"#,
                config_file_name: "tsconfig.json",
                base_path: "/",
                all_file_list: &[("/app.ts", "")],
                ..Default::default()
            }],
        },
        ParseJsonConfigTestCase {
            title: "issue 1267 scenario - extended files not picked up",
            include_compiler_options: true,
            input: vec![TestConfig {
                json_text: r#"{
  "extends": "./tsconfig-base/backend.json",
  "compilerOptions": {
    "baseUrl": "./",
    "outDir": "dist",
    "rootDir": "src",
    "resolveJsonModule": true
  },
  "exclude": ["node_modules", "dist"],
  "include": ["src/**/*"]
}"#,
                config_file_name: "tsconfig.json",
                base_path: "/",
                all_file_list: &[
                    (
                        "/tsconfig-base/backend.json",
                        r#"{
  "$schema": "https://json.schemastore.org/tsconfig",
  "display": "Backend",
  "compilerOptions": {
    "allowJs": true,
    "module": "nodenext",
    "removeComments": true,
    "emitDecoratorMetadata": true,
    "experimentalDecorators": true,
    "allowSyntheticDefaultImports": true,
    "target": "esnext",
    "lib": ["ESNext"],
    "incremental": false,
    "esModuleInterop": true,
    "noImplicitAny": true,
    "moduleResolution": "nodenext",
    "types": ["node", "vitest/globals"],
    "sourceMap": true,
    "strictPropertyInitialization": false
  },
  "files": [
    "types/ical2json.d.ts",
    "types/express.d.ts",
    "types/multer.d.ts",
    "types/reset.d.ts",
    "types/stripe-custom-typings.d.ts",
    "types/nestjs-modules.d.ts",
    "types/luxon.d.ts",
    "types/nestjs-pino.d.ts"
  ],
  "ts-node": {
    "files": true
  }
}"#,
                    ),
                    ("/tsconfig-base/types/ical2json.d.ts", "export {}"),
                    ("/tsconfig-base/types/express.d.ts", "export {}"),
                    ("/tsconfig-base/types/multer.d.ts", "export {}"),
                    ("/tsconfig-base/types/reset.d.ts", "export {}"),
                    ("/tsconfig-base/types/stripe-custom-typings.d.ts", "export {}"),
                    ("/tsconfig-base/types/nestjs-modules.d.ts", "export {}"),
                    (
                        "/tsconfig-base/types/luxon.d.ts",
                        "declare module 'luxon' {
  interface TSSettings {
    throwOnInvalid: true
  }
}
export {}",
                    ),
                    ("/tsconfig-base/types/nestjs-pino.d.ts", "export {}"),
                    ("/src/main.ts", "export {}"),
                    ("/src/utils.ts", "export {}"),
                ],
                ..Default::default()
            }],
        },
        ParseJsonConfigTestCase {
            title: "null overrides in extended tsconfig - array fields",
            include_compiler_options: true,
            input: vec![TestConfig {
                json_text: r#"{
  "extends": "./tsconfig-base.json",
  "compilerOptions": {
    "types": null,
    "lib": null,
    "typeRoots": null
  }
}"#,
                config_file_name: "tsconfig.json",
                base_path: "/",
                all_file_list: &[
                    (
                        "/tsconfig-base.json",
                        r#"{
  "compilerOptions": {
    "types": ["node", "@types/jest"],
    "lib": ["es2020", "dom"],
    "typeRoots": ["./types", "./node_modules/@types"]
  }
}"#,
                    ),
                    ("/app.ts", ""),
                ],
                ..Default::default()
            }],
        },
        ParseJsonConfigTestCase {
            title: "null overrides in extended tsconfig - string fields",
            include_compiler_options: true,
            input: vec![TestConfig {
                json_text: r#"{
  "extends": "./tsconfig-base.json",
  "compilerOptions": {
    "outDir": null,
    "baseUrl": null,
    "rootDir": null
  }
}"#,
                config_file_name: "tsconfig.json",
                base_path: "/",
                all_file_list: &[
                    (
                        "/tsconfig-base.json",
                        r#"{
  "compilerOptions": {
    "outDir": "./dist",
    "baseUrl": "./src",
    "rootDir": "./src"
  }
}"#,
                    ),
                    ("/app.ts", ""),
                ],
                ..Default::default()
            }],
        },
        ParseJsonConfigTestCase {
            title: "null overrides in extended tsconfig - mixed field types",
            include_compiler_options: true,
            input: vec![TestConfig {
                json_text: r#"{
  "extends": "./tsconfig-base.json",
  "compilerOptions": {
    "types": null,
    "outDir": null,
    "strict": false,
    "lib": ["es2022"],
    "allowJs": null
  }
}"#,
                config_file_name: "tsconfig.json",
                base_path: "/",
                all_file_list: &[
                    (
                        "/tsconfig-base.json",
                        r#"{
  "compilerOptions": {
    "types": ["node"],
    "lib": ["es2020", "dom"],
    "outDir": "./dist",
    "strict": true,
    "allowJs": true,
    "target": "es2020"
  }
}"#,
                    ),
                    ("/app.ts", ""),
                ],
                ..Default::default()
            }],
        },
        ParseJsonConfigTestCase {
            title: "null overrides with multiple extends levels",
            include_compiler_options: true,
            input: vec![TestConfig {
                json_text: r#"{
  "extends": "./tsconfig-middle.json",
  "compilerOptions": {
    "types": null,
    "lib": null
  }
}"#,
                config_file_name: "tsconfig.json",
                base_path: "/",
                all_file_list: &[
                    (
                        "/tsconfig-middle.json",
                        r#"{
  "extends": "./tsconfig-base.json",
  "compilerOptions": {
    "types": ["jest"],
    "outDir": "./build"
  }
}"#,
                    ),
                    (
                        "/tsconfig-base.json",
                        r#"{
  "compilerOptions": {
    "types": ["node"],
    "lib": ["es2020"],
    "outDir": "./dist",
    "strict": true
  }
}"#,
                    ),
                    ("/app.ts", ""),
                ],
                ..Default::default()
            }],
        },
        ParseJsonConfigTestCase {
            title: "null overrides in middle level of extends chain",
            include_compiler_options: true,
            input: vec![TestConfig {
                json_text: r#"{
  "extends": "./tsconfig-middle.json",
  "compilerOptions": {
    "outDir": "./final"
  }
}"#,
                config_file_name: "tsconfig.json",
                base_path: "/",
                all_file_list: &[
                    (
                        "/tsconfig-middle.json",
                        r#"{
  "extends": "./tsconfig-base.json",
  "compilerOptions": {
    "types": null,
    "lib": null,
    "outDir": "./middle"
  }
}"#,
                    ),
                    (
                        "/tsconfig-base.json",
                        r#"{
  "compilerOptions": {
    "types": ["node"],
    "lib": ["es2020"],
    "outDir": "./base",
    "strict": true
  }
}"#,
                    ),
                    ("/app.ts", ""),
                ],
                ..Default::default()
            }],
        },
    ]
}
// END GENERATED

type GetParsed = fn(&TestConfig, &VfsParseConfigHost, &str) -> ParsedCommandLine;

fn get_parsed_with_json_api(
    config: &TestConfig,
    host: &VfsParseConfigHost,
    base_path: &str,
) -> ParsedCommandLine {
    let config_file_name = tspath::get_normalized_absolute_path(config.config_file_name, base_path);
    let path = tspath::to_path(
        config.config_file_name,
        base_path,
        host.fs().use_case_sensitive_file_names(),
    );
    let (parsed, _) = parse_config_file_text_to_json(&config_file_name, path, config.json_text);
    parse_json_config_file_content(
        parsed,
        host,
        base_path,
        config.existing_options.as_ref(),
        &config_file_name,
        /*resolutionStack*/ &[],
        /*extendedConfigCache*/ None,
    )
}

fn get_parsed_with_json_source_file_api(
    config: &TestConfig,
    host: &VfsParseConfigHost,
    base_path: &str,
) -> ParsedCommandLine {
    let config_file_name = tspath::get_normalized_absolute_path(config.config_file_name, base_path);
    let path = tspath::to_path(
        config.config_file_name,
        base_path,
        host.fs().use_case_sensitive_file_names(),
    );
    let parsed = tsrs_parser::parse_source_file(
        SourceFileParseOptions { file_name: config_file_name.clone(), path, ..Default::default() },
        config.json_text,
        ScriptKind::JSON,
    );
    let ts_config_source_file = TsConfigSourceFile::new(parsed);
    parse_json_source_file_config_file_content(
        ts_config_source_file,
        host,
        host.get_current_directory(),
        config.existing_options.as_ref(),
        None,
        &config_file_name,
        /*resolutionStack*/ &[],
        /*extendedConfigCache*/ None,
    )
}

fn print_fs(output: &mut String, files: &dyn FS, root: &str) {
    walk_dir(files, root, &mut |path, entry, err| {
        if let Some(err) = err {
            return Err(err.clone().into());
        }
        if entry.unwrap().type_().is_regular() {
            let content = files.read_file(path).expect("failed to read file");
            write!(output, "//// [{path}]\r\n{content}\r\n\r\n").unwrap();
        }
        Ok(())
    })
    .unwrap();
}

fn baseline_parse_config_with(
    failures: &mut Vec<String>,
    baseline_file_name: &str,
    include_compiler_options: bool,
    input: &[TestConfig],
    get_parsed: GetParsed,
) {
    let mut baseline_content = String::new();
    for (i, config) in input.iter().enumerate() {
        let mut base_path = config.base_path.to_string();
        if base_path.is_empty() {
            base_path = tspath::get_normalized_absolute_path(
                &tspath::get_directory_path(config.config_file_name),
                "",
            );
        }
        let config_file_name = tspath::combine_paths(&base_path, &[config.config_file_name]);
        let mut all_file_lists: Vec<(&str, &str)> =
            config.all_file_list.iter().filter(|(k, _)| *k != config_file_name).copied().collect();
        all_file_lists.push((&config_file_name, config.json_text));
        let host = new_vfs_parse_config_host(
            &all_file_lists,
            config.base_path,
            true, /*useCaseSensitiveFileNames*/
        );
        let parsed_config_file_content = get_parsed(config, host, &base_path);

        baseline_content.push_str("Fs::\n");
        print_fs(&mut baseline_content, host.fs(), "/");
        baseline_content.push('\n');
        baseline_content.push_str("configFileName:: ");
        baseline_content.push_str(config.config_file_name);
        baseline_content.push('\n');
        if include_compiler_options {
            baseline_content.push_str("CompilerOptions::\n");
            let options = match parsed_config_file_content.parsed_config.compiler_options {
                Some(options) => compiler_options_to_json(&options),
                None => json::Value::Null,
            };
            baseline_content.push_str(&json::marshal_indent(&options, "", "  ").unwrap());
            baseline_content.push('\n');
            baseline_content.push('\n');

            if let Some(type_acquisition) =
                &parsed_config_file_content.parsed_config.type_acquisition
            {
                baseline_content.push_str("TypeAcquisition::\n");
                baseline_content.push_str(
                    &json::marshal_indent(&type_acquisition_to_json(type_acquisition), "", "  ")
                        .unwrap(),
                );
                baseline_content.push('\n');
                baseline_content.push('\n');
            }
        }
        baseline_content.push_str("FileNames::\n");
        baseline_content.push_str(&parsed_config_file_content.parsed_config.file_names.join(","));
        baseline_content.push('\n');
        baseline_content.push_str("Errors::\n");
        baseline_content.push_str(&format_diagnostics_with_color_and_context(
            &parsed_config_file_content.errors,
            "\r\n",
            &ComparePathsOptions {
                current_directory: base_path,
                use_case_sensitive_file_names: true,
            },
        ));
        baseline_content.push('\n');
        if i != input.len() - 1 {
            baseline_content.push('\n');
        }
    }
    check_baseline(failures, "config/tsconfigParsing", baseline_file_name, &baseline_content);
}

#[test]
fn test_parse_json_config_file_content() {
    let mut failures = Vec::new();
    for rec in parse_json_config_file_tests() {
        baseline_parse_config_with(
            &mut failures,
            &format!("{} with json api.js", rec.title),
            rec.include_compiler_options,
            &rec.input,
            get_parsed_with_json_api,
        );
    }
    assert!(failures.is_empty(), "baseline mismatches: {failures:#?}");
}

#[test]
fn test_parse_json_source_file_config_file_content() {
    let mut failures = Vec::new();
    for rec in parse_json_config_file_tests() {
        baseline_parse_config_with(
            &mut failures,
            &format!("{} with jsonSourceFile api.js", rec.title),
            rec.include_compiler_options,
            &rec.input,
            get_parsed_with_json_source_file_api,
        );
    }
    assert!(failures.is_empty(), "baseline mismatches: {failures:#?}");
}

fn object(entries: Vec<(&str, CompilerOptionsValue)>) -> CompilerOptionsValue {
    let mut m = OrderedMap::default();
    m.extend(entries.into_iter().map(|(k, v)| (k.to_string(), v)));
    CompilerOptionsValue::Object(m)
}

// Go also passes plain maps and typed slices; the Rust value type only has the normalized JSON shapes.
#[test]
fn test_parse_json_config_file_content_accepts_json_representations() {
    let host = new_vfs_parse_config_host(
        &[("/project/index.ts", "export {};")],
        "/project",
        true, /*useCaseSensitiveFileNames*/
    );

    let (ordered_map, parse_errors) = parse_config_file_text_to_json(
        "/project/tsconfig.json",
        Path::new("/project/tsconfig.json"),
        r#"{"compilerOptions":{"strict":true},"files":["index.ts"]}"#,
    );
    assert_eq!(parse_errors.len(), 0);

    let ordered_map_with_typed_slices = object(vec![
        ("compilerOptions", object(vec![("strict", CompilerOptionsValue::Bool(true))])),
        ("files", CompilerOptionsValue::StringArray(vec!["index.ts".to_string()])),
    ]);

    for json in [ordered_map, ordered_map_with_typed_slices] {
        let parsed = parse_json_config_file_content(
            json,
            host,
            "/project",
            None,
            "/project/tsconfig.json",
            &[],
            None,
        );
        assert_eq!(parsed.file_names(), &["/project/index.ts".to_string()]);
        assert!(parsed.compiler_options().unwrap().strict.is_true());
        assert_eq!(parsed.errors.len(), 0);
    }
}

#[test]
fn test_parse_json_config_file_content_preserves_raw() {
    let host = new_vfs_parse_config_host(
        &[("/project/index.ts", "export {};")],
        "/project",
        true, /*useCaseSensitiveFileNames*/
    );

    // Go sorts the keys of a plain map; pass them in that order.
    let parsed = parse_json_config_file_content(
        object(vec![
            ("compileOnSave", CompilerOptionsValue::Bool(true)),
            ("customSetting", object(vec![("enabled", CompilerOptionsValue::Bool(true))])),
            (
                "files",
                CompilerOptionsValue::Array(vec![CompilerOptionsValue::String(
                    "index.ts".to_string(),
                )]),
            ),
        ]),
        host,
        "/project",
        None,
        "/project/tsconfig.json",
        &[],
        None,
    );

    assert_eq!(parsed.errors.len(), 0);
    assert_eq!(parsed.compile_on_save, Some(true));

    let raw = parsed.raw.as_object().unwrap();
    assert_eq!(
        raw.keys().cloned().collect::<Vec<_>>(),
        vec!["compileOnSave", "customSetting", "files"]
    );
    assert!(raw.contains_key("customSetting"));
}

#[test]
fn test_parse_json_config_file_content_handles_null_array_elements() {
    let host = new_vfs_parse_config_host(
        &[("/project/index.ts", "export {};")],
        "/project",
        true, /*useCaseSensitiveFileNames*/
    );
    for property in ["files", "include", "exclude", "extends"] {
        let parsed = parse_json_config_file_content(
            object(vec![(property, CompilerOptionsValue::Array(vec![CompilerOptionsValue::Null]))]),
            host,
            "/project",
            None,
            "/project/tsconfig.json",
            &[],
            None,
        );
        assert!(!parsed.errors.is_empty(), "{property}");
        assert_eq!(
            parsed.errors[0].code(),
            diagnostics::COMPILER_OPTION_0_REQUIRES_A_VALUE_OF_TYPE_1.code()
        );
    }
}

#[test]
fn test_parse_json_config_file_content_defaults_compile_on_save_to_false() {
    let host = new_vfs_parse_config_host(
        &[("/project/index.ts", "export {};")],
        "/project",
        true, /*useCaseSensitiveFileNames*/
    );
    let parsed = parse_json_config_file_content(
        object(vec![(
            "files",
            CompilerOptionsValue::Array(vec![CompilerOptionsValue::String("index.ts".to_string())]),
        )]),
        host,
        "/project",
        None,
        "/project/tsconfig.json",
        &[],
        None,
    );
    assert_eq!(parsed.compile_on_save, Some(false));
}

#[test]
fn test_parse_config_extends_invalid_array_elements() {
    const TEXT: &str =
        r#"{"extends":["./base.json",42,false,{},["./base.json"]],"files":["index.ts"]}"#;
    let host = new_vfs_parse_config_host(
        &[
            ("/project/base.json", r#"{"compilerOptions":{"strict":true}}"#),
            ("/project/index.ts", "export {};"),
        ],
        "/project",
        true, /*useCaseSensitiveFileNames*/
    );
    for from_source in [false, true] {
        let config = TestConfig {
            json_text: TEXT,
            config_file_name: "/project/tsconfig.json",
            ..Default::default()
        };
        let parsed = if from_source {
            get_parsed_with_json_source_file_api(&config, host, "/project")
        } else {
            get_parsed_with_json_api(&config, host, "/project")
        };
        assert_eq!(parsed.errors.len(), 4, "{from_source}");
        for (i, diagnostic) in parsed.errors.iter().enumerate() {
            assert_eq!(
                diagnostic.code(),
                diagnostics::COMPILER_OPTION_0_REQUIRES_A_VALUE_OF_TYPE_1.code()
            );
            assert_eq!(diagnostic.message_args(), ["extends", "string"]);
            if from_source {
                let element = ["42", "false", "{}", r#"["./base.json"]"#][i];
                assert_eq!(diagnostic.pos(), TEXT.find(element).map(|pos| pos as u32));
                assert_eq!(diagnostic.len(), Some(element.len() as u32));
            }
        }
        assert!(parsed.compiler_options().unwrap().strict.is_true(), "{from_source}");
    }
}

#[test]
fn test_parse_json_source_file_config_file_content_reports_invalid_extended_config() {
    let files: &[(&str, &str)] = &[
        (
            "/project/tsconfig.json",
            r#"{
  "extends": "./bad.json"
}"#,
        ),
        // The parser recovers from this as object-like JSON, producing expected-token errors for ':', ',', ',', and '}'.
        ("/project/bad.json", "{ this is not json"),
        ("/project/main.ts", "export const x = 1;"),
    ];
    let host =
        new_vfs_parse_config_host(files, "/project", true /*useCaseSensitiveFileNames*/);
    let config_file_name = "/project/tsconfig.json";
    let config_file = new_tsconfig_source_file_from_file_path(
        config_file_name,
        tspath::to_path(
            config_file_name,
            host.get_current_directory(),
            host.fs().use_case_sensitive_file_names(),
        ),
        files[0].1,
    );

    let parsed = parse_json_source_file_config_file_content(
        config_file,
        host,
        host.get_current_directory(),
        None,
        None,
        config_file_name,
        &[],
        None,
    );

    let parse_errors: Vec<P<Diagnostic>> = parsed
        .errors
        .iter()
        .copied()
        .filter(|diagnostic| diagnostic.code() == diagnostics::X_0_EXPECTED.code())
        .collect();
    let expected_parse_error_messages = [":", ",", ",", "}"];
    let expected_parse_error_positions = [7, 10, 14, 18];
    assert_eq!(expected_parse_error_messages.len(), parse_errors.len());
    assert_eq!(
        parse_errors.iter().map(|d| d.message_args()[0].clone()).collect::<Vec<_>>(),
        expected_parse_error_messages
    );
    assert_eq!(
        parse_errors.iter().map(|d| d.pos().unwrap()).collect::<Vec<_>>(),
        expected_parse_error_positions
    );
    for diagnostic in &parse_errors {
        assert_eq!(diagnostic.file().unwrap().file_name(), "/project/bad.json");
    }
}

#[test]
fn test_parse_json_source_file_config_file_content_reports_circular_extends_chain() {
    let files: &[(&str, &str)] = &[
        ("/project/tsconfig.json", r#"{ "extends": "./a.json" }"#),
        ("/project/a.json", r#"{ "extends": "./b.json" }"#),
        ("/project/b.json", r#"{ "extends": "./a.json" }"#),
        ("/project/main.ts", "export const x = 1;"),
    ];
    let host =
        new_vfs_parse_config_host(files, "/project", true /*useCaseSensitiveFileNames*/);
    let config_file_name = "/project/tsconfig.json";
    let config_file = new_tsconfig_source_file_from_file_path(
        config_file_name,
        tspath::to_path(
            config_file_name,
            host.get_current_directory(),
            host.fs().use_case_sensitive_file_names(),
        ),
        files[0].1,
    );

    let parsed = parse_json_source_file_config_file_content(
        config_file,
        host,
        "/project",
        None,
        None,
        config_file_name,
        &[],
        None,
    );

    let circularity: Vec<Vec<String>> = parsed
        .errors
        .iter()
        .filter(|diagnostic| {
            diagnostic.code()
                == diagnostics::CIRCULARITY_DETECTED_WHILE_RESOLVING_CONFIGURATION_COLON_0.code()
        })
        .map(|diagnostic| diagnostic.message_args().to_vec())
        .collect();
    assert_eq!(
        circularity,
        vec![vec!["/project/a.json -> /project/b.json -> /project/a.json".to_string()]]
    );
}

// Extending an empty config file used to panic on nil Statements (#4265).
#[test]
fn test_parse_json_source_file_config_file_content_with_empty_extended_config() {
    let files: &[(&str, &str)] = &[
        (
            "/project/tsconfig.json",
            r#"{
  "extends": "./base.json"
}"#,
        ),
        ("/project/base.json", ""),
        ("/project/main.ts", "export const x = 1;"),
    ];
    let host =
        new_vfs_parse_config_host(files, "/project", true /*useCaseSensitiveFileNames*/);
    let config_file_name = "/project/tsconfig.json";
    let config_file = new_tsconfig_source_file_from_file_path(
        config_file_name,
        tspath::to_path(
            config_file_name,
            host.get_current_directory(),
            host.fs().use_case_sensitive_file_names(),
        ),
        files[0].1,
    );

    let parsed = parse_json_source_file_config_file_content(
        config_file,
        host,
        host.get_current_directory(),
        None,
        None,
        config_file_name,
        &[],
        None,
    );
    assert_eq!(parsed.file_names(), &["/project/main.ts".to_string()]);
}

fn line_and_character(diagnostic: P<Diagnostic>) -> (usize, usize) {
    let text = diagnostic.file().unwrap().text();
    let before = &text[..diagnostic.pos().unwrap() as usize];
    let line = before.matches('\n').count();
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    (line, before[line_start..].encode_utf16().count())
}

#[test]
fn test_empty_files_list_diagnostic_location() {
    for (config, location) in [
        (r#"{"files":[]}"#, Some((0, 9))),
        (r#"[{"files":[]}]"#, None),
        (r#"{"files":[]},"#, None),
        (r#"{"files":[]}}"#, None),
    ] {
        let parsed = get_parsed_command_line(config, &[("/a.ts", "export {};")], "/", true);
        let diagnostic = parsed
            .get_config_file_parsing_diagnostics()
            .into_iter()
            .find(|d| d.code() == diagnostics::THE_FILES_LIST_IN_CONFIG_FILE_0_IS_EMPTY.code())
            .expect("expected TS18002");
        assert_eq!(diagnostic.file().map(|_| line_and_character(diagnostic)), location, "{config}");
    }
}

#[test]
fn test_parse_json_source_file_config_file_content_does_not_duplicate_unquoted_key_diagnostics() {
    let parsed = get_parsed_command_line(
        "{
  compilerOptions: {
    strict: true
  }
}",
        &[("/main.ts", "export const x = 1;")],
        "/",
        true, /*useCaseSensitiveFileNames*/
    );

    let diags = parsed.get_config_file_parsing_diagnostics();
    assert_eq!(diags.len(), 2);
    let expected_locations = [(1, 2), (2, 4)];
    for (index, diagnostic) in diags.iter().enumerate() {
        assert_eq!(
            diagnostic.code(),
            diagnostics::STRING_LITERAL_WITH_DOUBLE_QUOTES_EXPECTED.code()
        );
        assert_eq!(line_and_character(*diagnostic), expected_locations[index]);
    }
}

#[test]
fn test_parse_json_source_file_config_file_content_reports_question_token_diagnostics() {
    let parsed = get_parsed_command_line(
        "{
  compilerOptions?: {
    strict?: true
  }
}",
        &[("/main.ts", "export const x = 1;")],
        "/",
        true, /*useCaseSensitiveFileNames*/
    );

    let question_token_diagnostics: Vec<P<Diagnostic>> = parsed
        .get_config_file_parsing_diagnostics()
        .into_iter()
        .filter(|d| {
            d.code() == diagnostics::THE_0_MODIFIER_CAN_ONLY_BE_USED_IN_TYPE_SCRIPT_FILES.code()
        })
        .collect();
    assert_eq!(question_token_diagnostics.len(), 2);
    let expected_locations = [(1, 17), (2, 10)];
    for (index, diagnostic) in question_token_diagnostics.iter().enumerate() {
        assert_eq!(line_and_character(*diagnostic), expected_locations[index]);
    }
}

#[test]
fn test_parse_null_enum_compiler_options() {
    let config = TestConfig {
        json_text: r#"{
			"compilerOptions": {
				"target": null,
				"module": null
			}
		}"#,
        config_file_name: "tsconfig.json",
        base_path: "/",
        all_file_list: &[("/app.ts", "")],
        ..Default::default()
    };
    for get_parsed in [get_parsed_with_json_api as GetParsed, get_parsed_with_json_source_file_api]
    {
        let mut all_file_lists: Vec<(&str, &str)> = config.all_file_list.to_vec();
        all_file_lists.push(("/tsconfig.json", config.json_text));
        let host = new_vfs_parse_config_host(
            &all_file_lists,
            config.base_path,
            true, /*useCaseSensitiveFileNames*/
        );
        let parsed_config_file_content = get_parsed(&config, host, config.base_path);
        assert_eq!(parsed_config_file_content.errors.len(), 0);
    }
}

// tsconfigparsing_test.go:1136
#[test]
fn test_content_mappers() {
    let config = TestConfig {
        json_text: r#"{
			"contentMappers": [
				{ "package": "vue-mapper", "extensions": [".vue"], "options": { "strictTemplates": true } }
			],
			"include": ["src"]
		}"#,
        config_file_name: "tsconfig.json",
        base_path: "/",
        all_file_list: &[
            ("/src/app.ts", "export {}"),
            ("/src/Component.vue", "<template></template>"),
            (
                "/node_modules/vue-mapper/package.json",
                r#"{ "name": "vue-mapper", "version": "1.2.3", "typescript": { "contentMapper": { "exec": ["node", "./mapper.js"], "dynamicConfig": true } } }"#,
            ),
        ],
        existing_options: Some(CompilerOptions {
            run_external_code: Tristate::True,
            ..Default::default()
        }),
    };
    for (name, get_parsed) in [
        ("json api", get_parsed_with_json_api as GetParsed),
        ("jsonSourceFile api", get_parsed_with_json_source_file_api),
    ] {
        let mut all_file_lists: Vec<(&str, &str)> = config.all_file_list.to_vec();
        all_file_lists.push(("/tsconfig.json", config.json_text));
        let host = new_vfs_parse_config_host(
            &all_file_lists,
            config.base_path,
            true, /*useCaseSensitiveFileNames*/
        );
        let parsed = get_parsed(&config, host, config.base_path);

        assert_eq!(parsed.errors.len(), 0, "{name}: {:?}", parsed.errors);

        let mappers = parsed.content_mappers();
        assert_eq!(mappers.len(), 1, "{name}");
        assert_eq!(mappers[0].definition.package, "vue-mapper", "{name}");
        assert_eq!(mappers[0].definition.extensions, [".vue"], "{name}");
        assert_eq!(mappers[0].definition.options, r#"{"strictTemplates":true}"#, "{name}");
        assert_eq!(parsed.content_mapper_extensions(), [".vue"], "{name}");

        // The package.json is resolved during parsing, populating name, version, and exec.
        assert_eq!(mappers[0].manifest.name, "vue-mapper", "{name}");
        assert_eq!(mappers[0].manifest.version, "1.2.3", "{name}");
        assert_eq!(mappers[0].manifest.exec, ["node", "./mapper.js"], "{name}");
        assert!(mappers[0].manifest.dynamic_config, "{name}");
        assert_eq!(mappers[0].package_directory, "/node_modules/vue-mapper", "{name}");

        // The .vue file is picked up by the include glob because its extension is registered.
        assert!(
            parsed.file_names().iter().any(|f| f == "/src/Component.vue"),
            "{name}: expected /src/Component.vue in {:?}",
            parsed.file_names()
        );
        assert!(
            parsed.file_names().iter().any(|f| f == "/src/app.ts"),
            "{name}: expected /src/app.ts in {:?}",
            parsed.file_names()
        );
    }
}

// tsrs-only: the declaration output a build wrote next to a content-mapped file is not an input, whichever the
// include glob finds first; a declaration file of the mapper's extension without a mapped file still is. A copy of the
// config with its file names read again finds the same files and shares the mappers.
#[test]
fn test_content_mapper_declaration_outputs_are_not_inputs() {
    for include in [r#"["src"]"#, r#"["src/*.vue", "src/*.ts"]"#, r#"["src/*.ts", "src/*.vue"]"#] {
        let json_text: &'static str = format!(
            r#"{{ "contentMappers": [{{ "package": "vue-mapper", "extensions": [".vue"] }}], "include": {include} }}"#
        )
        .leak();
        let config = TestConfig {
            json_text,
            config_file_name: "tsconfig.json",
            base_path: "/",
            all_file_list: &[
                ("/src/app.ts", "export {}"),
                ("/src/app.d.ts", "export {}"),
                ("/src/Component.vue", "<template></template>"),
                ("/src/Component.d.vue.ts", "export {}"),
                ("/src/Typed.d.vue.ts", "export {}"),
                (
                    "/node_modules/vue-mapper/package.json",
                    r#"{ "name": "vue-mapper", "version": "1.2.3", "typescript": { "contentMapper": { "exec": ["node", "./mapper.js"] } } }"#,
                ),
            ],
            existing_options: Some(CompilerOptions {
                run_external_code: Tristate::True,
                ..Default::default()
            }),
        };
        let mut all_file_lists: Vec<(&str, &str)> = config.all_file_list.to_vec();
        all_file_lists.push(("/tsconfig.json", config.json_text));
        let host = new_vfs_parse_config_host(
            &all_file_lists,
            config.base_path,
            true, /*useCaseSensitiveFileNames*/
        );
        let parsed = get_parsed_with_json_source_file_api(&config, host, config.base_path);
        assert_eq!(parsed.errors.len(), 0, "{include}: {:?}", parsed.errors);
        let mut file_names = parsed.file_names().to_vec();
        file_names.sort();
        assert_eq!(
            file_names,
            ["/src/Component.vue", "/src/Typed.d.vue.ts", "/src/app.ts"],
            "{include}"
        );

        let reloaded = parsed.reload_file_names_of_parsed_command_line(host.vfs);
        assert_eq!(reloaded.file_names(), parsed.file_names(), "{include}");
        assert!(
            std::ptr::eq(
                &raw const reloaded.content_mappers()[0],
                &raw const parsed.content_mappers()[0]
            ),
            "{include}: the copy shares the mappers"
        );
    }
}

// tsconfigparsing_test.go:1191
#[test]
fn test_content_mapper_option_diagnostic_location() {
    let config = TestConfig {
        json_text: r#"{
			"contentMappers": [{
				"package": "mapper",
				"extensions": [".vue"],
				"options": { "plugins": [{ "name": 1 }] }
			}]
		}"#,
        config_file_name: "tsconfig.json",
        base_path: "/",
        all_file_list: &[
            ("/index.ts", "export {};"),
            (
                "/node_modules/mapper/package.json",
                r#"{ "name": "mapper", "version": "1.0.0", "typescript": { "contentMapper": { "exec": ["mapper"] } } }"#,
            ),
        ],
        existing_options: Some(CompilerOptions {
            run_external_code: Tristate::True,
            ..Default::default()
        }),
    };
    let host = new_vfs_parse_config_host(
        config.all_file_list,
        config.base_path,
        true, /*useCaseSensitiveFileNames*/
    );
    let parsed = get_parsed_with_json_source_file_api(&config, host, config.base_path);
    let (file, loc) = get_content_mapper_option_diagnostic_location(
        Some(&parsed),
        &parsed.content_mappers()[0],
        &[
            OptionPathSegment { property: "plugins".to_string(), ..Default::default() },
            OptionPathSegment { index: 0, is_index: true, ..Default::default() },
            OptionPathSegment { property: "name".to_string(), ..Default::default() },
        ],
    );
    assert_eq!(
        &file.unwrap().text()[loc.pos().expect_source("test location") as usize
            ..loc.end().expect_source("test location") as usize],
        "1"
    );
}

#[test]
fn test_content_mapper_option_diagnostic_location_inherited_from_extended_config() {
    let config = TestConfig {
        json_text: r#"{ "extends": "../base/tsconfig.base.json" }"#,
        config_file_name: "tsconfig.json",
        base_path: "/project",
        all_file_list: &[
            (
                "/base/tsconfig.base.json",
                r#"{ "contentMappers": [{ "package": "mapper", "extensions": [".vue"], "options": { "plugins": [{ "name": 1 }] } }] }"#,
            ),
            ("/project/index.ts", "export {};"),
            (
                "/node_modules/mapper/package.json",
                r#"{ "name": "mapper", "version": "1.0.0", "typescript": { "contentMapper": { "exec": ["mapper"] } } }"#,
            ),
        ],
        existing_options: Some(CompilerOptions {
            run_external_code: Tristate::True,
            ..Default::default()
        }),
    };
    let host = new_vfs_parse_config_host(config.all_file_list, config.base_path, true);
    let parsed = get_parsed_with_json_source_file_api(&config, host, config.base_path);
    assert_eq!(parsed.errors.len(), 0, "{:?}", parsed.errors);
    assert_eq!(parsed.content_mappers().len(), 1);
    let mapper = &parsed.content_mappers()[0];
    let path = [
        OptionPathSegment { property: "plugins".to_string(), ..Default::default() },
        OptionPathSegment { index: 0, is_index: true, ..Default::default() },
        OptionPathSegment { property: "name".to_string(), ..Default::default() },
    ];
    let unknown = tsrs_tsoptions::Mapper::default();
    for (mapper, segments) in
        [(mapper, &path[..]), (mapper, &path[..2]), (mapper, &path[..0]), (&unknown, &path[..1])]
    {
        let (file, location) =
            get_content_mapper_option_diagnostic_location(Some(&parsed), mapper, segments);
        assert!(file.is_none());
        assert_eq!(location, tsrs_core::undefined_text_range());
    }
}

// tsconfigparsing_test.go:1219
#[test]
fn test_content_mappers_are_inherited_from_extended_config() {
    let config = TestConfig {
        json_text: r#"{ "extends": "./base.json" }"#,
        config_file_name: "tsconfig.json",
        base_path: "/project",
        all_file_list: &[
            (
                "/project/base.json",
                r#"{ "contentMappers": [{ "package": "vue-mapper", "extensions": [".vue"] }], "include": ["src"] }"#,
            ),
            ("/project/src/index.ts", "export {};"),
            ("/project/src/component.vue", "<template></template>"),
            (
                "/project/node_modules/vue-mapper/package.json",
                r#"{ "name": "vue-mapper", "version": "1.2.3", "typescript": { "contentMapper": { "exec": ["node", "./mapper.js"] } } }"#,
            ),
        ],
        existing_options: Some(CompilerOptions {
            run_external_code: Tristate::True,
            ..Default::default()
        }),
    };
    for (name, get_parsed) in [
        ("json api", get_parsed_with_json_api as GetParsed),
        ("jsonSourceFile api", get_parsed_with_json_source_file_api),
    ] {
        let host = new_vfs_parse_config_host(
            config.all_file_list,
            config.base_path,
            true, /*useCaseSensitiveFileNames*/
        );
        let parsed = get_parsed(&config, host, config.base_path);
        assert_eq!(parsed.errors.len(), 0, "{name}: {:?}", parsed.errors);
        assert_eq!(parsed.content_mappers().len(), 1, "{name}");
        assert_eq!(parsed.content_mappers()[0].definition.package, "vue-mapper", "{name}");
        assert_eq!(parsed.content_mapper_extensions(), [".vue"], "{name}");
        assert!(parsed.file_names().iter().any(|f| f == "/project/src/component.vue"), "{name}");
    }
}

// tsconfigparsing_test.go:1393
#[test]
fn test_inherited_content_mapper_package_path_is_resolved_from_declaring_config() {
    let config = TestConfig {
        json_text: r#"{ "extends": "../config/middle.json" }"#,
        config_file_name: "tsconfig.json",
        base_path: "/repo/app",
        all_file_list: &[
            ("/repo/config/middle.json", r#"{ "extends": "./base.json" }"#),
            (
                "/repo/config/base.json",
                r#"{ "contentMappers": [
				{ "package": "./mapper", "extensions": [".vue"] },
				{ "package": "named-mapper", "extensions": [".view"] }
			] }"#,
            ),
            (
                "/repo/config/mapper/package.json",
                r#"{
				"name": "config-mapper",
				"typescript": { "contentMapper": { "exec": ["run"] } }
			}"#,
            ),
            (
                "/repo/config/node_modules/named-mapper/package.json",
                r#"{
				"name": "config-named-mapper",
				"typescript": { "contentMapper": { "exec": ["run"] } }
			}"#,
            ),
            (
                "/repo/app/mapper/package.json",
                r#"{
				"name": "app-mapper",
				"typescript": { "contentMapper": { "exec": ["run"] } }
			}"#,
            ),
            (
                "/repo/app/node_modules/named-mapper/package.json",
                r#"{
				"name": "app-named-mapper",
				"typescript": { "contentMapper": { "exec": ["run"] } }
			}"#,
            ),
            ("/repo/app/index.ts", ""),
        ],
        existing_options: Some(CompilerOptions {
            run_external_code: Tristate::True,
            ..Default::default()
        }),
    };
    for (name, get_parsed) in [
        ("json api", get_parsed_with_json_api as GetParsed),
        ("jsonSourceFile api", get_parsed_with_json_source_file_api),
    ] {
        let host = new_vfs_parse_config_host(
            config.all_file_list,
            config.base_path,
            true, /*useCaseSensitiveFileNames*/
        );
        let parsed = get_parsed(&config, host, config.base_path);
        assert_eq!(parsed.errors.len(), 0, "{name}: {:?}", parsed.errors);
        let mappers = parsed.content_mappers();
        assert_eq!(mappers.len(), 2, "{name}");
        assert_eq!(mappers[0].package_directory, "/repo/config/mapper", "{name}");
        assert_eq!(mappers[0].manifest.name, "config-mapper", "{name}");
        assert_eq!(mappers[1].definition.package, "named-mapper", "{name}");
        assert_eq!(
            mappers[1].package_directory, "/repo/config/node_modules/named-mapper",
            "{name}"
        );
        assert_eq!(mappers[1].manifest.name, "config-named-mapper", "{name}");
    }
}

// tsconfigparsing_test.go:1250
#[test]
fn test_content_mappers_register_without_run_external_code() {
    let config = TestConfig {
        json_text: r#"{ "contentMappers": [{ "package": "vue-mapper", "extensions": [".vue"] }] }"#,
        config_file_name: "tsconfig.json",
        base_path: "/",
        all_file_list: &[
            ("/app.ts", "export {}"),
            ("/App.vue", "<template />"),
            (
                "/node_modules/vue-mapper/package.json",
                r#"{"name":"vue-mapper","typescript":{"contentMapper":{"exec":["run"]}}}"#,
            ),
        ],
        // existingOptions omitted: --runExternalCode is not set.
        ..Default::default()
    };
    for (name, get_parsed) in [
        ("json api", get_parsed_with_json_api as GetParsed),
        ("jsonSourceFile api", get_parsed_with_json_source_file_api),
    ] {
        let mut all_file_lists: Vec<(&str, &str)> = vec![("/tsconfig.json", config.json_text)];
        all_file_lists.extend_from_slice(config.all_file_list);
        let host = new_vfs_parse_config_host(
            &all_file_lists,
            config.base_path,
            true, /*useCaseSensitiveFileNames*/
        );
        let parsed = get_parsed(&config, host, config.base_path);
        assert!(parsed.errors.is_empty(), "{name}: {:?}", parsed.errors);
        assert_eq!(parsed.content_mappers().len(), 1);
        assert_eq!(parsed.content_mapper_extensions(), [".vue"]);
        assert!(parsed.file_names().iter().any(|file| file == "/App.vue"));
    }
}

// tsconfigparsing_test.go:1279
#[test]
fn test_unresolved_content_mapper_does_not_register_extensions() {
    let config = TestConfig {
        json_text: r#"{ "contentMappers": [{ "package": "missing-mapper", "extensions": [".vue"] }], "include": ["src"] }"#,
        config_file_name: "tsconfig.json",
        base_path: "/",
        all_file_list: &[("/src/app.ts", "export {}"), ("/src/Component.vue", "<template />")],
        existing_options: Some(CompilerOptions {
            run_external_code: Tristate::True,
            ..Default::default()
        }),
    };
    for (name, get_parsed) in [
        ("json api", get_parsed_with_json_api as GetParsed),
        ("jsonSourceFile api", get_parsed_with_json_source_file_api),
    ] {
        let host = new_vfs_parse_config_host(config.all_file_list, config.base_path, true);
        let parsed = get_parsed(&config, host, config.base_path);

        assert_eq!(parsed.content_mappers().len(), 0, "{name}");
        assert_eq!(parsed.content_mapper_extensions().len(), 0, "{name}");
        assert!(!parsed.file_names().iter().any(|f| f == "/src/Component.vue"), "{name}");
        assert!(parsed.file_names().iter().any(|f| f == "/src/app.ts"), "{name}");
    }
}

#[test]
fn test_content_mapper_output_extensions_reset() {
    let cases = [
        ("omitted", "", true, "/dist/Card.d.ts", Some(".js")),
        ("null", r#", "outputExtensions": null"#, false, "/dist/Card.d.astro.ts", None),
        ("empty object", r#", "outputExtensions": {}"#, false, "/dist/Card.d.astro.ts", None),
        (
            "replacement",
            r#", "outputExtensions": {".astro": ".mjs"}"#,
            true,
            "/dist/Card.d.mts",
            Some(".mjs"),
        ),
    ];
    for (name, override_value, rewrite, expected_declaration, expected_output_extension) in cases {
        let json_text: &'static str = format!(
            r#"{{
            "compilerOptions": {{ "declaration": true, "rootDir": "/src", "outDir": "/dist",
                "rewriteRelativeImportExtensions": {rewrite} }},
            "contentMappers": [{{ "package": "mapper", "extensions": [".astro"]{override_value} }}],
            "files": ["/src/Card.astro"]
        }}"#
        )
        .leak();
        let files: &'static [(&'static str, &'static str)] = vec![
            ("/tsconfig.json", json_text),
            ("/src/Card.astro", "export {};"),
            (
                "/node_modules/mapper/package.json",
                r#"{
                "name": "mapper", "typescript": { "contentMapper": {
                    "exec": ["mapper"], "outputExtensions": {".astro": ".js"}
                } }
            }"#,
            ),
        ]
        .leak();
        let config = TestConfig {
            json_text,
            config_file_name: "tsconfig.json",
            base_path: "/",
            all_file_list: files,
            existing_options: Some(CompilerOptions {
                run_external_code: Tristate::True,
                ..Default::default()
            }),
        };
        for (api_name, get_parsed) in [
            ("json api", get_parsed_with_json_api as GetParsed),
            ("jsonSourceFile api", get_parsed_with_json_source_file_api),
        ] {
            let host = new_vfs_parse_config_host(files, "/", true);
            let parsed = get_parsed(&config, host, "/");
            assert!(parsed.errors.is_empty(), "{name}/{api_name}: {:?}", parsed.errors);
            assert_eq!(parsed.content_mappers().len(), 1, "{name}/{api_name}");
            let mapper = &parsed.content_mappers()[0];
            assert_eq!(
                mapper.definition.output_extensions.get(".astro").map(String::as_str),
                expected_output_extension,
                "{name}/{api_name}"
            );
            assert_eq!(
                mapper.definition.output_extensions_present,
                name != "null",
                "{name}/{api_name}"
            );
            assert_eq!(
                parsed.content_mapper_extension_rewrites().is_empty(),
                !rewrite,
                "{name}/{api_name}"
            );
            assert_eq!(parsed.get_output_file_names(), [expected_declaration], "{name}/{api_name}");
            let options = parsed.compiler_options().unwrap();
            let expected_external = expected_output_extension
                .map_or_else(String::new, |extension| format!("/dist/Card{extension}"));
            assert_eq!(
                tsrs_tsoptions::outputpaths::get_external_output_file_name(
                    "/src/Card.astro",
                    &options,
                    &parsed
                ),
                expected_external,
                "{name}/{api_name}"
            );
            assert_eq!(
                mapper.manifest.default_output_extensions.get(".astro").map(String::as_str),
                Some(".js")
            );
            assert!(mapper.manifest.default_output_extensions_present);
        }
    }
}

#[test]
fn test_content_mapper_output_extension_validation() {
    let cases = [
        ("source slash", r#""extensions":[".astro/foo"]"#, 18123),
        ("reserved compound source", r#""extensions":[".component.ts"]"#, 18066),
        (
            "output key slash",
            r#""extensions":[".astro"],"outputExtensions":{".astro/foo":".js"}"#,
            18123,
        ),
        (
            "output value slash",
            r#""extensions":[".astro"],"outputExtensions":{".astro":".js/foo"}"#,
            18123,
        ),
        (
            "output key invalid",
            r#""extensions":[".astro"],"outputExtensions":{"astro":".js"}"#,
            18118,
        ),
        (
            "output value invalid",
            r#""extensions":[".astro"],"outputExtensions":{".astro":"js"}"#,
            18118,
        ),
        (
            "output source unregistered",
            r#""extensions":[".astro"],"outputExtensions":{".other":".js"}"#,
            18119,
        ),
        (
            "output mapping needs rewrite",
            r#""extensions":[".astro"],"outputExtensions":{".astro":".mjs"}"#,
            18120,
        ),
        ("invalid output object", r#""extensions":[".astro"],"outputExtensions":[".js"]"#, 5024),
    ];
    for (name, mapper_properties, expected_code) in cases {
        let json_text: &'static str = format!(r#"{{"compilerOptions":{{"rewriteRelativeImportExtensions":false}},"contentMappers":[{{"package":"mapper",{mapper_properties}}}],"files":["/src/Card.astro"]}}"#).leak();
        let files: &'static [(&'static str, &'static str)] = vec![
            ("/tsconfig.json", json_text),
            ("/src/Card.astro", "export {};"),
            (
                "/node_modules/mapper/package.json",
                r#"{"name":"mapper","typescript":{"contentMapper":{"exec":["mapper"]}}}"#,
            ),
        ]
        .leak();
        let config = TestConfig {
            json_text,
            config_file_name: "tsconfig.json",
            base_path: "/",
            all_file_list: files,
            existing_options: Some(CompilerOptions {
                run_external_code: Tristate::True,
                ..Default::default()
            }),
        };
        for (api_name, get_parsed) in [
            ("json api", get_parsed_with_json_api as GetParsed),
            ("jsonSourceFile api", get_parsed_with_json_source_file_api),
        ] {
            let host = new_vfs_parse_config_host(files, "/", true);
            let parsed = get_parsed(&config, host, "/");
            assert!(
                parsed.errors.iter().any(|diagnostic| diagnostic.code() == expected_code),
                "{name}/{api_name}: {:?}",
                parsed.errors
            );
        }
    }
}

// tsconfigparsing_test.go:1306
#[test]
fn test_content_mappers_validation() {
    let tests: &[(&str, &str, i32)] = &[
        (
            "extension without leading dot",
            r#"[{ "package": "vue-mapper", "extensions": ["vue"] }]"#,
            diagnostics::CONTENT_MAPPER_FILE_EXTENSION_0_MUST_BEGIN_WITH_A.code(),
        ),
        (
            "source extension contains slash",
            r#"[{ "package": "x", "extensions": [".vue/foo"] }]"#,
            diagnostics::CONTENT_MAPPER_EXTENSION_0_MUST_NOT_CONTAIN_PATH_SEPARATORS.code(),
        ),
        (
            "source extension contains backslash",
            r#"[{ "package": "x", "extensions": [".vue\\foo"] }]"#,
            diagnostics::CONTENT_MAPPER_EXTENSION_0_MUST_NOT_CONTAIN_PATH_SEPARATORS.code(),
        ),
        (
            "output extension key contains slash",
            r#"[{ "package": "x", "extensions": [".vue"], "outputExtensions": {".vue/foo": ".js"} }]"#,
            diagnostics::CONTENT_MAPPER_EXTENSION_0_MUST_NOT_CONTAIN_PATH_SEPARATORS.code(),
        ),
        (
            "output extension key contains backslash",
            r#"[{ "package": "x", "extensions": [".vue"], "outputExtensions": {".vue\\foo": ".js"} }]"#,
            diagnostics::CONTENT_MAPPER_EXTENSION_0_MUST_NOT_CONTAIN_PATH_SEPARATORS.code(),
        ),
        (
            "output extension value contains slash",
            r#"[{ "package": "x", "extensions": [".vue"], "outputExtensions": {".vue": ".js/foo"} }]"#,
            diagnostics::CONTENT_MAPPER_EXTENSION_0_MUST_NOT_CONTAIN_PATH_SEPARATORS.code(),
        ),
        (
            "output extension value contains backslash",
            r#"[{ "package": "x", "extensions": [".vue"], "outputExtensions": {".vue": ".js\\foo"} }]"#,
            diagnostics::CONTENT_MAPPER_EXTENSION_0_MUST_NOT_CONTAIN_PATH_SEPARATORS.code(),
        ),
        (
            "built-in extension",
            r#"[{ "package": "x", "extensions": [".ts"] }]"#,
            diagnostics::CONTENT_MAPPER_FILE_EXTENSION_0_CANNOT_BE_REGISTERED_BECAUSE_IT_ENDS_IN_A_BUILT_IN_EXTENSION.code(),
        ),
        (
            "missing extensions",
            r#"[{ "package": "x" }]"#,
            diagnostics::CONTENT_MAPPER_0_MUST_SPECIFY_EXTENSIONS_IN_TSCONFIG_OR_ITS_PACKAGE_MANIFEST.code(),
        ),
        (
            "duplicate extension across mappers",
            r#"[{ "package": "a", "extensions": [".vue"] }, { "package": "b", "extensions": [".vue"] }]"#,
            diagnostics::CONTENT_MAPPER_FILE_EXTENSION_0_IS_REGISTERED_BY_MORE_THAN_ONE_CONTENT_MAPPER.code(),
        ),
        (
            "extensions is not an array",
            r#"[{ "package": "x", "extensions": ".vue" }]"#,
            diagnostics::COMPILER_OPTION_0_REQUIRES_A_VALUE_OF_TYPE_1.code(),
        ),
        (
            "extensions contains a non-string",
            r#"[{ "package": "x", "extensions": [".vue", 1] }]"#,
            diagnostics::COMPILER_OPTION_0_REQUIRES_A_VALUE_OF_TYPE_1.code(),
        ),
        (
            "package is not a string",
            r#"[{ "package": ["x"], "extensions": [".vue"] }]"#,
            diagnostics::COMPILER_OPTION_0_REQUIRES_A_VALUE_OF_TYPE_1.code(),
        ),
        ("missing package", r#"[{ "extensions": [".vue"] }]"#, diagnostics::COMPILER_OPTION_0_REQUIRES_A_VALUE_OF_TYPE_1.code()),
        (
            "options is not an object",
            r#"[{ "package": "x", "extensions": [".vue"], "options": ["strict"] }]"#,
            diagnostics::COMPILER_OPTION_0_REQUIRES_A_VALUE_OF_TYPE_1.code(),
        ),
        (
            "include is not an array",
            r#"[{ "package": "x", "extensions": [".vue"], "include": "src" }]"#,
            diagnostics::COMPILER_OPTION_0_REQUIRES_A_VALUE_OF_TYPE_1.code(),
        ),
        (
            "include contains a non-string",
            r#"[{ "package": "x", "extensions": [".vue"], "include": [1] }]"#,
            diagnostics::COMPILER_OPTION_0_REQUIRES_A_VALUE_OF_TYPE_1.code(),
        ),
        (
            "include ends in recursion",
            r#"[{ "package": "x", "extensions": [".vue"], "include": ["src/**"] }]"#,
            diagnostics::FILE_SPECIFICATION_CANNOT_END_IN_A_RECURSIVE_DIRECTORY_WILDCARD_ASTERISK_ASTERISK_COLON_0.code(),
        ),
        (
            "incompatible output extensions",
            r#"[
				{ "package": "a", "extensions": [".vue"], "outputExtensions": {".vue": ".js"}, "include": ["src"] },
				{ "package": "b", "extensions": [".vue"] }
			]"#,
            diagnostics::CONTENT_MAPPER_0_IS_ALSO_REGISTERED_FOR_THE_EXTENSION_1_BUT_HAS_A_CONFLICTING_OUTPUT_EXTENSIONS_MAPPING_EACH_REGISTRATION_FOR_THIS_EXTENSION_MUST_PRODUCE_THE_SAME_OUTPUT_FILE_NAME.code(),
        ),
    ];

    for &(test_name, content_mappers, expected_code) in tests {
        let mut all_file_list = vec![("/app.ts", "export {}")];
        if test_name == "duplicate extension across mappers"
            || test_name == "incompatible output extensions"
        {
            all_file_list.push(("/node_modules/a/package.json", r#"{ "name": "a", "version": "1.0.0", "typescript": { "contentMapper": { "exec": ["a"] } } }"#));
            all_file_list.push(("/node_modules/b/package.json", r#"{ "name": "b", "version": "1.0.0", "typescript": { "contentMapper": { "exec": ["b"] } } }"#));
        }
        if test_name == "missing extensions" {
            all_file_list.push((
                "/node_modules/x/package.json",
                r#"{ "name": "x", "typescript": { "contentMapper": { "exec": ["x"] } } }"#,
            ));
        }
        let config = TestConfig {
            json_text: format!(r#"{{ "contentMappers": {content_mappers} }}"#).leak(),
            config_file_name: "tsconfig.json",
            base_path: "/",
            all_file_list: all_file_list.leak(),
            existing_options: Some(CompilerOptions {
                run_external_code: Tristate::True,
                ..Default::default()
            }),
        };
        for (api_name, get_parsed) in [
            ("json api", get_parsed_with_json_api as GetParsed),
            ("jsonSourceFile api", get_parsed_with_json_source_file_api),
        ] {
            let mut all_file_lists: Vec<(&str, &str)> = vec![("/tsconfig.json", config.json_text)];
            all_file_lists.extend_from_slice(config.all_file_list);
            let host = new_vfs_parse_config_host(
                &all_file_lists,
                config.base_path,
                true, /*useCaseSensitiveFileNames*/
            );
            let parsed = get_parsed(&config, host, config.base_path);
            let diagnostic = parsed.errors.iter().find(|d| d.code() == expected_code);
            let Some(diagnostic) = diagnostic else {
                panic!(
                    "{test_name} ({api_name}): expected diagnostic {expected_code}, got errors: {:?}",
                    parsed.errors
                );
            };
            match test_name {
                "built-in extension" => {
                    assert_eq!(parsed.content_mappers().len(), 0, "{test_name} ({api_name})");
                    assert_eq!(
                        parsed.content_mapper_extensions().len(),
                        0,
                        "{test_name} ({api_name})"
                    );
                }
                "duplicate extension across mappers" => {
                    assert_eq!(parsed.content_mappers().len(), 2, "{test_name} ({api_name})");
                    assert_eq!(
                        parsed.content_mappers()[0].definition.extensions,
                        [".vue"],
                        "{test_name} ({api_name})"
                    );
                    assert_eq!(
                        parsed.content_mappers()[1].definition.extensions.len(),
                        0,
                        "{test_name} ({api_name})"
                    );
                    assert_eq!(
                        parsed.content_mapper_extensions(),
                        [".vue"],
                        "{test_name} ({api_name})"
                    );
                }
                "missing extensions"
                | "extensions is not an array"
                | "extensions contains a non-string"
                | "package is not a string"
                | "missing package"
                | "options is not an object" => {
                    assert_eq!(parsed.content_mappers().len(), 0, "{test_name} ({api_name})");
                }
                _ => {}
            }

            // With the jsonSourceFile API the diagnostic is located at the offending tsconfig syntax.
            if api_name == "jsonSourceFile api" {
                assert!(
                    diagnostic.file().is_some(),
                    "{test_name}: expected diagnostic {expected_code} to have a source file"
                );
                assert!(
                    diagnostic.len().is_some_and(|length| length > 0),
                    "{test_name}: expected diagnostic {expected_code} to have a non-empty location"
                );
            }
        }
    }
}

// tsconfigparsing_test.go:1413
#[test]
fn test_content_mapper_extension_validation_uses_host_case_sensitivity() {
    let tests: &[(&str, bool, &str, i32)] = &[
        (
            "built-in extension on case-insensitive host",
            false,
            r#"[{ "package": "mapper", "extensions": [".TS"] }]"#,
            diagnostics::CONTENT_MAPPER_FILE_EXTENSION_0_CANNOT_BE_REGISTERED_BECAUSE_IT_ENDS_IN_A_BUILT_IN_EXTENSION.code(),
        ),
        (
            "duplicate extension on case-insensitive host",
            false,
            r#"[{ "package": "a", "extensions": [".vue"] }, { "package": "b", "extensions": [".VUE"] }]"#,
            diagnostics::CONTENT_MAPPER_FILE_EXTENSION_0_IS_REGISTERED_BY_MORE_THAN_ONE_CONTENT_MAPPER.code(),
        ),
        (
            "built-in extension on case-sensitive host",
            true,
            r#"[{ "package": "mapper", "extensions": [".TS"] }]"#,
            diagnostics::CONTENT_MAPPER_FILE_EXTENSION_0_CANNOT_BE_REGISTERED_BECAUSE_IT_ENDS_IN_A_BUILT_IN_EXTENSION.code(),
        ),
        (
            "mapper extension casing is distinct on case-sensitive host",
            true,
            r#"[{ "package": "a", "extensions": [".vue"] }, { "package": "b", "extensions": [".VUE"] }]"#,
            0,
        ),
    ];

    for &(test_name, use_case_sensitive_file_names, content_mappers, expected_code) in tests {
        let tsconfig: &'static str = format!(r#"{{ "contentMappers": {content_mappers} }}"#).leak();
        let files: &'static [(&'static str, &'static str)] = vec![
            ("/tsconfig.json", tsconfig),
            ("/app.ts", "export {};"),
            ("/node_modules/mapper/package.json", r#"{ "name": "mapper", "version": "1.0.0", "typescript": { "contentMapper": { "exec": ["mapper"] } } }"#),
            ("/node_modules/a/package.json", r#"{ "name": "a", "version": "1.0.0", "typescript": { "contentMapper": { "exec": ["a"] } } }"#),
            ("/node_modules/b/package.json", r#"{ "name": "b", "version": "1.0.0", "typescript": { "contentMapper": { "exec": ["b"] } } }"#),
        ]
        .leak();
        let host = new_vfs_parse_config_host(files, "/", use_case_sensitive_file_names);
        let config = TestConfig {
            json_text: tsconfig,
            config_file_name: "tsconfig.json",
            base_path: "/",
            all_file_list: files,
            existing_options: Some(CompilerOptions {
                run_external_code: Tristate::True,
                ..Default::default()
            }),
        };
        let parsed = get_parsed_with_json_source_file_api(&config, host, config.base_path);
        if expected_code == 0 {
            assert_eq!(
                parsed.errors.len(),
                0,
                "{test_name}: unexpected errors: {:?}",
                parsed.errors
            );
        } else {
            let found = parsed.errors.iter().any(|diagnostic| diagnostic.code() == expected_code);
            assert!(
                found,
                "{test_name}: expected diagnostic {expected_code}, got errors: {:?}",
                parsed.errors
            );
        }
    }
}

// tsconfigparsing_test.go: TestContentMapperCompoundExtensionValidation
#[test]
fn test_content_mapper_compound_extension_validation() {
    for use_case_sensitive_file_names in [false, true] {
        let mut extensions = vec![".y.z".to_string(), ".component.tsx.vue".to_string()];
        for extension in tspath::ALL_SUPPORTED_EXTENSIONS_WITH_JSON.iter().copied().flatten() {
            extensions.push(format!(".component{extension}"));
            extensions.push(format!(".component{}", extension.to_uppercase()));
        }
        for extension in extensions {
            let name = format!("{extension}/caseSensitive={use_case_sensitive_file_names}");
            let tsconfig: &'static str = format!(
                r#"{{ "contentMappers": [{{ "package": "mapper", "extensions": [{extension:?}] }}] }}"#
            )
            .leak();
            let files: &'static [(&'static str, &'static str)] = vec![
                ("/tsconfig.json", tsconfig),
                ("/app.ts", "export {};"),
                (
                    "/node_modules/mapper/package.json",
                    r#"{
						"name": "mapper",
						"typescript": { "contentMapper": { "exec": ["mapper"] } }
					}"#,
                ),
            ]
            .leak();
            let host = new_vfs_parse_config_host(files, "/", use_case_sensitive_file_names);
            let config = TestConfig {
                json_text: tsconfig,
                config_file_name: "tsconfig.json",
                base_path: "/",
                all_file_list: files,
                existing_options: Some(CompilerOptions {
                    run_external_code: Tristate::True,
                    ..Default::default()
                }),
            };
            let parsed = get_parsed_with_json_source_file_api(&config, host, config.base_path);
            if extension == ".y.z" || extension == ".component.tsx.vue" {
                assert_eq!(parsed.errors.len(), 0, "{name}: {:?}", parsed.errors);
                assert_eq!(parsed.content_mapper_extensions(), [extension.as_str()], "{name}");
            } else {
                assert_eq!(parsed.errors.len(), 1, "{name}: {:?}", parsed.errors);
                assert_eq!(
                    parsed.errors[0].code(),
                    diagnostics::CONTENT_MAPPER_FILE_EXTENSION_0_CANNOT_BE_REGISTERED_BECAUSE_IT_ENDS_IN_A_BUILT_IN_EXTENSION.code(),
                    "{name}"
                );
                assert_eq!(parsed.content_mapper_extensions().len(), 0, "{name}");
            }
        }
    }
}

#[test]
fn test_parse_type_acquisition() {
    let cases: &[(&str, &str, &str)] = &[
        (
            "Convert correctly format tsconfig.json to typeAcquisition ",
            r#"{
	"typeAcquisition": {
		"enable": true,
		"include": ["0.d.ts", "1.d.ts"],
		"exclude": ["0.js", "1.js"],
	},
}"#,
            "tsconfig.json",
        ),
        (
            "Convert incorrect format tsconfig.json to typeAcquisition ",
            r#"{
	"typeAcquisition": {
		"enableAutoDiscovy": true,
	}
}"#,
            "tsconfig.json",
        ),
        ("Convert default tsconfig.json to typeAcquisition ", "{}", "tsconfig.json"),
        (
            "Convert tsconfig.json with only enable property to typeAcquisition ",
            r#"{
	"typeAcquisition": {
		"enable": true,
	},
}"#,
            "tsconfig.json",
        ),
        // jsconfig.json
        (
            "Convert jsconfig.json to typeAcquisition ",
            r#"{
	"typeAcquisition": {
		"enable": false,
		"include": ["0.d.ts"],
		"exclude": ["0.js"],
	},
}"#,
            "jsconfig.json",
        ),
        ("Convert default jsconfig.json to typeAcquisition ", "{}", "jsconfig.json"),
        (
            "Convert incorrect format jsconfig.json to typeAcquisition ",
            r#"{
	"typeAcquisition": {
		"enableAutoDiscovy": true,
	},
}"#,
            "jsconfig.json",
        ),
        (
            "Convert jsconfig.json with only enable property to typeAcquisition ",
            r#"{
	"typeAcquisition": {
		"enable": false,
	},
}"#,
            "jsconfig.json",
        ),
    ];
    let mut failures = Vec::new();
    for (title, config, config_name) in cases {
        let input = vec![TestConfig {
            json_text: config,
            config_file_name: config_name,
            base_path: "/apath",
            all_file_list: &[("/apath/a.ts", ""), ("/apath/b.ts", "")],
            ..Default::default()
        }];
        baseline_parse_config_with(
            &mut failures,
            &format!("{title} with json api.js"),
            true,
            &input,
            get_parsed_with_json_api,
        );
        baseline_parse_config_with(
            &mut failures,
            &format!("{title} with jsonSourceFile api.js"),
            true,
            &input,
            get_parsed_with_json_source_file_api,
        );
    }
    assert!(failures.is_empty(), "baseline mismatches: {failures:#?}");
}

fn parse_src_compiler() -> ParsedCommandLine {
    let compiler_dir = tspath::normalize_slashes(
        &repo_root().join("ts-ref/tsc/testdata/fixtures/compiler").to_string_lossy(),
    );
    let tsconfig_file_name = tspath::combine_paths(&compiler_dir, &["tsconfig.json"]);
    let fs = tsrs_vfs::osvfs::fs();
    let host: &'static VfsParseConfigHost = P::new(VfsParseConfigHost {
        vfs: fs,
        current_directory: compiler_dir.clone(),
        pnp_api: None,
    })
    .get();
    let json_text = fs.read_file(&tsconfig_file_name).unwrap();
    let config_file = new_tsconfig_source_file_from_file_path(
        &tsconfig_file_name,
        tspath::to_path(&tsconfig_file_name, &compiler_dir, fs.use_case_sensitive_file_names()),
        &json_text,
    );
    let parsed = parse_json_source_file_config_file_content(
        config_file,
        host,
        host.get_current_directory(),
        None,
        None,
        &tsconfig_file_name,
        &[],
        None,
    );
    assert_eq!(parsed.errors.len(), 0, "Expected no errors in parsed command line");
    parsed
}

#[test]
fn test_parse_src_compiler() {
    let parsed = parse_src_compiler();
    let opts = parsed.compiler_options().unwrap();
    assert_eq!(opts.types, Some(Vec::new()));
    assert_eq!(opts.module, ModuleKind::NODE_NEXT);
    assert_eq!(opts.module_resolution, ModuleResolutionKind::NODE_NEXT);
    assert_eq!(opts.target, ScriptTarget::ES2020);
    assert_eq!(parsed.file_names().len(), 79);
    for file in ["checker.ts", "diagnosticInformationMap.generated.ts", "node.d.ts", "program.ts"] {
        assert!(parsed.file_names().contains(&tspath::combine_paths(
            &tspath::get_directory_path(&opts.config_file_path),
            &[file]
        )));
    }
}

// memoCache is a minimal memoizing ExtendedConfigCache used by tests to simulate
// cache hits across multiple parses of configs that extend a common base.
#[derive(Default)]
struct MemoCache {
    m: std::sync::Mutex<rustc_hash::FxHashMap<Path, P<ExtendedConfigCacheEntry>>>,
}

impl ExtendedConfigCache for MemoCache {
    fn get_extended_config(
        &self,
        file_name: &str,
        path: &Path,
        resolution_stack: &[Path],
        host: &dyn ParseConfigHost,
    ) -> P<ExtendedConfigCacheEntry> {
        if let Some(e) = self.m.lock().unwrap().get(path) {
            return *e;
        }
        let e = parse_extended_config(file_name, path.clone(), resolution_stack, host, Some(self));
        self.m.lock().unwrap().insert(path.clone(), e);
        e
    }
}

fn parse_config_with_cache(
    host: &VfsParseConfigHost,
    config_file_name: &str,
    cache: &MemoCache,
) -> ParsedCommandLine {
    let cfg_path = tspath::to_path(
        config_file_name,
        host.get_current_directory(),
        host.fs().use_case_sensitive_file_names(),
    );
    let json_text = host
        .fs()
        .read_file(config_file_name)
        .unwrap_or_else(|| panic!("missing {config_file_name} in test fs"));
    let ts_config_source_file = TsConfigSourceFile::new(tsrs_parser::parse_source_file(
        SourceFileParseOptions {
            file_name: config_file_name.to_string(),
            path: cfg_path,
            ..Default::default()
        },
        &json_text,
        ScriptKind::JSON,
    ));
    parse_json_source_file_config_file_content(
        ts_config_source_file,
        host,
        host.get_current_directory(),
        None,
        None,
        config_file_name,
        &[],
        Some(cache),
    )
}

// TestExtendedConfigErrorsAppearOnCacheHit verifies that diagnostics produced while parsing an
// extended config are still reported when the extended config comes from the cache.
#[test]
fn test_extended_config_errors_appear_on_cache_hit() {
    // single config parsed twice
    let files: &[(&str, &str)] = &[
        (
            "/tsconfig.json",
            r#"{
  "extends": "./base.json"
}"#,
        ),
        // 'excludes' instead of 'exclude' triggers diagnostic
        (
            "/base.json",
            r#"{
  "excludes": ["**/*.ts"]
}"#,
        ),
        ("/app.ts", "export {}"),
    ];
    let host = new_vfs_parse_config_host(files, "/", true /*useCaseSensitiveFileNames*/);
    let cache = MemoCache::default();
    let first = parse_config_with_cache(host, "/tsconfig.json", &cache);
    assert!(!first.errors.is_empty(), "expected diagnostics on first parse, got 0");
    let second = parse_config_with_cache(host, "/tsconfig.json", &cache);
    assert!(!second.errors.is_empty(), "expected diagnostics on second parse (cache hit), got 0");

    // two configs share same base
    let files: &[(&str, &str)] = &[
        (
            "/base.json",
            r#"{
  "excludes": ["**/*.ts"]
}"#,
        ),
        (
            "/projA/tsconfig.json",
            r#"{
  "extends": "../base.json"
}"#,
        ),
        (
            "/projB/tsconfig.json",
            r#"{
  "extends": "../base.json"
}"#,
        ),
        ("/projA/app.ts", "export {}"),
        ("/projB/app.ts", "export {}"),
    ];
    let host = new_vfs_parse_config_host(files, "/", true /*useCaseSensitiveFileNames*/);
    let cache = MemoCache::default();
    let first = parse_config_with_cache(host, "/projA/tsconfig.json", &cache);
    assert!(!first.errors.is_empty(), "expected diagnostics for projA parse, got 0");
    let second = parse_config_with_cache(host, "/projB/tsconfig.json", &cache);
    assert!(
        !second.errors.is_empty(),
        "expected diagnostics for projB parse (cache hit on base), got 0"
    );
}

#[test]
fn test_circular_extended_config_does_not_include_itself() {
    let files: &[(&str, &str)] = &[
        ("/home/projects/p1/tsconfig.json", r#"{ "extends": "../shared/base.json" }"#),
        ("/home/projects/p2/tsconfig.json", r#"{ "extends": "../shared/base.json" }"#),
        ("/home/projects/shared/base.json", r#"{ "extends": "../p2/tsconfig.json" }"#),
        ("/home/projects/p1/a.ts", "export const a = 1;"),
        ("/home/projects/p2/b.ts", "export const b = 1;"),
    ];
    let host = new_vfs_parse_config_host(files, "/home/projects", true);
    let cache = MemoCache::default();
    let first = parse_config_with_cache(host, "/home/projects/p1/tsconfig.json", &cache);
    assert_eq!(first.errors.iter().map(|e| e.code()).collect::<Vec<_>>(), vec![18000]);
    let second = parse_config_with_cache(host, "/home/projects/p2/tsconfig.json", &cache);
    assert_eq!(second.errors.iter().map(|e| e.code()).collect::<Vec<_>>(), vec![18000]);
    assert_eq!(second.extended_source_files(), vec!["/home/projects/shared/base.json".to_string()]);
}

#[test]
fn test_extended_config_config_dir_paths_are_not_cached() {
    let files: &[(&str, &str)] = &[
        (
            "/tsconfig.base.json",
            r#"{
  "compilerOptions": {
    "paths": {
      "@pkg/*": ["${configDir}/src/*"]
    }
  }
}"#,
        ),
        (
            "/packages/a/tsconfig.json",
            r#"{
  "extends": "../../tsconfig.base.json"
}"#,
        ),
        (
            "/packages/b/tsconfig.json",
            r#"{
  "extends": "../../tsconfig.base.json"
}"#,
        ),
        ("/packages/a/index.ts", "export {}"),
        ("/packages/b/index.ts", "export {}"),
    ];

    let host = new_vfs_parse_config_host(files, "/", true /*useCaseSensitiveFileNames*/);
    let cache = MemoCache::default();

    let parse_config = |config_file_name: &str| -> ParsedCommandLine {
        let (parsed, errors) = get_parsed_command_line_of_config_file(
            config_file_name,
            None,
            None,
            host,
            Some(&cache),
        );
        assert!(errors.is_empty(), "unexpected errors parsing {config_file_name}: {errors:?}");
        parsed.unwrap()
    };

    parse_config("/packages/a/tsconfig.json");
    let parsed = parse_config("/packages/b/tsconfig.json");
    let paths = parsed.compiler_options().unwrap().paths.clone().unwrap();
    assert_eq!(
        paths.get("@pkg/*").cloned().flatten().unwrap_or_default(),
        vec!["/packages/b/src/*".to_string()]
    );
}

// tsconfigparsing_test.go:2146 TestParseJsonConfigFileContentSingleThreadedReadsDirectoriesSerially. Go uses 16
// directories; tsrs reads the first 64 listings of a glob on the calling thread anyway (vfsmatch.rs
// `INLINE_PREFETCH_LISTINGS`), so this uses 80 to reach the part that would otherwise run on the thread pool.
#[test]
fn test_parse_json_config_file_content_single_threaded_reads_directories_serially() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI32, Ordering};

    const DIRECTORIES: usize = 80;
    let files: Vec<(String, String)> =
        (0..DIRECTORIES).map(|i| (format!("/project/dir{i}/index.ts"), String::new())).collect();
    let base: &'static dyn FS =
        P::new(tsrs_vfs::vfstest::from_map(files, true /*useCaseSensitiveFileNames*/)).get();
    let in_flight = Arc::new(AtomicI32::new(0));
    let max_in_flight = Arc::new(AtomicI32::new(0));
    let fs = {
        let in_flight = Arc::clone(&in_flight);
        let max_in_flight = Arc::clone(&max_in_flight);
        tsrs_vfs::wrapvfs::wrap(
            base,
            tsrs_vfs::wrapvfs::Replacements {
                get_accessible_entries: Some(Box::new(move |path: &str| {
                    let n = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                    max_in_flight.fetch_max(n, Ordering::SeqCst);
                    // Give concurrent readers time to overlap.
                    std::thread::sleep(std::time::Duration::from_millis(1));
                    let entries = base.get_accessible_entries(path);
                    in_flight.fetch_sub(1, Ordering::SeqCst);
                    entries
                })),
                ..Default::default()
            },
        )
    };
    let host = VfsParseConfigHost {
        vfs: P::new(fs).get(),
        current_directory: "/project".to_string(),
        pnp_api: None,
    };

    let parsed = parse_json_config_file_content(
        CompilerOptionsValue::Object(OrderedMap::default()),
        &host,
        "/project",
        Some(&CompilerOptions { single_threaded: Tristate::True, ..Default::default() }),
        "/project/tsconfig.json",
        /*resolutionStack*/ &[],
        /*extendedConfigCache*/ None,
    );

    assert_eq!(parsed.file_names().len(), DIRECTORIES);
    assert_eq!(max_in_flight.load(Ordering::SeqCst), 1);
}

#[test]
fn test_extended_config_paths_are_shared_when_not_substituted() {
    use std::sync::Arc;

    let files: &[(&str, &str)] = &[
        (
            "/tsconfig.base.json",
            r#"{
  "compilerOptions": {
    "paths": {
      "@pkg/*": ["./src/*"]
    }
  }
}"#,
        ),
        (
            "/packages/a/tsconfig.json",
            r#"{
  "extends": "../../tsconfig.base.json"
}"#,
        ),
        (
            "/packages/b/tsconfig.json",
            r#"{
  "extends": "../../tsconfig.base.json"
}"#,
        ),
        ("/packages/a/index.ts", "export {}"),
        ("/packages/b/index.ts", "export {}"),
    ];

    let host = new_vfs_parse_config_host(files, "/", true /*useCaseSensitiveFileNames*/);
    let cache = MemoCache::default();
    let parse_config = |config_file_name: &str| -> ParsedCommandLine {
        let (parsed, errors) = get_parsed_command_line_of_config_file(
            config_file_name,
            None,
            None,
            host,
            Some(&cache),
        );
        assert!(errors.is_empty(), "unexpected errors parsing {config_file_name}: {errors:?}");
        parsed.unwrap()
    };

    let parsed_a = parse_config("/packages/a/tsconfig.json");
    let parsed_b = parse_config("/packages/b/tsconfig.json");
    let options_a = parsed_a.compiler_options().unwrap();
    let options_b = parsed_b.compiler_options().unwrap();
    let paths_a = options_a.paths.as_ref().unwrap();
    let paths_b = options_b.paths.as_ref().unwrap();
    assert!(
        Arc::ptr_eq(paths_a, paths_b),
        "inherited paths map should be shared between projects when no substitution is required"
    );
}

#[test]
fn test_custom_conditions_null_override() {
    let files: &[(&str, &str)] = &[
        (
            "/project/tsconfig.json",
            r#"{
  "compilerOptions": {
    "customConditions": ["condition1", "condition2"]
  }
}"#,
        ),
        ("/project/index.ts", r#"console.log("Hello, World!");"#),
    ];

    let host = new_vfs_parse_config_host(files, "/project", true);

    // Parse command line with --customConditions null
    let cmd_line = parse_command_line(
        &["--project", "/project", "--customConditions", "null"]
            .iter()
            .map(std::string::ToString::to_string)
            .collect::<Vec<_>>(),
        host,
    );

    // Check that the raw options contain null for customConditions
    let raw_map = cmd_line.raw.as_object().expect("Raw options should be an OrderedMap");
    let custom_conditions_raw = raw_map.get("customConditions");
    assert!(custom_conditions_raw.is_some(), "customConditions should exist in raw options");
    assert!(
        custom_conditions_raw.unwrap().is_null(),
        "customConditions should be nil in raw options"
    );

    // Now parse the config file with the command line options
    // Wrap command line options in "compilerOptions" key to match tsconfig.json structure
    let wrapped_raw = object(vec![("compilerOptions", cmd_line.raw.clone())]);
    let (parsed_config, errors) = get_parsed_command_line_of_config_file(
        "/project/tsconfig.json",
        cmd_line.compiler_options().as_deref(),
        Some(&wrapped_raw),
        host,
        None,
    );

    assert!(errors.is_empty(), "Should not have errors: {errors:?}");

    // Check that customConditions is nil (overridden by command line)
    let custom_conditions =
        parsed_config.unwrap().compiler_options().unwrap().custom_conditions.clone();
    assert!(
        custom_conditions.is_none(),
        "customConditions should be nil after override, got: {custom_conditions:?}"
    );
}

// Real-world smoke test: TSRS_TSOPTIONS_SMOKE_DIR=<project dir> cargo test -p tsrs_tsoptions -- --ignored smoke
// Writes the root file names (one per line) to TSRS_TSOPTIONS_SMOKE_OUT when set.
#[test]
#[ignore = "Requires an explicitly configured smoke-test project directory."]
fn smoke_parse_project_from_env() {
    let Ok(dir) = std::env::var("TSRS_TSOPTIONS_SMOKE_DIR") else {
        return;
    };
    let dir = tspath::normalize_slashes(&dir);
    let fs = tsrs_vfs::osvfs::fs();
    let host: &'static VfsParseConfigHost =
        P::new(VfsParseConfigHost { vfs: fs, current_directory: dir.clone(), pnp_api: None }).get();
    let start = std::time::Instant::now();
    let (parsed, errors) = get_parsed_command_line_of_config_file(
        &tspath::combine_paths(&dir, &["tsconfig.json"]),
        None,
        None,
        host,
        None,
    );
    assert!(errors.is_empty(), "{errors:?}");
    let parsed = parsed.unwrap();
    eprintln!("parsed in {:?}", start.elapsed());
    for e in parsed.get_config_file_parsing_diagnostics() {
        eprintln!("error TS{}: {}", e.code(), e.localize());
    }
    eprintln!(
        "files: {} extended: {:?}",
        parsed.file_names().len(),
        parsed.extended_source_files()
    );
    if let Ok(out) = std::env::var("TSRS_TSOPTIONS_SMOKE_OUT") {
        std::fs::write(out, parsed.file_names().join("\n") + "\n").unwrap();
    }
}

// Not in Go. The hosts are borrowed for the parse (issue #646): a host on the test's stack serves a config whose
// `extends` resolves through node_modules, which builds a module resolver on a borrow of that host.
#[test]
fn test_parse_config_borrows_host() {
    let files: &[(&str, &str)] = &[
        ("/tsconfig.json", r#"{ "extends": "@scope/base/tsconfig.json", "files": ["app.ts"] }"#),
        ("/node_modules/@scope/base/package.json", r#"{ "name": "@scope/base" }"#),
        ("/node_modules/@scope/base/tsconfig.json", r#"{ "compilerOptions": { "strict": true } }"#),
        ("/app.ts", "export {}"),
    ];
    let host = VfsParseConfigHost {
        vfs: P::new(tsrs_vfs::vfstest::from_map(
            files.iter().map(|(k, v)| (*k, v.to_string())),
            true, /*useCaseSensitiveFileNames*/
        ))
        .get(),
        current_directory: "/".to_string(),
        pnp_api: None,
    };
    let cache = MemoCache::default();
    let parsed = parse_config_with_cache(&host, "/tsconfig.json", &cache);
    let codes: Vec<_> = parsed.errors.iter().map(|d| d.code()).collect();
    assert!(codes.is_empty(), "unexpected diagnostics: {codes:?}");
    assert!(parsed.compiler_options().unwrap().strict.is_true());
}

// Probes the resolver with the same host the parse path uses, so a failure names which of the two
// resolutions the config's `extends` goes through.
struct ResolveProbe<'a> {
    host: &'a VfsParseConfigHost,
}

impl tsrs_module::ResolutionHost for ResolveProbe<'_> {
    fn fs(&self) -> &dyn tsrs_vfs::FS {
        tsrs_tsoptions::tsconfigparsing::ParseConfigHost::fs(self.host)
    }

    fn get_current_directory(&self) -> &str {
        tsrs_tsoptions::tsconfigparsing::ParseConfigHost::get_current_directory(self.host)
    }

    fn pnp_api(&self) -> Option<&tsrs_pnp::pnpapi::PnpApi> {
        self.host.pnp_api.as_deref()
    }
}
// A config that extends a package: the package is only reachable through the manifest Yarn wrote in
// place of a node_modules tree, so the inherited options prove the parse host resolved through it.
#[test]
fn extends_a_package_through_the_manifest() {
    let host = new_vfs_parse_config_host(
        &[
            (
                "/.pnp.cjs",
                "const RAW_RUNTIME_STATE = '{\"dependencyTreeRoots\": [{\"name\": \"project\", \"reference\": \"workspace:.\"}], \"enableTopLevelFallback\": false, \"fallbackPool\": [], \"fallbackExclusionList\": [], \"packageRegistryData\": [[\"\", [[\"\", {\"packageLocation\": \"./\", \"packageDependencies\": [[\"config-package\", \"npm:1.0.0\"]], \"linkType\": \"SOFT\"}]]], [\"config-package\", [[\"npm:1.0.0\", {\"packageLocation\": \"./configs/config-package/\", \"packageDependencies\": [], \"linkType\": \"HARD\"}]]]]}';",
            ),
            (
                "/tsconfig.json",
                "{\"files\": [\"/src/index.ts\"], \"extends\": \"config-package/tsconfig.json\", \"compilerOptions\": {\"strict\": true}}",
            ),
            ("/src/index.ts", "export {};"),
            ("/configs/config-package/package.json", "{\"name\": \"config-package\"}"),
            (
                "/configs/config-package/tsconfig.json",
                "{\"compilerOptions\": {\"target\": \"es5\"}}",
            ),
        ],
        "/",
        true, /*useCaseSensitiveFileNames*/
    );

    let api = host.pnp_api.as_ref().expect("the manifest was not found for the parse host");
    assert_eq!(
        api.resolve_to_unqualified("config-package", "/").unwrap(),
        "/configs/config-package",
        "the manifest did not declare the package the config extends"
    );
    let probe = ResolveProbe { host };
    let resolved =
        tsrs_module::resolve_config("config-package/tsconfig.json", "/tsconfig.json", &probe);
    assert_eq!(
        resolved.resolved_file_name, "/configs/config-package/tsconfig.json",
        "the resolver did not resolve the package config through the manifest"
    );

    let cache = MemoCache::default();
    let parsed = parse_config_with_cache(host, "/tsconfig.json", &cache);
    let messages: Vec<String> = parsed
        .errors
        .iter()
        .map(|diagnostic| {
            format!(
                "{}: {:?} in {}",
                diagnostic.code(),
                diagnostic.message(),
                diagnostic.file().map_or_default(|file| file.file_name().to_string())
            )
        })
        .collect();
    assert!(messages.is_empty(), "{messages:?}");
    let options = parsed.compiler_options().unwrap();
    assert_eq!(options.target, ScriptTarget::ES5);
    assert!(options.strict.is_true());
}

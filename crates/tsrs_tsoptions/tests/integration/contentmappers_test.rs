// tsoptions/contentmappers_test.go

use std::sync::Mutex;

use tsrs_core::collections::OrderedMap;
use tsrs_core::tspath::ComparePathsOptions;
use tsrs_core::tspath::ExtensionRewrite;
use tsrs_core::{CompilerOptions, JsxEmit, P, ScriptTarget, Tristate};
use tsrs_diagnostics as diagnostics;

use tsrs_tsoptions::contentmappers::{
    Definition, Manifest, Mapper, resolve_content_mapper_manifest,
};
use tsrs_tsoptions::parsedcommandline::{ParsedCommandLine, new_parsed_command_line};
use tsrs_tsoptions::parsedoptions::ParsedOptions;
use tsrs_tsoptions::tsoptionstest::{VfsParseConfigHost, new_vfs_parse_config_host};
use tsrs_tsoptions::{ParseConfigHost, get_parsed_command_line_of_config_file};
use tsrs_vfs::FS;

fn mapper(package: &str, extensions: &[&str]) -> Mapper {
    Mapper {
        definition: Definition {
            package: package.to_string(),
            extensions: extensions.iter().map(std::string::ToString::to_string).collect(),
            ..Default::default()
        },
        ..Default::default()
    }
}

// contentmappers_test.go:20 (Go compares the *Mapper pointers; here the elements of the command line's list.)
#[test]
fn test_get_content_mapper_for_file_name_uses_longest_extension() {
    let command_line = ParsedCommandLine {
        parsed_config: ParsedOptions {
            content_mappers: vec![mapper("z", &[".z"]), mapper("yz", &[".y.z"])].into(),
            ..Default::default()
        },
        ..ParsedCommandLine::empty()
    };
    let z_mapper = &command_line.content_mappers()[0];
    let yz_mapper = &command_line.content_mappers()[1];

    assert!(std::ptr::eq(
        command_line.get_content_mapper_for_file_name("/src/Component.y.z").unwrap(),
        yz_mapper
    ));
    assert!(std::ptr::eq(
        command_line.get_content_mapper_for_file_name("/src/Component.z").unwrap(),
        z_mapper
    ));
}

// contentmappers_test.go:30
#[test]
fn test_get_content_mapper_for_file_name_uses_host_case_sensitivity() {
    let insensitive = ParsedCommandLine {
        parsed_config: ParsedOptions {
            content_mappers: vec![mapper("", &[".vue"])].into(),
            ..Default::default()
        },
        compare_paths_options: ComparePathsOptions {
            use_case_sensitive_file_names: false,
            ..Default::default()
        },
        ..ParsedCommandLine::empty()
    };
    let sensitive = ParsedCommandLine {
        parsed_config: ParsedOptions {
            content_mappers: vec![mapper("", &[".vue"])].into(),
            ..Default::default()
        },
        compare_paths_options: ComparePathsOptions {
            use_case_sensitive_file_names: true,
            ..Default::default()
        },
        ..ParsedCommandLine::empty()
    };

    assert!(std::ptr::eq(
        insensitive.get_content_mapper_for_file_name("/src/Component.VUE").unwrap(),
        &raw const insensitive.content_mappers()[0]
    ));
    assert!(sensitive.get_content_mapper_for_file_name("/src/Component.VUE").is_none());
}

// contentmappers_test.go:46
#[test]
fn test_get_output_file_names_excludes_mapper_owned_outputs() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let mut command_line = new_parsed_command_line(
        P::new_owned(
            db,
            CompilerOptions {
                out_dir: "/dist".to_string(),
                declaration: Tristate::True,
                declaration_map: Tristate::True,
                source_map: Tristate::True,
                ..Default::default()
            },
        ),
        vec!["/src/Component.vue".to_string()],
        Vec::new(),
        ComparePathsOptions {
            current_directory: "/".to_string(),
            use_case_sensitive_file_names: true,
        },
    );
    command_line.parsed_config.content_mappers = vec![mapper("", &[".vue"])].into();

    assert_eq!(command_line.get_output_file_names(), vec!["/dist/Component.d.vue.ts".to_string()]);
}

#[test]
fn test_content_mapper_extension_rewrites_preserve_longest_extension() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let mut command_line = new_parsed_command_line(
        P::new_owned(
            db,
            CompilerOptions {
                out_dir: "/dist".into(),
                declaration: Tristate::True,
                ..Default::default()
            },
        ),
        vec![
            "/src/Widget.y.z".into(),
            "/src/Widget.identity.y.z".into(),
            "/src/Widget.unmapped.y.z".into(),
        ],
        Vec::new(),
        ComparePathsOptions { current_directory: "/".into(), use_case_sensitive_file_names: true },
    );
    let mut mapper = mapper("", &[".z", ".y.z", ".identity.y.z", ".unmapped.y.z"]);
    mapper.definition.output_extensions = [
        (".z".into(), ".js".into()),
        (".y.z".into(), ".mjs".into()),
        (".identity.y.z".into(), ".identity.y.z".into()),
    ]
    .into_iter()
    .collect();
    command_line.parsed_config.content_mappers = vec![mapper].into();
    let rewrites = command_line.content_mapper_extension_rewrites();
    assert_eq!(rewrites.len(), 4);
    assert!(rewrites.windows(2).all(|pair| pair[0].source.len() >= pair[1].source.len()));
    for file in ["./Widget.identity.y.z", "./Widget.unmapped.y.z"] {
        assert_eq!(
            tsrs_core::tspath::rewrite_extension(file, rewrites, true),
            (file.into(), false)
        );
    }
    assert_eq!(
        command_line.get_output_file_names(),
        vec![
            "/dist/Widget.d.mts",
            "/dist/Widget.d.identity.y.z.ts",
            "/dist/Widget.d.unmapped.y.z.ts",
        ]
    );
    assert_eq!(
        tsrs_core::tspath::rewrite_extension("./Widget.y.z", rewrites, true),
        ("./Widget.mjs".into(), true),
    );
    assert!(std::ptr::eq(
        rewrites.as_ptr(),
        command_line.content_mapper_extension_rewrites().as_ptr(),
    ));
}

#[test]
fn test_content_mapper_output_paths_case_insensitive() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let mut command_line = new_parsed_command_line(
        P::new_owned(db, CompilerOptions { out_dir: "/dist".into(), ..Default::default() }),
        vec!["/src/Widget.Y.Z".into()],
        Vec::new(),
        ComparePathsOptions { current_directory: "/".into(), use_case_sensitive_file_names: false },
    );
    let mut mapper = mapper("", &[".y.z"]);
    mapper.definition.output_extensions.insert(".y.z".into(), ".mjs".into());
    command_line.parsed_config.content_mappers = vec![mapper].into();
    assert_eq!(
        command_line.content_mapper_extension_rewrites(),
        &[ExtensionRewrite { source: ".y.z".into(), target: ".mjs".into(), runtime: true }]
    );
    let options = command_line.compiler_options().unwrap();
    assert_eq!(
        tsrs_tsoptions::outputpaths::get_external_output_file_name(
            "/src/Widget.Y.Z",
            &options,
            &command_line
        ),
        "/dist/Widget.mjs"
    );
    assert_eq!(
        tsrs_tsoptions::outputpaths::get_output_declaration_file_name_worker(
            "/src/Widget.Y.Z",
            &options,
            &command_line
        ),
        "/dist/Widget.d.mts"
    );
}

#[test]
fn test_transform_identity_includes_output_extensions() {
    let mut mapper = mapper("vue", &[".vue"]);
    mapper.manifest.name = "vue".into();
    let original = mapper.transform_identity(None);
    mapper.definition.output_extensions.insert(".vue".into(), ".js".into());
    assert_ne!(mapper.transform_identity(None), original);
    let mapped = mapper.transform_identity(None);
    mapper.manifest.default_output_extensions.insert(".vue".into(), ".cjs".into());
    assert_eq!(mapper.transform_identity(None), mapped);
}

// buildinfo_contentmapper_test.go:72 (execute/incremental; Mapper::transform_identity is in this crate)
#[test]
fn test_content_mapper_include_affects_identity() {
    let mut mapper = mapper("", &[".toml"]);
    mapper.manifest.name = "mapper".into();
    mapper.manifest.version = "1.0.0".into();
    mapper.definition.output_extensions.insert(".toml".into(), ".js".into());
    let options = CompilerOptions::default();
    let unfiltered = mapper.transform_identity(Some(&options));
    mapper.definition.include = Some(Vec::new());
    let empty = mapper.transform_identity(Some(&options));
    assert_ne!(empty, unfiltered);
    mapper.definition.include = Some(vec!["**/*.toml".into()]);
    let all = mapper.transform_identity(Some(&options));
    assert_ne!(all, unfiltered);
    assert_ne!(all, empty);
    mapper.definition.include = Some(vec!["src/**/*.toml".into()]);
    assert_ne!(mapper.transform_identity(Some(&options)), all);
    mapper.definition.include = Some(vec!["**/*.toml".into()]);
    assert_eq!(mapper.transform_identity(Some(&options)), all);
    mapper.definition.include = None;
    assert_eq!(mapper.transform_identity(Some(&options)), unfiltered);
}

#[test]
fn test_empty_output_extension_map_differs_from_missing_in_mapper_equality() {
    let missing = Mapper::default();
    let mut explicit_empty = missing.clone();
    explicit_empty.definition.output_extensions_present = true;
    assert_ne!(missing, explicit_empty);
    let mut manifest_empty = missing.clone();
    manifest_empty.manifest.default_output_extensions_present = true;
    assert_ne!(missing, manifest_empty);
}

// contentmappers_test.go:121
struct ContentMapperTestParseConfigHost<'a> {
    inner: &'a VfsParseConfigHost,
    allowed: bool,
    package_directory: Mutex<String>,
}

impl ParseConfigHost for ContentMapperTestParseConfigHost<'_> {
    fn fs(&self) -> &dyn FS {
        self.inner.fs()
    }

    fn get_current_directory(&self) -> &str {
        self.inner.get_current_directory()
    }

    // contentmappers_test.go:127
    fn is_content_mapper_package_allowed(&self, package_directory: &str) -> bool {
        *self.package_directory.lock().unwrap() = package_directory.to_string();
        self.allowed
    }
}

// contentmappers_test.go:132
#[test]
fn test_parse_config_host_content_mapper_authorization() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    for allowed in [false, true] {
        let name = if allowed { "allowed" } else { "denied" };
        let host = ContentMapperTestParseConfigHost {
            inner: &new_vfs_parse_config_host(
                &[
                    (
                        "/project/tsconfig.json",
                        r#"{
					"compilerOptions": { "noLib": true },
					"contentMappers": [{ "package": "mapper", "extensions": [".vue"] }]
				}"#,
                    ),
                    ("/project/index.ts", ""),
                    (
                        "/project/node_modules/mapper/package.json",
                        r#"{
					"name": "mapper",
					"typescript": { "contentMapper": { "exec": ["run"] } }
				}"#,
                    ),
                ],
                "/",
                true, /*useCaseSensitiveFileNames*/
            ),
            allowed,
            package_directory: Mutex::new(String::new()),
        };
        let (command_line, errors) = get_parsed_command_line_of_config_file(
            db,
            "/project/tsconfig.json",
            Some(&CompilerOptions { run_external_code: Tristate::True, ..Default::default() }),
            None,
            &host,
            None,
        );
        assert_eq!(errors.len(), 0, "{name}");
        assert_eq!(
            *host.package_directory.lock().unwrap(),
            "/project/node_modules/mapper",
            "{name}"
        );
        let command_line = command_line.unwrap();
        if allowed {
            assert_eq!(command_line.content_mappers().len(), 1);
            assert_eq!(command_line.content_mapper_extensions(), [".vue"]);
            assert_eq!(command_line.get_config_file_parsing_diagnostics().len(), 0);
        } else {
            assert_eq!(command_line.content_mappers().len(), 0);
            assert_eq!(command_line.content_mapper_extensions().len(), 0);
            let diagnostics_found = command_line.get_config_file_parsing_diagnostics();
            assert_eq!(diagnostics_found.len(), 1);
            assert_eq!(
                diagnostics_found[0].code(),
                diagnostics::THE_CONTENT_MAPPER_PACKAGE_0_IS_OUTSIDE_THE_OPEN_WORKSPACE_AND_WILL_NOT_BE_LOADED.code()
            );
        }
    }
}

// contentmappers_test.go:68
#[test]
fn test_resolve_content_mapper_manifest() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let host = new_vfs_parse_config_host(
        &[
            (
                "/home/project/node_modules/vue-ts-mapper/package.json",
                r#"{
            "name": "vue-ts-mapper",
            "version": "1.2.3",
            "typescript": { "contentMapper": { "exec": ["node", "./dist/mapper.js"], "compilerOptions": ["target", "jsx"], "outputExtensions": { ".vue": ".js" } } }
        }"#,
            ),
            (
                "/home/node_modules/@scope/noversion/package.json",
                r#"{
            "name": "@scope/noversion",
            "typescript": { "contentMapper": { "exec": ["run"] } }
        }"#,
            ),
            (
                "/home/project/node_modules/no-name/package.json",
                r#"{
            "version": "1.0.0"
        }"#,
            ),
            (
                "/home/project/node_modules/no-manifest/package.json",
                r#"{
            "name": "no-manifest"
        }"#,
            ),
            (
                "/home/project/node_modules/no-exec/package.json",
                r#"{
            "name": "no-exec",
            "typescript": { "contentMapper": {} }
        }"#,
            ),
            (
                "/home/project/node_modules/bad-exec/package.json",
                r#"{
            "name": "bad-exec",
            "typescript": { "contentMapper": { "exec": "node ./mapper.js" } }
        }"#,
            ),
        ],
        "/home/project",
        true, /*useCaseSensitiveFileNames*/
    );

    // Name, version, and the verbatim exec argv are preserved.
    let (manifest, package_directory, diagnostic) =
        resolve_content_mapper_manifest(db, &host, "/home/project/tsconfig.json", "vue-ts-mapper");
    assert!(diagnostic.is_none());
    assert_eq!(manifest.name, "vue-ts-mapper");
    assert_eq!(manifest.version, "1.2.3");
    assert_eq!(package_directory, "/home/project/node_modules/vue-ts-mapper");
    assert_eq!(manifest.exec, ["node", "./dist/mapper.js"]);
    assert_eq!(manifest.compiler_options, ["target", "jsx"]);
    assert_eq!(manifest.default_output_extensions.get(".vue").map(String::as_str), Some(".js"));
    assert!(manifest.default_output_extensions_present);

    // Resolution walks up node_modules; a package with no version resolves to a name and empty version.
    let (manifest, _, diagnostic) = resolve_content_mapper_manifest(
        db,
        &host,
        "/home/project/src/tsconfig.json",
        "@scope/noversion",
    );
    assert!(diagnostic.is_none());
    assert_eq!(manifest.name, "@scope/noversion");
    assert_eq!(manifest.version, "");

    // A package that is not installed reports a resolution diagnostic.
    let (_, _, diagnostic) =
        resolve_content_mapper_manifest(db, &host, "/home/project/tsconfig.json", "missing-mapper");
    assert_eq!(
        diagnostic.unwrap().code(),
        diagnostics::THE_CONTENT_MAPPER_PACKAGE_0_COULD_NOT_BE_RESOLVED.code()
    );

    // A package whose package.json has no name reports a diagnostic.
    let (_, package_directory, diagnostic) =
        resolve_content_mapper_manifest(db, &host, "/home/project/tsconfig.json", "no-name");
    assert_eq!(package_directory, "/home/project/node_modules/no-name");
    assert_eq!(
        diagnostic.unwrap().code(),
        diagnostics::THE_PACKAGE_JSON_OF_THE_CONTENT_MAPPER_PACKAGE_0_DOES_NOT_SPECIFY_A_NAME
            .code()
    );

    // A package that does not declare a "typescript.contentMapper" object reports a diagnostic.
    let (_, _, diagnostic) =
        resolve_content_mapper_manifest(db, &host, "/home/project/tsconfig.json", "no-manifest");
    assert_eq!(
        diagnostic.unwrap().code(),
        diagnostics::THE_PACKAGE_JSON_OF_THE_CONTENT_MAPPER_PACKAGE_0_DOES_NOT_DECLARE_A_TYPESCRIPT_CONTENT_MAPPER_OBJECT.code()
    );

    // A "typescript.contentMapper" with no "exec", or an "exec" of the wrong type, reports a diagnostic.
    for pkg in ["no-exec", "bad-exec"] {
        let (_, _, diagnostic) =
            resolve_content_mapper_manifest(db, &host, "/home/project/tsconfig.json", pkg);
        let Some(diagnostic) = diagnostic else {
            panic!("expected a diagnostic for {pkg}");
        };
        assert_eq!(
            diagnostic.code(),
            diagnostics::THE_TYPESCRIPT_CONTENT_MAPPER_EXEC_OF_THE_CONTENT_MAPPER_PACKAGE_0_MUST_BE_A_NON_EMPTY_ARRAY_OF_STRINGS.code()
        );
    }
}

#[test]
fn test_resolve_content_mapper_manifest_rejects_malformed_output_extensions() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let values = [
        (r#""invalid""#, 18122),
        ("null", 18122),
        ("[]", 18122),
        (r#"{".vue": 1}"#, 18122),
        (r#"{".vue": null}"#, 18121),
        (r#"{".vue/foo": ".js"}"#, 18123),
        (r#"{".vue": ".js/foo"}"#, 18123),
        (r#"{".vue": "js"}"#, 18121),
    ];
    for (value, expected_code) in values {
        let package_json = format!(
            r#"{{"name":"mapper","typescript":{{"contentMapper":{{"exec":["run"],"outputExtensions":{value}}}}}}}"#
        );
        let host = new_vfs_parse_config_host(
            &[("/home/project/node_modules/mapper/package.json", package_json.leak())],
            "/home/project",
            true,
        );
        let (_, _, diagnostic) =
            resolve_content_mapper_manifest(db, &host, "/home/project/tsconfig.json", "mapper");
        assert_eq!(diagnostic.expect(value).code(), expected_code, "{value}");
    }
}

// contentmappers_test.go:274
#[test]
fn test_resolve_content_mapper_manifest_paths() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let tests = [
        (".", "/home/project"),
        ("..", "/home"),
        ("./mapper", "/home/project/mapper"),
        ("../mapper", "/home/mapper"),
        (r".\mapper", "/home/project/mapper"),
        (r"..\mapper", "/home/mapper"),
        ("/home/mapper", "/home/mapper"),
        (r"C:\mapper", "C:/mapper"),
    ];
    for (package_name, expected_package_directory) in tests {
        let mapper_package_json = r#"{
				"name": "mapper",
				"typescript": { "contentMapper": { "exec": ["run"] } }
			}"#;
        let mut files = std::collections::BTreeMap::from([
            (
                "/home/node_modules/unrelated/package.json".to_string(),
                r#"{
					"name": "unrelated",
					"typescript": { "contentMapper": { "exec": ["run"] } }
				}"#,
            ),
            ("/home/package.json".to_string(), r#"{"name": "unrelated"}"#),
        ]);
        files.insert(format!("{expected_package_directory}/package.json"), mapper_package_json);
        let mut containing_file = "/home/project/tsconfig.json";
        let mut current_directory = "/";
        if package_name == r"C:\mapper" {
            files = std::collections::BTreeMap::from([(
                "C:/mapper/package.json".to_string(),
                mapper_package_json,
            )]);
            containing_file = "C:/project/tsconfig.json";
            current_directory = "C:/";
        }
        let files: Vec<(&str, &str)> = files.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        let inner = new_vfs_parse_config_host(&files, current_directory, true);
        for allowed in [false, true] {
            let host = ContentMapperTestParseConfigHost {
                inner: &inner,
                allowed,
                package_directory: Mutex::new(String::new()),
            };
            let (manifest, package_directory, diagnostic) =
                resolve_content_mapper_manifest(db, &host, containing_file, package_name);
            assert_eq!(
                *host.package_directory.lock().unwrap(),
                expected_package_directory,
                "{package_name}"
            );
            if allowed {
                assert!(diagnostic.is_none(), "{package_name}");
                assert_eq!(package_directory, expected_package_directory, "{package_name}");
                assert_eq!(manifest.name, "mapper", "{package_name}");
                assert_eq!(manifest.exec, ["run"], "{package_name}");
            } else {
                assert_eq!(
                    diagnostic.expect(package_name).code(),
                    diagnostics::THE_CONTENT_MAPPER_PACKAGE_0_IS_OUTSIDE_THE_OPEN_WORKSPACE_AND_WILL_NOT_BE_LOADED.code(),
                    "{package_name}"
                );
            }
        }
    }
}

// contentmappers_test.go:329
#[test]
fn test_resolve_content_mapper_manifest_missing_paths() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    for package_name in [
        "./does-not-exist",
        "../does-not-exist",
        "/does-not-exist",
        r"C:\does-not-exist",
        "../no-manifest",
        "../file",
    ] {
        let host = new_vfs_parse_config_host(
            &[
                ("/home/package.json", r#"{"name": "unrelated"}"#),
                ("/home/node_modules/unrelated/package.json", r#"{"name": "unrelated"}"#),
                ("/home/no-manifest/index.js", ""),
                ("/home/file", ""),
            ],
            "/",
            true,
        );
        let (_, _, diagnostic) =
            resolve_content_mapper_manifest(db, &host, "/home/project/tsconfig.json", package_name);
        assert_eq!(
            diagnostic.expect(package_name).code(),
            diagnostics::THE_CONTENT_MAPPER_PACKAGE_0_COULD_NOT_BE_RESOLVED.code(),
            "{package_name}"
        );
    }
}

// contentmapper/host_test.go:300 (TestMapperDiagnosticName: Mapper.DiagnosticName lives in this crate.)
#[test]
fn test_mapper_diagnostic_name() {
    let with = |package: &str, name: &str, contribution_id: &str| Mapper {
        definition: Definition { package: package.to_string(), ..Default::default() },
        manifest: Manifest { name: name.to_string(), ..Default::default() },
        contribution_id: contribution_id.to_string(),
        ..Default::default()
    };
    let tests = [
        (with("configured", "resolved", "contributed"), "resolved"),
        (with("configured", "", "contributed"), "configured"),
        (with("", "", "contributed"), "contributed"),
    ];
    for (mapper, want) in &tests {
        assert_eq!(mapper.diagnostic_name(), *want);
    }
}

// execute/incremental/buildinfo_contentmapper_test.go:25 (TestStaticContentMapperTransformIdentity: Mapper.Identity
// and TransformIdentity live in this crate.)
#[test]
fn test_static_content_mapper_transform_identity() {
    let named =
        |package: &str, options: &str, name: &str, version: &str, compiler_options: &[&str]| {
            Mapper {
                definition: Definition {
                    package: package.to_string(),
                    options: options.to_string(),
                    ..Default::default()
                },
                manifest: Manifest {
                    name: name.to_string(),
                    version: version.to_string(),
                    compiler_options: compiler_options
                        .iter()
                        .map(std::string::ToString::to_string)
                        .collect(),
                    ..Default::default()
                },
                ..Default::default()
            }
        };
    assert_eq!(named("", "", "vue", "2.0.0", &[]).identity(), "vue@2.0.0");
    assert_eq!(named("anon", "", "", "", &[]).identity(), "");

    let jsx_mapper = named("jsx", "", "jsx", "1.0.0", &["jsx"]);
    let jsx_preserve_identity = jsx_mapper.transform_identity(Some(&CompilerOptions {
        jsx: JsxEmit::PRESERVE,
        ..Default::default()
    }));
    let jsx_react_identity = jsx_mapper
        .transform_identity(Some(&CompilerOptions { jsx: JsxEmit::REACT, ..Default::default() }));
    assert_ne!(jsx_preserve_identity, jsx_react_identity);

    let options_a = named("vue", r#"{"mode":"a"}"#, "vue", "1.0.0", &[]);
    let options_b = named("vue", r#"{"mode":"b"}"#, "vue", "1.0.0", &[]);
    assert_ne!(
        options_a.transform_identity(Some(&tsrs_core::CompilerOptions::default())),
        options_b.transform_identity(Some(&tsrs_core::CompilerOptions::default()))
    );
}

// The bytes TransformIdentity hashes (contentmapper.go:104): the identity, NUL, the tsconfig options, NUL, and the
// declared compiler options as Go's json.Marshal writes them: declared order, zero-valued and unknown names left out.
// A different encoding would change every content-mapped file's cache identity and build-info version.
#[test]
fn test_transform_identity_hashes_declared_options_json() {
    let mapper = Mapper {
        definition: Definition {
            package: "vue".to_string(),
            options: r#"{"mode":"a"}"#.to_string(),
            ..Default::default()
        },
        manifest: Manifest {
            name: "vue".to_string(),
            version: "1.0.0".to_string(),
            compiler_options: ["target", "noSuchOption", "strict", "noEmit", "jsx", "lib", "paths"]
                .iter()
                .map(std::string::ToString::to_string)
                .collect(),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut paths = OrderedMap::default();
    paths.insert("@/*".to_string(), Some(vec!["src/*".to_string()]));
    let options = CompilerOptions {
        target: ScriptTarget::ES_NEXT,
        strict: Tristate::False,
        jsx: JsxEmit::PRESERVE,
        lib: Some(vec!["es2022".to_string(), "dom".to_string()]),
        paths: Some(std::sync::Arc::new(paths)),
        ..Default::default()
    };

    let declared = mapper.marshal_declared_options(Some(&options)).unwrap();
    let declared: Vec<(&str, &str)> =
        declared.iter().map(|(name, raw)| (name.as_str(), raw.as_str())).collect();
    assert_eq!(
        declared,
        [
            ("target", "99"),
            ("strict", "false"),
            ("jsx", "1"),
            ("lib", r#"["es2022","dom"]"#),
            ("paths", r#"{"@/*":["src/*"]}"#)
        ]
    );
    let hashed = [
        b"vue@1.0.0".as_slice(),
        b"\0",
        br#"{"mode":"a"}"#,
        b"\0",
        br#"{"target":99,"strict":false,"jsx":1,"lib":["es2022","dom"],"paths":{"@/*":["src/*"]}}"#,
    ]
    .concat();
    assert_eq!(mapper.transform_identity(Some(&options)), xxhash_rust::xxh3::xxh3_128(&hashed));

    // Without options, or without declared names, the declared options are the empty object.
    assert!(mapper.marshal_declared_options(None).unwrap().is_empty());
    let undeclared = Mapper {
        manifest: Manifest { name: "vue".to_string(), ..Default::default() },
        ..Default::default()
    };
    assert_eq!(
        undeclared.transform_identity(Some(&options)),
        xxhash_rust::xxh3::xxh3_128(b"vue\0\0{}")
    );
}

fn run_external_code() -> CompilerOptions {
    CompilerOptions { run_external_code: Tristate::True, ..Default::default() }
}

fn parse_project<'db>(
    db: tsrs_tsoptions::ConfigDb<'db>,
    files: &[(&str, &str)],
    config: &str,
    options: &CompilerOptions,
) -> (ParsedCommandLine<'db>, Vec<P<'db, tsrs_ast::Diagnostic<'db>>>) {
    let host = new_vfs_parse_config_host(files, "/", true /*useCaseSensitiveFileNames*/);
    let (command_line, errors) =
        get_parsed_command_line_of_config_file(db, config, Some(options), None, &host, None);
    (command_line.unwrap(), errors)
}

fn with_include(mut mapper: Mapper, include: Option<&[&str]>) -> Mapper {
    mapper.definition.include =
        include.map(|include| include.iter().map(ToString::to_string).collect());
    mapper
}

// contentmappers_test.go:43
#[test]
fn test_content_mapper_include_inheritance() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    // Inherited src is rebased; ${configDir} still refers to the extending config.
    let (config, errors) = parse_project(
        db,
        &[
            (
                "/shared/base.json",
                r#"{
			"contentMappers": [{"package": "mapper", "include": ["src", "${configDir}/local"]}]
		}"#,
            ),
            (
                "/project/tsconfig.json",
                r#"{
			"extends": "../shared/base.json",
			"compilerOptions": {"noLib": true},
			"include": ["../shared/src", "local", "other"]
		}"#,
            ),
            (
                "/shared/node_modules/mapper/package.json",
                r#"{
			"name": "mapper", "typescript": {"contentMapper": {"exec": ["run"], "extensions": [".toml"]}}
		}"#,
            ),
            ("/shared/src/a.toml", ""),
            ("/project/local/b.toml", ""),
            ("/project/other/c.toml", ""),
        ],
        "/project/tsconfig.json",
        &run_external_code(),
    );
    assert_eq!(errors.len(), 0);
    assert_eq!(config.errors.len(), 0, "{:?}", config.errors);
    assert_eq!(config.file_names(), ["/shared/src/a.toml", "/project/local/b.toml"]);
}

// contentmappers_test.go:70
#[test]
fn test_content_mapper_manifest_extension_validation() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    for extensions in
        ["null", r#""toml""#, "[1]", r#"["toml"]"#, r#"[".ts"]"#, r#"[".foo.ts"]"#, r#"[".a/b"]"#]
    {
        let manifest = format!(
            r#"{{
					"name": "mapper", "typescript": {{"contentMapper": {{"exec": ["run"], "extensions": {extensions}}}}}
				}}"#
        );
        let (config, errors) = parse_project(
            db,
            &[
                ("/project/tsconfig.json", r#"{"contentMappers": [{"package": "mapper"}]}"#),
                ("/project/index.ts", ""),
                ("/project/node_modules/mapper/package.json", &manifest),
            ],
            "/project/tsconfig.json",
            &run_external_code(),
        );
        assert_eq!(errors.len(), 0, "{extensions}");
        assert_eq!(config.errors.len(), 1, "{extensions}: {:?}", config.errors);
        assert!(config.errors[0].file().is_some(), "{extensions}");
        assert_eq!(config.content_mapper_extensions().len(), 0, "{extensions}");
    }
}

// contentmappers_test.go:93
#[test]
fn test_content_mapper_filtered_duplicate_extensions() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    for definition in [
        r#"{"package": "mapper", "include": ["src"]}"#,
        r#"{"package": "mapper", "include": ["src"], "extensions": [".toml", ".toml"]}"#,
    ] {
        let config_text = format!(r#"{{"contentMappers": [{definition}]}}"#);
        let (config, errors) = parse_project(
            db,
            &[
                ("/project/tsconfig.json", &config_text),
                ("/project/index.ts", ""),
                (
                    "/project/node_modules/mapper/package.json",
                    r#"{
					"name": "mapper", "typescript": {"contentMapper": {"exec": ["run"], "extensions": [".toml", ".toml"]}}
				}"#,
                ),
            ],
            "/project/tsconfig.json",
            &run_external_code(),
        );
        assert_eq!(errors.len(), 0, "{definition}");
        assert_eq!(config.errors.len(), 1, "{definition}: {:?}", config.errors);
        assert_eq!(config.content_mapper_extensions().len(), 1, "{definition}");
    }
}

// contentmappers_test.go:118
#[test]
fn test_content_mapper_output_extension_consistency() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    for (name, definitions, conflict, conflicting_extension) in [
        (
            "same extension agrees",
            r#"[
				{"package": "mapper", "include": ["src"], "outputExtensions": {".vue": ".js"}},
				{"package": "mapper", "outputExtensions": {".vue": ".js"}}
			]"#,
            false,
            "",
        ),
        (
            "same extension conflicts",
            r#"[
				{"package": "mapper", "include": ["src"], "outputExtensions": {".vue": ".js"}},
				{"package": "mapper", "outputExtensions": {".vue": ".mjs"}}
			]"#,
            true,
            "",
        ),
        (
            "implicit identity conflicts",
            r#"[
				{"package": "mapper"},
				{"package": "mapper", "include": ["src"], "outputExtensions": {".vue": ".js"}}
			]"#,
            true,
            "",
        ),
        (
            "suffix overlap produces the same name",
            r#"[
				{"package": "mapper", "extensions": [".part.vue"], "include": ["src"], "outputExtensions": {".part.vue": ".part.js"}},
				{"package": "mapper", "outputExtensions": {".vue": ".js"}}
			]"#,
            false,
            "",
        ),
        (
            "suffix overlap produces different names",
            r#"[
				{"package": "mapper", "extensions": [".part.vue"], "include": ["src"], "outputExtensions": {".part.vue": ".js"}},
				{"package": "mapper", "outputExtensions": {".vue": ".js"}}
			]"#,
            true,
            ".part.vue",
        ),
        (
            "unfiltered overlap preserves legacy behavior",
            r#"[
				{"package": "mapper", "extensions": [".part.vue"], "outputExtensions": {".part.vue": ".js"}},
				{"package": "mapper", "outputExtensions": {".vue": ".js"}}
			]"#,
            false,
            "",
        ),
        (
            "filtered overlap within one registration",
            r#"[
				{"package": "mapper", "extensions": [".vue", ".part.vue"], "include": ["src"], "outputExtensions": {".vue": ".js", ".part.vue": ".mjs"}}
			]"#,
            false,
            "",
        ),
    ] {
        let config_text = format!(r#"{{"contentMappers": {definitions}}}"#);
        let (config, errors) = parse_project(
            db,
            &[
                ("/project/tsconfig.json", &config_text),
                ("/project/index.ts", ""),
                (
                    "/project/node_modules/mapper/package.json",
                    r#"{
					"name": "mapper", "typescript": {"contentMapper": {"exec": ["run"], "extensions": [".vue"]}}
				}"#,
                ),
            ],
            "/project/tsconfig.json",
            &CompilerOptions {
                rewrite_relative_import_extensions: Tristate::True,
                ..run_external_code()
            },
        );
        assert_eq!(errors.len(), 0, "{name}");
        if conflict {
            assert_eq!(config.errors.len(), 1, "{name}: {:?}", config.errors);
            assert!(config.errors[0].localize().contains("'outputExtensions'"), "{name}");
            let extension =
                if conflicting_extension.is_empty() { ".vue" } else { conflicting_extension };
            assert_eq!(config.errors[0].message_args(), ["mapper", extension], "{name}");
            assert_eq!(config.errors[0].related_information().len(), 1, "{name}");
        } else {
            assert_eq!(config.errors.len(), 0, "{name}: {:?}", config.errors);
        }
    }
}

// contentmappers_test.go:205
#[test]
fn test_content_mapper_output_conflict_locations() {
    struct Case {
        name: &'static str,
        first: &'static str,
        second: &'static str,
        manifest: &'static str,
        second_package: &'static str,
        second_manifest: &'static str,
        extended: bool,
        unresolved: bool,
        no_mapping: bool,
        inherited_output: bool,
    }
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let case = Case {
        name: "",
        first: "",
        second: "",
        manifest: "",
        second_package: "",
        second_manifest: "",
        extended: false,
        unresolved: false,
        no_mapping: false,
        inherited_output: false,
    };
    for test in [
        Case {
            name: "same package with disjoint includes",
            first: r#""outputExtensions": {".vue": ".js"},"#,
            second: r#""outputExtensions": {".vue": ".mjs"},"#,
            ..case
        },
        Case {
            name: "manifest default overridden in tsconfig",
            manifest: r#", "outputExtensions": {".vue": ".js"}"#,
            second: r#""outputExtensions": {".vue": ".mjs"},"#,
            inherited_output: true,
            ..case
        },
        Case {
            name: "tsconfig overridden by manifest default",
            manifest: r#", "outputExtensions": {".vue": ".mjs"}"#,
            first: r#""outputExtensions": {".vue": ".js"},"#,
            ..case
        },
        Case {
            name: "implicit identity",
            second: r#""outputExtensions": {".vue": ".mjs"},"#,
            no_mapping: true,
            ..case
        },
        Case {
            name: "implicit identity on second registration",
            first: r#""outputExtensions": {".vue": ".js"},"#,
            ..case
        },
        Case {
            name: "inherited registrations",
            first: r#""outputExtensions": {".vue": ".js"},"#,
            second: r#""outputExtensions": {".vue": ".mjs"},"#,
            extended: true,
            ..case
        },
        Case {
            name: "different package manifests",
            manifest: r#", "outputExtensions": {".vue": ".js"}"#,
            second_package: "other-mapper",
            second_manifest: r#", "outputExtensions": {".vue": ".mjs"}"#,
            inherited_output: true,
            ..case
        },
        Case {
            name: "unresolved registration before conflict",
            first: r#""outputExtensions": {".vue": ".js"},"#,
            second: r#""outputExtensions": {".vue": ".mjs"},"#,
            unresolved: true,
            ..case
        },
    ] {
        let name = test.name;
        let second_package =
            if test.second_package.is_empty() { "mapper" } else { test.second_package };
        let first_registration =
            format!(r#"{{"package": "mapper", {} "include": ["src"]}}"#, test.first);
        let second_registration =
            format!(r#"{{"package": "{second_package}", {} "include": ["other"]}}"#, test.second);
        let mut config_text =
            format!(r#"{{"contentMappers": [{first_registration},{second_registration}]}}"#);
        if test.unresolved {
            config_text = config_text.replacen(
                r#""contentMappers": ["#,
                r#""contentMappers": [{"package": "missing", "extensions": [".test"]},"#,
                1,
            );
        }
        let mapper_manifest = format!(
            r#"{{
					"name": "mapper", "typescript": {{"contentMapper": {{"exec": ["run"], "extensions": [".vue"]{}}}}}
				}}"#,
            test.manifest
        );
        let second_mapper_manifest = format!(
            r#"{{
					"name": "{second_package}", "typescript": {{"contentMapper": {{"exec": ["run"], "extensions": [".vue"]{}}}}}
				}}"#,
            test.second_manifest
        );
        let second_manifest_path = format!("/project/node_modules/{second_package}/package.json");
        let mut files: Vec<(&str, &str)> = vec![
            ("/project/tsconfig.json", &config_text),
            ("/project/index.ts", ""),
            ("/project/node_modules/mapper/package.json", &mapper_manifest),
        ];
        if !test.second_package.is_empty() {
            files.push((&second_manifest_path, &second_mapper_manifest));
        }
        let mut config_path = "/project/tsconfig.json";
        if test.extended {
            files[0] = ("/project/tsconfig.json", r#"{"extends": "../shared/base.json"}"#);
            files.push(("/shared/base.json", &config_text));
            files.push(("/shared/node_modules/mapper/package.json", &mapper_manifest));
            config_path = "/shared/base.json";
        }
        let (config, errors) = parse_project(
            db,
            &files,
            "/project/tsconfig.json",
            &CompilerOptions {
                rewrite_relative_import_extensions: Tristate::True,
                ..run_external_code()
            },
        );
        assert_eq!(errors.len(), 0, "{name}");
        assert_eq!(
            config.errors.len(),
            if test.unresolved { 2 } else { 1 },
            "{name}: {:?}",
            config.errors
        );
        let diagnostic = *config.errors.last().unwrap();
        assert_eq!(diagnostic.message_args(), ["mapper", ".vue"], "{name}");
        let mapping_description = if test.no_mapping {
            "no 'outputExtensions' mapping"
        } else {
            "a conflicting 'outputExtensions' mapping"
        };
        assert_eq!(
            diagnostic.localize(),
            format!(
                "Content mapper 'mapper' is also registered for the extension '.vue', but has {mapping_description}. Each registration for this extension must produce the same output file name."
            ),
            "{name}"
        );
        assert_eq!(diagnostic.related_information().len(), 1, "{name}");
        let related = diagnostic.related_information()[0];
        assert_eq!(related.message_args().len(), 0, "{name}");
        let mut related_text = "The conflicting mapper registration is declared here.".to_string();
        if test.inherited_output {
            related_text +=
                " Its 'outputExtensions' setting is inherited from the mapper's package.json.";
        }
        assert_eq!(related.localize(), related_text, "{name}");
        for (location, text) in [(diagnostic, &second_registration), (related, &first_registration)]
        {
            let file = location.file().unwrap();
            assert_eq!(file.file_name(), config_path, "{name}");
            let (pos, end) = (location.pos().unwrap() as usize, location.end().unwrap() as usize);
            assert_eq!(&file.text()[pos..end], text.as_str(), "{name}");
        }
    }
}

// contentmappers_test.go:316
#[test]
fn test_content_mapper_include_and_manifest_extensions() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let (command_line, errors) = parse_project(
        db,
        &[
            (
                "/project/tsconfig.json",
                r#"{
				"compilerOptions": { "noLib": true },
				"contentMappers": [
					{ "package": "mapper", "include": ["src", "**/blob.toml"] }
				]
			}"#,
            ),
            (
                "/project/node_modules/mapper/package.json",
                r#"{
				"name": "mapper",
				"typescript": { "contentMapper": { "exec": ["run"], "extensions": [".toml"] } }
			}"#,
            ),
            ("/project/src/config.toml", ""),
            ("/project/src/.hidden/config.toml", ""),
            ("/project/blob.toml", ""),
            ("/project/other.toml", ""),
            ("/project/index.ts", ""),
            ("/project/node_modules/pkg/blob.toml", ""),
            ("/project/node_modules/pkg/other.toml", ""),
        ],
        "/project/tsconfig.json",
        &run_external_code(),
    );
    assert_eq!(errors.len(), 0);
    assert_eq!(command_line.get_config_file_parsing_diagnostics().len(), 0);
    assert_eq!(command_line.content_mapper_extensions(), [".toml"]);
    assert_eq!(
        command_line.file_names(),
        ["/project/blob.toml", "/project/index.ts", "/project/src/config.toml"]
    );
    for file in [
        "/project/src/config.toml",
        "/project/src/.hidden/config.toml",
        "/project/blob.toml",
        "/project/node_modules/pkg/blob.toml",
    ] {
        assert!(command_line.get_content_mapper_for_file_name(file).is_some(), "{file}");
    }
    for file in
        ["/project/other.toml", "/project/node_modules/pkg/other.toml", "/project/src/file.ts"]
    {
        assert!(command_line.get_content_mapper_for_file_name(file).is_none(), "{file}");
    }
}

// contentmappers_test.go:361 (Go compares the *Mapper pointers; here the elements of the command line's list.)
#[test]
fn test_content_mapper_include_precedence() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let fallback = mapper("", &[".toml"]);
    let first = with_include(mapper("", &[".config.toml"]), Some(&["src"]));
    let second = with_include(mapper("", &[".toml"]), Some(&["**/blob.config.toml"]));
    let mut command_line = new_parsed_command_line(
        P::new_owned(db, CompilerOptions::default()),
        Vec::new(),
        Vec::new(),
        ComparePathsOptions {
            current_directory: "/project".to_string(),
            use_case_sensitive_file_names: true,
        },
    );
    command_line.parsed_config.content_mappers = vec![fallback, first, second].into();
    let mappers = command_line.content_mappers();
    for (file, expected) in [
        ("/project/src/blob.config.toml", &mappers[1]),
        ("/project/blob.config.toml", &mappers[2]),
        ("/project/other.toml", &mappers[0]),
    ] {
        assert!(
            std::ptr::eq(command_line.get_content_mapper_for_file_name(file).unwrap(), expected),
            "{file}"
        );
    }
}

// contentmappers_test.go:373
#[test]
fn test_content_mapper_include_reload_and_empty_filter() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    for include in [r#"["src"]"#, "[]"] {
        let config_text = format!(
            r#"{{
					"compilerOptions": {{"noLib": true}},
					"contentMappers": [{{"package": "mapper", "extensions": [".toml"], "include": {include}}}]
				}}"#
        );
        let host = new_vfs_parse_config_host(
            &[
                ("/project/tsconfig.json", &config_text),
                ("/project/index.ts", ""),
                ("/project/src/a.toml", ""),
                ("/project/other.toml", ""),
                (
                    "/project/node_modules/mapper/package.json",
                    r#"{
						"name": "mapper", "typescript": {"contentMapper": {"exec": ["run"], "extensions": [".vue"]}}
					}"#,
                ),
            ],
            "/",
            true, /*useCaseSensitiveFileNames*/
        );
        let (config, errors) = get_parsed_command_line_of_config_file(
            db,
            "/project/tsconfig.json",
            Some(&run_external_code()),
            None,
            &host,
            None,
        );
        let config = config.unwrap();
        assert_eq!(errors.len(), 0, "{include}");
        assert_eq!(config.errors.len(), 0, "{include}: {:?}", config.errors);
        assert_eq!(config.content_mapper_extensions(), [".toml"], "{include}");
        assert_eq!(
            config.reload_file_names_of_parsed_command_line(host.fs()).file_names(),
            config.file_names(),
            "{include}"
        );
        assert!(!config.file_names().iter().any(|f| f == "/project/other.toml"), "{include}");
        assert_eq!(
            config.file_names().iter().any(|f| f == "/project/src/a.toml"),
            include != "[]",
            "{include}"
        );
    }
}

// contentmappers_test.go:422
#[test]
fn test_content_mapper_output_paths_use_winning_mapper() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let mut config = new_parsed_command_line(
        P::new_owned(
            db,
            CompilerOptions {
                declaration: Tristate::True,
                out_dir: "/dist".to_string(),
                ..Default::default()
            },
        ),
        vec!["/project/src/a.config.toml".to_string(), "/project/other/b.config.toml".to_string()],
        Vec::new(),
        ComparePathsOptions {
            current_directory: "/project".to_string(),
            use_case_sensitive_file_names: true,
        },
    );
    let mut fallback = mapper("", &[".toml"]);
    fallback.definition.output_extensions.insert(".toml".to_string(), ".js".to_string());
    config.parsed_config.content_mappers =
        vec![fallback, with_include(mapper("", &[".config.toml"]), Some(&["src"]))].into();
    assert_eq!(
        config.content_mapper_extension_for_file_name("/project/src/a.config.toml"),
        ".config.toml"
    );
    assert_eq!(
        config.content_mapper_extension_for_file_name("/project/other/b.config.toml"),
        ".toml"
    );
    assert_eq!(
        config.get_output_file_names(),
        ["/dist/src/a.d.config.toml.ts", "/dist/other/b.config.d.ts"]
    );
}

// contentmappers_test.go:472
#[test]
fn test_content_mapper_extension_rewrite_runtime_flags() {
    let db = &tsrs_tsoptions::ConfigStorage::new();

    let filtered: &[&str] = &["src"];
    let empty: &[&str] = &[];
    for (name, include, fallback, want_runtime) in [
        ("unfiltered", None, false, &[true][..]),
        ("filtered", Some(filtered), false, &[false][..]),
        ("empty include", Some(empty), false, &[false][..]),
        ("unfiltered fallback", Some(filtered), true, &[false, true][..]),
    ] {
        let mut command_line = new_parsed_command_line(
            P::new_owned(db, CompilerOptions::default()),
            Vec::new(),
            Vec::new(),
            ComparePathsOptions {
                current_directory: "/".to_string(),
                use_case_sensitive_file_names: true,
            },
        );
        let mut first = with_include(mapper("", &[".toml"]), include);
        first.definition.output_extensions.insert(".toml".to_string(), ".js".to_string());
        let mut mappers = vec![first];
        if fallback {
            let mut fallback = mapper("", &[".toml"]);
            fallback.definition.output_extensions.insert(".toml".to_string(), ".js".to_string());
            mappers.push(fallback);
        }
        command_line.parsed_config.content_mappers = mappers.into();
        let rewrites = command_line.content_mapper_extension_rewrites();
        assert_eq!(rewrites.len(), want_runtime.len(), "{name}");
        for (rewrite, want_runtime) in rewrites.iter().zip(want_runtime) {
            assert_eq!(rewrite.source, ".toml", "{name}");
            assert_eq!(rewrite.target, ".js", "{name}");
            assert_eq!(rewrite.runtime, *want_runtime, "{name}");
        }
    }
}

// module/resolver_test.go TestExtraExtensionIncludeModuleSuffixes, here because tsoptions owns the file matcher.
#[test]
fn test_extra_extension_include_module_suffixes() {
    struct Host {
        fs: Box<dyn FS>,
    }
    impl tsrs_module::ResolutionHost<'_> for Host {
        fn fs(&self) -> &dyn FS {
            &*self.fs
        }
        fn get_current_directory(&self) -> &'static str {
            "/project"
        }
    }
    let db = &tsrs_tsoptions::ConfigStorage::new();

    for (name, include, expected, mapped) in [
        ("unfiltered", None, "/project/blob.native.toml", true),
        ("excluded native suffix", Some(vec!["blob.toml".to_string()]), "/project/blob.toml", true),
        ("excluded all sources", Some(Vec::new()), "/project/blob.d.toml.native.ts", false),
    ] {
        let fs = tsrs_vfs::vfstest::from_map(
            [
                ("/project/blob.native.toml", ""),
                ("/project/blob.toml", ""),
                ("/project/blob.d.toml.native.ts", ""),
            ],
            true,
        );
        let host = Host { fs: Box::new(fs) };
        let mut toml = mapper("", &[".toml"]);
        toml.definition.include = include;
        let matcher = std::sync::Arc::new(tsrs_tsoptions::filematcher::new_file_matcher(
            vec![toml].into(),
            "/project",
            true,
        ));
        let mut options = tsrs_module::ResolverOptions::new(
            &host,
            P::new_owned(
                db,
                CompilerOptions {
                    module_resolution: tsrs_core::ModuleResolutionKind::BUNDLER,
                    module_suffixes: Some(vec![".native".to_string(), String::new()]),
                    ..Default::default()
                },
            ),
        );
        options.extra_extensions = vec![".toml".to_string()];
        options.content_mapper_file_matcher = Some(matcher);
        let resolver = tsrs_module::new_resolver(db, options);
        let data = resolver.get_resolution_data().clone_data(db);
        let rebound = tsrs_module::ResolutionData::new_resolver(data, &host);
        for resolver in [&resolver, &rebound] {
            let (result, _) = tsrs_module::Resolver::resolve_module_name(
                resolver,
                "./blob.toml",
                "/project/main.ts",
                tsrs_core::ModuleKind::ES_NEXT,
                None,
            )
            .unwrap();
            assert_eq!(result.resolved_file_name, expected, "{name}");
            assert_eq!(result.resolved_using_extra_extensions, mapped, "{name}");
        }
    }
}

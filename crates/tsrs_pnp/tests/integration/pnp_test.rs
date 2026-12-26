use std::sync::Arc;

use tsrs_core::compileroptions::CompilerOptions;
use tsrs_core::json;
use tsrs_core::tspath;
use tsrs_pnp::manifestparser::{extract_pnp_data_string_from_path, parse_manifest_from_data, parse_manifest_from_path};
use tsrs_pnp::pnp::{init_pnp_api, init_pnp_project, is_pnp_loader_file};
use tsrs_pnp::pnpapi::PnpApi;
use tsrs_vfs::{osvfs, vfstest, FS};

/// A manifest that covers the cases a real one exercises: a workspace, a scoped type package, an
/// ignored directory, a package that must not be attributed to paths, and a fallback pool.
const TEST_MANIFEST: &str = r#"{
    "dependencyTreeRoots": [{"name": "app", "reference": "workspace:."}],
    "ignorePatternData": "^ignored/",
    "enableTopLevelFallback": true,
    "fallbackPool": [["pool-pkg", "npm:2.0.0"]],
    "fallbackExclusionList": [["excluded", ["workspace:excluded"]]],
    "packageRegistryData": [
        ["", [["", {
            "packageLocation": "./",
            "packageDependencies": [["app", "workspace:."], ["pool-pkg", "npm:2.0.0"]],
            "linkType": "SOFT"
        }]]],
        ["app", [["workspace:.", {
            "packageLocation": "./packages/app/",
            "packageDependencies": [["dep", "npm:1.0.0"], ["@types/dep", "npm:1.0.0"]],
            "linkType": "SOFT"
        }]]],
        ["dep", [["npm:1.0.0", {
            "packageLocation": "./.yarn/cache/dep/",
            "packageDependencies": [],
            "linkType": "HARD"
        }]]],
        ["@types/dep", [["npm:1.0.0", {
            "packageLocation": "./.yarn/cache/types-dep/",
            "packageDependencies": [],
            "linkType": "HARD"
        }]]],
        ["pool-pkg", [["npm:2.0.0", {
            "packageLocation": "./.yarn/cache/pool-pkg/",
            "packageDependencies": [],
            "linkType": "HARD"
        }]]],
        ["excluded", [["workspace:excluded", {
            "packageLocation": "./packages/excluded/",
            "packageDependencies": [],
            "linkType": "SOFT"
        }]]],
        ["hidden", [["npm:3.0.0", {
            "packageLocation": "./packages/app/hidden/",
            "packageDependencies": [],
            "linkType": "HARD",
            "discardFromLookup": true
        }]]]
    ]
}"#;

fn test_pnp_api() -> PnpApi {
    let fs: Arc<dyn FS> = Arc::new(vfstest::from_map::<&str, &str>([], true));
    let manifest = parse_manifest_from_data(TEST_MANIFEST, "/path/to/project").unwrap();
    PnpApi::from_manifest(manifest, fs, "/path/to/project/.pnp.cjs")
}

fn fixture(name: &str) -> String {
    format!("{}/testdata/pnp/{name}", env!("CARGO_MANIFEST_DIR"))
}

/// The payload Yarn embeds in .pnp.cjs is a JavaScript string literal, so the reader has to unescape
/// it the way Yarn's tooling does.
fn manifest_script(payload: &str) -> String {
    format!("const RAW_RUNTIME_STATE = '{}';", payload.replace('"', "\\\""))
}

fn json_object_string(value: &json::Value) -> String {
    json::marshal(value).unwrap()
}

#[test]
fn loads_yarn3_and_yarn4_manifests() {
    for name in ["pnp-yarn-v3.cjs", "pnp-yarn-v4.cjs"] {
        let path = fixture(name);
        let payload = extract_pnp_data_string_from_path(osvfs::fs(), &path).unwrap();
        assert!(payload.starts_with('{'), "{name}: payload is not the serialized state");
        assert!(payload.ends_with('}'), "{name}: payload is truncated");
        assert!(!payload.contains("\\\""), "{name}: the payload was not unescaped");

        let manifest_dir = tspath::get_directory_path(&path);
        let manifest = parse_manifest_from_data(&payload, &manifest_dir).unwrap();
        let api = PnpApi::from_manifest(manifest, Arc::new(osvfs::fs()), &path);

        // Every fixture describes a project whose own files belong to a package Yarn recorded.
        let locator = api
            .find_locator(&format!("{manifest_dir}/src/index.ts"))
            .unwrap_or_else(|err| panic!("{name}: {err:?}"));
        assert!(locator.is_some(), "{name}: no package owns the project's own files");
    }
}

#[test]
fn resolves_unqualified_specifiers_from_the_expectations_fixture() {
    let text = osvfs::fs().read_file(&fixture("test-expectations.json")).unwrap();
    let json::Value::Array(suites) = json::unmarshal(&text).unwrap() else {
        panic!("expected an array of suites");
    };
    let fs: Arc<dyn FS> = Arc::new(vfstest::from_map::<&str, &str>([], true));
    let mut checked = 0;

    for suite in &suites {
        let json::Value::Object(suite) = suite else { continue };
        let manifest = parse_manifest_from_data(
            &json_object_string(suite.get("manifest").unwrap()),
            "/path/to/project",
        )
        .unwrap();
        let api = PnpApi::from_manifest(manifest, Arc::clone(&fs), "/path/to/project/.pnp.cjs");

        let json::Value::Array(cases) = suite.get("tests").unwrap() else { continue };
        for case in cases {
            let json::Value::Object(case) = case else { continue };
            let text_of = |key: &str| match case.get(key).unwrap() {
                json::Value::String(value) => value.clone(),
                other => panic!("expected a string, got {other:?}"),
            };
            let (imported, importer, expected, it) =
                (text_of("imported"), text_of("importer"), text_of("expected"), text_of("it"));
            let parent = tspath::combine_paths(&importer, &["fooo"]);

            match api.resolve_to_unqualified(&imported, &parent) {
                Err(err) => {
                    assert_eq!(expected, "error!", "{it}: expected {expected:?}, got {err:?}");
                }
                Ok(resolved) => {
                    assert_ne!(expected, "error!", "{it}: expected an error, got {resolved:?}");
                    assert_eq!(resolved, expected, "{it}");
                }
            }
            checked += 1;
        }
    }

    assert_eq!(checked, 17, "the expectations fixture has cases the run did not check");
}

#[test]
fn resolves_package_locations_and_subpaths() {
    let api = test_pnp_api();

    assert_eq!(
        api.resolve_to_unqualified("dep", "/path/to/project/packages/app/index.ts").unwrap(),
        "/path/to/project/.yarn/cache/dep"
    );
    assert_eq!(
        api.resolve_to_unqualified("dep/dist/index.js", "/path/to/project/packages/app/index.ts")
            .unwrap(),
        "/path/to/project/.yarn/cache/dep/dist/index.js"
    );
    assert_eq!(
        api.resolve_to_unqualified("dep/dist/", "/path/to/project/packages/app/index.ts").unwrap(),
        "/path/to/project/.yarn/cache/dep/dist"
    );
}

#[test]
fn rejects_specifiers_the_manifest_does_not_declare() {
    let api = test_pnp_api();
    let app_file = "/path/to/project/packages/app/index.ts";

    // Not a dependency of the package that owns the file, and no fallback declares it either.
    // Not a dependency of the package that owns the file, and no fallback declares it either: the
    // workspace is a dependency tree root, which is its own diagnosis.
    let err = api.resolve_to_unqualified("other-pkg", app_file).unwrap_err();
    assert_eq!(err.message.code, 20003, "{err:?}");

    // A Node builtin the dependency tree root does not declare. The third argument names the
    // package the specifier was reached through.
    let err = api.resolve_to_unqualified("fs", app_file).unwrap_err();
    assert_eq!(err.message.code, 20001, "{err:?}");
    assert_eq!(
        err.message.text,
        "Your application tried to access '{0}'. While this module is usually interpreted as a Node builtin, your resolver is running inside a non-Node resolution context where such builtins are ignored. Since '{0}' isn't otherwise declared in your dependencies, this makes the require call ambiguous and unsound.\n\nRequired package: {0}{1}\nRequired by: {2}"
    );
    assert_eq!(err.args, ["fs", "fs", "", app_file]);
    // A subpath is still the builtin: the message names the specifier it was reached through.
    let err = api.resolve_to_unqualified("fs/promises", app_file).unwrap_err();
    assert_eq!(err.args[2], "fs (via \"fs/promises\")", "{err:?}");
}

#[test]
fn resolves_through_the_fallback_pool_and_honors_exclusions() {
    let api = test_pnp_api();

    // "pool-pkg" is not declared by the app workspace, only by the project root.
    assert_eq!(
        api.resolve_to_unqualified("pool-pkg", "/path/to/project/packages/app/index.ts").unwrap(),
        "/path/to/project/.yarn/cache/pool-pkg"
    );

    // The same lookup from an excluded package must fail instead of falling back.
    let err = api
        .resolve_to_unqualified("pool-pkg", "/path/to/project/packages/excluded/index.ts")
        .unwrap_err();
    assert_eq!(err.message.code, 20005, "{err:?}");
}

#[test]
fn ignored_paths_and_discarded_locations_do_not_resolve() {
    let api = test_pnp_api();

    // ignorePatternData makes the path unmanaged, so PnP reports that it does not resolve it.
    assert_eq!(
        api.find_locator("/path/to/project/ignored/file.ts").unwrap(),
        None
    );
    assert_eq!(
        api.resolve_to_unqualified("dep", "/path/to/project/ignored/file.ts").unwrap(),
        ""
    );

    // A discarded location is not attributed to its package: the innermost package that owns the
    // path is the workspace the discarded location sits in.
    let locator = api.find_locator("/path/to/project/packages/app/hidden/file.ts").unwrap().unwrap();
    assert_eq!((locator.name.as_str(), locator.reference.as_str()), ("app", "workspace:."));

    // A path outside the manifest's directory belongs to no package of the tree.
    let err = api.find_locator("/elsewhere/file.ts").unwrap_err();
    assert_eq!(err.message.code, 20006, "{err:?}");
    assert_eq!(err.args, ["../../../elsewhere/file.ts"]);
    assert_eq!(err.message.text, "no package found for path '{0}'");
}

#[test]
fn reports_dependency_relationships() {
    let api = test_pnp_api();
    let app_file = "/path/to/project/packages/app/index.ts";
    let dep_file = "/path/to/project/.yarn/cache/dep/index.js";
    let types_file = "/path/to/project/.yarn/cache/types-dep/index.d.ts";

    assert!(api.is_importable(app_file, dep_file));
    assert!(api.is_in_pnp_module(dep_file, app_file));
    assert!(api.is_in_pnp_module(types_file, app_file));
    // The dependency does not declare the workspace, and a package does not import itself.
    assert!(!api.is_importable(dep_file, app_file));
    assert!(!api.is_in_pnp_module(app_file, app_file));
}

#[test]
fn collects_type_roots_and_appends_them_to_the_node_modules_ones() {
    let api = test_pnp_api();
    let app_directory = "/path/to/project/packages/app/src";
    let options = CompilerOptions::default();

    assert_eq!(
        api.get_pnp_type_roots(app_directory),
        ["/path/to/project/.yarn/cache"]
    );
    assert_eq!(
        api.append_pnp_type_roots(&[], app_directory, &options, false),
        (vec!["/path/to/project/.yarn/cache".to_string()], false)
    );
    assert_eq!(
        api.append_pnp_type_roots(&["/node_modules/@types".to_string()], app_directory, &options, true),
        (
            vec![
                "/node_modules/@types".to_string(),
                "/path/to/project/.yarn/cache".to_string()
            ],
            true
        )
    );
}

#[test]
fn parses_bare_identifiers() {
    let api = test_pnp_api();

    assert_eq!(
        api.parse_bare_identifier("pkg").unwrap(),
        ("pkg".to_string(), String::new())
    );
    assert_eq!(
        api.parse_bare_identifier("@scope/pkg").unwrap(),
        ("@scope/pkg".to_string(), String::new())
    );
    assert_eq!(
        api.parse_bare_identifier("pkg/a/b/c/index.js").unwrap(),
        ("pkg".to_string(), "/a/b/c/index.js".to_string())
    );
    assert_eq!(
        api.parse_bare_identifier("@scope/pkg/a/b/c/index.js").unwrap(),
        ("@scope/pkg".to_string(), "/a/b/c/index.js".to_string())
    );

    let err = api.parse_bare_identifier("").unwrap_err();
    assert_eq!(err.message.code, 20007, "{err:?}");
    let err = api.parse_bare_identifier("@scope").unwrap_err();
    assert_eq!(err.message.code, 20008, "{err:?}");
}

#[test]
fn reports_controlled_failures_for_unusable_manifests() {
    let fs = vfstest::from_map(
        [
            // A loader script whose payload was edited away.
            ("/project/manual/.pnp.cjs", "module.exports = {};"),
            // A payload that is not JSON.
            ("/project/bad-json/.pnp.cjs", "const RAW_RUNTIME_STATE = '{';"),
            // JSON that is not an object.
            ("/project/not-object/.pnp.data.json", "[1, 2, 3]"),
            // Valid JSON of the wrong shape.
            (
                "/project/partial/.pnp.data.json",
                r#"{"packageRegistryData": ["nope", ["a"], ["b", ["ref", 42]], ["ok", [["ref", {"packageLocation": 7}]]]]}"#,
            ),
        ],
        true,
    );

    let err = parse_manifest_from_path(&fs, "/project/manual").unwrap_err();
    assert!(err.contains("failed to locate the PnP data payload"), "{err}");
    let err = parse_manifest_from_path(&fs, "/project/bad-json").unwrap_err();
    assert!(err.starts_with("failed to parse JSON PnP data"), "{err}");
    let err = parse_manifest_from_path(&fs, "/project/not-object").unwrap_err();
    assert!(err.starts_with("failed to parse JSON PnP data"), "{err}");
    let err = parse_manifest_from_path(&fs, "/project/absent").unwrap_err();
    assert!(err.starts_with("failed to read file"), "{err}");

    // The wrong shapes are skipped, so the manifest parses to what it could read.
    let manifest = parse_manifest_from_path(&fs, "/project/partial").unwrap();
    let api = PnpApi::from_manifest(
        manifest,
        Arc::new(vfstest::from_map::<&str, &str>([], true)),
        "/project/partial/.pnp.cjs",
    );
    assert_eq!(api.get_manifest_path(), "/project/partial/.pnp.data.json");
}

#[test]
fn prefers_the_pnp_data_json_beside_the_loader_script() {
    let fs = vfstest::from_map(
        [
            (
                "/project/.pnp.data.json",
                r#"{"packageRegistryData": [["", [["", {"packageLocation": "./", "packageDependencies": [["pkg", "npm:1.0.0"]], "linkType": "SOFT"}]]], ["pkg", [["npm:1.0.0", {"packageLocation": "./json-pkg/", "packageDependencies": [], "linkType": "HARD"}]]]]}"#,
            ),
            (
                "/project/.pnp.cjs",
                &manifest_script(
                    r#"{"packageRegistryData": [["", [["", {"packageLocation": "./from-script/", "packageDependencies": [["pkg", "npm:2.0.0"]], "linkType": "SOFT"}]]]]}"#,
                ),
            ),
            ("/project/index.ts", "export {};"),
        ],
        true,
    );

    let api = init_pnp_api(Arc::new(fs), "/project/index.ts").expect("manifest");
    // The two manifests record the same dependency at different locations, so the resolved path
    // says which of them was read.
    assert_eq!(
        api.resolve_to_unqualified("pkg", "/project/index.ts").unwrap(),
        "/project/json-pkg"
    );
}

#[test]
fn finds_the_closest_manifest_and_refreshes_it() {
    let fs = vfstest::from_map(
        [
            (
                "/project/.pnp.cjs",
                &manifest_script(
                    r#"{"packageRegistryData": [["", [["", {"packageLocation": "./", "packageDependencies": [["pkg", "npm:1.0.0"]], "linkType": "SOFT"}]]], ["pkg", [["npm:1.0.0", {"packageLocation": "./first/", "packageDependencies": [], "linkType": "HARD"}]]]]}"#,
                ),
            ),
            ("/project/src/index.ts", &"export {};".to_string()),
            (
                "/elsewhere/.pnp.cjs",
                &manifest_script(r#"{"packageRegistryData": []}"#),
            ),
            ("/elsewhere/src/index.ts", &"export {};".to_string()),
        ],
        true,
    );

    let api = init_pnp_api(Arc::new(fs), "/project/src/index.ts").expect("manifest");
    assert_eq!(api.get_manifest_path(), "/project/.pnp.cjs");
    assert_eq!(
        api.resolve_to_unqualified("pkg", "/project/src/index.ts").unwrap(),
        "/project/first"
    );

    // The closest manifest is the one above the file, not any other project's.
    let other =
        init_pnp_api(Arc::new(vfstest::from_map::<&str, &str>([], true)), "/project/src/index.ts");
    assert!(other.is_none());

    assert!(is_pnp_loader_file("/project/.pnp.cjs"));
    assert!(is_pnp_loader_file("/project/.pnp.data.json"));
    assert!(!is_pnp_loader_file("/project/other.pnp.cjs"));
}

#[test]
fn reads_the_nearest_data_manifest_without_running_a_loader() {
    let fs = vfstest::from_map(
        [
            ("/repo/.pnp.cjs", "throw new Error('wrong installation')"),
            ("/repo/child/.pnp.data.json", TEST_MANIFEST),
        ],
        true,
    );
    let api = init_pnp_api(Arc::new(fs), "/repo/child/src").expect("split manifest");
    assert_eq!(api.get_manifest_path(), "/repo/child/.pnp.data.json");
    assert!(api.manages("/repo/child/src"));
    assert!(!api.manages("/repo/child/ignored/subdir"));
    assert!(!api.manages("/repo"));
    assert!(!api.manages("/repo/sibling/src"));
}

#[test]
fn inline_payload_decodes_one_layer_of_escapes() {
    let script = r#"const RAW_RUNTIME_STATE = '{\
  "ignorePatternData": "^ignored\\\\.dir/",\
  "comment": "folder\'s name"\
}'; throw new Error('do not run this loader');"#;
    let fs = vfstest::from_map(
        [
            ("/repo/.pnp.cjs", script),
            ("/bad/.pnp.cjs", "const RAW_RUNTIME_STATE = '{}"),
        ],
        true,
    );
    assert!(extract_pnp_data_string_from_path(&fs, "/bad/.pnp.cjs").is_err());
    let api = init_pnp_api(Arc::new(fs), "/repo").unwrap();
    assert!(api.is_path_ignored("/repo/ignored.dir/index.ts"));
    assert!(!api.is_path_ignored("/repo/ignored-dir/index.ts"));
}

#[test]
fn init_pnp_project_wraps_the_filesystem_and_the_api() {
    let fs: Arc<dyn FS> = Arc::new(vfstest::from_map(
        [
            (
                "/project/.pnp.cjs",
                &manifest_script(
                    r#"{"packageRegistryData": [["", [["", {"packageLocation": "./", "packageDependencies": [["pkg", "npm:1.0.0"]], "linkType": "SOFT"}]]], ["pkg", [["npm:1.0.0", {"packageLocation": "./.yarn/cache/pkg/", "packageDependencies": [], "linkType": "HARD"}]]]]}"#,
                ),
            ),
            ("/project/index.ts", &"export {};".to_string()),
        ],
        true,
    ));

    let (overlay, api) = init_pnp_project(Arc::clone(&fs), "/project/index.ts").expect("manifest");
    assert_eq!(
        api.resolve_to_unqualified("pkg", "/project/index.ts").unwrap(),
        "/project/.yarn/cache/pkg"
    );
    // The overlay answers ordinary paths from the file system it wraps, as the entrypoints rely on.
    assert_eq!(overlay.read_file("/project/index.ts").as_deref(), Some("export {};"));
    assert!(overlay.file_exists("/project/.pnp.cjs"));

    assert!(init_pnp_project(fs, "/elsewhere/index.ts").is_none());
}

#[test]
fn refresh_manifest_rereads_the_loader_script() {
    let directory = std::env::temp_dir().join(format!("tsrs-pnp-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let manifest_path = directory.join(".pnp.cjs");
    let project = directory.to_string_lossy().into_owned();
    let file = format!("{project}/index.ts");
    let first = manifest_script(
        r#"{"packageRegistryData": [["", [["", {"packageLocation": "./", "packageDependencies": [["pkg", "npm:1.0.0"]], "linkType": "SOFT"}]]], ["pkg", [["npm:1.0.0", {"packageLocation": "./first/", "packageDependencies": [], "linkType": "HARD"}]]]]}"#,
    );
    let second = manifest_script(
        r#"{"packageRegistryData": [["", [["", {"packageLocation": "./", "packageDependencies": [["pkg", "npm:1.0.0"]], "linkType": "SOFT"}]]], ["pkg", [["npm:1.0.0", {"packageLocation": "./second/", "packageDependencies": [], "linkType": "HARD"}]]]]}"#,
    );
    std::fs::write(&manifest_path, &first).unwrap();

    let mut api = init_pnp_api(Arc::new(osvfs::fs()), &file).expect("manifest");
    assert_eq!(api.resolve_to_unqualified("pkg", &file).unwrap(), format!("{project}/first"));

    std::fs::write(&manifest_path, &second).unwrap();
    assert_eq!(
        api.resolve_to_unqualified("pkg", &file).unwrap(),
        format!("{project}/first"),
        "the API must serve the manifest it last read"
    );

    // The refresh the project snapshots perform keeps the original API on the manifest it had and
    // hands the callers the new one.
    let refreshed = api.refreshed().unwrap();
    assert_eq!(
        refreshed.resolve_to_unqualified("pkg", &file).unwrap(),
        format!("{project}/second")
    );
    assert_eq!(
        api.resolve_to_unqualified("pkg", &file).unwrap(),
        format!("{project}/first"),
        "refreshed must not change the receiver"
    );

    api.refresh_manifest().unwrap();
    assert_eq!(api.resolve_to_unqualified("pkg", &file).unwrap(), format!("{project}/second"));

    // A refresh that cannot read the manifest leaves the previous one in place.
    std::fs::write(&manifest_path, "module.exports = {};").unwrap();
    assert!(api.refresh_manifest().is_err());
    assert_eq!(api.resolve_to_unqualified("pkg", &file).unwrap(), format!("{project}/second"));

    std::fs::remove_dir_all(directory).unwrap();
}

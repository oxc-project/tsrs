use tsrs_core::json::Value;

#[test]
fn exact_literals_by_object_identity() {
    let raw = br#"{"snapshot":9007199254740993,"inner":{"snapshot":9007199254740992},"list":[{"snapshot":9007199254740995}]}"#;
    let Ok(decoded) = tsrs_api_transport::strictjson::decode(raw) else { panic!("valid") };
    let root = decoded.value;
    let _g = tsrs_api::predecode::enter_request(raw, decoded.lexemes, &root);
    assert_eq!(tsrs_api::predecode::exact_u64(&root, "snapshot"), Some(9_007_199_254_740_993));
    let Value::Object(o) = &root else { unreachable!() };
    assert_eq!(
        tsrs_api::predecode::exact_u64(o.get("inner").unwrap(), "snapshot"),
        Some(9_007_199_254_740_992)
    );
    let Value::Array(list) = o.get("list").unwrap() else { unreachable!() };
    assert_eq!(tsrs_api::predecode::exact_u64(&list[0], "snapshot"), Some(9_007_199_254_740_995));
    // A copy outside the tree has no recorded literal.
    let copy = o.get("inner").unwrap().clone();
    assert_eq!(tsrs_api::predecode::exact_u64(&copy, "snapshot"), None);
}

#[test]
fn raw_values_by_pointer() {
    let raw = br#"{"requests":[{"method":"a","params":{"x":1e3}},{"par\u0061ms": {"snapshot":9007199254740993} ,"method":"b"}]}"#;
    assert_eq!(
        tsrs_api::predecode::raw_value_at(raw, "/requests/0/params"),
        Some(&br#"{"x":1e3}"#[..])
    );
    assert_eq!(
        tsrs_api::predecode::raw_value_at(raw, "/requests/1/params"),
        Some(&br#"{"snapshot":9007199254740993}"#[..])
    );
    assert_eq!(tsrs_api::predecode::raw_value_at(raw, "/requests/2/params"), None);
    assert_eq!(tsrs_api::predecode::raw_value_at(raw, "/requests/0/nope"), None);
    let params = tsrs_api::predecode::batch_params(raw);
    assert_eq!(params.len(), 2);
    assert_eq!(params[0].as_deref(), Some(&br#"{"x":1e3}"#[..]));
    assert_eq!(params[1].as_deref(), Some(&br#"{"snapshot":9007199254740993}"#[..]));
    assert_eq!(
        tsrs_api::predecode::batch_params(br#"{"requests":[1,{"method":"ping"},null]}"#),
        vec![None, None, None]
    );
}

/// `COMPILER_OPTIONS_FIELDS` lists every non-Tristate field of the pinned core.CompilerOptions, in its order.
#[test]
fn compiler_options_fields_match_go() {
    let source =
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../ts-ref/tsc/internal/core/options_generated.go");
    let Ok(source) = std::fs::read_to_string(source) else { return };
    let start = source.find("type CompilerOptions struct {").unwrap();
    let body = &source[start..start + source[start..].find("\n}").unwrap()];
    let go: Vec<(String, String)> = body
        .lines()
        .filter_map(|line| {
            let (decl, tag) = line.trim().split_once("`json:\"")?;
            let name = tag.split([',', '"']).next()?;
            let go_type = decl.split_once(char::is_whitespace)?.1.trim();
            if go_type == "Tristate" {
                return None;
            }
            let go_type = go_type.trim_start_matches('*').replace(", ", ",");
            let qualified = match go_type.as_str() {
                "JsxEmit"
                | "ModuleKind"
                | "ModuleResolutionKind"
                | "ModuleDetectionKind"
                | "NewLineKind"
                | "ScriptTarget" => format!("core.{go_type}"),
                "[]PluginImport" => "[]core.PluginImport".to_string(),
                _ => go_type,
            };
            Some((name.to_string(), qualified))
        })
        .collect();
    let ours: Vec<(String, String)> = tsrs_api::predecode::COMPILER_OPTIONS_FIELDS
        .iter()
        .map(|&(name, go_type)| (name.to_string(), go_type.to_string()))
        .collect();
    assert_eq!(ours, go);
}

/// Decode errors of core.CompilerOptions params, as the pinned Go server reports them.
#[test]
fn compiler_options_decode_errors_match_go() {
    tsrs_compiler::with_session(|db| {
        let dir = crate::common::TempDir::new("optdecode");
        let s = crate::common::server(db, &dir.dir(), false);
        let prefix = "api: invalid request: failed to unmarshal *api.CompilerOptionsParams: json: ";
        for (options, error) in [
            (
                r#"{"module":"nodenext"}"#,
                r#"cannot unmarshal JSON string into Go core.ModuleKind within "/compilerOptions/module""#,
            ),
            (
                r#"{"target":true}"#,
                r#"cannot unmarshal JSON boolean into Go core.ScriptTarget within "/compilerOptions/target""#,
            ),
            (
                r#"{"target":"y","module":"x"}"#,
                r#"cannot unmarshal JSON string into Go core.ScriptTarget within "/compilerOptions/target""#,
            ),
            (
                r#"{"module":1.5}"#,
                r#"cannot unmarshal JSON number 1.5 into Go core.ModuleKind within "/compilerOptions/module": invalid syntax"#,
            ),
            (
                r#"{"module":2147483648}"#,
                r#"cannot unmarshal JSON number 2147483648 into Go core.ModuleKind within "/compilerOptions/module": value out of range"#,
            ),
            (
                r#"{"maxNodeModuleJsDepth":1e+30}"#,
                r#"cannot unmarshal JSON number 1e+30 into Go int within "/compilerOptions/maxNodeModuleJsDepth": invalid syntax"#,
            ),
            (
                r#"{"checkers":"2"}"#,
                r#"cannot unmarshal JSON string into Go int within "/compilerOptions/checkers""#,
            ),
            (
                r#"{"typeRoots":"x"}"#,
                r#"cannot unmarshal JSON string into Go []tspath.RootedDirectoryPath within "/compilerOptions/typeRoots""#,
            ),
            (
                r#"{"rootDirs":[true]}"#,
                r#"cannot unmarshal JSON boolean into Go tspath.RootedDirectoryPath within "/compilerOptions/rootDirs/0""#,
            ),
            (
                r#"{"lib":[null,1]}"#,
                r#"cannot unmarshal JSON number into Go string within "/compilerOptions/lib/1""#,
            ),
            (
                r#"{"configFilePath":3}"#,
                r#"cannot unmarshal JSON number into Go tspath.RootedFilePath within "/compilerOptions/configFilePath""#,
            ),
            (
                r#"{"project":[]}"#,
                r#"cannot unmarshal JSON array into Go tspath.RootedPath within "/compilerOptions/project""#,
            ),
            (
                r#"{"mapRoot":1}"#,
                r#"cannot unmarshal JSON number into Go tspath.SourceMapLocation within "/compilerOptions/mapRoot": JSON value must be string type"#,
            ),
            (
                r#"{"paths":[]}"#,
                r#"cannot unmarshal into Go collections.OrderedMap[string,[]string] within "/compilerOptions/paths": cannot unmarshal non-object JSON value into Map"#,
            ),
            (
                r#"{"paths":{"a":"b","c":1}}"#,
                r#"cannot unmarshal JSON string into Go []string within "/compilerOptions/paths/a""#,
            ),
            (
                r#"{"paths":{"a":[1]}}"#,
                r#"cannot unmarshal JSON number into Go string within "/compilerOptions/paths/a/0""#,
            ),
            (
                r#"{"plugins":1}"#,
                r#"cannot unmarshal JSON number into Go []core.PluginImport within "/compilerOptions/plugins""#,
            ),
            (
                r#"{"plugins":[1]}"#,
                r#"cannot unmarshal JSON number into Go core.PluginImport within "/compilerOptions/plugins/0""#,
            ),
            (
                r#"{"plugins":[{"name":1}]}"#,
                r#"cannot unmarshal JSON number into Go string within "/compilerOptions/plugins/0/name""#,
            ),
        ] {
            let e = crate::common::call_err(
                &s,
                "getEffectiveTypeRoots",
                &format!(r#"{{"compilerOptions":{options}}}"#),
            );
            assert_eq!(e, format!("{prefix}{error}"), "{options}");
        }
        for options in [
            r#"{"strict":"yes","incremental":1,"Module":"x","noSuchOption":1}"#,
            r#"{"module":null,"mapRoot":null,"paths":{"a":null,"b":[null]},"plugins":[null,{},{"name":null}]}"#,
            r#"{"module":-1,"checkers":-1,"types":[null]}"#,
        ] {
            crate::common::call(
                &s,
                "getEffectiveTypeRoots",
                &format!(r#"{{"compilerOptions":{options}}}"#),
            );
        }
    });
}

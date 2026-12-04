// session.go handleGetEffectiveTypeRoots / handleGetTsBuildInfoEmitOutputFilePath / handleParseCommandLine /
// handleReadConfigFile / handleParseConfigFileTextToJson /
// handleParseJsonConfigFileContent / handleParseConfigFile and proto.go NewConfigFileResponse /
// toProtocolJSONValue / jsonValueToAny.

use std::sync::Arc;

use tsrs_core::collections::OrderedMap;
use tsrs_core::json::{JsonMap, Value};
use tsrs_core::tspath;
use tsrs_tsoptions::gojson;
use tsrs_tsoptions::{CompilerOptionsValue, ParseConfigHost, ParsedCommandLine};
use tsrs_vfs::FS;

use crate::diagnostics::{diagnostic_response, diagnostic_responses};
use crate::handler::{ApiError, ApiResult};
use crate::session::Session;
use crate::wire::{Obj, Params, strings};

/// `tsoptions.ParseConfigHost` over the session's base filesystem (Go passes the `SnapshotHost`).
pub(crate) struct ApiParseConfigHost {
    pub fs: Arc<dyn FS>,
    pub cwd: String,
}

impl ParseConfigHost for ApiParseConfigHost {
    fn fs(&self) -> &dyn FS {
        &*self.fs
    }
    fn get_current_directory(&self) -> &str {
        &self.cwd
    }
}

/// Go `toProtocolJSONValue` composed with `json.Marshal` of the resulting `any`.
fn options_value_to_json(v: &CompilerOptionsValue) -> Value {
    match v {
        CompilerOptionsValue::Null | CompilerOptionsValue::NilArray => Value::Null,
        CompilerOptionsValue::Bool(b) => Value::Bool(*b),
        CompilerOptionsValue::Float(f) => Value::Number(*f),
        CompilerOptionsValue::Int(i) => Value::Number(*i as f64),
        CompilerOptionsValue::String(s) => Value::String(s.clone()),
        CompilerOptionsValue::Array(a) => {
            Value::Array(a.iter().map(options_value_to_json).collect())
        }
        CompilerOptionsValue::StringArray(a) => strings(a.iter().cloned()),
        CompilerOptionsValue::Object(m) => {
            let mut o = JsonMap::new();
            o.extend(m.iter().map(|(k, v)| (k.clone(), options_value_to_json(v))));
            Value::Object(o)
        }
        CompilerOptionsValue::EmptyStruct => Value::Object(JsonMap::new()),
        CompilerOptionsValue::Tristate(t) => match t {
            tsrs_core::Tristate::Unknown => Value::Null,
            tsrs_core::Tristate::False => Value::Bool(false),
            tsrs_core::Tristate::True => Value::Bool(true),
        },
        CompilerOptionsValue::ModuleKind(x) => Value::Number(x.value() as f64),
        CompilerOptionsValue::ModuleResolutionKind(x) => Value::Number(x.value() as f64),
        CompilerOptionsValue::ModuleDetectionKind(x) => Value::Number(*x as i32 as f64),
        CompilerOptionsValue::ScriptTarget(x) => Value::Number(x.value() as f64),
        CompilerOptionsValue::JsxEmit(x) => Value::Number(x.value() as f64),
        CompilerOptionsValue::NewLineKind(x) => Value::Number(*x as i32 as f64),
        // toProtocolJSONValue: watch enums are shifted to the public (TS5) numbering.
    }
}

/// Go `jsonValueToAny`: numbers are float64, arrays `[]any`, objects ordered maps.
fn json_to_options_value(v: &Value) -> CompilerOptionsValue {
    match v {
        Value::Null => CompilerOptionsValue::Null,
        Value::Bool(b) => CompilerOptionsValue::Bool(*b),
        Value::Integer(n) => CompilerOptionsValue::Float(*n as f64),
        Value::Number(n) => CompilerOptionsValue::Float(*n),
        Value::String(s) => CompilerOptionsValue::String(s.clone()),
        Value::Array(a) => {
            CompilerOptionsValue::Array(a.iter().map(json_to_options_value).collect())
        }
        Value::Object(o) => {
            let mut m = OrderedMap::default();
            m.extend(o.iter().map(|(k, v)| (k.to_string(), json_to_options_value(v))));
            CompilerOptionsValue::Object(m)
        }
    }
}

/// Go `NewConfigFileResponse`.
pub(crate) fn config_file_response(parsed: &ParsedCommandLine) -> Value {
    let mut compile_on_save = parsed.compile_on_save;
    if compile_on_save.is_none()
        && let CompilerOptionsValue::Object(raw) = &parsed.raw
        && let Some(CompilerOptionsValue::Bool(b)) = raw.get("compileOnSave")
    {
        compile_on_save = Some(*b);
    }
    let options = match parsed.compiler_options() {
        Some(o) => gojson::compiler_options_to_go_json(&o),
        None => Value::Null,
    };
    let refs = parsed.project_references();
    let raw = options_value_to_json(&parsed.raw);
    Obj::new()
        .set("fileNames", strings(parsed.file_names().iter().cloned()))
        .set("options", options)
        // `omitzero`: a nil slice is omitted, an empty one is `[]`.
        .set_opt(
            "projectReferences",
            (!parsed.project_references_is_nil()).then(|| {
                Value::Array(refs.iter().map(gojson::project_reference_to_go_json).collect())
            }),
        )
        .set_omitempty(
            "typeAcquisition",
            parsed.type_acquisition().map_or(Value::Null, gojson::type_acquisition_to_go_json),
        )
        .set_omitempty("compileOnSave", compile_on_save.map_or(Value::Null, Value::Bool))
        .set_omitempty("raw", raw)
        .set("errors", diagnostic_responses(&parsed.errors))
        .build()
}

// rooted_path.go:29 `ToRootedPath`, which Go's `tspath.ToRootedFilePath` calls, with the assertions that
// `tspath::to_rooted_path` does not port: where Go panics this returns the panic's value, which Go's server recovers
// as the error `panic: <value>` and its stack.
fn to_rooted_file_path(path: &str, current_directory: &str) -> Result<String, &'static str> {
    if path.is_empty() {
        return Err("path must not be empty");
    }
    if has_rooted_url_suffix(path) {
        return Err("path must not contain a URL query or fragment");
    }
    if is_relative(path) && has_url_root(current_directory) && path.contains(['?', '#']) {
        return Err("relative URL path must not contain a query or fragment");
    }
    // path.go:409 `getNormalizedAbsolutePathFromDirectory`: unlike `tspath::get_normalized_absolute_path`, it appends
    // to the directory as given, so a backslash there stays an ordinary character.
    let joined = if tspath::get_root_length(path) == 0 && !current_directory.is_empty() {
        append_path_to_directory(current_directory, &tspath::normalize_slashes(path))
    } else {
        tspath::normalize_slashes(path)
    };
    let normalized = tspath::get_normalized_absolute_path_from_normalized_slashes(joined);
    if matches!(tspath::get_encoded_root_length(&normalized), tspath::EncodedRootLength::Relative)
        || has_rooted_url_suffix(&normalized)
    {
        return Err("path must be rooted");
    }
    Ok(tspath::ensure_rooted_path_root_separator(normalized))
}

fn is_relative(path: &str) -> bool {
    matches!(tspath::get_encoded_root_length(path), tspath::EncodedRootLength::Relative)
}

// rooted_path.go:106
fn has_rooted_url_suffix(path: &str) -> bool {
    has_url_root(path)
        && path.split_once("://").is_some_and(|(_, after_scheme)| after_scheme.contains(['?', '#']))
}

// rooted_path.go:114
fn has_url_root(path: &str) -> bool {
    matches!(tspath::get_encoded_root_length(path), tspath::EncodedRootLength::Url(_))
        && path.contains("://")
}

// The `tspath.Rooted*Path` methods that Go's `GetEffectiveTypeRoots` and `GetBuildInfoFileName` call. The API passes
// those functions the compiler options exactly as the client sent them (`CompilerOptionsParams` decodes straight into
// `core.CompilerOptions`), so unlike the compiler's own options they can be relative or unnormalized, and these keep
// Go's text operations and its assertions: an `Err` is the value Go panics with.

// rooted_path.go:212 `RootedPath.Directory`, and path.go:267 `getDirectoryPathFromNormalized`, which is the same.
fn directory_of(path: &str) -> &str {
    let root_length = tspath::get_root_length(path);
    if root_length == path.len() {
        return path;
    }
    let path = tspath::remove_trailing_directory_separator(path);
    &path[..path.rfind('/').map_or(root_length, |i| i.max(root_length))]
}

// path.go:887 `getBaseFileNameFromNormalized`
fn base_name_of(path: &str) -> &str {
    if tspath::get_root_length(path) == path.len() {
        return "";
    }
    let path = tspath::remove_trailing_directory_separator(path);
    &path[path.rfind('/').map_or(0, |i| i + 1).max(tspath::get_root_length(path))..]
}

// rooted_path.go:895
fn append_path_to_directory(directory: &str, path: &str) -> String {
    if tspath::has_trailing_directory_separator(directory) {
        format!("{directory}{path}")
    } else {
        format!("{directory}/{path}")
    }
}

// rooted_path.go:856
fn can_append_path_without_normalization(path: &str) -> bool {
    is_normalized_slashes_relative_path(path)
        && !tspath::has_relative_path_segment(path)
        && !tspath::has_trailing_directory_separator(path)
}

// rooted_path.go:862
fn is_normalized_slashes_relative_path(path: &str) -> bool {
    !path.is_empty() && is_relative(path) && !path.contains('\\')
}

// rooted_path.go:872 `appendPathWithLeadingDotSegments`
fn append_path_with_leading_dot_segments(directory: &str, path: &str) -> Option<String> {
    let mut directory = directory;
    let mut rest = path;
    loop {
        if let Some(after) = rest.strip_prefix("./") {
            rest = after;
        } else if let Some(after) = rest.strip_prefix("../") {
            let parent = directory_of(directory);
            if parent == directory {
                return None;
            }
            directory = parent;
            rest = after;
        } else {
            break;
        }
    }
    if rest.len() == path.len() || !can_append_path_without_normalization(rest) {
        return None;
    }
    Some(append_path_to_directory(directory, rest))
}

// rooted_path.go:818 `rootedFilePathFromResolved`
fn rooted_from_resolved(path: String) -> Result<String, String> {
    if has_rooted_url_suffix(&path) {
        return Err("path must not contain a URL query or fragment".to_string());
    }
    Ok(path)
}

// rooted_path.go:727 `RootedDirectoryPath.ResolveFile`, and `ResolveDirectory` (rooted_path.go:787), which takes the
// same steps.
fn resolve_path(directory: &str, path: &str) -> Result<String, String> {
    if directory.is_empty() {
        return Err("cannot resolve from an empty directory name".to_string());
    }
    if path.is_empty() {
        return Ok(directory.to_string());
    }
    if is_relative(path) && has_url_root(directory) && path.contains(['?', '#']) {
        return Err("relative URL path must not contain a query or fragment".to_string());
    }
    if can_append_path_without_normalization(path) {
        return rooted_from_resolved(append_path_to_directory(directory, path));
    }
    if is_normalized_slashes_relative_path(path) {
        if let Some(resolved) = append_path_with_leading_dot_segments(directory, path) {
            return rooted_from_resolved(resolved);
        }
        return rooted_from_resolved(tspath::get_normalized_absolute_path_from_normalized_slashes(
            append_path_to_directory(directory, path),
        ));
    }
    to_rooted_file_path(path, directory).map_err(str::to_string)
}

// rooted_path.go:749 `RootedDirectoryPath.ResolveRelativeFile`
fn resolve_relative_file(directory: &str, path: &str) -> Result<String, String> {
    if directory.is_empty() {
        return Err("cannot resolve from an empty directory name".to_string());
    }
    if path.is_empty() {
        return Ok(directory.to_string());
    }
    if has_url_root(directory) && path.contains(['?', '#']) {
        return Err("relative URL path must not contain a query or fragment".to_string());
    }
    // relative_path.go:70 `requiresResolution`
    if path == ".." || path.starts_with("../") || tspath::has_trailing_directory_separator(path) {
        return to_rooted_file_path(path, directory).map_err(str::to_string);
    }
    rooted_from_resolved(append_path_to_directory(directory, path))
}

// rooted_path.go:86 `TryRootedPathFromNormalized`
fn is_rooted_and_normalized(path: &str) -> bool {
    if has_rooted_url_suffix(path) {
        return false;
    }
    let root_length = tspath::get_root_length(path);
    !(path.is_empty()
        || root_length == 0
        || path.contains('\\')
        || root_length < path.len() && path.as_bytes()[root_length] == b'/'
        || tspath::has_relative_path_segment(&path[root_length..])
        || path.len() == root_length && !tspath::has_trailing_directory_separator(path)
        || path.len() > root_length && tspath::has_trailing_directory_separator(path))
}

// rooted_path.go:293 `FileNameStem.AppendSuffix`, for a suffix without a directory separator.
fn append_suffix(stem: &str, suffix: &str) -> Result<String, String> {
    if stem.is_empty() && !suffix.is_empty() {
        return Err("cannot append a suffix to an empty file name".to_string());
    }
    let result = format!("{stem}{suffix}");
    if !result.is_empty() && !is_rooted_and_normalized(&result) {
        return Err(format!("path must be rooted and normalized: {result}"));
    }
    Ok(result)
}

// compileroptions.go:129 `CompilerOptions.GetEffectiveTypeRoots`
fn effective_type_roots(
    options: &tsrs_core::CompilerOptions,
    current_directory: &str,
) -> Result<Vec<String>, String> {
    if let Some(type_roots) = &options.type_roots {
        return Ok(type_roots.clone());
    }
    let mut directory = if options.config_file_path.is_empty() {
        if current_directory.is_empty() {
            return Err(
                "cannot get effective type roots without a config file path or current directory"
                    .to_string(),
            );
        }
        current_directory
    } else {
        directory_of(&options.config_file_path)
    };
    // rooted_path.go:825 `ForEachAncestorDirectory`
    let mut type_roots = Vec::new();
    loop {
        type_roots.push(resolve_path(directory, "node_modules/@types")?);
        let parent = directory_of(directory);
        if parent == directory {
            return Ok(type_roots);
        }
        directory = parent;
    }
}

// outputpaths.go:269 `GetBuildInfoFileName`
fn build_info_file_name(
    options: &tsrs_core::CompilerOptions,
    use_case_sensitive_file_names: bool,
) -> Result<String, String> {
    if !options.is_incremental() && !options.build.is_true() {
        return Ok(String::new());
    }
    if !options.ts_build_info_file.is_empty() {
        return Ok(options.ts_build_info_file.clone());
    }
    let config_file_name = &options.config_file_path;
    if config_file_name.is_empty() {
        return Ok(String::new());
    }
    let build_info_file_name = if options.out_dir.is_empty() {
        config_file_name.clone()
    } else if options.root_dir.is_empty() {
        resolve_path(&options.out_dir, base_name_of(config_file_name))?
    } else {
        // relative_path.go:76 `RelativePathFromDirectory`
        match tspath::relative_path_from_path(
            &options.root_dir,
            config_file_name,
            use_case_sensitive_file_names,
        ) {
            Some(relative_path) => resolve_relative_file(&options.out_dir, &relative_path)?,
            None => config_file_name.clone(),
        }
    };
    append_suffix(
        tspath::remove_file_extension(&build_info_file_name),
        tspath::EXTENSION_TS_BUILD_INFO,
    )
}

impl Session {
    pub(crate) fn handle_get_effective_type_roots(&self, p: Params) -> ApiResult<Value> {
        let options = crate::raw_options::compiler_options_from_json(p.get("compilerOptions"))?;
        let roots = effective_type_roots(&options, self.current_directory())
            .map_err(|panic| ApiError::internal(format!("panic: {panic}")))?;
        Ok(strings(roots))
    }

    pub(crate) fn handle_get_ts_build_info_emit_output_file_path(
        &self,
        p: Params,
    ) -> ApiResult<Value> {
        let options = crate::raw_options::compiler_options_from_json(p.get("compilerOptions"))?;
        let path = build_info_file_name(&options, self.use_case_sensitive_file_names())
            .map_err(|panic| ApiError::internal(format!("panic: {panic}")))?;
        if path.is_empty() {
            return Ok(Value::Null);
        }
        Ok(Value::String(path))
    }

    pub(crate) fn handle_parse_command_line(&self, p: Params) -> ApiResult<Value> {
        let command_line = p.strings("commandLine")?;
        Ok(config_file_response(&tsrs_tsoptions::parse_command_line(
            &command_line,
            &self.parse_config_host,
        )))
    }

    pub(crate) fn handle_read_config_file(&self, p: Params) -> ApiResult<Value> {
        let file = p.document("file")?;
        let config_file_name = file.to_absolute_file_name(self.current_directory());
        let Some(content) = self.base_fs().read_file(&config_file_name) else {
            let diag = tsrs_ast::new_compiler_diagnostic(
                &tsrs_diagnostics::CANNOT_READ_FILE_0,
                &[&config_file_name],
            );
            return Ok(Obj::new()
                .set("config", Value::Object(JsonMap::new()))
                .set("error", diagnostic_response(diag))
                .build());
        };
        let (config, errors) = tsrs_tsoptions::parse_config_file_text_to_json(
            &config_file_name,
            self.to_path(&config_file_name),
            &content,
        );
        Ok(Obj::new()
            .set("config", options_value_to_json(&config))
            .set_opt("error", errors.first().map(|&d| diagnostic_response(d)))
            .build())
    }

    pub(crate) fn handle_parse_config_file_text_to_json(&self, p: Params) -> ApiResult<Value> {
        let json_text = p.str("jsonText")?;
        let file_name = to_rooted_file_path(p.str("fileName")?, self.current_directory())
            .map_err(|value| ApiError::internal(format!("panic: {value}")))?;
        let (config, errors) = tsrs_tsoptions::parse_config_file_text_to_json(
            &file_name,
            self.to_path(&file_name),
            json_text,
        );
        Ok(Obj::new()
            .set("config", options_value_to_json(&config))
            .set_opt("error", errors.first().map(|&d| diagnostic_response(d)))
            .build())
    }

    pub(crate) fn handle_parse_json_config_file_content(&self, p: Params) -> ApiResult<Value> {
        let has_dir = p.has("configDirectory");
        let has_name = p.has("configFileName");
        if has_dir == has_name {
            return Err(ApiError::client(
                "exactly one of configDirectory or configFileName is required",
            ));
        }
        let cwd = self.current_directory();
        let (base_path, config_file_name) = if has_dir {
            (tspath::get_normalized_absolute_path(p.str("configDirectory")?, cwd), String::new())
        } else {
            let name = p.document("configFileName")?.to_absolute_file_name(cwd);
            (tspath::get_directory_path(&name), name)
        };
        let parsed = tsrs_tsoptions::parse_json_config_file_content(
            json_to_options_value(p.get("json")),
            &self.parse_config_host,
            &base_path,
            None,
            &config_file_name,
            &[],
            None,
        );
        Ok(config_file_response(&parsed))
    }

    pub(crate) fn handle_parse_config_file(&self, p: Params) -> ApiResult<Value> {
        let file = p.document("file")?;
        let config_file_name = file.to_absolute_file_name(self.current_directory());
        let Some(content) = self.base_fs().read_file(&config_file_name) else {
            return Err(ApiError::client(format!("could not read file {config_file_name:?}")));
        };
        let config_dir = tspath::get_directory_path(&config_file_name);
        let source = tsrs_tsoptions::new_tsconfig_source_file_from_file_path(
            &config_file_name,
            self.to_path(&config_file_name),
            &content,
        );
        let parsed = tsrs_tsoptions::parse_json_source_file_config_file_content(
            source,
            &self.parse_config_host,
            &config_dir,
            None,
            None,
            &config_file_name,
            &[],
            None,
        );
        Ok(config_file_response(&parsed))
    }
}

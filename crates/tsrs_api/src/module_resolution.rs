// Port of tsc/internal/api/module_resolution.go (static + callback module resolvers, createModuleResolver /
// releaseModuleResolver / resolveModuleName) and tsc/internal/module/staticresolver.go.

use std::collections::hash_map::Entry;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use rustc_hash::FxHashMap;
use tsrs_core::context::Context;
use tsrs_core::json::{self, Value};
use tsrs_core::tspath::{self, Path};
use tsrs_core::{CompilerOptions, ModuleKind, P, ResolutionMode, alloc_str};
use tsrs_module::{
    DiagAndArgs, ResolutionData, ResolutionHost, ResolvedModule, ResolvedProjectReference,
    ResolvedTypeReferenceDirective, Resolver, ResolverOptions,
};
use tsrs_project::ModuleResolverFactory;
use tsrs_vfs::FS;

use crate::handler::{ApiError, ApiResult, ClientConn};
use crate::resolution::type_ref_response;
use crate::session::Session;
use crate::wire::{DocumentIdentifier, Obj, Params, b, s, strings};

#[derive(Clone, PartialEq, Eq, Hash)]
struct StaticKey {
    module_name: String,
    directory: Option<Path>,
    mode: Option<ResolutionMode>,
}

/// Go `module.StaticResolutions`.
pub struct StaticResolutions {
    fallback_to_resolver: bool,
    entries: FxHashMap<StaticKey, StaticResult>,
    current_directory: String,
    use_case_sensitive_file_names: bool,
}

impl StaticResolutions {
    fn lookup(
        &self,
        module_name: &str,
        containing_directory: &str,
        mode: ResolutionMode,
    ) -> Option<&StaticResult> {
        let directory = tspath::to_path(
            containing_directory,
            &self.current_directory,
            self.use_case_sensitive_file_names,
        );
        let m = module_name.to_string();
        let keys = [
            StaticKey {
                module_name: m.clone(),
                directory: Some(directory.clone()),
                mode: Some(mode),
            },
            StaticKey { module_name: m.clone(), directory: Some(directory), mode: None },
            StaticKey { module_name: m.clone(), directory: None, mode: Some(mode) },
            StaticKey { module_name: m, directory: None, mode: None },
        ];
        keys.iter().find_map(|k| self.entries.get(k))
    }
}

fn unresolved(db: tsrs_ast::Db<'_>) -> P<'_, ResolvedModule<'_>> {
    P::new(db, ResolvedModule::default())
}

/// Go `module.StaticResolver`.
struct StaticResolver<'db, 'a> {
    db: tsrs_ast::Db<'db>,
    fallback: Box<dyn Resolver<'db> + 'a>,
    resolutions: Arc<StaticResolutions>,
}

impl<'db> Resolver<'db> for StaticResolver<'db, '_> {
    fn resolve_module_name(
        &self,
        module_name: &str,
        containing_file: &str,
        mode: ResolutionMode,
        redirected: Option<&dyn ResolvedProjectReference<'db>>,
    ) -> Result<(P<'db, ResolvedModule<'db>>, Vec<DiagAndArgs>), String> {
        if let Some(r) =
            self.resolutions.lookup(module_name, &tspath::get_directory_path(containing_file), mode)
        {
            return Ok((r.resolve(self.db), Vec::new()));
        }
        if !self.resolutions.fallback_to_resolver {
            return Ok((unresolved(self.db), Vec::new()));
        }
        self.fallback.resolve_module_name(module_name, containing_file, mode, redirected)
    }
    fn resolve_module_name_from_directory(
        &self,
        module_name: &str,
        dir: &str,
        mode: ResolutionMode,
    ) -> Result<(P<'db, ResolvedModule<'db>>, Vec<DiagAndArgs>), String> {
        if let Some(r) = self.resolutions.lookup(module_name, dir, mode) {
            return Ok((r.resolve(self.db), Vec::new()));
        }
        if !self.resolutions.fallback_to_resolver {
            return Ok((unresolved(self.db), Vec::new()));
        }
        self.fallback.resolve_module_name_from_directory(module_name, dir, mode)
    }
    fn resolve_type_reference_directive(
        &self,
        name: &str,
        containing_file: &str,
        mode: ResolutionMode,
        redirected: Option<&dyn ResolvedProjectReference<'db>>,
    ) -> (P<'db, ResolvedTypeReferenceDirective<'db>>, Vec<DiagAndArgs>) {
        self.fallback.resolve_type_reference_directive(name, containing_file, mode, redirected)
    }
    fn get_resolution_data(&self) -> Arc<ResolutionData<'db>> {
        self.fallback.get_resolution_data()
    }
}

/// Go `moduleResolverRegistration`.
pub(crate) struct ModuleResolverRegistration {
    id: u64,
    compiler_options: CompilerOptions,
    resolutions: Option<Arc<StaticResolutions>>,
    callback: String,
}

/// Session-owned module resolver state.
#[derive(Default)]
pub(crate) struct ModuleResolvers<'db> {
    next_id: Arc<AtomicU64>,
    registrations: Arc<Mutex<FxHashMap<u64, Arc<ModuleResolverRegistration>>>>,
    next_context_id: Arc<AtomicU64>,
    /// Go `programResolutionContexts`: resolvers live while a program is being built with a callback resolver.
    contexts: Mutex<FxHashMap<u64, Arc<ProgramResolutionContext<'db>>>>,
}

impl ModuleResolvers<'_> {
    pub(crate) fn fork<'a>(&self) -> ModuleResolvers<'a> {
        ModuleResolvers {
            next_id: Arc::clone(&self.next_id),
            registrations: Arc::clone(&self.registrations),
            next_context_id: Arc::clone(&self.next_context_id),
            contexts: Mutex::default(),
        }
    }

    pub(crate) fn building(&self, id: u64) -> bool {
        self.contexts.lock().unwrap().contains_key(&id)
    }
}

pub(crate) struct ProgramResolutionContext<'db> {
    options: ResolverOptionsTemplate<'db>,
    resolvers: Mutex<FxHashMap<u64, Arc<dyn Resolver<'db> + 'db>>>,
}

/// The parts of `module.ResolverOptions` needed to build another resolver for the same program.
#[derive(Clone)]
struct ResolverOptionsTemplate<'db> {
    host: tsrs_module::ResolverHost<'db, 'db>,
    typings_location: String,
    project_name: String,
    extra_extensions: Vec<String>,
    mapped_project_sources: Option<Arc<tsrs_module::MappedProjectSources>>,
    content_mapper_file_matcher: Option<Arc<dyn tsrs_module::ContentMapperFileMatcher>>,
}

impl<'db> ResolverOptionsTemplate<'db> {
    fn from(o: &ResolverOptions<'db, 'db>) -> Self {
        ResolverOptionsTemplate {
            host: o.host.clone(),
            typings_location: o.typings_location.clone(),
            project_name: o.project_name.clone(),
            extra_extensions: o.extra_extensions.clone(),
            mapped_project_sources: o.mapped_project_sources.clone(),
            content_mapper_file_matcher: o.content_mapper_file_matcher.clone(),
        }
    }
    fn with_options(&self, compiler_options: P<'db, CompilerOptions>) -> ResolverOptions<'db, 'db> {
        let mut o = ResolverOptions::with_host(self.host.clone(), compiler_options);
        o.typings_location.clone_from(&self.typings_location);
        o.project_name.clone_from(&self.project_name);
        o.extra_extensions.clone_from(&self.extra_extensions);
        o.mapped_project_sources.clone_from(&self.mapped_project_sources);
        o.content_mapper_file_matcher.clone_from(&self.content_mapper_file_matcher);
        o
    }
}

/// Arc-shareable resolver (programs take a `Box<dyn Resolver>`; contexts keep a shared handle).
struct SharedResolver<'db>(Arc<dyn Resolver<'db> + 'db>);

impl<'db> Resolver<'db> for SharedResolver<'db> {
    fn resolve_module_name(
        &self,
        a: &str,
        b: &str,
        c: ResolutionMode,
        d: Option<&dyn ResolvedProjectReference<'db>>,
    ) -> Result<(P<'db, ResolvedModule<'db>>, Vec<DiagAndArgs>), String> {
        self.0.resolve_module_name(a, b, c, d)
    }
    fn resolve_module_name_from_directory(
        &self,
        a: &str,
        b: &str,
        c: ResolutionMode,
    ) -> Result<(P<'db, ResolvedModule<'db>>, Vec<DiagAndArgs>), String> {
        self.0.resolve_module_name_from_directory(a, b, c)
    }
    fn resolve_type_reference_directive(
        &self,
        a: &str,
        b: &str,
        c: ResolutionMode,
        d: Option<&dyn ResolvedProjectReference<'db>>,
    ) -> (P<'db, ResolvedTypeReferenceDirective<'db>>, Vec<DiagAndArgs>) {
        self.0.resolve_type_reference_directive(a, b, c, d)
    }
    fn get_resolution_data(&self) -> Arc<ResolutionData<'db>> {
        self.0.get_resolution_data()
    }
}

/// Go `callbackModuleResolver`: asks the client, falling back for type reference directives.
struct CallbackResolver<'db, 'a> {
    db: tsrs_ast::Db<'db>,
    registration: Arc<ModuleResolverRegistration>,
    conn: Arc<dyn ClientConn>,
    current_directory: String,
    snapshot: u64,
    context_id: u64,
    fallback: Box<dyn Resolver<'db> + 'a>,
}

/// The cleanup callback owns this registration. Dropping the callback also unregisters it
/// if the build fails or unwinds before normal cleanup.
struct ContextRelease<'db> {
    session: Weak<Session<'db>>,
    id: u64,
}

impl Drop for ContextRelease<'_> {
    fn drop(&mut self) {
        if let Some(s) = self.session.upgrade() {
            // May run while unwinding, where a poisoned lock must not panic again.
            s.module_resolvers
                .contexts
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&self.id);
        }
    }
}

impl<'db> CallbackResolver<'db, '_> {
    fn resolve(
        &self,
        module_name: &str,
        containing_directory: &str,
        mode: ResolutionMode,
    ) -> Result<(P<'db, ResolvedModule<'db>>, Vec<DiagAndArgs>), String> {
        let params = Obj::new()
            .set("moduleName", s(module_name))
            .set("containingDirectory", s(containing_directory))
            .set("resolutionMode", Value::Number(mode.value() as f64))
            .set_opt("snapshot", (self.snapshot != 0).then(|| Value::Number(self.snapshot as f64)))
            .set_opt(
                "inProgressSnapshot",
                (self.context_id != 0).then(|| Value::Number(self.context_id as f64)),
            )
            .build();
        let text = json::marshal(&params)?;
        let result = self
            .conn
            .call(&self.registration.callback, &text)
            .map_err(|e| format!("resolveModuleName callback failed: {e}"))?;
        if result.is_empty() || result == "null" {
            return Ok((unresolved(self.db), Vec::new()));
        }
        let v = json::unmarshal(&result)
            .map_err(|e| format!("invalid resolveModuleName callback result: {e}"))?;
        let r = StaticResult::parse(&v, &self.current_directory)
            .map_err(|e| format!("invalid resolveModuleName callback result: {e}"))?
            .resolve(self.db);
        Ok((r, Vec::new()))
    }
}

impl<'db> Resolver<'db> for CallbackResolver<'db, '_> {
    fn resolve_module_name(
        &self,
        module_name: &str,
        containing_file: &str,
        mode: ResolutionMode,
        _redirected: Option<&dyn ResolvedProjectReference<'db>>,
    ) -> Result<(P<'db, ResolvedModule<'db>>, Vec<DiagAndArgs>), String> {
        self.resolve(module_name, &tspath::get_directory_path(containing_file), mode)
    }
    fn resolve_module_name_from_directory(
        &self,
        module_name: &str,
        dir: &str,
        mode: ResolutionMode,
    ) -> Result<(P<'db, ResolvedModule<'db>>, Vec<DiagAndArgs>), String> {
        self.resolve(module_name, dir, mode)
    }
    fn resolve_type_reference_directive(
        &self,
        name: &str,
        containing_file: &str,
        mode: ResolutionMode,
        redirected: Option<&dyn ResolvedProjectReference<'db>>,
    ) -> (P<'db, ResolvedTypeReferenceDirective<'db>>, Vec<DiagAndArgs>) {
        self.fallback.resolve_type_reference_directive(name, containing_file, mode, redirected)
    }
    fn get_resolution_data(&self) -> Arc<ResolutionData<'db>> {
        self.fallback.get_resolution_data()
    }
}

// Registration data is owned by the client handle. Only the selected result
// needs to be copied into a program or a temporary request graph.
#[derive(Default)]
struct StaticResult {
    resolved_file_name: Option<String>,
    original_path: String,
    name: String,
    sub_module_name: String,
    version: String,
    peer_dependencies: String,
}

impl StaticResult {
    fn parse(v: &Value, cwd: &str) -> ApiResult<Self> {
        let p = Params(v);
        if matches!(v, Value::Null) || !p.has("resolvedFileName") {
            return Ok(Self::default());
        }
        let abs = |key: &str| -> ApiResult<String> {
            let d = DocumentIdentifier::parse(p.get(key), key)?;
            Ok(tspath::get_normalized_absolute_path(&d.to_absolute_file_name(cwd), cwd))
        };
        let mut result =
            Self { resolved_file_name: Some(abs("resolvedFileName")?), ..Self::default() };
        if p.has("originalPath") {
            result.original_path = abs("originalPath")?;
        }
        if p.has("packageId") {
            let pkg = Params(p.get("packageId"));
            pkg.str("name")?.clone_into(&mut result.name);
            pkg.str("subModuleName")?.clone_into(&mut result.sub_module_name);
            pkg.str("version")?.clone_into(&mut result.version);
            pkg.str("peerDependencies")?.clone_into(&mut result.peer_dependencies);
        }
        Ok(result)
    }
    fn resolve<'db>(&self, db: tsrs_ast::Db<'db>) -> P<'db, ResolvedModule<'db>> {
        let Some(name) = self.resolved_file_name.as_deref() else { return unresolved(db) };
        let original = if self.original_path.is_empty() { name } else { &self.original_path };
        let r = tsrs_module::ResolvedModuleBuilder {
            package_id: tsrs_module::PackageId {
                name: alloc_str(db, &self.name),
                sub_module_name: alloc_str(db, &self.sub_module_name),
                version: alloc_str(db, &self.version),
                peer_dependencies: alloc_str(db, &self.peer_dependencies),
            },
            is_external_library_import: original.contains("/node_modules/"),
            extension: tspath::try_get_extension_from_path(name),
            resolved_file_name: alloc_str(db, name),
            original_path: alloc_str(db, &self.original_path),
            is_custom_resolution: true,
            ..Default::default()
        };
        P::new(db, r.finish(db))
    }
}

fn mode_from(v: &Value, what: &str) -> ApiResult<Option<ResolutionMode>> {
    match v {
        Value::Null => Ok(None),
        Value::Number(n) => {
            let mode = match *n as i64 {
                0 => ModuleKind::NONE,
                1 => ModuleKind::COMMON_JS,
                99 => ModuleKind::ES_NEXT,
                x => {
                    return Err(ApiError::client(format!("{what} has invalid resolutionMode {x}")));
                }
            };
            Ok(Some(mode))
        }
        _ => Err(ApiError::invalid_request(format!("{what}: resolutionMode must be a number"))),
    }
}

/// Go `parseResolutionMode`.
fn parse_resolution_mode(mode: &Value) -> ApiResult<ResolutionMode> {
    let value = match mode {
        Value::Null => return Ok(ModuleKind::NONE),
        Value::Number(n) => ModuleKind(*n as i32),
        _ => return Err(ApiError::invalid_request("resolutionMode must be a number")),
    };
    if value != ModuleKind::NONE && value != ModuleKind::COMMON_JS && value != ModuleKind::ESM {
        return Err(ApiError::client(format!("invalid resolutionMode {value:?}")));
    }
    Ok(value)
}

/// Go `moduleResolutionTraceToStrings`.
fn module_resolution_trace_to_strings(trace: &[DiagAndArgs]) -> Vec<String> {
    trace
        .iter()
        .map(|t| {
            tsrs_diagnostics::localize(Some(t.message), tsrs_diagnostics::Key::default(), &t.args)
        })
        .collect()
}

/// Go `NewPackageId` (nil when the package has no name).
pub(crate) fn package_id_response(p: &tsrs_module::PackageId<'_>) -> Option<Value> {
    (!p.name.is_empty()).then(|| {
        Obj::new()
            .set("name", s(p.name))
            .set("subModuleName", s(p.sub_module_name))
            .set("version", s(p.version))
            .set("peerDependencies", s(p.peer_dependencies))
            .build()
    })
}

/// Go `newResolvedModuleResponse`.
pub(crate) fn resolved_module_response(r: &ResolvedModule<'_>) -> Value {
    if !r.is_resolved() {
        return Value::Null;
    }
    let pkg = package_id_response(&r.package_id);
    Obj::new()
        .set("resolvedFileName", s(r.resolved_file_name))
        .set_omitempty("originalPath", s(r.original_path))
        .set("extension", s(r.extension()))
        // encoding/json/v2 `omitempty` keeps `false`.
        .set("resolvedUsingTsExtension", b(r.resolved_using_ts_extension))
        .set("resolvedUsingExtraExtensions", b(r.resolved_using_extra_extensions))
        .set_opt("packageId", pkg)
        .set("isExternalLibraryImport", b(r.is_external_library_import))
        .set_omitempty("alternateResult", s(r.alternate_result))
        .build()
}

/// Go `moduleResolverFactory`.
struct Factory<'db> {
    db: tsrs_ast::Db<'db>,
    registration: Arc<ModuleResolverRegistration>,
    session: std::sync::Weak<Session<'db>>,
    conn: Option<Arc<dyn ClientConn>>,
    current_directory: String,
}

impl<'db> ModuleResolverFactory<'db> for Factory<'db> {
    fn new_resolver(
        &self,
        _ctx: &Context,
        mut options: ResolverOptions<'db, 'db>,
    ) -> (Box<dyn Resolver<'db> + 'db>, Box<dyn FnOnce() + Send + 'db>) {
        let db = self.db;
        options.compiler_options = P::new_owned(db, self.registration.compiler_options.clone());
        let template = ResolverOptionsTemplate::from(&options);
        let mut fallback: Box<dyn Resolver<'db> + 'db> =
            Box::new(tsrs_module::new_resolver(db, options));
        let (Some(conn), false) = (&self.conn, self.registration.callback.is_empty()) else {
            if let Some(res) = &self.registration.resolutions {
                fallback = Box::new(StaticResolver { db, fallback, resolutions: Arc::clone(res) });
            }
            return (fallback, Box::new(|| {}));
        };
        let shared: Arc<dyn Resolver<'db> + 'db> = Arc::from(fallback);
        let context = self.session.upgrade().map(|session| {
            let id = session.module_resolvers.next_context_id.fetch_add(1, Ordering::SeqCst) + 1;
            let mut resolvers = FxHashMap::default();
            resolvers.insert(self.registration.id, Arc::clone(&shared));
            session.module_resolvers.contexts.lock().unwrap().insert(
                id,
                Arc::new(ProgramResolutionContext {
                    options: template,
                    resolvers: Mutex::new(resolvers),
                }),
            );
            ContextRelease { session: Weak::clone(&self.session), id }
        });
        let context_id = context.as_ref().map_or(0, |context| context.id);
        let release = Box::new(move || drop(context));
        let mut resolver: Box<dyn Resolver<'db> + 'db> = Box::new(CallbackResolver {
            db,
            registration: Arc::clone(&self.registration),
            conn: Arc::clone(conn),
            current_directory: self.current_directory.clone(),
            snapshot: 0,
            context_id,
            fallback: Box::new(SharedResolver(shared)),
        });
        if let Some(res) = &self.registration.resolutions {
            resolver =
                Box::new(StaticResolver { db, fallback: resolver, resolutions: Arc::clone(res) });
        }
        (resolver, release)
    }
}

/// `module.ResolutionHost` over a filesystem, for standalone and snapshot-scoped `resolveModuleName`.
struct FsHost {
    fs: Arc<dyn FS>,
    cwd: String,
}

impl ResolutionHost<'_> for FsHost {
    fn fs(&self) -> &dyn FS {
        &*self.fs
    }
    fn get_current_directory(&self) -> &str {
        &self.cwd
    }
}

impl<'db> Session<'db> {
    /// Go `compileModuleResolutionSpec`.
    fn compile_module_resolution_spec(
        &self,
        v: &Value,
    ) -> ApiResult<Option<Arc<StaticResolutions>>> {
        if matches!(v, Value::Null) {
            return Ok(None);
        }
        let p = Params(v);
        p.object()?;
        let cwd = self.current_directory().to_string();
        let fallback = match p.str("fallback")? {
            "resolve" => true,
            "unresolved" => false,
            other => {
                return Err(ApiError::client(format!(
                    "invalid module resolution fallback {other:?}"
                )));
            }
        };
        let mut entries = FxHashMap::default();
        for (i, entry) in p.array("entries")?.iter().enumerate() {
            if matches!(entry, Value::Null) {
                return Err(ApiError::client(format!("module resolution entry {i} is null")));
            }
            let e = Params(entry);
            let module_name = e.str("moduleName")?.to_string();
            if module_name.is_empty() {
                return Err(ApiError::client(format!(
                    "module resolution entry {i} has an empty moduleName"
                )));
            }
            if !e.has("result") {
                return Err(ApiError::client(format!("module resolution entry {i} has no result")));
            }
            let directory = if e.has("containingDirectory") {
                let d =
                    DocumentIdentifier::parse(e.get("containingDirectory"), "containingDirectory")?;
                let dir =
                    tspath::get_normalized_absolute_path(&d.to_absolute_file_name(&cwd), &cwd);
                Some(tspath::to_path(&dir, &cwd, self.use_case_sensitive_file_names()))
            } else {
                None
            };
            let mode = mode_from(e.get("resolutionMode"), &format!("module resolution entry {i}"))?;
            let key = StaticKey { module_name: module_name.clone(), directory, mode };
            match entries.entry(key) {
                Entry::Occupied(_) => {
                    return Err(ApiError::client(format!(
                        "duplicate static module resolution for {module_name:?}"
                    )));
                }
                Entry::Vacant(entry) => {
                    entry.insert(StaticResult::parse(e.get("result"), &cwd)?);
                }
            }
        }
        Ok(Some(Arc::new(StaticResolutions {
            fallback_to_resolver: fallback,
            entries,
            current_directory: cwd,
            use_case_sensitive_file_names: self.use_case_sensitive_file_names(),
        })))
    }

    pub(crate) fn handle_create_module_resolver(&self, p: Params) -> ApiResult<Value> {
        p.object()?;
        // `CreateModuleResolverParams.CompilerOptions` is a `core.CompilerOptions`, not raw options, so path-valued
        // options are kept as given; the client roots them before sending.
        let options = crate::raw_options::compiler_options_from_json(p.get("compilerOptions"))?;
        let resolutions = self.compile_module_resolution_spec(p.get("moduleResolutions"))?;
        let id = self.module_resolvers.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let registration = Arc::new(ModuleResolverRegistration {
            id,
            compiler_options: options,
            resolutions,
            callback: p.str("resolveModuleNameCallback")?.to_string(),
        });
        self.module_resolvers.registrations.lock().unwrap().insert(id, registration);
        Ok(Value::Number(id as f64))
    }

    pub(crate) fn handle_release_module_resolver(&self, p: Params) -> ApiResult<Value> {
        let id = p.u64("resolver")?;
        let removed = self.module_resolvers.registrations.lock().unwrap().remove(&id);
        match removed {
            Some(_) => Ok(Value::Null),
            None => Err(ApiError::client(format!("module resolver {id} not found"))),
        }
    }

    fn registration(&self, id: u64) -> ApiResult<Arc<ModuleResolverRegistration>> {
        self.module_resolvers
            .registrations
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or_else(|| ApiError::client(format!("module resolver {id} not found")))
    }

    /// Go `Session.moduleResolverFactory` for `createPrograms[].options.moduleResolver`.
    pub(crate) fn module_resolver_factory(
        &self,
        id: u64,
    ) -> ApiResult<(Arc<dyn ModuleResolverFactory<'db> + 'db>, u64)> {
        let registration = self.registration(id)?;
        let conn = self.connection();
        if !registration.callback.is_empty() && conn.is_none() {
            return Err(ApiError::client("API connection is not initialized"));
        }
        let factory = Factory {
            db: self.snapshot_host.db,
            registration,
            session: self.weak_self(),
            conn,
            current_directory: self.current_directory().to_string(),
        };
        Ok((Arc::new(factory), id))
    }

    pub(crate) fn handle_resolve_module_name(&self, p: Params) -> ApiResult<Value> {
        let module_name = p.str("moduleName")?;
        if module_name.is_empty() {
            return Err(ApiError::client("moduleName is empty"));
        }
        let mode = parse_resolution_mode(p.get("resolutionMode"))?;
        let cwd = self.current_directory().to_string();
        let dir = p.document("containingDirectory")?;
        let containing_directory =
            tspath::get_normalized_absolute_path(&dir.to_absolute_file_name(&cwd), &cwd);
        self.with_module_resolver_for_request(
            p.u64("resolver")?,
            p.u64("snapshot")?,
            p.u64("inProgressSnapshot")?,
            |resolver| {
                let (resolved, trace) = resolver
                    .resolve_module_name_from_directory(module_name, &containing_directory, mode)
                    .map_err(ApiError::internal)?;
                let trace = module_resolution_trace_to_strings(&trace);
                Ok(Obj::new()
                    .set_omitempty("resolvedModule", resolved_module_response(&resolved))
                    .set_opt("trace", (!trace.is_empty()).then(|| strings(trace)))
                    .build())
            },
        )
    }

    pub(crate) fn handle_resolve_type_reference_directive(&self, p: Params) -> ApiResult<Value> {
        let type_reference_directive_name = p.str("typeReferenceDirectiveName")?;
        if type_reference_directive_name.is_empty() {
            return Err(ApiError::client("typeReferenceDirectiveName is empty"));
        }
        let containing_file = p.document("containingFile")?;
        if matches!(&containing_file, DocumentIdentifier::FileName(f) if f.is_empty()) {
            return Err(ApiError::client("containingFile is empty"));
        }
        let mode = parse_resolution_mode(p.get("resolutionMode"))?;
        let containing_file = containing_file.to_file_name(self.current_directory());
        self.with_module_resolver_for_request(
            p.u64("resolver")?,
            p.u64("snapshot")?,
            p.u64("inProgressSnapshot")?,
            |resolver| {
                let (resolved, trace) = resolver.resolve_type_reference_directive(
                    type_reference_directive_name,
                    &containing_file,
                    mode,
                    None,
                );
                let trace = module_resolution_trace_to_strings(&trace);
                Ok(Obj::new()
                    .set_omitempty(
                        "resolvedTypeReferenceDirective",
                        type_ref_response(Some(resolved)),
                    )
                    .set_opt("trace", (!trace.is_empty()).then(|| strings(trace)))
                    .build())
            },
        )
    }

    /// Go `moduleResolverForRequest`. The resolver can borrow a host that lives on this frame (issue #646), so it
    /// is handed to `f` instead of returned. Convert results to owned JSON while the resolver
    /// still holds the loader regions, even if the program build has already finished.
    fn with_module_resolver_for_request(
        &self,
        id: u64,
        snapshot: u64,
        in_progress_snapshot: u64,
        f: impl for<'request> FnOnce(&dyn Resolver<'request>) -> ApiResult<Value>,
    ) -> ApiResult<Value> {
        let data = self.registration(id)?;
        if snapshot != 0 && in_progress_snapshot != 0 {
            return Err(ApiError::client("snapshot and inProgressSnapshot are mutually exclusive"));
        }
        let cwd = self.current_directory().to_string();

        let request = ResolutionRequest {
            data,
            snapshot,
            in_progress_snapshot,
            conn: self.connection(),
            cwd: cwd.clone(),
        };
        let data = &request.data;
        if in_progress_snapshot != 0 {
            let db = self.snapshot_host.db;
            let ctx =
                self.module_resolvers.contexts.lock().unwrap().get(&in_progress_snapshot).cloned();
            let ctx = ctx.ok_or_else(|| {
                ApiError::client(format!("in-progress snapshot {in_progress_snapshot} not found"))
            })?;
            let mut resolvers = ctx.resolvers.lock().unwrap();
            let r = Arc::clone(resolvers.entry(data.id).or_insert_with(|| {
                Arc::new(tsrs_module::new_resolver(
                    db,
                    ctx.options.with_options(P::new_owned(db, data.compiler_options.clone())),
                )) as Arc<dyn Resolver<'db> + 'db>
            }));
            drop(resolvers);
            return request.run(db, Box::new(SharedResolver(r)), f);
        }
        // This call owns the resolver, its results and its caches. The filesystem
        // of a snapshot remains pinned until the response is serialized.
        let _sd_pin;
        let db = &tsrs_ast::FileStorage::new(64 << 10);
        let mut extra_extensions = Vec::new();
        let mut content_mapper_file_matcher = None;
        let fs: Arc<dyn FS> =
            if snapshot != 0 {
                let sd = self.snapshot_data(snapshot)?;
                let fs = sd.snapshot.fs();
                extra_extensions = sd.snapshot.content_mapper_extensions();
                let config_path = &data.compiler_options.config_file_path;
                if !config_path.is_empty()
                    && let Some(config) = sd.snapshot.config_file_registry.get_config(
                        &tspath::to_path(config_path, "", self.use_case_sensitive_file_names()),
                    )
                {
                    extra_extensions = config.content_mapper_extensions();
                    content_mapper_file_matcher = Some(config.shared_content_mapper_file_matcher());
                }
                _sd_pin = sd;
                fs
            } else {
                self.fs()
            };
        let call_host = FsHost { fs, cwd };
        let mut options =
            ResolverOptions::new(&call_host, P::new_owned(db, data.compiler_options.clone()));
        options.extra_extensions = extra_extensions;
        options.content_mapper_file_matcher = content_mapper_file_matcher;
        request.run(db, Box::new(tsrs_module::new_resolver(db, options)), f)
    }
}

struct ResolutionRequest {
    data: Arc<ModuleResolverRegistration>,
    snapshot: u64,
    in_progress_snapshot: u64,
    conn: Option<Arc<dyn ClientConn>>,
    cwd: String,
}

impl ResolutionRequest {
    fn run<'host, 'db: 'host>(
        self,
        db: tsrs_ast::Db<'db>,
        mut resolver: Box<dyn Resolver<'db> + 'host>,
        f: impl FnOnce(&dyn Resolver<'db>) -> ApiResult<Value>,
    ) -> ApiResult<Value> {
        let Self { data, snapshot, in_progress_snapshot, conn, cwd } = self;
        if !data.callback.is_empty() {
            let conn = conn.ok_or_else(|| ApiError::client("API connection is not initialized"))?;
            resolver = Box::new(CallbackResolver {
                db,
                registration: Arc::clone(&data),
                conn,
                current_directory: cwd,
                snapshot,
                context_id: in_progress_snapshot,
                fallback: resolver,
            });
        }
        if let Some(res) = &data.resolutions {
            resolver =
                Box::new(StaticResolver { db, fallback: resolver, resolutions: Arc::clone(res) });
        }
        f(&*resolver)
    }
}

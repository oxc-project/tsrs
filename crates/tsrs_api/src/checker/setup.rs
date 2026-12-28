// Go `checkerSetup` / `setupChecker` and the response constructors that need snapshot registries
// (`newSymbolResponse`, `newTypeResponse`, `newSignatureResponse`, `newIndexInfoResponse`).

use tsrs_api_codec::{LeasedSource, LeasedSymbol};
use tsrs_ast::{CheckFlags, Node, SourceFile, Symbol, SymbolFlags};
use tsrs_checker::{Checker, IndexInfo, ObjectFlags, Signature, Type, TypeFlags};
use tsrs_compiler::{CheckerHandle, Program};
use tsrs_core::P;
use tsrs_core::context::{CheckerLifetime, with_checker_lifetime};
use tsrs_core::json::Value;
use tsrs_core::stringutil::js_string_for_json;
use tsrs_core::tspath::Path;
use tsrs_project::Handle;

use super::host::{CheckerError, CheckerHost, CheckerResult, SnapshotScope};
use super::json::Obj;
use super::params::{
    DocumentIdentifier, SYMBOL_OWNER_KIND_FILE, SYMBOL_OWNER_KIND_SNAPSHOT, SymbolReference,
};
use super::symbol_index::source_file_symbol;

/// A snapshot + project without a checker (Go `getSnapshotData` + `params.Project`), used by the property
/// handlers that Go serves straight from the registries.
pub(crate) struct SnapshotCtx<'db, 'h> {
    host: &'h dyn CheckerHost<'db>,
    pub(crate) scope: SnapshotScope<'db>,
    pub(crate) project: Handle,
}

impl<'db, 'h> SnapshotCtx<'db, 'h> {
    pub(crate) fn new(
        host: &'h dyn CheckerHost<'db>,
        snapshot: u64,
        project: Handle,
    ) -> CheckerResult<SnapshotCtx<'db, 'h>> {
        let scope = host.snapshot(snapshot)?;
        Ok(SnapshotCtx { host, scope, project })
    }

    /// Go `snapshotData.newSymbolResponse(symbol, canonicalProject)`.
    pub(crate) fn symbol_response(
        &self,
        symbol: P<'db, Symbol<'db>>,
        canonical_project: Handle,
    ) -> CheckerResult<Value> {
        if symbol_owner_file(symbol).is_some() {
            return file_symbol_response(self.host, symbol);
        }
        let (id, project) = self.scope.registry.register_symbol(symbol, canonical_project)?;
        let mut reference = Obj::new();
        reference.num("kind", SYMBOL_OWNER_KIND_SNAPSHOT as f64);
        reference.num("snapshot", self.scope.handle as f64);
        reference.nonzero("project", project.0 as f64);
        reference.num("id", id as f64);
        build_symbol_response(self.host, symbol, reference.build())
    }

    /// Go `snapshotData.newSignatureResponse(projectID, sig)` for a signature produced by `checker_id`.
    pub(crate) fn signature_response(
        &self,
        checker_id: u32,
        sig: P<'db, Signature<'db, 'db>>,
    ) -> CheckerResult<Value> {
        let id = self.scope.registry.register_signature(self.project, checker_id, sig)?;
        let mut o = Obj::new();
        o.num("id", id as f64);
        o.nonzero("flags", sig.flags().bits() as f64);
        if let Some(decl) = sig.declaration() {
            o.str_nonempty("declaration", &self.host.node_handle(decl)?);
        }
        o.ids("typeParameters", sig.type_parameters().iter().map(|t| t.id().0 as f64));
        if !sig.parameters().is_empty() {
            o.set(
                "parameters",
                Value::Array(
                    sig.parameters()
                        .iter()
                        .map(|p| compact_symbol_reference(self.host, *p))
                        .collect::<CheckerResult<_>>()?,
                ),
            );
        }
        if let Some(this) = sig.this_parameter() {
            o.set("thisParameter", compact_symbol_reference(self.host, this)?);
        }
        if let Some(target) = sig.target() {
            o.nonzero("target", target.id().0 as f64);
        }
        Ok(o.build())
    }

    pub(crate) fn resolve_type(
        &self,
        id: u32,
        checker_id: Option<u32>,
    ) -> CheckerResult<P<'db, Type<'db, 'db>>> {
        self.scope.registry.resolve_type(self.project, id, checker_id)
    }

    pub(crate) fn resolve_signature(
        &self,
        id: u64,
        checker_id: Option<u32>,
    ) -> CheckerResult<P<'db, Signature<'db, 'db>>> {
        self.scope.registry.resolve_signature(self.project, id, checker_id)
    }

    /// The API checker that produced the project's registered handles (for responses built without one).
    pub(crate) fn registered_checker_id(&self) -> u32 {
        self.scope.registry.project_checker_id(self.project)
    }

    /// Go `snapshotData.getProject`.
    pub(crate) fn get_project(
        &self,
    ) -> CheckerResult<tsrs_project::dirty::Shared<tsrs_project::Project<'db>>> {
        self.scope
            .snapshot
            .project_collection
            .get_project_by_handle(self.project)
            .ok_or_else(|| CheckerError::client(format!("project {} not found", self.project.0)))
    }

    /// Go `snapshotData.getProgram`.
    pub(crate) fn program(&self) -> CheckerResult<std::sync::Arc<Program<'db>>> {
        let project = self.get_project()?;
        project.get_program().ok_or_else(|| CheckerError::client("project has no program"))
    }
}

/// Go `checkerSetup`. Field order matters: the checker handle is released before the snapshot scope.
pub(crate) struct Setup<'db, 'h> {
    checker: CheckerHandle<'db, 'h>,
    // Dropped after `checker`: the gate is released only once the checker slot is free again.
    lease: super::lease::ApiCheckerLease<'db>,
    pub(crate) checker_id: u32,
    pub(crate) sd: SnapshotCtx<'db, 'h>,
}

impl<'db, 'h> Setup<'db, 'h> {
    /// Go `setupChecker`: resolves snapshot and program and acquires the program's persistent API checker
    /// (`core.CheckerLifetimeAPI`). The checker is exclusive and not reentrant: a handler must acquire it
    /// once and never call back into anything that acquires the API checker again.
    pub(crate) fn new(
        host: &'h dyn CheckerHost<'db>,
        snapshot: u64,
        project: Handle,
    ) -> CheckerResult<Setup<'db, 'h>> {
        let sd = SnapshotCtx::new(host, snapshot, project)?;
        let project = sd.get_project()?;
        let program =
            project.get_program().ok_or_else(|| CheckerError::client("project has no program"))?;
        let lease = super::lease::acquire(program)?;
        let ctx = with_checker_lifetime(&host.context(), CheckerLifetime::API);
        let checker =
            project.checker_pool.as_ref().expect("project checker pool").get_checker(&ctx, None);
        let checker_id = checker.owner_id();
        Ok(Setup { checker, lease, checker_id, sd })
    }

    pub(crate) fn c(&mut self) -> &mut Checker<'db, 'db> {
        &mut self.checker
    }

    pub(crate) fn program(&self) -> &Program<'db> {
        &self.lease.program
    }

    fn symbol_response(&self, symbol: P<'db, Symbol<'db>>) -> CheckerResult<Value> {
        self.sd.symbol_response(symbol, self.sd.project)
    }

    pub(crate) fn opt_symbol_response(
        &self,
        symbol: Option<P<'db, Symbol<'db>>>,
    ) -> CheckerResult<Value> {
        symbol.map_or(Ok(Value::Null), |s| self.symbol_response(s))
    }

    pub(crate) fn symbols_response(&self, symbols: &[P<'db, Symbol<'db>>]) -> CheckerResult<Value> {
        Ok(Value::Array(
            symbols.iter().map(|s| self.symbol_response(*s)).collect::<CheckerResult<_>>()?,
        ))
    }

    pub(crate) fn signature_response(
        &self,
        sig: P<'db, Signature<'db, 'db>>,
    ) -> CheckerResult<Value> {
        self.sd.signature_response(self.checker_id, sig)
    }

    fn register_type(&self, t: P<'db, Type<'db, 'db>>) -> CheckerResult<u32> {
        self.sd.scope.registry.register_type(self.sd.project, self.checker_id, t)
    }

    fn register_opt_type(&self, t: Option<P<'db, Type<'db, 'db>>>) -> CheckerResult<u32> {
        t.map_or(Ok(0), |t| self.register_type(t))
    }

    /// Go `snapshotData.newTypeResponse(projectID, t, checker)`.
    pub(crate) fn type_response(&mut self, t: P<'db, Type<'db, 'db>>) -> CheckerResult<Value> {
        let id = self.register_type(t)?;
        let mut o = type_response_base(t, id);
        if let Some(symbol) = t.symbol() {
            o.set("symbol", compact_symbol_reference(self.sd.host, symbol)?);
        }
        if let Some(alias_symbol) = t.alias().and_then(|a| a.symbol()) {
            o.set("aliasSymbol", compact_symbol_reference(self.sd.host, alias_symbol)?);
        }
        if t.object_flags().intersects(ObjectFlags::Mapped) {
            let mapped = t.as_mapped_type();
            tsrs_checker::MappedType::resolve_components(&mut self.checker, t);
            let tp = self.register_opt_type(mapped.type_parameter())?;
            let ct = self.register_opt_type(mapped.constraint_type())?;
            let nt = self.register_opt_type(mapped.name_type())?;
            let tt = self.register_opt_type(mapped.template_type())?;
            o.nonzero("typeParameter", tp as f64);
            o.nonzero("constraintType", ct as f64);
            o.nonzero("nameType", nt as f64);
            o.nonzero("templateType", tt as f64);
        }
        if t.flags().intersects(TypeFlags::Conditional)
            && let Some(node) = t.as_conditional_type().root().and_then(|root| root.node())
        {
            o.set("conditionalRootNode", Value::String(self.sd.host.node_handle(node)?));
        }
        if tsrs_checker::is_tuple_type_target(t) {
            let infos = t.as_tuple_type().element_infos();
            if infos.iter().any(|info| info.labeled_declaration().is_some()) {
                let decls = infos
                    .iter()
                    .map(|info| {
                        info.labeled_declaration()
                            .map_or(Ok(String::new()), |d| self.sd.host.node_handle(d))
                            .map(Value::String)
                    })
                    .collect::<CheckerResult<_>>()?;
                o.set("labeledElementDeclarations", Value::Array(decls));
            }
        }
        Ok(o.build_ordered(TYPE_RESPONSE_FIELD_ORDER))
    }

    pub(crate) fn opt_type_response(
        &mut self,
        t: Option<P<'db, Type<'db, 'db>>>,
    ) -> CheckerResult<Value> {
        t.map_or(Ok(Value::Null), |t| self.type_response(t))
    }

    pub(crate) fn types_response(
        &mut self,
        types: &[P<'db, Type<'db, 'db>>],
    ) -> CheckerResult<Value> {
        let mut out = Vec::with_capacity(types.len());
        out = types.iter().try_fold(out, |mut out, t| {
            out.push(self.type_response(*t)?);

            Ok::<_, CheckerError>(out)
        })?;
        Ok(Value::Array(out))
    }

    /// Go `checkerSetup.newIndexInfoResponse`.
    pub(crate) fn index_info_response(
        &mut self,
        info: P<'db, IndexInfo<'db, 'db>>,
    ) -> CheckerResult<Value> {
        let mut o = Obj::new();
        o.set("keyType", self.type_response(info.key_type())?);
        o.set("valueType", self.type_response(info.value_type())?);
        o.set("isReadonly", Value::Bool(info.is_readonly()));
        if let Some(decl) = info.declaration() {
            o.str_nonempty("declaration", &self.sd.host.node_handle(decl)?);
        }
        Ok(o.build())
    }

    pub(crate) fn resolve_type(&self, id: u32) -> CheckerResult<P<'db, Type<'db, 'db>>> {
        self.sd.resolve_type(id, Some(self.checker_id))
    }

    pub(crate) fn resolve_signature(&self, id: u64) -> CheckerResult<P<'db, Signature<'db, 'db>>> {
        self.sd.resolve_signature(id, Some(self.checker_id))
    }

    /// Go `checkerSetup.resolveSymbolHandle`.
    pub(crate) fn resolve_symbol(&self, r: &SymbolReference) -> CheckerResult<P<'db, Symbol<'db>>> {
        resolve_symbol_for_program(&self.sd, self.program(), r)
    }

    pub(crate) fn source_file(
        &self,
        file: &DocumentIdentifier,
    ) -> CheckerResult<P<'db, SourceFile<'db>>> {
        self.program()
            .get_source_file(&file.to_file_name(self.program().get_current_directory()))
            .ok_or_else(|| {
                CheckerError::client(format!("source file not found: {}", file.display()))
            })
    }

    pub(crate) fn resolve_node(&self, handle: &str) -> CheckerResult<P<'db, Node<'db>>> {
        super::host::resolve_program_node(self.sd.host, self.program(), handle)
    }

    /// Go `checkerSetup.resolveLocation`: a node handle, or file + UTF-16 position, or nothing.
    pub(crate) fn resolve_location(
        &self,
        handle: &str,
        file: Option<&DocumentIdentifier>,
        position: Option<u32>,
    ) -> CheckerResult<Option<P<'db, Node<'db>>>> {
        if !handle.is_empty() {
            return self.resolve_node(handle).map(Some);
        }
        if let (Some(file), Some(position)) = (file, position) {
            let source_file = self.source_file(file)?;
            return Ok(Some(touching_property_name_at_utf16(source_file, position)));
        }
        Ok(None)
    }
}

/// `astnav.GetTouchingPropertyName(file, positionMap.UTF16ToUTF8(position))`.
pub(crate) fn touching_property_name_at_utf16<'db>(
    source_file: P<'db, SourceFile<'db>>,
    position: u32,
) -> P<'db, Node<'db>> {
    let utf8 = source_file.get_position_map().utf16_to_utf8(position);
    tsrs_astnav::get_touching_property_name(source_file, utf8)
}

/// Go `symbolOwnerFile`.
pub(crate) fn symbol_owner_file<'db>(
    symbol: P<'db, Symbol<'db>>,
) -> Option<P<'db, SourceFile<'db>>> {
    if symbol.flags().intersects(SymbolFlags::Transient) {
        return None;
    }
    let file = tsrs_ast::get_source_file_of_symbol(symbol)?;
    if file.is_content_mapped() {
        return None;
    }
    Some(file)
}

fn file_reference(descriptor: Value, id: u64) -> Value {
    let mut reference = Obj::new();
    reference.num("kind", SYMBOL_OWNER_KIND_FILE as f64);
    reference.set("file", descriptor);
    reference.num("id", id as f64);
    reference.build()
}

/// Go `newFileSymbolResponse`.
pub fn file_symbol_response<'db>(
    host: &dyn CheckerHost<'db>,
    symbol: P<'db, Symbol<'db>>,
) -> CheckerResult<Value> {
    let file = symbol_owner_file(symbol).expect("Expected a file-owned symbol");
    let reference = file_reference(
        host.source_file_descriptor(file)?,
        tsrs_api_codec::file_symbol_id(file, symbol),
    );
    build_symbol_response(host, symbol, reference)
}

/// Serialize a symbol directly from its lease. All node handles and descriptors come from
/// that AST, without passing any internal pointers to host callbacks.
pub(crate) fn leased_file_symbol_response<'db>(
    symbol: LeasedSymbol<'db, '_>,
) -> CheckerResult<Value> {
    let file = symbol.owner().ok_or_else(|| {
        CheckerError::client("symbol related to a file-owned symbol is not file-owned")
    })?;
    let reference =
        file_reference(crate::sourcefiles::leased_source_file_descriptor(file), symbol.id());
    let base = symbol_response_base(reference, symbol.name(), symbol.flags(), symbol.check_flags());
    let compact = |related: LeasedSymbol<'db, '_>| {
        compact_reference(related.id(), related.owner().map(LeasedSource::node_id))
    };
    Ok(finish_symbol_response(
        base,
        symbol.declarations().map(Value::String).collect(),
        symbol.value_declaration(),
        symbol.parent().map(compact),
        symbol.export_symbol().map(compact),
    ))
}

/// Go `buildSymbolResponse`.
fn build_symbol_response<'db>(
    host: &dyn CheckerHost<'db>,
    symbol: P<'db, Symbol<'db>>,
    reference: Value,
) -> CheckerResult<Value> {
    let base = symbol_response_base(reference, symbol.name(), symbol.flags(), symbol.check_flags());
    let compact = |related| compact_symbol_reference(host, related);
    Ok(finish_symbol_response(
        base,
        symbol
            .declarations()
            .iter()
            .map(|d| host.node_handle(*d).map(Value::String))
            .collect::<CheckerResult<_>>()?,
        symbol.value_declaration().map(|d| host.node_handle(d)).transpose()?,
        symbol.parent().map(compact).transpose()?,
        symbol.export_symbol().map(compact).transpose()?,
    ))
}

fn symbol_response_base(
    reference: Value,
    name: &str,
    flags: SymbolFlags,
    check_flags: CheckFlags,
) -> Obj {
    let mut o = Obj::new();
    o.set("reference", reference);
    o.set("name", Value::String(tsrs_ast::escape_symbol_name(&js_string_for_json(name))));
    o.num("flags", flags.bits() as f64);
    o.nonzero("checkFlags", check_flags.bits() as f64);
    o
}

fn finish_symbol_response(
    mut o: Obj,
    declarations: Vec<Value>,
    value_declaration: Option<String>,
    parent: Option<Value>,
    export_symbol: Option<Value>,
) -> Value {
    if !declarations.is_empty() {
        o.set("declarations", Value::Array(declarations));
    }
    if let Some(vd) = value_declaration.filter(|s| !s.is_empty()) {
        o.set("valueDeclaration", Value::String(vd));
    }
    if let Some(parent) = parent {
        o.set("parent", parent);
    }
    if let Some(export_symbol) = export_symbol {
        o.set("exportSymbol", export_symbol);
    }
    o.build()
}

/// Go `newSymbolReference` (`CompactSymbolReference`).
fn compact_symbol_reference<'db>(
    host: &dyn CheckerHost<'db>,
    symbol: P<'db, Symbol<'db>>,
) -> CheckerResult<Value> {
    let file = symbol_owner_file(symbol);
    let id = file.map_or_else(
        || tsrs_ast::get_symbol_id(symbol).0,
        |f| tsrs_api_codec::file_symbol_id(f, symbol),
    );
    let node_id = file.map(|f| host.source_file_node_id(f)).transpose()?;
    Ok(compact_reference(id, node_id))
}

fn compact_reference(id: u64, node_id: Option<u64>) -> Value {
    let mut o = Obj::new();
    o.num("id", id as f64);
    if let Some(node_id) = node_id {
        o.set("file", Value::String(node_id.to_string()));
    }
    o.build()
}

/// Go package-level `newTypeResponse(t, id)` (everything except symbol/alias symbol/mapped/tuple labels).
fn type_response_base<'db>(t: P<'db, Type<'db, 'db>>, id: u32) -> Obj {
    let mut o = Obj::new();
    o.num("id", id as f64);
    let flags = t.flags();
    o.num("flags", flags.bits() as f64);
    let mut value = Value::Null;
    let mut object_flags = 0u32;
    let mut is_tuple = false;
    let mut escaped_name = String::new();
    let mut origin = 0u32;
    let mut target = 0u32;
    let mut late = Obj::new();
    if flags.intersects(TypeFlags::Freshable) {
        let lit = t.as_literal_type();
        if flags.intersects(TypeFlags::Literal) {
            value = super::json::literal_value_to_json(lit.value());
        }
        late.nonzero("freshType", lit.fresh_type().map_or(0.0, |f| f.id().0 as f64));
        late.nonzero("regularType", lit.regular_type().map_or(0.0, |r| r.id().0 as f64));
    } else if flags.intersects(TypeFlags::Object) {
        object_flags = go_object_flags(t).bits();
        is_tuple = tsrs_checker::is_tuple_type_exported(t);
        let of = t.object_flags();
        if of.intersects(ObjectFlags::Reference) {
            if tsrs_checker::is_tuple_type_target(t) {
                let tuple = t.as_tuple_type();
                // `elementFlags` is `omitempty`: an empty tuple target omits it (fixedLength/readonly are pointers).
                let element_flags = tuple.element_flags();
                if !element_flags.is_empty() {
                    late.set(
                        "elementFlags",
                        Value::Array(
                            element_flags.iter().map(|f| Value::Number(f.bits() as f64)).collect(),
                        ),
                    );
                }
                late.num("fixedLength", tuple.fixed_length() as f64);
                late.set("readonly", Value::Bool(tuple.is_readonly()));
            }
            target = t.target().map_or(0, |x| x.id().0);
        }
        if of.intersects(ObjectFlags::ClassOrInterface) {
            let iface = t.as_interface_type();
            late.ids("typeParameters", iface.type_parameters().iter().map(|x| x.id().0 as f64));
            late.ids(
                "outerTypeParameters",
                iface.outer_type_parameters().iter().map(|x| x.id().0 as f64),
            );
            late.ids(
                "localTypeParameters",
                iface.local_type_parameters().iter().map(|x| x.id().0 as f64),
            );
            late.nonzero("thisType", iface.this_type().map_or(0.0, |x| x.id().0 as f64));
        }
    } else if flags.intersects(TypeFlags::UniqueESSymbol) {
        escaped_name =
            tsrs_ast::escape_all_internal_symbol_names(t.as_unique_es_symbol_type().name());
    } else if flags.intersects(TypeFlags::UnionOrIntersection) {
        if flags.intersects(TypeFlags::Union) {
            origin = t.as_union_type().origin().map_or(0, |x| x.id().0);
        }
        // types omitted; fetched via separate request
    } else if flags.intersects(TypeFlags::Index) {
        target = t.as_index_type().target().map_or(0, |x| x.id().0);
    } else if flags.intersects(TypeFlags::IndexedAccess) {
        let data = t.as_indexed_access_type();
        late.nonzero("objectType", data.object_type().map_or(0.0, |x| x.id().0 as f64));
        late.nonzero("indexType", data.index_type().map_or(0.0, |x| x.id().0 as f64));
    } else if flags.intersects(TypeFlags::Conditional) {
        let data = t.as_conditional_type();
        late.nonzero("checkType", data.check_type().map_or(0.0, |x| x.id().0 as f64));
        late.nonzero("extendsType", data.extends_type().map_or(0.0, |x| x.id().0 as f64));
    } else if flags.intersects(TypeFlags::Substitution) {
        let data = t.as_substitution_type();
        late.nonzero("baseType", data.base_type().map_or(0.0, |x| x.id().0 as f64));
        late.nonzero("substConstraint", data.subst_constraint().map_or(0.0, |x| x.id().0 as f64));
    } else if flags.intersects(TypeFlags::TemplateLiteral) {
        let texts = t.as_template_literal_type().texts();
        if !texts.is_empty() {
            late.set(
                "texts",
                Value::Array(
                    texts
                        .iter()
                        .map(|s| Value::String(js_string_for_json(s).into_owned()))
                        .collect(),
                ),
            );
        }
    } else if flags.intersects(TypeFlags::StringMapping) {
        target = t.as_string_mapping_type().target().map_or(0, |x| x.id().0);
    } else if flags.intersects(TypeFlags::TypeParameter) {
        if t.as_type_parameter().is_this_type() {
            late.set("isThisType", Value::Bool(true));
        }
    } else if flags.intersects(TypeFlags::Intrinsic) {
        late.str_nonempty("intrinsicName", t.as_intrinsic_type().intrinsic_name());
    }
    // `omitzero`: 0, false and a nil `any` are omitted.
    o.nonzero("objectFlags", object_flags as f64);
    if is_tuple {
        o.set("isTupleType", Value::Bool(true));
    }
    if !matches!(value, Value::Null) {
        o.set("value", value);
    }
    if !escaped_name.is_empty() {
        o.set("escapedName", Value::String(js_string_for_json(&escaped_name).into_owned()));
    }
    o.nonzero("origin", origin as f64);
    o.nonzero("target", target as f64);
    if let Some(alias) = t.alias() {
        late.ids("aliasTypeArguments", alias.type_arguments().iter().map(|x| x.id().0 as f64));
    }
    o.extend(late);
    o
}

/// JSON field order of Go `TypeResponse` (encoding/json emits struct fields in declaration order).
const TYPE_RESPONSE_FIELD_ORDER: &[&str] = &[
    "id",
    "flags",
    "objectFlags",
    "isTupleType",
    "value",
    "escapedName",
    "origin",
    "target",
    "typeParameters",
    "outerTypeParameters",
    "localTypeParameters",
    "elementFlags",
    "fixedLength",
    "readonly",
    "labeledElementDeclarations",
    "objectType",
    "indexType",
    "checkType",
    "extendsType",
    "conditionalRootNode",
    "baseType",
    "substConstraint",
    "typeParameter",
    "constraintType",
    "nameType",
    "templateType",
    "texts",
    "freshType",
    "regularType",
    "isThisType",
    "thisType",
    "intrinsicName",
    "aliasTypeArguments",
    "aliasSymbol",
    "symbol",
];

/// Go `checkerSetup{sd, snapshot, program, projectID}.resolveSymbolHandle(ref)`: snapshot-owned references
/// must name this snapshot; file-owned references must name a file of `program` with an identical descriptor.
pub(crate) fn resolve_symbol_for_program<'db>(
    sd: &SnapshotCtx<'db, '_>,
    program: &Program<'db>,
    r: &SymbolReference,
) -> CheckerResult<P<'db, Symbol<'db>>> {
    match r.kind {
        SYMBOL_OWNER_KIND_SNAPSHOT => {
            if r.snapshot != sd.scope.handle || r.file.is_some() {
                return Err(CheckerError::client(
                    "snapshot symbol reference does not match the requested checker",
                ));
            }
            sd.scope.registry.resolve_symbol(r.id)
        }
        SYMBOL_OWNER_KIND_FILE => {
            if r.file.is_none() || r.snapshot != 0 || r.project.0 != 0 {
                return Err(CheckerError::client("invalid file symbol reference"));
            }
            let path = r.file_path().unwrap_or_default();
            let source_file = program.get_source_file_by_path(&Path::new(path));
            let matches = match source_file {
                Some(f) => match &r.file {
                    Some(descriptor) => sd.host.source_file_descriptor_matches(f, descriptor)?,
                    None => false,
                },
                None => false,
            };
            if !matches {
                return Err(CheckerError::client(
                    "source file is not part of the requested program",
                ));
            }
            source_file_symbol(source_file.unwrap(), r.id).ok_or_else(|| {
                CheckerError::client(format!("symbol handle {} not found in source file", r.id))
            })
        }
        kind => Err(CheckerError::client(format!("invalid symbol reference kind {kind}"))),
    }
}

// Go's ObjectFlags end at 1 << 29 (checker/types.go); tsrs keeps its isWeakType and shouldNormalizeIntersection memos
// in bits 30 and 31 (tsrs_checker types.rs). proto.go:1261 sends `uint32(t.ObjectFlags())`, which never has them.
fn go_object_flags<'db>(t: P<'db, Type<'db, 'db>>) -> ObjectFlags {
    t.object_flags() - ObjectFlags::WeakTypeMemo
}

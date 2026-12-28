// Symbol-centric handlers (Go tsc/internal/api/session.go: handleGetSymbol*, handleGetTypeOfSymbol*,
// handleResolveName, handleGetSymbolsInScope, symbol property handlers, alias/module/JSDoc handlers).

use tsrs_api_codec::{LeasedSymbol, compare_file_symbols};
use tsrs_ast::{Kind, Node, Symbol, SymbolFlags};
use tsrs_core::P;
use tsrs_core::json::Value;

use super::handlers_types::{GO_NIL_DEREF, go_panic};
use super::host::{CachedFileOwner, CheckerError, CheckerHost, CheckerResult};
use super::params::{Params, SYMBOL_OWNER_KIND_FILE, SYMBOL_OWNER_KIND_SNAPSHOT, SymbolReference};
use super::setup::{
    Setup, SnapshotCtx, file_symbol_response, leased_file_symbol_response, symbol_owner_file,
    touching_property_name_at_utf16,
};
use super::symbol_index::source_file_symbol;

fn setup<'db, 'h>(host: &'h dyn CheckerHost<'db>, p: &Params) -> CheckerResult<Setup<'db, 'h>> {
    Setup::new(host, p.u64("snapshot")?, p.project()?)
}

pub fn get_symbol_at_position(host: &dyn CheckerHost<'_>, p: &Params) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let file = s.source_file(&p.document("file")?)?;
    let node = touching_property_name_at_utf16(file, p.u32("position")?);
    let symbol = s.c().get_symbol_at_location_exported(node);
    s.opt_symbol_response(symbol)
}

pub fn get_symbols_at_positions(host: &dyn CheckerHost<'_>, p: &Params) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let file = s.source_file(&p.document("file")?)?;
    let positions = p.u32_array("positions")?;
    let mut out = Vec::with_capacity(positions.len());
    for pos in positions {
        let node = touching_property_name_at_utf16(file, pos);
        let symbol = s.c().get_symbol_at_location_exported(node);
        out.push(s.opt_symbol_response(symbol)?);
    }
    Ok(Value::Array(out))
}

pub fn get_symbol_at_location(host: &dyn CheckerHost<'_>, p: &Params) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let node = s.resolve_node(p.string("location")?)?;
    let symbol = s.c().get_symbol_at_location_exported(node);
    s.opt_symbol_response(symbol)
}

pub fn get_symbols_at_locations(host: &dyn CheckerHost<'_>, p: &Params) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let locations = p.string_array("locations")?;
    let mut out = Vec::with_capacity(locations.len());
    for loc in locations {
        let node = s.resolve_node(loc)?;
        let symbol = s.c().get_symbol_at_location_exported(node);
        out.push(s.opt_symbol_response(symbol)?);
    }
    Ok(Value::Array(out))
}

pub fn get_symbol_of_source_file(host: &dyn CheckerHost<'_>, p: &Params) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let file = s.source_file(&p.document("file")?)?;
    let symbol = s.c().get_symbol_at_location_exported(file.as_node());
    s.opt_symbol_response(symbol)
}

pub fn get_symbols_of_source_files(host: &dyn CheckerHost<'_>, p: &Params) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let files = p.documents("files")?;
    let mut out = Vec::with_capacity(files.len());
    for f in &files {
        let file = s.source_file(f)?;
        let symbol = s.c().get_symbol_at_location_exported(file.as_node());
        out.push(s.opt_symbol_response(symbol)?);
    }
    Ok(Value::Array(out))
}

#[derive(Clone, Copy)]
pub enum SymbolTypeQuery {
    TypeOf,
    DeclaredType,
    NonMissingType,
}

pub fn get_type_of_symbol(
    host: &dyn CheckerHost<'_>,
    p: &Params,
    query: SymbolTypeQuery,
) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let symbol = s.resolve_symbol(&p.symbol_ref("symbol")?)?;
    let t = match query {
        SymbolTypeQuery::TypeOf => s.c().get_type_of_symbol_exported(symbol),
        SymbolTypeQuery::DeclaredType => s.c().get_declared_type_of_symbol_exported(symbol),
        SymbolTypeQuery::NonMissingType => s.c().get_non_missing_type_of_symbol_exported(symbol),
    };
    s.type_response(t)
}

pub fn get_types_of_symbols(host: &dyn CheckerHost<'_>, p: &Params) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let refs = p.symbol_refs("symbols")?;
    let mut out = Vec::with_capacity(refs.len());
    for r in &refs {
        let symbol = s.resolve_symbol(r)?;
        let t = s.c().get_type_of_symbol_exported(symbol);
        out.push(s.type_response(t)?);
    }
    Ok(Value::Array(out))
}

pub fn resolve_name(host: &dyn CheckerHost<'_>, p: &Params) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let file = p.opt_document("file")?;
    let location =
        s.resolve_location(p.string("location")?, file.as_ref(), p.opt_u32("position")?)?;
    let meaning = SymbolFlags::from_bits_retain(p.u32("meaning")?);
    let name = p.string("name")?;
    let exclude_globals = p.bool("excludeGlobals")?;
    // Go `Checker.ResolveName(name, location, meaning, excludeGlobals)` accepts a nil location.
    let symbol = s.c().resolve_name_exported(name, location, meaning, exclude_globals);
    s.opt_symbol_response(symbol)
}

pub fn get_symbols_in_scope(host: &dyn CheckerHost<'_>, p: &Params) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let file = p.opt_document("file")?;
    let location =
        s.resolve_location(p.string("location")?, file.as_ref(), p.opt_u32("position")?)?;
    let Some(location) = location else {
        return Err(CheckerError::client("getSymbolsInScope requires a location"));
    };
    let meaning = SymbolFlags::from_bits_retain(p.u32("meaning")?);
    let symbols = s.c().get_symbols_in_scope_exported(location, meaning);
    s.symbols_response(&symbols)
}

pub fn get_shorthand_assignment_value_symbol(
    host: &dyn CheckerHost<'_>,
    p: &Params,
) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let node = s.resolve_node(p.string("location")?)?;
    let symbol = s.c().get_shorthand_assignment_value_symbol(Some(node));
    s.opt_symbol_response(symbol)
}

pub fn get_export_specifier_local_target_symbol(
    host: &dyn CheckerHost<'_>,
    p: &Params,
) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let node = s.resolve_node(p.string("location")?)?;
    let symbol = s.c().get_export_specifier_local_target_symbol(node);
    s.opt_symbol_response(symbol)
}

#[derive(Clone, Copy)]
pub enum AliasQuery {
    Aliased,
    ImmediateAliased,
    Target,
    Merged,
    Parent,
    ExportSymbol,
}

pub fn alias_query(
    host: &dyn CheckerHost<'_>,
    p: &Params,
    query: AliasQuery,
) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let symbol = s.resolve_symbol(&p.symbol_ref("symbol")?)?;
    let result = match query {
        AliasQuery::Aliased => Some(s.c().get_aliased_symbol(symbol)),
        AliasQuery::ImmediateAliased => s.c().get_immediate_aliased_symbol_exported(symbol),
        AliasQuery::Target => s.c().get_target_symbol_exported(symbol),
        AliasQuery::Merged => Some(s.c().get_merged_symbol_exported(symbol)),
        AliasQuery::Parent => s.c().get_parent_of_symbol_exported(symbol),
        AliasQuery::ExportSymbol => Some(s.c().get_export_symbol_of_symbol(symbol)),
    };
    s.opt_symbol_response(result)
}

pub fn get_symbol_of_node(
    host: &dyn CheckerHost<'_>,
    p: &Params,
    declaration: bool,
) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let node = s.resolve_node(p.string("location")?)?;
    let symbol = if declaration {
        s.c().get_symbol_of_declaration_exported(node)
    } else {
        s.c().get_symbol_of_node_exported(node)
    };
    s.opt_symbol_response(symbol)
}

pub fn get_symbol_flags(host: &dyn CheckerHost<'_>, params: &Params) -> CheckerResult<Value> {
    let mut checker = setup(host, params)?;
    let symbol = checker.resolve_symbol(&params.symbol_ref("symbol")?)?;
    let flags =
        checker.c().get_symbol_flags_exported(symbol, params.bool("excludeTypeOnlyMeanings")?);
    Ok(Value::Number(flags.bits() as f64))
}

pub fn get_fully_qualified_name(host: &dyn CheckerHost<'_>, p: &Params) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let symbol = s.resolve_symbol(&p.symbol_ref("symbol")?)?;
    Ok(Value::String(s.c().get_fully_qualified_name_exported(symbol)))
}

pub fn get_exports_of_module(host: &dyn CheckerHost<'_>, p: &Params) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let symbol = s.resolve_symbol(&p.symbol_ref("symbol")?)?;
    let mut exports = s.c().get_exports_of_module_exported(symbol);
    if exports.is_empty() {
        return Ok(Value::Array(Vec::new())); // Go nil slice: json/v2 encodes []
    }
    sort_by_checker(&mut s, &mut exports);
    s.symbols_response(&exports)
}

pub fn get_member_in_module_exports(
    host: &dyn CheckerHost<'_>,
    p: &Params,
) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let symbol = s.resolve_symbol(&p.symbol_ref("symbol")?)?;
    let member = s.c().try_get_member_in_module_exports(
        &tsrs_core::stringutil::encode_js_string(p.string("name")?),
        symbol,
    );
    s.opt_symbol_response(member)
}

pub fn get_jsdoc_tags(host: &dyn CheckerHost<'_>, p: &Params) -> CheckerResult<Value> {
    let s = setup(host, p)?;
    let symbol = s.resolve_symbol(&p.symbol_ref("symbol")?)?;
    let tags = tsrs_ls::get_symbol_jsdoc_tags(Some(symbol));
    if tags.is_empty() {
        return Ok(Value::Array(Vec::new())); // Go nil slice: json/v2 encodes []
    }
    let mut out = Vec::with_capacity(tags.len());
    out.extend(tags.into_iter().map(|tag| {
        let mut o = super::json::obj();
        o.set("name", Value::String(tag.name));
        o.str_nonempty("text", &tag.text);
        o.build()
    }));
    Ok(Value::Array(out))
}

pub fn get_documentation_comment(host: &dyn CheckerHost<'_>, p: &Params) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let symbol = s.resolve_symbol(&p.symbol_ref("symbol")?)?;
    Ok(Value::String(tsrs_ls::get_symbol_documentation_comment(s.c(), Some(symbol))))
}

pub fn is_readonly_symbol(host: &dyn CheckerHost<'_>, p: &Params) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let symbol = s.resolve_symbol(&p.symbol_ref("symbol")?)?;
    Ok(Value::Bool(s.c().is_readonly_symbol_exported(symbol)))
}

// handleIsImplementationOfOverload returns whether a function-like declaration is the implementation signature of a set of overloads.
pub fn is_implementation_of_overload(
    host: &dyn CheckerHost<'_>,
    p: &Params,
) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let node = s.resolve_node(p.string("location")?)?;
    if !tsrs_ast::is_function_like(node) {
        return Ok(Value::Bool(false));
    }
    // Go asks a new emit resolver, which reads only the checker; one built here would stay in the checker's arena.
    Ok(Value::Bool(tsrs_checker::emitresolver::is_implementation_of_overload(s.c(), node)))
}

/// Go `handleGetPropertySymbolOfDestructuringAssignment`.
pub fn get_property_symbol_of_destructuring_assignment(
    host: &dyn CheckerHost<'_>,
    p: &Params,
) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let node = s.resolve_node(p.string("location")?)?;
    // Go's GetPropertySymbolOfDestructuringAssignment panics when the location has no grandparent
    // (`location.Parent.Parent`, then `IsArrayLiteralExpression(nil)`) and, once a destructuring pattern has a
    // type, when `location.Text()` has no case for the location's kind. Answer those with Go's first panic line,
    // at the same point, instead of unwinding.
    let Some(grandparent) = node.parent().and_then(|parent| parent.parent()) else {
        return Err(go_panic(GO_NIL_DEREF));
    };
    if tsrs_ast::is_array_literal_or_object_literal_destructuring_pattern(Some(grandparent))
        && !has_text(node)
    {
        if s.c().get_type_of_assignment_pattern_exported(grandparent).is_some() {
            return Err(go_panic(format!("Unhandled case in Node.Text: Kind{:?}", node.kind())));
        }
        return Ok(Value::Null);
    }
    let symbol = s.c().get_property_symbol_of_destructuring_assignment(node);
    s.opt_symbol_response(symbol)
}

/// The kinds Go `Node.Text` has a case for.
fn has_text<'db>(node: P<'db, Node<'db>>) -> bool {
    matches!(
        node.kind(),
        Kind::Identifier
            | Kind::PrivateIdentifier
            | Kind::StringLiteral
            | Kind::NumericLiteral
            | Kind::BigIntLiteral
            | Kind::MetaProperty
            | Kind::NoSubstitutionTemplateLiteral
            | Kind::TemplateHead
            | Kind::TemplateMiddle
            | Kind::TemplateTail
            | Kind::JsxNamespacedName
            | Kind::RegularExpressionLiteral
            | Kind::JSDocText
            | Kind::JSDocLink
            | Kind::JSDocLinkCode
            | Kind::JSDocLinkPlain
    )
}

// handleGetAmbientModules returns all ambient modules declared in the program `declare module "foo" { ... }`.
pub fn get_ambient_modules(host: &dyn CheckerHost<'_>, p: &Params) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let mut modules = s.c().get_ambient_modules();
    if modules.is_empty() {
        return Ok(Value::Array(Vec::new())); // Go nil slice: json/v2 encodes []
    }
    sort_by_checker(&mut s, &mut modules);
    // get_ambient_modules returns a copy; Go sorts the checker's cached slice itself, so write the order back.
    s.c().reorder_ambient_modules(modules.clone());
    s.symbols_response(&modules)
}

/// Go `handleGetReferencesToSymbolInFile`.
pub fn get_references_to_symbol_in_file(
    host: &dyn CheckerHost<'_>,
    p: &Params,
) -> CheckerResult<Value> {
    let mut s = setup(host, p)?;
    let file = s.source_file(&p.document("file")?)?;
    let symbol = s.resolve_symbol(&p.symbol_ref("symbol")?)?;
    let refs = s.c().get_references_to_symbol_in_file(file, symbol);
    Ok(Value::Array(
        refs.into_iter()
            .map(|n| host.node_handle(n).map(Value::String))
            .collect::<CheckerResult<_>>()?,
    ))
}

/// `slices.SortFunc(symbols, checker.CompareSymbols)`.
fn sort_by_checker<'db>(s: &mut Setup<'db, '_>, symbols: &mut [P<'db, Symbol<'db>>]) {
    let c = s.c();
    symbols.sort_by(|a, b| c.compare_symbols_exported(Some(*a), Some(*b)));
}

// --- Symbol property handlers that Go serves without a checker (resolveSymbolReference) ---

#[derive(Clone, Copy)]
pub enum SymbolProperty {
    Parent,
    ExportSymbol,
}

#[derive(Clone, Copy)]
pub enum SymbolTableProperty {
    Members,
    Exports,
}

#[derive(Clone, Copy)]
enum Query {
    Single(SymbolProperty),
    Table(SymbolTableProperty),
}

/// Go `resolveSymbolPropertyOfSymbol`.
pub fn symbol_property(
    host: &dyn CheckerHost<'_>,
    p: &Params,
    property: SymbolProperty,
) -> CheckerResult<Value> {
    resolve_symbol_reference(host, &p.symbol_ref("symbol")?, Query::Single(property))
}

/// Go `resolveSymbolTablePropertyOfSymbol`.
pub fn symbol_table_property(
    host: &dyn CheckerHost<'_>,
    p: &Params,
    property: SymbolTableProperty,
) -> CheckerResult<Value> {
    resolve_symbol_reference(host, &p.symbol_ref("symbol")?, Query::Table(property))
}

/// Resolve and serialize the result inside the owning scope. A cached AST only yields
/// borrowed symbols, and only owned JSON leaves the request.
fn resolve_symbol_reference(
    host: &dyn CheckerHost<'_>,
    r: &SymbolReference,
    query: Query,
) -> CheckerResult<Value> {
    match r.kind {
        SYMBOL_OWNER_KIND_FILE => {
            let Some(descriptor) = r.file.as_ref().filter(|_| r.snapshot == 0 && r.project.0 == 0)
            else {
                return Err(CheckerError::client("invalid file symbol reference"));
            };
            let scope = host.acquire_cached_source_file(descriptor)?;
            let missing =
                || CheckerError::client(format!("symbol {} not found in source file", r.id));
            match &scope.0 {
                CachedFileOwner::Leased(lease) => {
                    let symbol = lease.source_file().symbol(r.id).ok_or_else(missing)?;
                    query.leased(symbol)
                }
                CachedFileOwner::Custom { file, .. } => {
                    let symbol = source_file_symbol(*file, r.id).ok_or_else(missing)?;
                    query.raw(host, r, symbol, None)
                }
            }
        }
        SYMBOL_OWNER_KIND_SNAPSHOT => {
            if r.file.is_some() || r.snapshot == 0 || r.project.0 == 0 {
                return Err(CheckerError::client("invalid snapshot symbol reference"));
            }
            let sd = SnapshotCtx::new(host, r.snapshot, r.project)?;
            let symbol = sd.scope.registry.resolve_symbol(r.id)?;
            query.raw(host, r, symbol, Some(sd))
        }
        kind => Err(CheckerError::client(format!("invalid symbol reference kind {kind}"))),
    }
}

impl Query {
    fn leased(self, symbol: LeasedSymbol<'_, '_>) -> CheckerResult<Value> {
        match self {
            Self::Single(property) => {
                let result = match property {
                    SymbolProperty::Parent => symbol.parent(),
                    SymbolProperty::ExportSymbol => symbol.export_symbol(),
                };
                result.map_or(Ok(Value::Null), leased_file_symbol_response)
            }
            Self::Table(property) => {
                // The codec orders file-owned tables by declaration position.
                let symbols = match property {
                    SymbolTableProperty::Members => symbol.members(),
                    SymbolTableProperty::Exports => symbol.exports(),
                };
                Ok(Value::Array(
                    symbols
                        .into_iter()
                        .map(leased_file_symbol_response)
                        .collect::<CheckerResult<_>>()?,
                ))
            }
        }
    }

    fn raw<'db>(
        self,
        host: &dyn CheckerHost<'db>,
        r: &SymbolReference,
        symbol: P<'db, Symbol<'db>>,
        snapshot: Option<SnapshotCtx<'db, '_>>,
    ) -> CheckerResult<Value> {
        let respond = |result| match &snapshot {
            Some(sd) => sd.symbol_response(result, sd.project),
            None => file_owned_response(host, result),
        };
        let table = match self {
            Self::Single(property) => {
                let result = match property {
                    SymbolProperty::Parent => symbol.parent(),
                    SymbolProperty::ExportSymbol => symbol.export_symbol(),
                };
                return result.map_or(Ok(Value::Null), respond);
            }
            Self::Table(SymbolTableProperty::Members) => symbol.members(),
            Self::Table(SymbolTableProperty::Exports) => symbol.exports(),
        };
        let Some(table) = table.filter(|t| !t.is_empty()) else {
            return Ok(Value::Array(Vec::new())); // Go nil slice: json/v2 encodes []
        };
        let mut symbols = table.values();
        if symbols.len() == 1 {
            return Ok(Value::Array(vec![respond(symbols[0])?]));
        }
        if let Some(sd) = snapshot {
            drop(sd);
            // Tables of snapshot-owned symbols may contain symbols from several files.
            let mut s = Setup::new(host, r.snapshot, r.project)?;
            sort_by_checker(&mut s, &mut symbols);
            s.symbols_response(&symbols)
        } else {
            symbols.sort_by(compare_file_symbols);
            Ok(Value::Array(
                symbols
                    .into_iter()
                    .map(|s| file_owned_response(host, s))
                    .collect::<CheckerResult<_>>()?,
            ))
        }
    }
}

fn file_owned_response<'db>(
    host: &dyn CheckerHost<'db>,
    symbol: P<'db, Symbol<'db>>,
) -> CheckerResult<Value> {
    if symbol_owner_file(symbol).is_none() {
        return Err(CheckerError::client(
            "symbol related to a file-owned symbol is not file-owned",
        ));
    }
    file_symbol_response(host, symbol)
}

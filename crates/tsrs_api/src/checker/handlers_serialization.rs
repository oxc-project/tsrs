// Node builder handlers (Go tsc/internal/api/checker_serialization.go).

use tsrs_ast::{Node, SymbolFlags, is_index_signature_declaration};
use tsrs_checker::{
    Flags as NodeBuilderFlags, TypeFlags, TypeFormatFlags, TypePredicateKind, new_index_info,
    new_type_predicate,
};
use tsrs_core::P;
use tsrs_core::json::Value;

use super::host::{CheckerError, CheckerHost, CheckerResponse, CheckerResult};
use super::json::obj;
use super::params::Params;
use super::setup::Target;

fn target<'h>(host: &'h dyn CheckerHost, p: &Params) -> CheckerResult<Target<'h>> {
    Target::new(host, p.u64("snapshot")?, p.project()?)
}

// checker_serialization.go:14
fn encode_checker_node(
    host: &dyn CheckerHost,
    node: Option<P<Node>>,
) -> CheckerResult<CheckerResponse> {
    match node {
        Some(node) => Ok(CheckerResponse::EncodedNode(Some(host.encode_node(node)?))),
        None => Ok(CheckerResponse::EncodedNode(None)),
    }
}

// checker_serialization.go:31
pub fn type_predicate_to_string(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let kind = match p.i32("kind")? {
        0 => TypePredicateKind::This,
        1 => TypePredicateKind::Identifier,
        2 => TypePredicateKind::AssertsThis,
        3 => TypePredicateKind::AssertsIdentifier,
        _ => return Err(CheckerError::client("invalid type predicate kind")),
    };
    let parameter_name = p.string("parameterName")?;
    if matches!(kind, TypePredicateKind::Identifier | TypePredicateKind::AssertsIdentifier)
        && parameter_name.is_empty()
    {
        return Err(CheckerError::client("identifier type predicate requires a parameter name"));
    }
    let mut t = None;
    let type_id = p.u32("type")?;
    if type_id != 0 {
        t = Some(s.resolve_type(type_id)?);
    } else if matches!(kind, TypePredicateKind::This | TypePredicateKind::Identifier) {
        return Err(CheckerError::client("non-assertion type predicate requires a type"));
    }
    let location = s.resolve_location(p.string("location")?, None, None)?;
    let flags = match p.opt_u32("flags")? {
        Some(flags) => TypeFormatFlags::from_bits_retain(flags),
        None => TypeFormatFlags::UseAliasDefinedOutsideCurrentScope,
    };
    // Go keeps the raw int32; tsrs's predicate stores Go's -1 (no parameter) as `None`. Printing never reads it.
    let parameter_index = usize::try_from(p.i32("parameterIndex")?).ok();
    let predicate = new_type_predicate(kind, parameter_name, parameter_index, t);
    Ok(Value::String(s.c().type_predicate_to_string_ex_exported(predicate, location, flags)))
}

// checker_serialization.go:67
pub fn index_info_to_index_signature_declaration(
    host: &dyn CheckerHost,
    p: &Params,
) -> CheckerResult<CheckerResponse> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let key_type = s.resolve_type(p.u32("keyType")?)?;
    let value_type = s.resolve_type(p.u32("valueType")?)?;
    let declaration = s.resolve_location(p.string("declaration")?, None, None)?;
    if let Some(declaration) = declaration
        && (!is_index_signature_declaration(declaration) || declaration.parameters().len() != 1)
    {
        return Err(CheckerError::client(
            "expected an index signature declaration with one parameter",
        ));
    }
    let location = s.resolve_location(p.string("location")?, None, None)?;
    let info = new_index_info(key_type, value_type, p.bool("isReadonly")?, declaration);
    let flags = NodeBuilderFlags::from_bits_retain(p.u32("flags")?);
    let node = s.c().index_info_to_index_signature_declaration(info, location, flags);
    encode_checker_node(host, node)
}

// checker_serialization.go:98
pub fn type_parameter_to_declaration(
    host: &dyn CheckerHost,
    p: &Params,
) -> CheckerResult<CheckerResponse> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let parameter = s.resolve_type(p.u32("type")?)?;
    if !parameter.flags().intersects(TypeFlags::TypeParameter) {
        return Err(CheckerError::client("expected a type parameter"));
    }
    let location = s.resolve_location(p.string("location")?, None, None)?;
    let flags = NodeBuilderFlags::from_bits_retain(p.i32("flags")? as u32);
    let node = s.c().type_parameter_to_declaration(parameter, location, flags);
    encode_checker_node(host, node)
}

// checker_serialization.go:120
pub fn symbol_to_entity_name(host: &dyn CheckerHost, p: &Params) -> CheckerResult<CheckerResponse> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let symbol = s.resolve_symbol(&p.symbol_ref("symbol")?)?;
    let location = s.resolve_location(p.string("location")?, None, None)?;
    let meaning = SymbolFlags::from_bits_retain(p.u32("meaning")?);
    let flags = NodeBuilderFlags::from_bits_retain(p.u32("flags")?);
    let node = s.c().symbol_to_entity_name(symbol, meaning, location, flags);
    encode_checker_node(host, node)
}

// checker_serialization.go:140
pub fn symbol_to_expression(host: &dyn CheckerHost, p: &Params) -> CheckerResult<CheckerResponse> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let symbol = s.resolve_symbol(&p.symbol_ref("symbol")?)?;
    let location = s.resolve_location(p.string("location")?, None, None)?;
    let meaning = SymbolFlags::from_bits_retain(p.u32("meaning")?);
    let flags = NodeBuilderFlags::from_bits_retain(p.u32("flags")?);
    let node = s.c().symbol_to_expression(symbol, meaning, location, flags);
    encode_checker_node(host, node)
}

// checker_serialization.go:159
pub fn symbol_to_parameter_declaration(
    host: &dyn CheckerHost,
    p: &Params,
) -> CheckerResult<CheckerResponse> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let symbol = s.resolve_symbol(&p.symbol_ref("symbol")?)?;
    let location = s.resolve_location(p.string("location")?, None, None)?;
    let flags = NodeBuilderFlags::from_bits_retain(p.u32("flags")?);
    let node = s.c().symbol_to_parameter_declaration(symbol, location, flags);
    encode_checker_node(host, node)
}

// checker_serialization.go:177
pub fn symbol_to_type_parameter_declarations(
    host: &dyn CheckerHost,
    p: &Params,
) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let symbol = s.resolve_symbol(&p.symbol_ref("symbol")?)?;
    let location = s.resolve_location(p.string("location")?, None, None)?;
    let flags = NodeBuilderFlags::from_bits_retain(p.u32("flags")?);
    let nodes = s.c().symbol_to_type_parameter_declarations(symbol, location, flags);
    // Go returns a nil `[]*SourceFileResponse`, which encoding/json v2 writes as `[]`.
    let mut result = Vec::with_capacity(nodes.len());
    for node in nodes {
        let data = host.encode_node(node).map_err(|e| CheckerError {
            message: format!("failed to encode type parameter declaration: {}", e.message),
            ..e
        })?;
        let mut o = obj();
        o.set("data", Value::String(crate::checker::base64_encode(&data)));
        result.push(o.build());
    }
    Ok(Value::Array(result))
}

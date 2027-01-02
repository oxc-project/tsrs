// Type-, signature- and display-centric handlers (Go tsc/internal/api/session.go).

use tsrs_ast::{Kind, SymbolFlags};
use tsrs_checker::{
    ContextFlags, Flags as NodeBuilderFlags, IndexKind, SignatureKind, SymbolFormatFlags, Type,
    TypeDataTag, TypeFlags, TypeFormatFlags,
};
use tsrs_core::P;
use tsrs_core::json::Value;

use super::host::{CheckerError, CheckerErrorKind, CheckerHost, CheckerResponse, CheckerResult};
use super::json::{
    EXPECTED_ASSIGNMENT_PATTERN, EXPECTED_PARAMETER_DECLARATION, EXPECTED_PARAMETER_PROPERTY,
    EXPECTED_PROPERTY_ACCESS, obj,
};
use super::params::Params;
use super::setup::{Setup, SnapshotCtx, Target, touching_property_name_at_utf16};

fn target<'h>(host: &'h dyn CheckerHost, p: &Params) -> CheckerResult<Target<'h>> {
    Target::new(host, p.u64("snapshot")?, p.project()?)
}

// Wrong-kind requests: Go does not validate these; the handler panics and the ipc connection
// (or batchRequests) recovers it as `panic: <value>\n<stack>`. The checks below reproduce the same
// failure class and the first line Go gave before upstream f3a9375b5 (recorded in
// testdata/go_probe/go_shapes_b85298b6.jsonl) without actually panicking (no stack is attached). Pinned Go's
// first line is now `Invalid type cast`, a known difference (docs/NODE_API.md, Session boundary).
pub fn go_panic(message: impl std::fmt::Display) -> CheckerError {
    CheckerError { kind: CheckerErrorKind::Internal, message: format!("panic: {message}") }
}

pub const GO_NIL_DEREF: &str = "runtime error: invalid memory address or nil pointer dereference";

/// Go's name for the `checker.TypeData` implementation behind a type.
fn go_type_data_name(tag: TypeDataTag) -> &'static str {
    match tag {
        TypeDataTag::Intrinsic => "IntrinsicType",
        TypeDataTag::Literal => "LiteralType",
        TypeDataTag::UniqueESSymbol => "UniqueESSymbolType",
        TypeDataTag::Object => "ObjectType",
        TypeDataTag::TypeReference => "TypeReference",
        TypeDataTag::Interface => "InterfaceType",
        TypeDataTag::Tuple => "TupleType",
        TypeDataTag::InstantiationExpression => "InstantiationExpressionType",
        TypeDataTag::Mapped => "MappedType",
        TypeDataTag::ReverseMapped => "ReverseMappedType",
        TypeDataTag::EvolvingArray => "EvolvingArrayType",
        TypeDataTag::Union => "UnionType",
        TypeDataTag::Intersection => "IntersectionType",
        TypeDataTag::TypeParameter => "TypeParameter",
        TypeDataTag::Index => "IndexType",
        TypeDataTag::IndexedAccess => "IndexedAccessType",
        TypeDataTag::TemplateLiteral => "TemplateLiteralType",
        TypeDataTag::StringMapping => "StringMappingType",
        TypeDataTag::Substitution => "SubstitutionType",
        TypeDataTag::Conditional => "ConditionalType",
    }
}

/// Go `t.AsXxx()` (a `t.data.(*Xxx)` type assertion).
fn tagged(t: P<Type>, tag: TypeDataTag) -> CheckerResult<P<Type>> {
    if t.data_tag() == tag {
        Ok(t)
    } else {
        Err(go_panic(format!(
            "interface conversion: checker.TypeData is *checker.{}, not *checker.{}",
            go_type_data_name(t.data_tag()),
            go_type_data_name(tag)
        )))
    }
}

/// Go `t.AsInterfaceType()` (nil for non-interfaces) followed by a field read.
fn interface_of(t: P<Type>) -> CheckerResult<&'static tsrs_checker::InterfaceType> {
    t.try_as_interface_type().ok_or_else(|| go_panic(GO_NIL_DEREF))
}

// --- Location / position types ---

pub fn get_type_at_location(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let node = s.resolve_node(p.string("location")?)?;
    let t = s.c().get_type_at_location(node);
    s.type_response(t)
}

pub fn get_type_at_locations(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let locations = p.string_array("locations")?;
    let mut out = Vec::with_capacity(locations.len());
    for loc in locations {
        let node = s.resolve_node(loc)?;
        let t = s.c().get_type_at_location(node);
        out.push(s.type_response(t)?);
    }
    Ok(Value::Array(out))
}

pub fn get_type_at_position(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let file = s.source_file(&p.document("file")?)?;
    let node = touching_property_name_at_utf16(file, p.u32("position")?);
    let t = s.c().get_type_at_location(node);
    s.type_response(t)
}

pub fn get_types_at_positions(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let file = s.source_file(&p.document("file")?)?;
    let positions = p.u32_array("positions")?;
    let mut out = Vec::with_capacity(positions.len());
    for pos in positions {
        let node = touching_property_name_at_utf16(file, pos);
        let t = s.c().get_type_at_location(node);
        out.push(s.type_response(t)?);
    }
    Ok(Value::Array(out))
}

// --- Type sub-properties (Go GetTypePropertyParams, field "objectId") ---

#[derive(Clone, Copy)]
pub enum TypeProperty {
    Target,
    FreshType,
    RegularType,
    Origin,
    ThisType,
    ObjectType,
    IndexType,
    CheckType,
    ExtendsType,
    BaseType,
    SubstConstraint,
    MappedTypeParameter,
    MappedConstraintType,
    MappedNameType,
    MappedTemplateType,
}

fn type_property(t: P<Type>, property: TypeProperty) -> CheckerResult<Option<P<Type>>> {
    Ok(match property {
        TypeProperty::Target => {
            if !t.flags().intersects(
                TypeFlags::Object
                    | TypeFlags::TypeParameter
                    | TypeFlags::Index
                    | TypeFlags::StringMapping,
            ) {
                return Err(go_panic("Unhandled case in Type.Target"));
            }
            t.target()
        }
        TypeProperty::FreshType => tagged(t, TypeDataTag::Literal)?.as_literal_type().fresh_type(),
        TypeProperty::RegularType => {
            tagged(t, TypeDataTag::Literal)?.as_literal_type().regular_type()
        }
        // Go `t.AsUnionType()` (`castType`) panics on any other kind.
        TypeProperty::Origin => {
            if t.data_tag() != TypeDataTag::Union {
                return Err(go_panic("Invalid type cast"));
            }
            t.as_union_type().origin()
        }
        TypeProperty::ThisType => interface_of(t)?.this_type(),
        TypeProperty::ObjectType => {
            tagged(t, TypeDataTag::IndexedAccess)?.as_indexed_access_type().object_type()
        }
        TypeProperty::IndexType => {
            tagged(t, TypeDataTag::IndexedAccess)?.as_indexed_access_type().index_type()
        }
        TypeProperty::CheckType => {
            tagged(t, TypeDataTag::Conditional)?.as_conditional_type().check_type()
        }
        TypeProperty::ExtendsType => {
            tagged(t, TypeDataTag::Conditional)?.as_conditional_type().extends_type()
        }
        TypeProperty::BaseType => {
            tagged(t, TypeDataTag::Substitution)?.as_substitution_type().base_type()
        }
        TypeProperty::SubstConstraint => {
            tagged(t, TypeDataTag::Substitution)?.as_substitution_type().subst_constraint()
        }
        TypeProperty::MappedTypeParameter => {
            tagged(t, TypeDataTag::Mapped)?.as_mapped_type().type_parameter()
        }
        TypeProperty::MappedConstraintType => {
            tagged(t, TypeDataTag::Mapped)?.as_mapped_type().constraint_type()
        }
        TypeProperty::MappedNameType => {
            tagged(t, TypeDataTag::Mapped)?.as_mapped_type().name_type()
        }
        TypeProperty::MappedTemplateType => {
            tagged(t, TypeDataTag::Mapped)?.as_mapped_type().template_type()
        }
    })
}

/// Go `handleGetRootOfConditionalType`.
pub fn get_root_of_conditional_type(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let id = p.u32("objectId")?;
    let t = s.resolve_type(id)?;
    if !t.flags().intersects(TypeFlags::Conditional) {
        return Err(CheckerError::client(format!("type {id} is not conditional")));
    }
    let root = t.as_conditional_type().root().expect("a conditional type has a root");
    let mut o = super::json::Obj::new();
    o.set("checkType", s.opt_type_response(root.check_type())?);
    o.set("extendsType", s.opt_type_response(root.extends_type())?);
    o.set("isDistributive", Value::Bool(root.is_distributive()));
    // `omitempty` lists.
    if !root.infer_type_parameters().is_empty() {
        o.set("inferTypeParameters", s.types_response(root.infer_type_parameters())?);
    }
    if !root.outer_type_parameters().is_empty() {
        o.set("outerTypeParameters", s.types_response(root.outer_type_parameters())?);
    }
    if let Some(alias) = root.alias() {
        let mut a = super::json::Obj::new();
        a.set("symbol", s.opt_symbol_response(alias.symbol())?);
        if !alias.type_arguments().is_empty() {
            a.set("typeArguments", s.types_response(alias.type_arguments())?);
        }
        o.set("alias", a.build());
    }
    Ok(o.build())
}

/// Go `resolveTypePropertyOfType`.
pub fn resolve_type_property(
    host: &dyn CheckerHost,
    p: &Params,
    property: TypeProperty,
) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let t = s.resolve_type(p.u32("objectId")?)?;
    let result = type_property(t, property)?;
    s.opt_type_response(result)
}

#[derive(Clone, Copy)]
pub enum TypeArrayProperty {
    Types,
    TypeParameters,
    OuterTypeParameters,
    LocalTypeParameters,
    AliasTypeArguments,
}

/// Go `resolveTypeArrayPropertyOfType` (nil/empty → `[]`, json/v2's encoding of a nil slice).
pub fn resolve_type_array_property(
    host: &dyn CheckerHost,
    p: &Params,
    property: TypeArrayProperty,
) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let t = s.resolve_type(p.u32("objectId")?)?;
    let types: &[P<Type>] = match property {
        TypeArrayProperty::Types => {
            if !t.flags().intersects(TypeFlags::UnionOrIntersection | TypeFlags::TemplateLiteral) {
                return Err(go_panic("Unhandled case in Type.Types"));
            }
            t.types()
        }
        TypeArrayProperty::TypeParameters => interface_of(t)?.type_parameters(),
        TypeArrayProperty::OuterTypeParameters => interface_of(t)?.outer_type_parameters(),
        TypeArrayProperty::LocalTypeParameters => interface_of(t)?.local_type_parameters(),
        TypeArrayProperty::AliasTypeArguments => t.alias().map_or(&[], |a| a.type_arguments()),
    };
    if types.is_empty() {
        return Ok(Value::Array(Vec::new())); // Go nil slice: json/v2 encodes []
    }
    s.types_response(types)
}

#[derive(Clone, Copy)]
pub enum TypeSymbolProperty {
    Symbol,
    AliasSymbol,
}

/// Go `resolveSymbolPropertyOfType` (no checker).
pub fn resolve_type_symbol_property(
    host: &dyn CheckerHost,
    p: &Params,
    property: TypeSymbolProperty,
) -> CheckerResult<Value> {
    let sd = SnapshotCtx::new(host, p.u64("snapshot")?, p.project()?)?;
    let t = sd.resolve_type(p.u32("objectId")?, None)?;
    let result = match property {
        TypeSymbolProperty::Symbol => t.symbol(),
        TypeSymbolProperty::AliasSymbol => t.alias().and_then(|a| a.symbol()),
    };
    match result {
        Some(symbol) => sd.symbol_response(symbol, sd.project),
        None => Ok(Value::Null),
    }
}

// --- Checker operations on a type (Go CheckerTypeParams / GetTypePropertyParams etc.) ---

#[derive(Clone, Copy)]
pub enum TypeOp {
    Awaited,
    BaseTypeOfLiteral,
    NonNullable,
    Widened,
    Apparent,
    Reduced,
    ConstraintOfTypeParameter,
    DefaultFromTypeParameter,
    BaseConstraint,
    TrueTypeOfConditional,
    FalseTypeOfConditional,
}

/// `field` is the param name holding the type id ("type" or "objectId", per the pinned params struct).
pub fn type_op(
    host: &dyn CheckerHost,
    p: &Params,
    field: &str,
    op: TypeOp,
) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let t = s.resolve_type(p.u32(field)?)?;
    let c = s.c();
    let result = match op {
        TypeOp::Awaited => c.get_awaited_type_exported(t),
        TypeOp::BaseTypeOfLiteral => Some(c.get_base_type_of_literal_type_exported(t)),
        TypeOp::NonNullable => Some(c.get_non_nullable_type(t)),
        TypeOp::Widened => Some(c.get_widened_type_exported(t)),
        TypeOp::Apparent => Some(c.get_apparent_type_exported(t)),
        TypeOp::Reduced => Some(c.get_reduced_type_exported(t)),
        // Pinned Go answers null for non-type-parameters (no panic).
        TypeOp::ConstraintOfTypeParameter => c.get_constraint_of_type_parameter_exported(t),
        TypeOp::DefaultFromTypeParameter => c.get_default_from_type_parameter_exported(t),
        TypeOp::BaseConstraint => c.get_base_constraint_of_type_exported(t),
        TypeOp::TrueTypeOfConditional => {
            Some(c.get_true_type_of_conditional_type(tagged(t, TypeDataTag::Conditional)?))
        }
        TypeOp::FalseTypeOfConditional => {
            Some(c.get_false_type_of_conditional_type(tagged(t, TypeDataTag::Conditional)?))
        }
    };
    s.opt_type_response(result)
}

/// Go `handleGetNullableType`.
pub fn get_nullable_type(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let t = s.resolve_type(p.u32("type")?)?;
    let flags = TypeFlags::from_bits_retain(p.i32("flags")? as u32);
    let result = s.c().get_nullable_type_exported(t, flags);
    s.type_response(result)
}

/// Go `handleGetStringLiteralType`.
pub fn get_string_literal_type(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let t = s.c().get_string_literal_type_exported(&tsrs_core::stringutil::encode_js_string(
        p.string("value")?,
    ));
    s.type_response(t)
}

/// Go `handleGetNumberLiteralType`.
pub fn get_number_literal_type(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let value = super::json::number_literal_value_from_json(p.raw("value"))?;
    let t = s.c().get_number_literal_type_exported(value);
    s.type_response(t)
}

/// Go `handleGetBigIntLiteralType`.
pub fn get_big_int_literal_type(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let t = s.c().get_big_int_literal_type_exported(p.bool("negative")?, p.string("base10Value")?);
    s.type_response(t)
}

/// Go `handleGetJsxIntrinsicTagNamesAt` (nil/empty → `[]`, json/v2's encoding of a nil slice).
pub fn get_jsx_intrinsic_tag_names_at(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let node = s.resolve_node(p.string("location")?)?;
    let props = s.c().get_jsx_intrinsic_tag_names_at(node);
    if props.is_empty() {
        return Ok(Value::Array(Vec::new())); // Go nil slice: json/v2 encodes []
    }
    s.symbols_response(props)
}

/// Go `handleGetPrivateIdentifierPropertyOfType`.
pub fn get_private_identifier_property_of_type(
    host: &dyn CheckerHost,
    p: &Params,
) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let t = s.resolve_type(p.u32("type")?)?;
    let node = s.resolve_node(p.string("location")?)?;
    let symbol = s.c().get_private_identifier_property_of_type_exported(t, p.string("name")?, node);
    s.opt_symbol_response(symbol)
}

#[derive(Clone, Copy)]
pub enum TypeListOp {
    BaseTypes,
    TypeArguments,
}

pub fn type_list_op(host: &dyn CheckerHost, p: &Params, op: TypeListOp) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let t = s.resolve_type(p.u32("type")?)?;
    let types = match op {
        // Pinned Go answers [] for non-class/interface types (getBaseTypes checks the object flags first).
        TypeListOp::BaseTypes => s.c().get_base_types_exported(t),
        // Pinned Go dereferences a nil `AsTypeReference()` here.
        TypeListOp::TypeArguments => {
            if t.try_as_type_reference().is_none() {
                return Err(go_panic(GO_NIL_DEREF));
            }
            s.c().get_type_arguments_exported(t)
        }
    };
    if types.is_empty() {
        return Ok(Value::Array(Vec::new())); // Go nil slice: json/v2 encodes []
    }
    s.types_response(types)
}

#[derive(Clone, Copy)]
pub enum TypePredicateOp {
    IsArray,
    IsArrayLike,
}

pub fn type_predicate_op(
    host: &dyn CheckerHost,
    p: &Params,
    op: TypePredicateOp,
) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let t = s.resolve_type(p.u32("type")?)?;
    Ok(Value::Bool(match op {
        TypePredicateOp::IsArray => s.c().is_array_type_exported(t),
        TypePredicateOp::IsArrayLike => s.c().is_array_like_type_exported(t),
    }))
}

pub fn is_type_assignable_to(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let source = s.resolve_type(p.u32("source")?)?;
    let target = s.resolve_type(p.u32("target")?)?;
    Ok(Value::Bool(s.c().is_type_assignable_to_exported(source, target)))
}

pub fn get_properties_of_type(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let t = s.resolve_type(p.u32("type")?)?;
    let props = s.c().get_properties_of_type_exported(t);
    if props.is_empty() {
        return Ok(Value::Array(Vec::new())); // Go nil slice: json/v2 encodes []
    }
    s.symbols_response(props)
}

pub fn get_apparent_properties_of_type(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let t = s.resolve_type(p.u32("objectId")?)?;
    let props = s.c().get_apparent_properties(t);
    s.symbols_response(&props)
}

pub fn get_property_of_type(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let t = s.resolve_type(p.u32("type")?)?;
    let prop = s.c().get_property_of_type_exported(
        t,
        &tsrs_core::stringutil::encode_js_string(p.string("name")?),
    );
    s.opt_symbol_response(prop)
}

pub fn get_type_of_property_of_type(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let t = s.resolve_type(p.u32("type")?)?;
    let prop_type = s.c().get_type_of_property_of_type_exported(
        t,
        &tsrs_core::stringutil::encode_js_string(p.string("name")?),
    );
    s.opt_type_response(prop_type)
}

pub fn get_index_infos_of_type(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let t = s.resolve_type(p.u32("type")?)?;
    let infos = s.c().get_index_infos_of_type_exported(t);
    if infos.is_empty() {
        return Ok(Value::Array(Vec::new())); // Go nil slice: json/v2 encodes []
    }
    let mut out = Vec::with_capacity(infos.len());
    for info in infos {
        out.push(s.index_info_response(*info)?);
    }
    Ok(Value::Array(out))
}

pub fn get_index_info_of_type(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let t = s.resolve_type(p.u32("type")?)?;
    let kind = p.i32("kind")?;
    let key_type = if kind == IndexKind::String as i32 {
        s.c().get_string_type()
    } else if kind == IndexKind::Number as i32 {
        s.c().get_number_type()
    } else {
        return Err(CheckerError::client(format!("invalid index kind {kind}")));
    };
    match s.c().get_index_info_of_type_exported(t, key_type) {
        Some(info) => s.index_info_response(info),
        None => Ok(Value::Null),
    }
}

pub fn get_signatures_of_type(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let t = s.resolve_type(p.u32("type")?)?;
    let kind = match p.i32("kind")? {
        0 => SignatureKind::Call,
        1 => SignatureKind::Construct,
        // Pinned Go passes any value through as `checker.SignatureKind` and finds no signatures.
        _ => return Ok(Value::Array(Vec::new())),
    };
    let sigs = s.c().get_signatures_of_type_exported(t, kind);
    Ok(Value::Array(
        sigs.iter().map(|sig| s.signature_response(*sig)).collect::<CheckerResult<_>>()?,
    ))
}

// --- Node-based checker queries ---

#[derive(Clone, Copy)]
pub enum NodeTypeOp {
    Contextual,
    FromTypeNode,
}

pub fn node_type_op(host: &dyn CheckerHost, p: &Params, op: NodeTypeOp) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let node = s.resolve_node(p.string("location")?)?;
    let t = match op {
        NodeTypeOp::Contextual => s.c().get_contextual_type_exported(node, ContextFlags::None),
        NodeTypeOp::FromTypeNode => Some(s.c().get_type_from_type_node_exported(node)),
    };
    s.opt_type_response(t)
}

pub fn get_contextual_type_for_argument(
    host: &dyn CheckerHost,
    p: &Params,
) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let node = s.resolve_node(p.string("location")?)?;
    let index = usize::try_from(p.i32("index")?)
        .map_err(|_| CheckerError::client("invalid parameter index"))?;
    let t = s.c().get_contextual_type_for_argument_at_index_exported(node, index);
    s.opt_type_response(Some(t))
}

pub fn is_context_sensitive(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let node = s.resolve_node(p.string("location")?)?;
    Ok(Value::Bool(s.c().is_context_sensitive_exported(node)))
}

pub fn get_type_of_symbol_at_location(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let symbol = s.resolve_symbol(&p.symbol_ref("symbol")?)?;
    let node = s.resolve_node(p.string("location")?)?;
    let t = s.c().get_type_of_symbol_at_location(symbol, Some(node));
    s.opt_type_response(t)
}

/// Go `handleGetConstantValue` → `ConstantValueResponse { isNumber, value }`.
pub fn get_constant_value(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let node = s.resolve_node(p.string("location")?)?;
    let value = s.c().get_constant_value(node);
    let mut o = obj();
    o.set("isNumber", Value::Bool(matches!(value, Some(tsrs_checker::LiteralValue::Number(_)))));
    o.set("value", super::json::literal_value_to_json(value));
    Ok(o.build())
}

pub fn get_resolved_signature(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let node = s.resolve_node(p.string("location")?)?;
    let sig = s.c().get_resolved_signature_exported(node);
    s.signature_response(sig)
}

pub fn get_signature_from_declaration(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let node = s.resolve_node(p.string("location")?)?;
    let sig = s.c().get_signature_from_declaration_exported(node);
    s.signature_response(sig)
}

// --- Signatures ---

/// Go `resolveTypeArrayPropertyOfSignature` (typeParameters; nil/empty → `[]`).
pub fn get_type_parameters_of_signature(
    host: &dyn CheckerHost,
    p: &Params,
) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let sig = s.resolve_signature(p.u64("objectId")?)?;
    let types = sig.type_parameters();
    if types.is_empty() {
        return Ok(Value::Array(Vec::new())); // Go nil slice: json/v2 encodes []
    }
    s.types_response(types)
}

/// Go `resolveSymbolArrayPropertyOfSignature` / `resolveSymbolPropertyOfSignature` /
/// `resolveSignaturePropertyOfSignature` (no checker).
#[derive(Clone, Copy)]
pub enum SignatureProperty {
    Parameters,
    ThisParameter,
    Target,
}

pub fn signature_property(
    host: &dyn CheckerHost,
    p: &Params,
    property: SignatureProperty,
) -> CheckerResult<Value> {
    let sd = SnapshotCtx::new(host, p.u64("snapshot")?, p.project()?)?;
    let sig = sd.resolve_signature(p.u64("objectId")?, None)?;
    match property {
        SignatureProperty::Parameters => {
            let params = sig.parameters();
            if params.is_empty() {
                return Ok(Value::Array(Vec::new())); // Go nil slice: json/v2 encodes []
            }
            Ok(Value::Array(
                params
                    .iter()
                    .map(|sym| sd.symbol_response(*sym, sd.project))
                    .collect::<CheckerResult<_>>()?,
            ))
        }
        SignatureProperty::ThisParameter => match sig.this_parameter() {
            Some(sym) => sd.symbol_response(sym, sd.project),
            None => Ok(Value::Null),
        },
        SignatureProperty::Target => match sig.target() {
            Some(target) => sd.signature_response(sd.registered_checker_id(), target),
            None => Ok(Value::Null),
        },
    }
}

#[derive(Clone, Copy)]
pub enum SignatureTypeOp {
    ReturnType,
    RestType,
}

/// `field`: "objectId" for getReturnTypeOfSignature (`GetSignaturePropertyParams`), "signature" for
/// getRestTypeOfSignature (`CheckerSignatureParams`).
pub fn signature_type_op(
    host: &dyn CheckerHost,
    p: &Params,
    field: &str,
    op: SignatureTypeOp,
) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let sig = s.resolve_signature(p.u64(field)?)?;
    let t = match op {
        SignatureTypeOp::ReturnType => s.c().get_return_type_of_signature_exported(sig),
        SignatureTypeOp::RestType => s.c().get_rest_type_of_signature_exported(sig),
    };
    s.type_response(t)
}

#[derive(Clone, Copy)]
pub enum ParameterAt {
    ParameterType,
    TypeParameter,
}

pub fn signature_parameter_at(
    host: &dyn CheckerHost,
    p: &Params,
    op: ParameterAt,
) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let sig = s.resolve_signature(p.u64("signature")?)?;
    let index = usize::try_from(p.i32("index")?)
        .map_err(|_| CheckerError::client("invalid parameter index"))?;
    let t = match op {
        ParameterAt::ParameterType => s.c().get_type_at_position_exported(sig, index),
        ParameterAt::TypeParameter => s.c().get_type_parameter_at_position(sig, index),
    };
    s.type_response(t)
}

/// Go `handleIsOptionalParameter`.
pub fn is_optional_parameter(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let node = s.resolve_node(p.string("location")?)?;
    if !tsrs_ast::is_parameter_declaration(node) {
        return Err(CheckerError::invalid(EXPECTED_PARAMETER_DECLARATION));
    }
    Ok(Value::Bool(s.c().is_optional_parameter_exported(node)))
}

/// Go `handleGetRootSymbols`.
pub fn get_root_symbols(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let symbol = s.resolve_symbol(&p.symbol_ref("symbol")?)?;
    let roots = s.c().get_root_symbols(symbol);
    s.symbols_response(&roots)
}

/// Go `handleGetTypeArgumentsForResolvedSignature`.
pub fn get_type_arguments_for_resolved_signature(
    host: &dyn CheckerHost,
    p: &Params,
) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let signature = s.resolve_signature(p.u64("objectId")?)?;
    let types = s.c().get_type_arguments_for_resolved_signature(signature);
    s.types_response(&types)
}

/// Go `handleGetTypeOfAssignmentPattern`.
pub fn get_type_of_assignment_pattern(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let node = s.resolve_node(p.string("location")?)?;
    if !is_supported_assignment_pattern(node) {
        return Err(CheckerError::invalid(EXPECTED_ASSIGNMENT_PATTERN));
    }
    let t = s.c().get_type_of_assignment_pattern_exported(node);
    s.opt_type_response(t)
}

/// Go `isSupportedAssignmentPattern` (session.go).
fn is_supported_assignment_pattern(node: P<tsrs_ast::Node>) -> bool {
    if !tsrs_ast::is_assignment_pattern(node) {
        return false;
    }
    let parent = node.parent().unwrap();
    match parent.kind() {
        Kind::BinaryExpression => {
            let binary = parent.as_binary_expression();
            binary.operator_token().kind() == Kind::EqualsToken && binary.left() == node
        }
        Kind::ForOfStatement => parent.initializer() == Some(node),
        Kind::PropertyAssignment => {
            parent.initializer() == Some(node)
                && is_supported_assignment_pattern(parent.parent().unwrap())
        }
        Kind::ArrayLiteralExpression => is_supported_assignment_pattern(parent),
        _ => false,
    }
}

/// Go `handleGetSymbolsOfParameterPropertyDeclaration`.
pub fn get_symbols_of_parameter_property_declaration(
    host: &dyn CheckerHost,
    p: &Params,
) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let node = s.resolve_node(p.string("location")?)?;
    // Go passes `node.Parent`, which only a source file lacks; a source file is no parameter property either.
    if !node
        .parent()
        .is_some_and(|parent| tsrs_ast::is_parameter_property_declaration(node, parent))
        || !tsrs_ast::is_identifier(node.name().unwrap())
    {
        return Err(CheckerError::invalid(EXPECTED_PARAMETER_PROPERTY));
    }
    let (parameter, property) =
        s.c().get_symbols_of_parameter_property_declaration(node, node.name().unwrap().text());
    let mut o = obj();
    o.set("parameter", s.opt_symbol_response(Some(parameter))?);
    o.set("property", s.opt_symbol_response(Some(property))?);
    Ok(o.build())
}

/// Go `handleIsValidPropertyAccess`.
pub fn is_valid_property_access(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let node = s.resolve_node(p.string("location")?)?;
    match node.kind() {
        Kind::PropertyAccessExpression | Kind::QualifiedName | Kind::ImportType => Ok(Value::Bool(
            s.c().is_valid_property_access_exported(node, p.string("propertyName")?),
        )),
        _ => Err(CheckerError::invalid(EXPECTED_PROPERTY_ACCESS)),
    }
}

pub fn get_type_predicate_of_signature(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let sig = s.resolve_signature(p.u64("signature")?)?;
    let Some(pred) = s.c().get_type_predicate_of_signature_exported(sig) else {
        return Ok(Value::Null);
    };
    let mut o = obj();
    o.num("kind", pred.kind() as i32 as f64);
    o.num("parameterIndex", pred.parameter_index().map_or(-1.0, |index| index as f64));
    o.str_nonempty("parameterName", pred.parameter_name());
    if let Some(t) = pred.type_() {
        o.set("type", s.type_response(t)?);
    }
    Ok(o.build())
}

// --- Intrinsics and well-known singletons ---

#[derive(Clone, Copy)]
pub enum Intrinsic {
    Any,
    String,
    Number,
    Boolean,
    Void,
    Undefined,
    Null,
    Never,
    Unknown,
    BigInt,
    ESSymbol,
    NonPrimitive,
    False,
    True,
}

pub fn get_intrinsic_type(
    host: &dyn CheckerHost,
    p: &Params,
    which: Intrinsic,
) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let c = s.c();
    let t = match which {
        Intrinsic::Any => c.get_any_type(),
        Intrinsic::String => c.get_string_type(),
        Intrinsic::Number => c.get_number_type(),
        Intrinsic::Boolean => c.get_boolean_type(),
        Intrinsic::Void => c.get_void_type(),
        Intrinsic::Undefined => c.get_undefined_type(),
        Intrinsic::Null => c.get_null_type(),
        Intrinsic::Never => c.get_never_type(),
        Intrinsic::Unknown => c.get_unknown_type(),
        Intrinsic::BigInt => c.get_big_int_type(),
        Intrinsic::ESSymbol => c.get_es_symbol_type(),
        Intrinsic::NonPrimitive => c.get_non_primitive_type(),
        Intrinsic::False => c.get_false_type(),
        Intrinsic::True => c.get_true_type(),
    };
    s.type_response(t)
}

pub fn get_well_known_symbols(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let unknown = s.c().get_unknown_symbol();
    let undefined = s.c().get_undefined_symbol();
    let arguments = s.c().get_arguments_symbol();
    let registry = &s.sd.scope.registry;
    let mut o = obj();
    for (name, symbol) in [("unknown", unknown), ("undefined", undefined), ("arguments", arguments)]
    {
        let (id, _) = registry.register_symbol(symbol, s.sd.project)?;
        o.num(name, id as f64);
    }
    Ok(o.build())
}

pub fn get_well_known_signatures(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let unknown = s.c().get_unknown_signature();
    let id = s.sd.scope.registry.register_signature(s.sd.project, s.checker_id, unknown)?;
    let mut o = obj();
    o.num("unknown", id as f64);
    Ok(o.build())
}

/// Go `handleGetProgramStatistics`: the API checker's counts plus the program's per-file counts.
pub fn get_program_statistics(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let c = s.c();
    let mut symbol_count = c.symbol_count as usize;
    let type_count = c.type_count;
    let instantiation_count = c.total_instantiation_count;
    let sizes = c.get_relation_cache_sizes();
    let mut node_count = 0;
    let mut identifier_count = 0;
    for file in s.program().get_source_files() {
        node_count += file.node_count.get();
        identifier_count += file.identifier_count.get();
        symbol_count += file.symbol_count.get();
    }
    let mut relation_cache_sizes = obj();
    relation_cache_sizes.num("assignable", sizes.assignable as f64);
    relation_cache_sizes.num("identity", sizes.identity as f64);
    relation_cache_sizes.num("subtype", sizes.subtype as f64);
    relation_cache_sizes.num("strictSubtype", sizes.strict_subtype as f64);
    let mut o = obj();
    o.num("nodeCount", node_count as f64);
    o.num("identifierCount", identifier_count as f64);
    o.num("symbolCount", symbol_count as f64);
    o.num("typeCount", f64::from(type_count));
    o.num("instantiationCount", f64::from(instantiation_count));
    o.set("relationCacheSizes", relation_cache_sizes.build());
    Ok(o.build())
}

// --- Display ---

fn enclosing(s: &Setup, p: &Params) -> CheckerResult<Option<P<tsrs_ast::Node>>> {
    let location = p.string("location")?;
    if location.is_empty() {
        return Ok(None);
    }
    s.resolve_node(location).map(Some)
}

pub fn type_to_string(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let t = s.resolve_type(p.u32("type")?)?;
    let enclosing = enclosing(&s, p)?;
    let flags = p.i32("flags")?;
    let flags = if flags != 0 {
        TypeFormatFlags::from_bits_retain(flags as u32)
    } else {
        TypeFormatFlags::AllowUniqueESSymbolType
            | TypeFormatFlags::UseAliasDefinedOutsideCurrentScope
    };
    Ok(Value::String(s.c().type_to_string_ex_exported(t, enclosing, flags, None)))
}

/// Go `handleSignatureToString`.
pub fn signature_to_string(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let signature = s.resolve_signature(p.u64("signature")?)?;
    let location = enclosing(&s, p)?;
    let flags = TypeFormatFlags::from_bits_retain(p.u32("flags")?);
    Ok(Value::String(s.c().signature_to_string_ex(signature, location, flags, None)))
}

/// Go `handleSymbolToString`.
pub fn symbol_to_string(host: &dyn CheckerHost, p: &Params) -> CheckerResult<Value> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let symbol = s.resolve_symbol(&p.symbol_ref("symbol")?)?;
    let location = enclosing(&s, p)?;
    let meaning = p.opt_u32("meaning")?.map_or(SymbolFlags::All, SymbolFlags::from_bits_retain);
    let flags = p
        .opt_u32("flags")?
        .map_or(SymbolFormatFlags::AllowAnyNodeKind, SymbolFormatFlags::from_bits_retain);
    Ok(Value::String(s.c().symbol_to_string_ex_exported(symbol, location, meaning, flags)))
}

pub fn type_to_type_node(host: &dyn CheckerHost, p: &Params) -> CheckerResult<CheckerResponse> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let t = s.resolve_type(p.u32("type")?)?;
    let enclosing = enclosing(&s, p)?;
    let flags = NodeBuilderFlags::from_bits_retain(p.i32("flags")? as u32);
    match s.c().type_to_type_node(t, enclosing, flags, None) {
        Some(node) => Ok(CheckerResponse::EncodedNode(Some(host.encode_node(node)?))),
        None => Ok(CheckerResponse::EncodedNode(None)),
    }
}

pub fn signature_to_signature_declaration(
    host: &dyn CheckerHost,
    p: &Params,
) -> CheckerResult<CheckerResponse> {
    let target = target(host, p)?;
    let mut s = target.setup()?;
    let sig = s.resolve_signature(p.u64("signature")?)?;
    let enclosing = enclosing(&s, p)?;
    let kind = p.i32("kind")?;
    if kind < 0 || kind > Kind::Count as i32 {
        // Out of the AST kind range Go hits the same default case as any unhandled kind.
        return Err(go_panic("Unhandled kind in signatureToSignatureDeclarationHelper"));
    }
    let kind = Kind::from_i16(kind as i16);
    let flags = NodeBuilderFlags::from_bits_retain(p.i32("flags")? as u32);
    match s.c().signature_to_signature_declaration(sig, kind, enclosing, flags) {
        Some(node) => Ok(CheckerResponse::EncodedNode(Some(host.encode_node(node)?))),
        None => Ok(CheckerResponse::EncodedNode(None)),
    }
}

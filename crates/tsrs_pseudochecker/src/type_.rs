use std::sync::LazyLock;

use crate::PseudoChecker;
use tsrs_ast::Node;
use tsrs_core::{ArenaPtr, P, PackedSlice, arena::Region};

pub type PseudoTypeRef<'a> = ArenaPtr<'a, PseudoType<'a>>;
pub type PseudoParameterRef<'a> = ArenaPtr<'a, PseudoParameter<'a>>;
pub type PseudoObjectElementRef<'a> = ArenaPtr<'a, PseudoObjectElement<'a>>;

// `PseudoType`s are skeletons of types - partially interpreted expressions and type nodes
// composed to represent how you *should* construct a type out of them. They can be trivially
// mapped into actual types by a real `Checker`, or into a tree of `Node`s directly, without
// needing to make any intermediate types, by a `NodeBuilder`. Unlike checker `Type`s, these are
// never normalized, and multiple pseudo-types may refer to the same underlying `Type`.

// In strada, these were implicit in the AST nodes constructed in `expressionToTypeNode.ts`, which
// repurposed AST nodes for this purpose, but in so doing, often confused weather or not it had validated
// nested nodes for use at a given use-site. By keeping the mapping deferred like this, we can know we haven't
// done any use-site checks until we're ready to map the `PseudoType` into a `Node`, and can cache
// `PseudoType`s across multiple target positions.

#[repr(i16)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub enum PseudoTypeKind {
    Direct,
    Inferred,
    NoResult,
    MaybeConstLocation,
    Union,
    Undefined,
    Null,
    Any,
    String,
    Number,
    BigInt,
    Boolean,
    False,
    True,
    SingleCallSignature,
    Tuple,
    ObjectLiteral,
    StringLiteral,
    NumericLiteral,
    BigIntLiteral,
}

/// Go `PseudoType` (handled as `PseudoTypeRef<'a>`, immutable).
///
/// Go's `data pseudoTypeData` interface, whose implementations embed the `PseudoType` header, is the `data`
/// enum; `as_pseudo_type_x()` are Go's `AsPseudoTypeX()` casts (panic on a shape mismatch like the Go type
/// assertion).
#[derive(Clone, Copy)]
pub struct PseudoType<'a> {
    pub kind: PseudoTypeKind,
    pub data: PseudoTypeData<'a>,
}

/// Go's `pseudoTypeData` implementations. `Base` is `PseudoTypeBase` (the keyword-like kinds); `Literal` serves the
/// three literal kinds.
#[derive(Clone, Copy)]
pub enum PseudoTypeData<'a> {
    Base,
    Direct(PseudoTypeDirect),
    Inferred(PseudoTypeInferred<'a>),
    NoResult(PseudoTypeNoResult),
    MaybeConstLocation(PseudoTypeMaybeConstLocation<'a>),
    Union(PseudoTypeUnion<'a>),
    SingleCallSignature(PseudoTypeSingleCallSignature<'a>),
    Tuple(PseudoTypeTuple<'a>),
    ObjectLiteral(PseudoTypeObjectLiteral<'a>),
    Literal(PseudoTypeLiteral),
}

// Keyword records contain no source nodes. Their owner is process-wide.
fn new_static_pseudo_type(kind: PseudoTypeKind) -> PseudoTypeRef<'static> {
    static KEYWORDS: LazyLock<Region> = LazyLock::new(|| Region::new_scratch(4096));
    KEYWORDS.allocator().alloc_copy(PseudoType { kind, data: PseudoTypeData::Base })
}

pub static PSEUDO_TYPE_UNDEFINED: LazyLock<PseudoTypeRef<'static>> =
    LazyLock::new(|| new_static_pseudo_type(PseudoTypeKind::Undefined));
pub(crate) static PSEUDO_TYPE_NULL: LazyLock<PseudoTypeRef<'static>> =
    LazyLock::new(|| new_static_pseudo_type(PseudoTypeKind::Null));

pub(crate) static PSEUDO_TYPE_STRING: LazyLock<PseudoTypeRef<'static>> =
    LazyLock::new(|| new_static_pseudo_type(PseudoTypeKind::String));
pub(crate) static PSEUDO_TYPE_NUMBER: LazyLock<PseudoTypeRef<'static>> =
    LazyLock::new(|| new_static_pseudo_type(PseudoTypeKind::Number));
pub(crate) static PSEUDO_TYPE_BIG_INT: LazyLock<PseudoTypeRef<'static>> =
    LazyLock::new(|| new_static_pseudo_type(PseudoTypeKind::BigInt));
pub(crate) static PSEUDO_TYPE_BOOLEAN: LazyLock<PseudoTypeRef<'static>> =
    LazyLock::new(|| new_static_pseudo_type(PseudoTypeKind::Boolean));
pub(crate) static PSEUDO_TYPE_FALSE: LazyLock<PseudoTypeRef<'static>> =
    LazyLock::new(|| new_static_pseudo_type(PseudoTypeKind::False));
pub(crate) static PSEUDO_TYPE_TRUE: LazyLock<PseudoTypeRef<'static>> =
    LazyLock::new(|| new_static_pseudo_type(PseudoTypeKind::True));

macro_rules! pseudo_type_cast {
    ($name:ident, $variant:ident, $ty:ty) => {
        pub fn $name(&self) -> &$ty {
            match &self.data {
                PseudoTypeData::$variant(d) => d,
                _ => panic!(
                    concat!(stringify!($name), ": unexpected pseudo type kind {:?}"),
                    self.kind
                ),
            }
        }
    };
}

impl<'a> PseudoType<'a> {
    pseudo_type_cast!(as_pseudo_type_direct, Direct, PseudoTypeDirect);
    pseudo_type_cast!(as_pseudo_type_inferred, Inferred, PseudoTypeInferred<'a>);
    pseudo_type_cast!(as_pseudo_type_no_result, NoResult, PseudoTypeNoResult);
    pseudo_type_cast!(
        as_pseudo_type_maybe_const_location,
        MaybeConstLocation,
        PseudoTypeMaybeConstLocation<'a>
    );
    pseudo_type_cast!(as_pseudo_type_union, Union, PseudoTypeUnion<'a>);
    pseudo_type_cast!(
        as_pseudo_type_single_call_signature,
        SingleCallSignature,
        PseudoTypeSingleCallSignature<'a>
    );
    pseudo_type_cast!(as_pseudo_type_tuple, Tuple, PseudoTypeTuple<'a>);
    pseudo_type_cast!(as_pseudo_type_object_literal, ObjectLiteral, PseudoTypeObjectLiteral<'a>);
    pseudo_type_cast!(as_pseudo_type_literal, Literal, PseudoTypeLiteral);
}

// PseudoTypeDirect directly encodes the type referred to by a given TypeNode
#[derive(Clone, Copy)]
pub struct PseudoTypeDirect {
    pub type_node: P<Node>,
}

// PseudoTypeInferred directly encodes the type referred to by a given Expression
// These represent cases where the expression was too complex for the pseudochecker.
// Most of the time, these locations will produce an error under ID.
// Specific error nodes (shorthand properties, spread assignments, etc.) are stored on the
// ErrorNodes field, collected during pseudochecker construction.
#[derive(Clone, Copy)]
pub struct PseudoTypeInferred<'a> {
    pub expression: P<Node>,
    error_nodes: PackedSlice<'a, P<Node>>,
    pub is_signature_return: bool,
}

impl<'a> PseudoTypeInferred<'a> {
    pub fn error_nodes(&self) -> &'a [P<Node>] {
        self.error_nodes.get()
    }
}

// PseudoTypeNoResult is analogous to PseudoTypeInferred in that it references a case
// where the type was too complex for the pseudochecker. Rather than an expression, however,
// it is referring to the return type of a signature or declaration.
#[derive(Clone, Copy)]
pub struct PseudoTypeNoResult {
    pub declaration: P<Node>,
}

// PseudoTypeMaybeConstLocation encodes the const/regular types of a location so the builder
// can later select the appropriate pseudotype based on the location's context. This is used
// to ensure accuracy in nested expressions without exposing type-based functionality to the pseudochecker.
// A nodebuilder that doesn't do contextual typing would need to, as policy, reject these types if they
// are in a contextually typed position! (Otherwise they could pick one, but either type could be wrong, depending on context!)
// At the top-level, which is generally what ID is concerned with, nothing is contextually typed, so these cases don't generally
// cause problems. Once you get into reused nodes in nested expressions, however, this becomes important.
// In strada, checker `isConstContext` functionality exposed to the pseudochecker + type comparison sanity checking
// on nested results masks the need for this abstraction, but with it present it clearly highlights a shortcoming
// of the ID infernce model and how "standalone" it can(n't) truly be without substantial restrictions on expression inference.
#[derive(Clone, Copy)]
pub struct PseudoTypeMaybeConstLocation<'a> {
    pub node: P<Node>,
    pub const_type: PseudoTypeRef<'a>,
    pub regular_type: PseudoTypeRef<'a>,
}

// PseudoTypeUnion is a collection of psudotypes joined into a union
#[derive(Clone, Copy)]
pub struct PseudoTypeUnion<'a> {
    types: PackedSlice<'a, PseudoTypeRef<'a>>,
}

impl<'a> PseudoTypeUnion<'a> {
    pub fn types(self) -> &'a [PseudoTypeRef<'a>] {
        self.types.get()
    }
}

/// Go `PseudoParameter`, handled as `PseudoParameterRef<'a>`.
#[derive(Clone, Copy)]
pub struct PseudoParameter<'a> {
    pub rest: bool,
    pub name: P<Node>,
    pub optional: bool,
    pub type_: PseudoTypeRef<'a>,
}

// PseudoTypeSingleCallSignature represents an object type with a single call signature, like an arrow or function expression
#[derive(Clone, Copy)]
pub struct PseudoTypeSingleCallSignature<'a> {
    pub signature: P<Node>,
    parameters: PackedSlice<'a, PseudoParameterRef<'a>>,
    type_parameters: PackedSlice<'a, P<Node>>, // TypeParameterDeclaration nodes
    pub return_type: PseudoTypeRef<'a>,
}

impl<'a> PseudoTypeSingleCallSignature<'a> {
    pub fn parameters(&self) -> &'a [PseudoParameterRef<'a>] {
        self.parameters.get()
    }
    pub fn type_parameters(&self) -> &'a [P<Node>] {
        self.type_parameters.get()
    }
}

// PseudoTypeTuple represents a tuple originaing from an `as const` array literal
#[derive(Clone, Copy)]
pub struct PseudoTypeTuple<'a> {
    elements: PackedSlice<'a, PseudoTypeRef<'a>>,
}

impl<'a> PseudoTypeTuple<'a> {
    pub fn elements(self) -> &'a [PseudoTypeRef<'a>] {
        self.elements.get()
    }
}

/// Go `PseudoObjectElement` (handled as `PseudoObjectElementRef<'a>`); Go's `data pseudoObjectElementData` is the
/// `data` enum, `as_pseudo_object_method()` & co. are the casts.
#[derive(Clone, Copy)]
pub struct PseudoObjectElement<'a> {
    pub name: P<Node>,
    pub optional: bool,
    pub kind: PseudoObjectElementKind,
    data: PseudoObjectElementData<'a>,
}

#[derive(Clone, Copy)]
pub enum PseudoObjectElementData<'a> {
    Method(PseudoObjectMethod<'a>),
    PropertyAssignment(PseudoPropertyAssignment<'a>),
    SetAccessor(PseudoSetAccessor<'a>),
    GetAccessor(PseudoGetAccessor<'a>),
}

impl<'a> PseudoObjectElement<'a> {
    pub fn signature(&self) -> Option<P<Node>> {
        match self.kind {
            PseudoObjectElementKind::Method => Some(self.as_pseudo_object_method().signature),
            PseudoObjectElementKind::SetAccessor => Some(self.as_pseudo_set_accessor().signature),
            PseudoObjectElementKind::GetAccessor => Some(self.as_pseudo_get_accessor().signature),
            PseudoObjectElementKind::PropertyAssignment => None,
        }
    }

    pub fn as_pseudo_object_method(&self) -> &PseudoObjectMethod<'a> {
        match &self.data {
            PseudoObjectElementData::Method(d) => d,
            _ => panic!("as_pseudo_object_method: unexpected element kind {:?}", self.kind),
        }
    }

    pub fn as_pseudo_property_assignment(&self) -> &PseudoPropertyAssignment<'a> {
        match &self.data {
            PseudoObjectElementData::PropertyAssignment(d) => d,
            _ => panic!("as_pseudo_property_assignment: unexpected element kind {:?}", self.kind),
        }
    }

    pub fn as_pseudo_set_accessor(&self) -> &PseudoSetAccessor<'a> {
        match &self.data {
            PseudoObjectElementData::SetAccessor(d) => d,
            _ => panic!("as_pseudo_set_accessor: unexpected element kind {:?}", self.kind),
        }
    }

    pub fn as_pseudo_get_accessor(&self) -> &PseudoGetAccessor<'a> {
        match &self.data {
            PseudoObjectElementData::GetAccessor(d) => d,
            _ => panic!("as_pseudo_get_accessor: unexpected element kind {:?}", self.kind),
        }
    }
}

#[repr(i8)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub enum PseudoObjectElementKind {
    Method,
    PropertyAssignment,
    SetAccessor,
    GetAccessor,
}

#[derive(Clone, Copy)]
pub struct PseudoObjectMethod<'a> {
    signature: P<Node>,
    type_parameters: PackedSlice<'a, P<Node>>, // TypeParameterDeclaration nodes
    parameters: PackedSlice<'a, PseudoParameterRef<'a>>,
    pub return_type: PseudoTypeRef<'a>,
}

impl<'a> PseudoObjectMethod<'a> {
    pub fn type_parameters(&self) -> &'a [P<Node>] {
        self.type_parameters.get()
    }
    pub fn parameters(&self) -> &'a [PseudoParameterRef<'a>] {
        self.parameters.get()
    }
}

#[derive(Clone, Copy)]
pub struct PseudoPropertyAssignment<'a> {
    pub readonly: bool,
    pub type_: PseudoTypeRef<'a>,
}

#[derive(Clone, Copy)]
pub struct PseudoSetAccessor<'a> {
    signature: P<Node>,
    pub parameter: PseudoParameterRef<'a>,
}

#[derive(Clone, Copy)]
pub struct PseudoGetAccessor<'a> {
    signature: P<Node>,
    pub type_: PseudoTypeRef<'a>,
}

// PseudoTypeObjectLiteral represents an object type originaing from an object literal
#[derive(Clone, Copy)]
pub struct PseudoTypeObjectLiteral<'a> {
    elements: PackedSlice<'a, PseudoObjectElementRef<'a>>,
}

impl<'a> PseudoTypeObjectLiteral<'a> {
    pub fn elements(self) -> &'a [PseudoObjectElementRef<'a>] {
        self.elements.get()
    }
}

// PseudoTypeLiteral represents a literal type
#[derive(Clone, Copy)]
pub struct PseudoTypeLiteral {
    pub node: P<Node>,
}

impl PseudoChecker {
    fn packed_list<T: Copy>(&self, items: &[T]) -> PackedSlice<'_, T> {
        let storage = self.records();
        PackedSlice::new_in(storage, storage.alloc_slice(items))
    }

    fn new_pseudo_type<'a>(
        &'a self,
        kind: PseudoTypeKind,
        data: PseudoTypeData<'a>,
    ) -> PseudoTypeRef<'a> {
        self.records().alloc_copy(PseudoType { kind, data })
    }

    pub(crate) fn new_pseudo_type_direct(&self, type_node: P<Node>) -> PseudoTypeRef<'_> {
        self.new_pseudo_type(
            PseudoTypeKind::Direct,
            PseudoTypeData::Direct(PseudoTypeDirect { type_node }),
        )
    }

    pub(crate) fn new_pseudo_type_inferred(
        &self,
        expr: P<Node>,
        is_signature_return: bool,
    ) -> PseudoTypeRef<'_> {
        self.new_pseudo_type(
            PseudoTypeKind::Inferred,
            PseudoTypeData::Inferred(PseudoTypeInferred {
                expression: expr,
                error_nodes: PackedSlice::default(),
                is_signature_return,
            }),
        )
    }

    pub(crate) fn new_pseudo_type_inferred_with_errors(
        &self,
        expr: P<Node>,
        is_signature_return: bool,
        error_nodes: &[P<Node>],
    ) -> PseudoTypeRef<'_> {
        self.new_pseudo_type(
            PseudoTypeKind::Inferred,
            PseudoTypeData::Inferred(PseudoTypeInferred {
                expression: expr,
                error_nodes: self.packed_list(error_nodes),
                is_signature_return,
            }),
        )
    }

    pub(crate) fn new_pseudo_type_no_result(&self, decl: P<Node>) -> PseudoTypeRef<'_> {
        self.new_pseudo_type(
            PseudoTypeKind::NoResult,
            PseudoTypeData::NoResult(PseudoTypeNoResult { declaration: decl }),
        )
    }

    pub(crate) fn new_pseudo_type_maybe_const_location<'a>(
        &'a self,
        loc: P<Node>,
        ct: PseudoTypeRef<'a>,
        reg: PseudoTypeRef<'a>,
    ) -> PseudoTypeRef<'a> {
        self.new_pseudo_type(
            PseudoTypeKind::MaybeConstLocation,
            PseudoTypeData::MaybeConstLocation(PseudoTypeMaybeConstLocation {
                node: loc,
                const_type: ct,
                regular_type: reg,
            }),
        )
    }

    pub fn new_pseudo_type_union<'a>(&'a self, types: &[PseudoTypeRef<'a>]) -> PseudoTypeRef<'a> {
        self.new_pseudo_type(
            PseudoTypeKind::Union,
            PseudoTypeData::Union(PseudoTypeUnion { types: self.packed_list(types) }),
        )
    }

    pub(crate) fn new_pseudo_parameter<'a>(
        &'a self,
        is_rest: bool,
        name: P<Node>,
        is_optional: bool,
        t: PseudoTypeRef<'a>,
    ) -> PseudoParameterRef<'a> {
        self.records().alloc_copy(PseudoParameter {
            rest: is_rest,
            name,
            optional: is_optional,
            type_: t,
        })
    }

    pub(crate) fn new_pseudo_type_single_call_signature<'a>(
        &'a self,
        signature: P<Node>,
        parameters: &[PseudoParameterRef<'a>],
        type_parameters: &[P<Node>],
        return_type: PseudoTypeRef<'a>,
    ) -> PseudoTypeRef<'a> {
        self.new_pseudo_type(
            PseudoTypeKind::SingleCallSignature,
            PseudoTypeData::SingleCallSignature(PseudoTypeSingleCallSignature {
                signature,
                parameters: self.packed_list(parameters),
                type_parameters: self.packed_list(type_parameters),
                return_type,
            }),
        )
    }

    pub(crate) fn new_pseudo_type_tuple<'a>(
        &'a self,
        elements: &[PseudoTypeRef<'a>],
    ) -> PseudoTypeRef<'a> {
        self.new_pseudo_type(
            PseudoTypeKind::Tuple,
            PseudoTypeData::Tuple(PseudoTypeTuple { elements: self.packed_list(elements) }),
        )
    }

    fn new_pseudo_object_element<'a>(
        &'a self,
        kind: PseudoObjectElementKind,
        name: P<Node>,
        optional: bool,
        data: PseudoObjectElementData<'a>,
    ) -> PseudoObjectElementRef<'a> {
        self.records().alloc_copy(PseudoObjectElement { name, optional, kind, data })
    }

    pub(crate) fn new_pseudo_object_method<'a>(
        &'a self,
        signature: P<Node>,
        name: P<Node>,
        optional: bool,
        type_parameters: &[P<Node>],
        parameters: &[PseudoParameterRef<'a>],
        return_type: PseudoTypeRef<'a>,
    ) -> PseudoObjectElementRef<'a> {
        self.new_pseudo_object_element(
            PseudoObjectElementKind::Method,
            name,
            optional,
            PseudoObjectElementData::Method(PseudoObjectMethod {
                signature,
                type_parameters: self.packed_list(type_parameters),
                parameters: self.packed_list(parameters),
                return_type,
            }),
        )
    }

    pub(crate) fn new_pseudo_property_assignment<'a>(
        &'a self,
        readonly: bool,
        name: P<Node>,
        optional: bool,
        t: PseudoTypeRef<'a>,
    ) -> PseudoObjectElementRef<'a> {
        self.new_pseudo_object_element(
            PseudoObjectElementKind::PropertyAssignment,
            name,
            optional,
            PseudoObjectElementData::PropertyAssignment(PseudoPropertyAssignment {
                readonly,
                type_: t,
            }),
        )
    }

    pub(crate) fn new_pseudo_set_accessor<'a>(
        &'a self,
        signature: P<Node>,
        name: P<Node>,
        optional: bool,
        p: PseudoParameterRef<'a>,
    ) -> PseudoObjectElementRef<'a> {
        self.new_pseudo_object_element(
            PseudoObjectElementKind::SetAccessor,
            name,
            optional,
            PseudoObjectElementData::SetAccessor(PseudoSetAccessor { signature, parameter: p }),
        )
    }

    pub(crate) fn new_pseudo_get_accessor<'a>(
        &'a self,
        signature: P<Node>,
        name: P<Node>,
        optional: bool,
        t: PseudoTypeRef<'a>,
    ) -> PseudoObjectElementRef<'a> {
        self.new_pseudo_object_element(
            PseudoObjectElementKind::GetAccessor,
            name,
            optional,
            PseudoObjectElementData::GetAccessor(PseudoGetAccessor { signature, type_: t }),
        )
    }

    pub(crate) fn new_pseudo_type_object_literal<'a>(
        &'a self,
        elements: &[PseudoObjectElementRef<'a>],
    ) -> PseudoTypeRef<'a> {
        self.new_pseudo_type(
            PseudoTypeKind::ObjectLiteral,
            PseudoTypeData::ObjectLiteral(PseudoTypeObjectLiteral {
                elements: self.packed_list(elements),
            }),
        )
    }

    pub(crate) fn new_pseudo_type_string_literal(&self, node: P<Node>) -> PseudoTypeRef<'_> {
        self.new_pseudo_type(
            PseudoTypeKind::StringLiteral,
            PseudoTypeData::Literal(PseudoTypeLiteral { node }),
        )
    }

    pub(crate) fn new_pseudo_type_numeric_literal(&self, node: P<Node>) -> PseudoTypeRef<'_> {
        self.new_pseudo_type(
            PseudoTypeKind::NumericLiteral,
            PseudoTypeData::Literal(PseudoTypeLiteral { node }),
        )
    }

    pub(crate) fn new_pseudo_type_big_int_literal(&self, node: P<Node>) -> PseudoTypeRef<'_> {
        self.new_pseudo_type(
            PseudoTypeKind::BigIntLiteral,
            PseudoTypeData::Literal(PseudoTypeLiteral { node }),
        )
    }
}

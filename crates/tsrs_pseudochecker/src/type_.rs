use crate::PseudoChecker;
use tsrs_ast::Node;
use tsrs_core::{ArenaPtr, P, PackedSlice};

pub type PseudoTypeRef<'db, 'a> = ArenaPtr<'a, PseudoType<'db, 'a>>;
pub type PseudoParameterRef<'db, 'a> = ArenaPtr<'a, PseudoParameter<'db, 'a>>;
pub type PseudoObjectElementRef<'db, 'a> = ArenaPtr<'a, PseudoObjectElement<'db, 'a>>;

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
pub struct PseudoType<'db, 'a> {
    pub kind: PseudoTypeKind,
    pub data: PseudoTypeData<'db, 'a>,
}

/// Go's `pseudoTypeData` implementations. `Base` is `PseudoTypeBase` (the keyword-like kinds); `Literal` serves the
/// three literal kinds.
#[derive(Clone, Copy)]
pub enum PseudoTypeData<'db, 'a> {
    Base,
    Direct(PseudoTypeDirect<'db>),
    Inferred(PseudoTypeInferred<'db, 'a>),
    NoResult(PseudoTypeNoResult<'db>),
    MaybeConstLocation(PseudoTypeMaybeConstLocation<'db, 'a>),
    Union(PseudoTypeUnion<'db, 'a>),
    SingleCallSignature(PseudoTypeSingleCallSignature<'db, 'a>),
    Tuple(PseudoTypeTuple<'db, 'a>),
    ObjectLiteral(PseudoTypeObjectLiteral<'db, 'a>),
    Literal(PseudoTypeLiteral<'db>),
}

// Keyword types borrow the same storage as the union or signature that
// requested them. A completed builder releases every keyword it created.
impl PseudoChecker {
    pub fn pseudo_type_undefined<'db>(&self) -> PseudoTypeRef<'db, '_> {
        self.new_pseudo_type(PseudoTypeKind::Undefined, PseudoTypeData::Base)
    }
    pub fn pseudo_type_null<'db>(&self) -> PseudoTypeRef<'db, '_> {
        self.new_pseudo_type(PseudoTypeKind::Null, PseudoTypeData::Base)
    }

    pub fn pseudo_type_string<'db>(&self) -> PseudoTypeRef<'db, '_> {
        self.new_pseudo_type(PseudoTypeKind::String, PseudoTypeData::Base)
    }
    pub fn pseudo_type_number<'db>(&self) -> PseudoTypeRef<'db, '_> {
        self.new_pseudo_type(PseudoTypeKind::Number, PseudoTypeData::Base)
    }
    pub fn pseudo_type_big_int<'db>(&self) -> PseudoTypeRef<'db, '_> {
        self.new_pseudo_type(PseudoTypeKind::BigInt, PseudoTypeData::Base)
    }
    pub fn pseudo_type_boolean<'db>(&self) -> PseudoTypeRef<'db, '_> {
        self.new_pseudo_type(PseudoTypeKind::Boolean, PseudoTypeData::Base)
    }
    pub fn pseudo_type_false<'db>(&self) -> PseudoTypeRef<'db, '_> {
        self.new_pseudo_type(PseudoTypeKind::False, PseudoTypeData::Base)
    }
    pub fn pseudo_type_true<'db>(&self) -> PseudoTypeRef<'db, '_> {
        self.new_pseudo_type(PseudoTypeKind::True, PseudoTypeData::Base)
    }
}

macro_rules! pseudo_type_cast {
    ($name:ident, $variant:ident, $ty:ident $(<$l:lifetime>)?) => {
        pub fn $name(&self) -> &$ty<'db $(,$l)?> {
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

impl<'db, 'a> PseudoType<'db, 'a> {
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
pub struct PseudoTypeDirect<'db> {
    pub type_node: P<'db, Node<'db>>,
}

// PseudoTypeInferred directly encodes the type referred to by a given Expression
// These represent cases where the expression was too complex for the pseudochecker.
// Most of the time, these locations will produce an error under ID.
// Specific error nodes (shorthand properties, spread assignments, etc.) are stored on the
// ErrorNodes field, collected during pseudochecker construction.
#[derive(Clone, Copy)]
pub struct PseudoTypeInferred<'db, 'a> {
    pub expression: P<'db, Node<'db>>,
    error_nodes: PackedSlice<'a, P<'db, Node<'db>>>,
    pub is_signature_return: bool,
}

impl<'db, 'a> PseudoTypeInferred<'db, 'a> {
    pub fn error_nodes(&self) -> &'a [P<'db, Node<'db>>] {
        self.error_nodes.get()
    }
}

// PseudoTypeNoResult is analogous to PseudoTypeInferred in that it references a case
// where the type was too complex for the pseudochecker. Rather than an expression, however,
// it is referring to the return type of a signature or declaration.
#[derive(Clone, Copy)]
pub struct PseudoTypeNoResult<'db> {
    pub declaration: P<'db, Node<'db>>,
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
pub struct PseudoTypeMaybeConstLocation<'db, 'a> {
    pub node: P<'db, Node<'db>>,
    pub const_type: PseudoTypeRef<'db, 'a>,
    pub regular_type: PseudoTypeRef<'db, 'a>,
}

// PseudoTypeUnion is a collection of psudotypes joined into a union
#[derive(Clone, Copy)]
pub struct PseudoTypeUnion<'db, 'a> {
    types: PackedSlice<'a, PseudoTypeRef<'db, 'a>>,
}

impl<'db, 'a> PseudoTypeUnion<'db, 'a> {
    pub fn types(self) -> &'a [PseudoTypeRef<'db, 'a>] {
        self.types.get()
    }
}

/// Go `PseudoParameter`, handled as `PseudoParameterRef<'a>`.
#[derive(Clone, Copy)]
pub struct PseudoParameter<'db, 'a> {
    pub rest: bool,
    pub name: P<'db, Node<'db>>,
    pub optional: bool,
    pub type_: PseudoTypeRef<'db, 'a>,
}

// PseudoTypeSingleCallSignature represents an object type with a single call signature, like an arrow or function expression
#[derive(Clone, Copy)]
pub struct PseudoTypeSingleCallSignature<'db, 'a> {
    pub signature: P<'db, Node<'db>>,
    parameters: PackedSlice<'a, PseudoParameterRef<'db, 'a>>,
    type_parameters: PackedSlice<'a, P<'db, Node<'db>>>, // TypeParameterDeclaration nodes
    pub return_type: PseudoTypeRef<'db, 'a>,
}

impl<'db, 'a> PseudoTypeSingleCallSignature<'db, 'a> {
    pub fn parameters(&self) -> &'a [PseudoParameterRef<'db, 'a>] {
        self.parameters.get()
    }
    pub fn type_parameters(&self) -> &'a [P<'db, Node<'db>>] {
        self.type_parameters.get()
    }
}

// PseudoTypeTuple represents a tuple originaing from an `as const` array literal
#[derive(Clone, Copy)]
pub struct PseudoTypeTuple<'db, 'a> {
    elements: PackedSlice<'a, PseudoTypeRef<'db, 'a>>,
}

impl<'db, 'a> PseudoTypeTuple<'db, 'a> {
    pub fn elements(self) -> &'a [PseudoTypeRef<'db, 'a>] {
        self.elements.get()
    }
}

/// Go `PseudoObjectElement` (handled as `PseudoObjectElementRef<'a>`); Go's `data pseudoObjectElementData` is the
/// `data` enum, `as_pseudo_object_method()` & co. are the casts.
#[derive(Clone, Copy)]
pub struct PseudoObjectElement<'db, 'a> {
    pub name: P<'db, Node<'db>>,
    pub optional: bool,
    pub kind: PseudoObjectElementKind,
    data: PseudoObjectElementData<'db, 'a>,
}

#[derive(Clone, Copy)]
pub enum PseudoObjectElementData<'db, 'a> {
    Method(PseudoObjectMethod<'db, 'a>),
    PropertyAssignment(PseudoPropertyAssignment<'db, 'a>),
    SetAccessor(PseudoSetAccessor<'db, 'a>),
    GetAccessor(PseudoGetAccessor<'db, 'a>),
}

impl<'db, 'a> PseudoObjectElement<'db, 'a> {
    pub fn signature(&self) -> Option<P<'db, Node<'db>>> {
        match self.kind {
            PseudoObjectElementKind::Method => Some(self.as_pseudo_object_method().signature),
            PseudoObjectElementKind::SetAccessor => Some(self.as_pseudo_set_accessor().signature),
            PseudoObjectElementKind::GetAccessor => Some(self.as_pseudo_get_accessor().signature),
            PseudoObjectElementKind::PropertyAssignment => None,
        }
    }

    pub fn as_pseudo_object_method(&self) -> &PseudoObjectMethod<'db, 'a> {
        match &self.data {
            PseudoObjectElementData::Method(d) => d,
            _ => panic!("as_pseudo_object_method: unexpected element kind {:?}", self.kind),
        }
    }

    pub fn as_pseudo_property_assignment(&self) -> &PseudoPropertyAssignment<'db, 'a> {
        match &self.data {
            PseudoObjectElementData::PropertyAssignment(d) => d,
            _ => panic!("as_pseudo_property_assignment: unexpected element kind {:?}", self.kind),
        }
    }

    pub fn as_pseudo_set_accessor(&self) -> &PseudoSetAccessor<'db, 'a> {
        match &self.data {
            PseudoObjectElementData::SetAccessor(d) => d,
            _ => panic!("as_pseudo_set_accessor: unexpected element kind {:?}", self.kind),
        }
    }

    pub fn as_pseudo_get_accessor(&self) -> &PseudoGetAccessor<'db, 'a> {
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
pub struct PseudoObjectMethod<'db, 'a> {
    signature: P<'db, Node<'db>>,
    type_parameters: PackedSlice<'a, P<'db, Node<'db>>>, // TypeParameterDeclaration nodes
    parameters: PackedSlice<'a, PseudoParameterRef<'db, 'a>>,
    pub return_type: PseudoTypeRef<'db, 'a>,
}

impl<'db, 'a> PseudoObjectMethod<'db, 'a> {
    pub fn type_parameters(&self) -> &'a [P<'db, Node<'db>>] {
        self.type_parameters.get()
    }
    pub fn parameters(&self) -> &'a [PseudoParameterRef<'db, 'a>] {
        self.parameters.get()
    }
}

#[derive(Clone, Copy)]
pub struct PseudoPropertyAssignment<'db, 'a> {
    pub readonly: bool,
    pub type_: PseudoTypeRef<'db, 'a>,
}

#[derive(Clone, Copy)]
pub struct PseudoSetAccessor<'db, 'a> {
    signature: P<'db, Node<'db>>,
    pub parameter: PseudoParameterRef<'db, 'a>,
}

#[derive(Clone, Copy)]
pub struct PseudoGetAccessor<'db, 'a> {
    signature: P<'db, Node<'db>>,
    pub type_: PseudoTypeRef<'db, 'a>,
}

// PseudoTypeObjectLiteral represents an object type originaing from an object literal
#[derive(Clone, Copy)]
pub struct PseudoTypeObjectLiteral<'db, 'a> {
    elements: PackedSlice<'a, PseudoObjectElementRef<'db, 'a>>,
}

impl<'db, 'a> PseudoTypeObjectLiteral<'db, 'a> {
    pub fn elements(self) -> &'a [PseudoObjectElementRef<'db, 'a>] {
        self.elements.get()
    }
}

// PseudoTypeLiteral represents a literal type
#[derive(Clone, Copy)]
pub struct PseudoTypeLiteral<'db> {
    pub node: P<'db, Node<'db>>,
}

impl PseudoChecker {
    fn packed_list<T: Copy>(&self, items: &[T]) -> PackedSlice<'_, T> {
        let storage = self.records();
        PackedSlice::new_in(storage, storage.alloc_slice(items))
    }

    fn new_pseudo_type<'db, 'a>(
        &'a self,
        kind: PseudoTypeKind,
        data: PseudoTypeData<'db, 'a>,
    ) -> PseudoTypeRef<'db, 'a> {
        self.records().alloc_copy(PseudoType { kind, data })
    }

    pub(crate) fn new_pseudo_type_direct<'db>(
        &self,
        type_node: P<'db, Node<'db>>,
    ) -> PseudoTypeRef<'db, '_> {
        self.new_pseudo_type(
            PseudoTypeKind::Direct,
            PseudoTypeData::Direct(PseudoTypeDirect { type_node }),
        )
    }

    pub(crate) fn new_pseudo_type_inferred<'db>(
        &self,
        expr: P<'db, Node<'db>>,
        is_signature_return: bool,
    ) -> PseudoTypeRef<'db, '_> {
        self.new_pseudo_type(
            PseudoTypeKind::Inferred,
            PseudoTypeData::Inferred(PseudoTypeInferred {
                expression: expr,
                error_nodes: PackedSlice::default(),
                is_signature_return,
            }),
        )
    }

    pub(crate) fn new_pseudo_type_inferred_with_errors<'db>(
        &self,
        expr: P<'db, Node<'db>>,
        is_signature_return: bool,
        error_nodes: &[P<'db, Node<'db>>],
    ) -> PseudoTypeRef<'db, '_> {
        self.new_pseudo_type(
            PseudoTypeKind::Inferred,
            PseudoTypeData::Inferred(PseudoTypeInferred {
                expression: expr,
                error_nodes: self.packed_list(error_nodes),
                is_signature_return,
            }),
        )
    }

    pub(crate) fn new_pseudo_type_no_result<'db>(
        &self,
        decl: P<'db, Node<'db>>,
    ) -> PseudoTypeRef<'db, '_> {
        self.new_pseudo_type(
            PseudoTypeKind::NoResult,
            PseudoTypeData::NoResult(PseudoTypeNoResult { declaration: decl }),
        )
    }

    pub(crate) fn new_pseudo_type_maybe_const_location<'db, 'a>(
        &'a self,
        loc: P<'db, Node<'db>>,
        ct: PseudoTypeRef<'db, 'a>,
        reg: PseudoTypeRef<'db, 'a>,
    ) -> PseudoTypeRef<'db, 'a> {
        self.new_pseudo_type(
            PseudoTypeKind::MaybeConstLocation,
            PseudoTypeData::MaybeConstLocation(PseudoTypeMaybeConstLocation {
                node: loc,
                const_type: ct,
                regular_type: reg,
            }),
        )
    }

    pub fn new_pseudo_type_union<'db, 'a>(
        &'a self,
        types: &[PseudoTypeRef<'db, 'a>],
    ) -> PseudoTypeRef<'db, 'a> {
        self.new_pseudo_type(
            PseudoTypeKind::Union,
            PseudoTypeData::Union(PseudoTypeUnion { types: self.packed_list(types) }),
        )
    }

    pub(crate) fn new_pseudo_parameter<'db, 'a>(
        &'a self,
        is_rest: bool,
        name: P<'db, Node<'db>>,
        is_optional: bool,
        t: PseudoTypeRef<'db, 'a>,
    ) -> PseudoParameterRef<'db, 'a> {
        self.records().alloc_copy(PseudoParameter {
            rest: is_rest,
            name,
            optional: is_optional,
            type_: t,
        })
    }

    pub(crate) fn new_pseudo_type_single_call_signature<'db, 'a>(
        &'a self,
        signature: P<'db, Node<'db>>,
        parameters: &[PseudoParameterRef<'db, 'a>],
        type_parameters: &[P<'db, Node<'db>>],
        return_type: PseudoTypeRef<'db, 'a>,
    ) -> PseudoTypeRef<'db, 'a> {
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

    pub(crate) fn new_pseudo_type_tuple<'db, 'a>(
        &'a self,
        elements: &[PseudoTypeRef<'db, 'a>],
    ) -> PseudoTypeRef<'db, 'a> {
        self.new_pseudo_type(
            PseudoTypeKind::Tuple,
            PseudoTypeData::Tuple(PseudoTypeTuple { elements: self.packed_list(elements) }),
        )
    }

    fn new_pseudo_object_element<'db, 'a>(
        &'a self,
        kind: PseudoObjectElementKind,
        name: P<'db, Node<'db>>,
        optional: bool,
        data: PseudoObjectElementData<'db, 'a>,
    ) -> PseudoObjectElementRef<'db, 'a> {
        self.records().alloc_copy(PseudoObjectElement { name, optional, kind, data })
    }

    pub(crate) fn new_pseudo_object_method<'db, 'a>(
        &'a self,
        signature: P<'db, Node<'db>>,
        name: P<'db, Node<'db>>,
        optional: bool,
        type_parameters: &[P<'db, Node<'db>>],
        parameters: &[PseudoParameterRef<'db, 'a>],
        return_type: PseudoTypeRef<'db, 'a>,
    ) -> PseudoObjectElementRef<'db, 'a> {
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

    pub(crate) fn new_pseudo_property_assignment<'db, 'a>(
        &'a self,
        readonly: bool,
        name: P<'db, Node<'db>>,
        optional: bool,
        t: PseudoTypeRef<'db, 'a>,
    ) -> PseudoObjectElementRef<'db, 'a> {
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

    pub(crate) fn new_pseudo_set_accessor<'db, 'a>(
        &'a self,
        signature: P<'db, Node<'db>>,
        name: P<'db, Node<'db>>,
        optional: bool,
        p: PseudoParameterRef<'db, 'a>,
    ) -> PseudoObjectElementRef<'db, 'a> {
        self.new_pseudo_object_element(
            PseudoObjectElementKind::SetAccessor,
            name,
            optional,
            PseudoObjectElementData::SetAccessor(PseudoSetAccessor { signature, parameter: p }),
        )
    }

    pub(crate) fn new_pseudo_get_accessor<'db, 'a>(
        &'a self,
        signature: P<'db, Node<'db>>,
        name: P<'db, Node<'db>>,
        optional: bool,
        t: PseudoTypeRef<'db, 'a>,
    ) -> PseudoObjectElementRef<'db, 'a> {
        self.new_pseudo_object_element(
            PseudoObjectElementKind::GetAccessor,
            name,
            optional,
            PseudoObjectElementData::GetAccessor(PseudoGetAccessor { signature, type_: t }),
        )
    }

    pub(crate) fn new_pseudo_type_object_literal<'db, 'a>(
        &'a self,
        elements: &[PseudoObjectElementRef<'db, 'a>],
    ) -> PseudoTypeRef<'db, 'a> {
        self.new_pseudo_type(
            PseudoTypeKind::ObjectLiteral,
            PseudoTypeData::ObjectLiteral(PseudoTypeObjectLiteral {
                elements: self.packed_list(elements),
            }),
        )
    }

    pub(crate) fn new_pseudo_type_string_literal<'db>(
        &self,
        node: P<'db, Node<'db>>,
    ) -> PseudoTypeRef<'db, '_> {
        self.new_pseudo_type(
            PseudoTypeKind::StringLiteral,
            PseudoTypeData::Literal(PseudoTypeLiteral { node }),
        )
    }

    pub(crate) fn new_pseudo_type_numeric_literal<'db>(
        &self,
        node: P<'db, Node<'db>>,
    ) -> PseudoTypeRef<'db, '_> {
        self.new_pseudo_type(
            PseudoTypeKind::NumericLiteral,
            PseudoTypeData::Literal(PseudoTypeLiteral { node }),
        )
    }

    pub(crate) fn new_pseudo_type_big_int_literal<'db>(
        &self,
        node: P<'db, Node<'db>>,
    ) -> PseudoTypeRef<'db, '_> {
        self.new_pseudo_type(
            PseudoTypeKind::BigIntLiteral,
            PseudoTypeData::Literal(PseudoTypeLiteral { node }),
        )
    }
}

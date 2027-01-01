//! Non-function declarations of `checker.go`, the `Checker` struct, `NewChecker`, and the methods that replace Go's
//! function-valued `Checker` fields.

use std::sync::LazyLock;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::direct_bitflags as bitflags;

use crate::storage::ListCell;
use crate::*;

// CheckMode

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct CheckMode: u32 {
        const Normal = 0; // Normal type checking
        const Contextual = 1 << 0; // Explicitly assigned contextual type, therefore not cacheable
        const Inferential = 1 << 1; // Inferential typing
        const SkipContextSensitive = 1 << 2; // Skip context sensitive function expressions
        const SkipGenericFunctions = 1 << 3; // Skip single signature generic functions
        const IsForSignatureHelp = 1 << 4; // Call resolution for purposes of signature help
        const RestBindingElement = 1 << 5; // Checking a type that is going to be used to determine the type of a rest binding element
        //   e.g. in `const { a, ...rest } = foo`, when checking the type of `foo` to determine the type of `rest`,
        //   we need to preserve generic types instead of substituting them for constraints
        const TypeOnly = 1 << 6; // Called from getTypeOfExpression, diagnostics may be omitted
        const ForceTuple = 1 << 7;
    }
}

/// Go `type TypeSystemEntity any` (always one of these in practice).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TypeSystemEntity<'db, 'cx> {
    Node(P<'db, Node<'db>>),
    Symbol(P<'db, Symbol<'db>>),
    Type(P<'cx, Type<'db, 'cx>>),
    Signature(P<'cx, Signature<'db, 'cx>>),
}

impl<'db: 'cx, 'cx> From<P<'db, Node<'db>>> for TypeSystemEntity<'db, 'cx> {
    fn from(v: P<'db, Node<'db>>) -> Self {
        TypeSystemEntity::Node(v)
    }
}
impl<'db: 'cx, 'cx> From<P<'db, Symbol<'db>>> for TypeSystemEntity<'db, 'cx> {
    fn from(v: P<'db, Symbol<'db>>) -> Self {
        TypeSystemEntity::Symbol(v)
    }
}
impl<'db: 'cx, 'cx> From<P<'cx, Type<'db, 'cx>>> for TypeSystemEntity<'db, 'cx> {
    fn from(v: P<'cx, Type<'db, 'cx>>) -> Self {
        TypeSystemEntity::Type(v)
    }
}
impl<'db: 'cx, 'cx> From<P<'cx, Signature<'db, 'cx>>> for TypeSystemEntity<'db, 'cx> {
    fn from(v: P<'cx, Signature<'db, 'cx>>) -> Self {
        TypeSystemEntity::Signature(v)
    }
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum TypeSystemPropertyName {
    #[default]
    Type,
    ResolvedBaseConstructorType,
    DeclaredType,
    ResolvedReturnType,
    ResolvedBaseConstraint,
    ResolvedTypeArguments,
    ResolvedBaseTypes,
    WriteType,
    InitializerIsUndefined,
    AliasTarget,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TypeResolution<'db, 'cx> {
    pub(crate) target: TypeSystemEntity<'db, 'cx>,
    pub(crate) property_name: TypeSystemPropertyName,
    /// `Type` and `WriteType` pushes already own a slot. Reborrow its current value on each scan.
    pub(crate) value_link: Option<ResolutionLink>,
    pub(crate) result: bool,
    /// Flow memo taint source of what is computed while this resolution is in progress (flowmemo.rs).
    pub(crate) serial: u32,
}

// Reuse the space of the old four-byte property tag and tail padding.
const _: () =
    assert!(size_of::<TypeResolution>() <= if size_of::<P<Symbol>>() == 4 { 20 } else { 32 });

/// tsrs-only: a constraint cached while base types were being resolved (`Checker::base_types_constraint_log`).
#[derive(Clone, Copy)]
pub(crate) enum WindowConstraint<'db, 'cx> {
    /// `IndexedAccessType::resolved_constraint`
    IndexedAccess(P<'cx, Type<'db, 'cx>>),
    /// The resolved base constraint (`resolved_base_constraint_of`).
    Base(P<'cx, Type<'db, 'cx>>),
}

// ContextualInfo

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ContextualInfo<'db, 'cx> {
    pub(crate) node: P<'db, Node<'db>>,
    pub(crate) t: Option<P<'cx, Type<'db, 'cx>>>,
    pub(crate) is_cache: bool,
}

// InferenceContextInfo

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct InferenceContextInfo<'db, 'cx> {
    pub(crate) node: P<'db, Node<'db>>,
    pub(crate) context: Option<P<'cx, InferenceContext<'db, 'cx>>>,
}

// WideningKind

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub enum WideningKind {
    #[default]
    Normal,
    FunctionReturn,
    GeneratorNext,
    GeneratorYield,
}

// EnumLiteralKey

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct EnumLiteralKey<'db> {
    pub(crate) enum_symbol: P<'db, Symbol<'db>>,
    pub(crate) value: LiteralValue<'db>,
}

// EnumRelationKey

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct EnumRelationKey {
    pub(crate) source_id: SymbolId,
    pub(crate) target_id: SymbolId,
}

// TypeCacheKind

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub enum CachedTypeKind {
    #[default]
    LiteralUnionBaseType,
    IndexType,
    StringIndexType,
    EquivalentBaseType,
    ApparentType,
    AwaitedType,
    EvolvingArrayType,
    ArrayLiteralType,
    PermissiveInstantiation,
    RestrictiveInstantiation,
    RestrictiveTypeParameter,
    IndexedAccessForReading,
    IndexedAccessForWriting,
    Widened,
    RegularObjectLiteral,
    PromisedTypeOfPromise,
    DefaultOnlyType,
    SyntheticType,
    DecoratorContext,
    DecoratorContextStatic,
    DecoratorContextPrivate,
    DecoratorContextPrivateStatic,
    NonDistributedConditionalType,
    SimplifiedConditionalTypeForReading,
    SimplifiedConditionalTypeForWriting,
}

// CachedTypeKey

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct CachedTypeKey {
    pub(crate) kind: CachedTypeKind,
    pub(crate) type_id: TypeId,
}

// NarrowedTypeKey

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct NarrowedTypeKey<'db, 'cx> {
    pub(crate) t: P<'cx, Type<'db, 'cx>>,
    pub(crate) candidate: P<'cx, Type<'db, 'cx>>,
    pub(crate) assume_true: bool,
    pub(crate) check_derived: bool,
}

// UnionOfUnionKey

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct UnionOfUnionKey {
    pub(crate) id1: TypeId,
    pub(crate) id2: TypeId,
    pub(crate) r: UnionReduction,
    pub(crate) a: CacheHashKey,
}

// CachedSignatureKey

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct CachedSignatureKey<'db, 'cx> {
    pub(crate) sig: P<'cx, Signature<'db, 'cx>>,
    pub(crate) key: CacheHashKey, // Type list key or one of the special keys below
}

pub(crate) const SIGNATURE_KEY_ERASED: CacheHashKey = CacheHashKey::hash_string_128("-");
pub(crate) const SIGNATURE_KEY_CANONICAL: CacheHashKey = CacheHashKey::hash_string_128("*");
pub(crate) const SIGNATURE_KEY_BASE: CacheHashKey = CacheHashKey::hash_string_128("#");
pub(crate) const SIGNATURE_KEY_INNER: CacheHashKey = CacheHashKey::hash_string_128("<");
pub(crate) const SIGNATURE_KEY_OUTER: CacheHashKey = CacheHashKey::hash_string_128(">");

// StringMappingKey

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct StringMappingKey<'db, 'cx> {
    pub(crate) s: P<'db, Symbol<'db>>,
    pub(crate) t: P<'cx, Type<'db, 'cx>>,
}

// AssignmentReducedKey

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct AssignmentReducedKey {
    pub(crate) id1: TypeId,
    pub(crate) id2: TypeId,
}

// DiscriminatedContextualTypeKey

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct DiscriminatedContextualTypeKey {
    pub(crate) node_id: NodeId,
    pub(crate) type_id: TypeId,
}

// InstantiationExpressionKey

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct InstantiationExpressionKey {
    pub(crate) node_id: NodeId,
    pub(crate) type_id: TypeId,
}

// SubstitutionTypeKey

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct SubstitutionTypeKey {
    pub(crate) base_id: TypeId,
    pub(crate) constraint_id: TypeId,
}

// ReverseMappedTypeKey

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ReverseMappedTypeKey {
    pub(crate) source_id: TypeId,
    pub(crate) target_id: TypeId,
    pub(crate) constraint_id: TypeId,
}

// IterationTypesKey

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct IterationTypesKey {
    pub(crate) type_id: TypeId,
    pub(crate) use_: IterationUse,
}

// PropertiesTypesKey

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct PropertiesTypesKey {
    pub(crate) type_id: TypeId,
    pub(crate) include: TypeFlags,
    pub(crate) include_origin: bool,
}

// NonExistentPropertyKey

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct NonExistentPropertyKey<'db, 'cx> {
    pub(crate) prop_node: P<'db, Node<'db>>,
    pub(crate) containing_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) is_unchecked_js: bool,
}

// FlowLoopKey

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct FlowLoopKey<'db> {
    pub(crate) flow_node: P<'db, FlowNode<'db>>,
    pub(crate) ref_key: CacheHashKey,
}

#[derive(Clone, Debug)]
pub struct FlowLoopInfo<'db, 'cx> {
    pub(crate) key: FlowLoopKey<'db>,
    pub(crate) types: Vec<P<'cx, Type<'db, 'cx>>>,
    /// Flow memo taint source of the in-process types (flowmemo.rs).
    pub(crate) serial: u32,
}

// InferenceFlags

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct InferenceFlags: u8 {
        const None = 0; // No special inference behaviors
        const NoDefault = 1 << 0; // Infer silentNeverType for no inferences (otherwise anyType or unknownType)
        const AnyDefault = 1 << 1; // Infer anyType (in JS files) for no inferences (otherwise unknownType)
        const SkippedGenericFunction = 1 << 2; // A generic function was skipped during inference
        const NoConstraintChecks = 1 << 3;
    }
}

// InferenceContext
//
// 1.43M contexts on the private monorepo single, so the four fields that fewer than 4% of them set (return mappers, inferred type
// parameters, intra-expression sites) live in a tail allocated on the first non-default write (`InferenceContextRare`,
// read through accessors that return the zero value when it is absent), and `inferences` packs with `flags`:
// 56 bytes on a 64-bit target. The comparison state fits with the flags.

type ComparisonSource<'db, 'cx> =
    tsrs_core::ptr::PointerChoice<'cx, Relater<'db, 'cx>, TypeComparer<'db, 'cx>>;

#[derive(Default)]
#[repr(align(8))]
pub struct InferenceContext<'db, 'cx> {
    pub inferences: ListCell<'cx, P<'cx, InferenceInfo<'db, 'cx>>>, // Inferences made for each type parameter
    pub(crate) flags: tsrs_core::SharedCell<InferenceFlags>,        // Inference flags
    pub(crate) signature: tsrs_core::SharedCell<Option<P<'cx, Signature<'db, 'cx>>>>, // Generic signature for which inferences are made (if any)
    comparison: tsrs_core::SharedCell<ComparisonSource<'db, 'cx>>,
    comparison_state: u8,
    // Mapper that fixes inferences / that doesn't: created on first use with `TSRS_LAZY_INFERENCE_MAPPERS` (`mapper()`,
    // `non_fixing_mapper()`), see notes/mem-round3.md.
    mapper: tsrs_core::SharedCell<Option<P<'cx, TypeMapper<'db, 'cx>>>>,
    non_fixing_mapper: tsrs_core::SharedCell<Option<P<'cx, TypeMapper<'db, 'cx>>>>,
    // Keep escape state separate from the handle. Both fit next to the byte-sized flags.
    rare: tsrs_core::SharedCell<Option<P<'cx, InferenceContextRare<'db, 'cx>>>>,
    escaped: tsrs_core::SharedCell<bool>,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<InferenceContext>() == 56);
#[cfg(target_pointer_width = "32")]
const _: () = assert!(std::mem::size_of::<InferenceContext>() == 32);

#[derive(Default)]
pub(crate) struct InferenceContextRare<'db, 'cx> {
    return_mapper: tsrs_core::SharedCell<Option<P<'cx, TypeMapper<'db, 'cx>>>>, // Type mapper for inferences from return types (if any)
    outer_return_mapper: tsrs_core::SharedCell<Option<P<'cx, TypeMapper<'db, 'cx>>>>, // Type mapper for inferences from return types of outer function (if any)
    inferred_type_parameters: crate::storage::ListCell<'cx, P<'cx, Type<'db, 'cx>>>, // Inferred type parameters for function result
    intra_expression_inference_sites:
        tsrs_core::FrozenCell<Vec<IntraExpressionInferenceSite<'db, 'cx>>>,
}

impl<'db: 'cx, 'cx> InferenceContext<'db, 'cx> {
    pub(crate) fn new(
        db: crate::CheckerDb<'db, 'cx>,
        inferences: &'cx [P<'cx, InferenceInfo<'db, 'cx>>],
        signature: Option<P<'cx, Signature<'db, 'cx>>>,
        flags: InferenceFlags,
        compare_types: TypeComparison<'db, 'cx>,
    ) -> InferenceContext<'db, 'cx> {
        let (comparison, comparison_state) = match compare_types {
            TypeComparison::Related(r, state) => (ComparisonSource::First(Some(r)), state),
            TypeComparison::Assignable => (ComparisonSource::Second(None), 0),
            TypeComparison::External(callback) => (ComparisonSource::Second(Some(callback)), 0),
        };
        InferenceContext {
            inferences: ListCell::new(&db.data, inferences),
            signature: tsrs_core::SharedCell::new(signature),
            flags: tsrs_core::SharedCell::new(flags),
            comparison: tsrs_core::SharedCell::new(comparison),
            comparison_state,
            ..Default::default()
        }
    }

    #[inline]
    pub(crate) fn comparison(&self) -> Option<TypeComparison<'db, 'cx>> {
        match self.comparison.get() {
            ComparisonSource::First(None) => None,
            ComparisonSource::First(Some(r)) => {
                Some(TypeComparison::Related(r, self.comparison_state))
            }
            ComparisonSource::Second(None) => Some(TypeComparison::Assignable),
            ComparisonSource::Second(Some(cb)) => Some(TypeComparison::External(cb)),
        }
    }

    /// Caller-supplied comparison, independent of this context's region.
    pub fn external_comparer(&self) -> Option<TypeComparer<'db, 'cx>> {
        match self.comparison()? {
            TypeComparison::External(callback) => Some(*callback.get()),
            _ => None,
        }
    }

    /// Copy a caller's static callback into the destination region. The
    /// source context's thin handle can expire before its clone is used.
    #[inline]
    pub(crate) fn comparison_for_clone(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
    ) -> TypeComparison<'db, 'cx> {
        if let Some(callback) = self.external_comparer() {
            TypeComparison::External(P::new(&db.data, callback))
        } else {
            self.comparison().expect("initialized comparison")
        }
    }

    /// Whether one of the context's inference mappers escaped (it may be used after its creator is done).
    pub fn escaped(&self) -> bool {
        self.escaped.get()
    }

    /// Marks the context escaped, with every mapper it holds (an escaped context's mappers may be used through it).
    pub(crate) fn escape(&self) {
        // As for mappers (`escape_mapper`): a frozen seed context is never recycled by a fork.
        if self.escaped() || tsrs_core::sharedgraph::frozen(self) {
            return;
        }
        self.escaped.set(true);
        for m in [
            self.mapper.get(),
            self.non_fixing_mapper.get(),
            self.return_mapper(),
            self.outer_return_mapper(),
        ]
        .into_iter()
        .flatten()
        {
            escape_mapper(m);
        }
    }

    /// The context's own inference mappers, when created (for recycling).
    pub fn own_mappers(&self) -> [Option<P<'cx, TypeMapper<'db, 'cx>>>; 2] {
        [self.mapper.get(), self.non_fixing_mapper.get()]
    }
}

/// A mapper retains its owner's handle. Requiring the handle here prevents
/// constructing a mapper from a temporary or stack-allocated context.
pub trait InferenceContextExt<'db, 'cx> {
    /// Go `context.mapper`, which fixes inferences as it reads them.
    fn mapper(self, db: crate::CheckerDb<'db, 'cx>) -> Option<P<'cx, TypeMapper<'db, 'cx>>>;
    /// Go `context.nonFixingMapper`, which leaves inferences open.
    fn non_fixing_mapper(
        self,
        db: crate::CheckerDb<'db, 'cx>,
    ) -> Option<P<'cx, TypeMapper<'db, 'cx>>>;
}

impl<'db: 'cx, 'cx> InferenceContextExt<'db, 'cx> for P<'cx, InferenceContext<'db, 'cx>> {
    #[inline]
    fn mapper(self, db: crate::CheckerDb<'db, 'cx>) -> Option<P<'cx, TypeMapper<'db, 'cx>>> {
        Some(InferenceContext::get_or_create_mapper(db, self, &self.mapper, true))
    }

    #[inline]
    fn non_fixing_mapper(
        self,
        db: crate::CheckerDb<'db, 'cx>,
    ) -> Option<P<'cx, TypeMapper<'db, 'cx>>> {
        Some(InferenceContext::get_or_create_mapper(db, self, &self.non_fixing_mapper, false))
    }
}

impl<'db: 'cx, 'cx> InferenceContext<'db, 'cx> {
    #[inline]
    fn get_or_create_mapper(
        db: crate::CheckerDb<'db, 'cx>,
        context: P<'cx, Self>,
        slot: &tsrs_core::SharedCell<Option<P<'cx, TypeMapper<'db, 'cx>>>>,
        fixing: bool,
    ) -> P<'cx, TypeMapper<'db, 'cx>> {
        if let Some(mapper) = slot.get() {
            return mapper;
        }
        let mapper = new_inference_type_mapper(db, context, fixing);
        if context.escaped() {
            escape_mapper(mapper);
        }
        slot.set(Some(mapper));
        mapper
    }

    pub(crate) fn set_non_fixing_mapper(&self, mapper: P<'cx, TypeMapper<'db, 'cx>>) {
        if self.escaped() {
            escape_mapper(mapper);
        }
        self.non_fixing_mapper.set(Some(mapper));
    }

    fn rare_for_write(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
    ) -> P<'cx, InferenceContextRare<'db, 'cx>> {
        if let Some(rare) = self.rare.get() {
            rare
        } else {
            let rare = db.record(InferenceContextRare::default());
            self.rare.set(Some(rare));
            rare
        }
    }
    pub(crate) fn return_mapper(&self) -> Option<P<'cx, TypeMapper<'db, 'cx>>> {
        self.rare.get()?.return_mapper.get()
    }
    // The return mappers live and die with the context: they escape when it does (`escape` walks them), and
    // `recycle` detaches them before reuse (notes/mem-scoped-arenas.md).
    pub(crate) fn set_return_mapper(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        mapper: Option<P<'cx, TypeMapper<'db, 'cx>>>,
    ) {
        if mapper.is_some() || self.rare.get().is_some() {
            if let Some(m) = mapper
                && self.escaped()
            {
                escape_mapper(m);
            }
            self.rare_for_write(db).return_mapper.set(mapper);
        }
    }
    pub(crate) fn outer_return_mapper(&self) -> Option<P<'cx, TypeMapper<'db, 'cx>>> {
        self.rare.get()?.outer_return_mapper.get()
    }
    pub(crate) fn set_outer_return_mapper(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        mapper: Option<P<'cx, TypeMapper<'db, 'cx>>>,
    ) {
        if mapper.is_some() || self.rare.get().is_some() {
            if let Some(m) = mapper
                && self.escaped()
            {
                escape_mapper(m);
            }
            self.rare_for_write(db).outer_return_mapper.set(mapper);
        }
    }
    pub(crate) fn inferred_type_parameters(&self) -> &'cx [P<'cx, Type<'db, 'cx>>] {
        self.rare.get().map_or(&[], |r| r.inferred_type_parameters.get())
    }
    pub(crate) fn set_inferred_type_parameters(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        type_parameters: &'cx [P<'cx, Type<'db, 'cx>>],
    ) {
        if !type_parameters.is_empty() || self.rare.get().is_some() {
            self.rare_for_write(db).inferred_type_parameters.set(&db.data, type_parameters);
        }
    }
    pub(crate) fn has_intra_expression_inference_sites(&self) -> bool {
        self.rare.get().is_some_and(|r| !r.intra_expression_inference_sites.borrow().is_empty())
    }
    pub(crate) fn intra_expression_inference_sites(
        &self,
    ) -> Vec<IntraExpressionInferenceSite<'db, 'cx>> {
        self.rare
            .get()
            .map_or_else(Vec::new, |r| r.intra_expression_inference_sites.borrow().clone())
    }
    pub(crate) fn push_intra_expression_inference_site(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        site: IntraExpressionInferenceSite<'db, 'cx>,
    ) {
        self.rare_for_write(db).intra_expression_inference_sites.borrow_mut().push(site);
    }
    pub(crate) fn clear_intra_expression_inference_sites(&self) {
        if let Some(rare) = self.rare.get() {
            rare.intra_expression_inference_sites.borrow_mut().clear();
        }
    }

    /// Reuse the whole context as one initialized object. In particular the
    /// info slice, candidate cells and lazy mapper identities remain valid.
    /// Only private, completed calls with the built-in comparer are eligible.
    pub(crate) fn recycle(pool: &MapperPool<'db, 'cx>, n: P<'cx, InferenceContext<'db, 'cx>>) {
        let db = pool.db;
        if n.escaped()
            || tsrs_core::sharedgraph::frozen(&*n)
            || !matches!(n.comparison(), Some(TypeComparison::Assignable))
        {
            return;
        }
        let inferences = n.inferences.get();
        let Ok(class) = u8::try_from(inferences.len()) else {
            return;
        };
        if let Some(rare) = n.rare.get() {
            let return_mapper = rare.return_mapper.take();
            if let Some(o) = rare.outer_return_mapper.take()
                && !o.escaped()
            {
                match o.data() {
                    TypeMapperData::Merged { m1, m2 } => {
                        InferenceContext::recycle_held_mapper(pool, m2);
                        if Some(m1) != return_mapper {
                            InferenceContext::recycle_held_mapper(pool, m1);
                        }
                    }
                    _ => InferenceContext::recycle_held_mapper(pool, o),
                }
            }
            if let Some(r) = return_mapper {
                InferenceContext::recycle_held_mapper(pool, r);
            }
            rare.inferred_type_parameters.set(&db.data, &[]);
            rare.intra_expression_inference_sites.borrow_mut().clear();
        }
        // A conditional wraps its own non-fixing mapper in a composite.
        // Recover it before the caller returns the wrapper to its pool.
        // Never retain a mapper borrowed from an enclosing call.
        for (slot, fixing) in [(&n.mapper, true), (&n.non_fixing_mapper, false)] {
            let Some(mapper) = slot.get() else { continue };
            let own = TypeMapper::context_mapper(mapper, n, fixing);
            if own != Some(mapper) {
                slot.set(own);
            }
        }
        let i = usize::from(class);
        let mut bins = pool.inference.borrow_mut();
        if bins.len() <= i {
            bins.resize_with(i + 1, Vec::new);
        }
        bins[i].push(n);
    }

    pub(crate) fn reuse(
        pool: &MapperPool<'db, 'cx>,
        len: usize,
        signature: Option<P<'cx, Signature<'db, 'cx>>>,
        flags: InferenceFlags,
        comparison: TypeComparison<'db, 'cx>,
    ) -> Option<P<'cx, Self>> {
        if !matches!(comparison, TypeComparison::Assignable) {
            return None;
        }
        let class = u8::try_from(len).ok()?;
        let n = pool.inference.borrow_mut().get_mut(usize::from(class))?.pop()?;
        debug_assert_eq!(n.inferences.get().len(), len);
        debug_assert!(!n.escaped());
        n.signature.set(signature);
        n.flags.set(flags);
        Some(n)
    }

    /// Recycles the clone behind `m`, the mapper (`InferenceContext::mapper`) of a context that only `m`'s holder,
    /// which is being recycled, refers to; with `m` itself (one of the clone's own mappers). Kept if `m` escaped.
    fn recycle_held_mapper(pool: &MapperPool<'db, 'cx>, m: P<'cx, TypeMapper<'db, 'cx>>) {
        if m.escaped() {
            return;
        }
        if let TypeMapperData::Inference { n, .. } = m.data() {
            debug_assert_eq!(n.mapper.get(), Some(m));
            InferenceContext::recycle(pool, n);
        }
    }
}

/// A private copy of the inferences made so far. A mapper retained by a caller
/// keeps this copy alive. Returning the token to its pool consumes it.
pub struct InferenceSnapshot<'db, 'cx> {
    context: P<'cx, InferenceContext<'db, 'cx>>,
}

impl<'db: 'cx, 'cx> InferenceSnapshot<'db, 'cx> {
    #[inline]
    pub fn capture(
        pool: &MapperPool<'db, 'cx>,
        context: Option<P<'cx, InferenceContext<'db, 'cx>>>,
        extra_flags: InferenceFlags,
    ) -> Option<Self> {
        Checker::clone_inference_context(pool, context, extra_flags).map(|context| Self { context })
    }

    #[inline]
    pub fn recycle(self, pool: &MapperPool<'db, 'cx>) {
        // An escaped mapper prevents reuse of this context.
        InferenceContext::recycle(pool, self.context);
    }

    /// Keep the fixing mapper and its context beyond the snapshot's scope.
    pub fn retain_mapper(&self, db: crate::CheckerDb<'db, 'cx>) -> P<'cx, TypeMapper<'db, 'cx>> {
        let mapper = self.context.mapper(db).unwrap();
        escape_mapper(mapper);
        mapper
    }

    /// Used inside the checker, where storing a mapper already calls `escape_mapper`.
    pub(crate) fn transient_mapper(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
    ) -> P<'cx, TypeMapper<'db, 'cx>> {
        self.context.mapper(db).unwrap()
    }
}

// Synthetic checker nodes use the default factory without hooks or observable counters.
// The factory's Rc handles stay on the calling thread when a pool moves the checker.
pub(crate) fn checker_factory<'db: 'cx, 'cx>(
    db: crate::CheckerDb<'db, 'cx>,
) -> ast::NodeFactory<'db> {
    ast::NodeFactory::fresh(db.config)
}

/// Defers allocating vector storage until a slice field needs values.
///
/// A Go slice field that most of its owners leave empty: 8 bytes, with the list stored in an arena
/// `tsrs_core::FrozenCell<Vec>` allocated by the first `push` or a non-empty `from_vec`.
///
/// Reads of an absent list see it empty.
pub struct LazyVec<'cx, T: 'cx>(
    tsrs_core::SharedCell<Option<P<'cx, tsrs_core::FrozenCell<Vec<T>>>>>,
);

impl<T> Default for LazyVec<'_, T> {
    fn default() -> Self {
        LazyVec(tsrs_core::SharedCell::new(None))
    }
}

impl<'db: 'cx, 'cx, T: Copy + PartialEq + Send> LazyVec<'cx, T>
where
    tsrs_core::FrozenCell<Vec<T>>: crate::storage::CheckerRecord<'db, 'cx>,
{
    pub(crate) fn from_vec(db: crate::CheckerDb<'db, 'cx>, items: Vec<T>) -> Self {
        LazyVec(tsrs_core::SharedCell::new(
            (!items.is_empty()).then(|| db.record(tsrs_core::FrozenCell::new(items))),
        ))
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.0.get().is_none_or(|v| v.borrow().is_empty())
    }
    pub(crate) fn contains(&self, item: &T) -> bool {
        self.0.get().is_some_and(|v| v.borrow().contains(item))
    }
    pub(crate) fn push(&self, db: crate::CheckerDb<'db, 'cx>, item: T) {
        match self.0.get() {
            Some(v) => v.borrow_mut().push(item),
            None => self.0.set(Some(db.record(tsrs_core::FrozenCell::new(vec![item])))),
        }
    }
    pub(crate) fn clear(&self) {
        if let Some(v) = self.0.get() {
            v.borrow_mut().clear();
        }
    }
    pub(crate) fn to_vec(&self) -> Vec<T> {
        self.0.get().map_or_else(Vec::new, |v| v.borrow().clone())
    }
    /// Calls `f` with the items, without copying them.
    pub(crate) fn with_slice<R>(&self, f: impl FnOnce(&[T]) -> R) -> R {
        match self.0.get() {
            Some(v) => f(&v.borrow()),
            None => f(&[]),
        }
    }

    fn copy_from(&self, db: crate::CheckerDb<'db, 'cx>, source: &Self) {
        match self.0.get() {
            Some(v) => source.with_slice(|items| {
                let mut dst = v.borrow_mut();
                dst.clear();
                dst.extend_from_slice(items);
            }),
            None => self.0.set(Self::from_vec(db, source.to_vec()).0.get()),
        }
    }
}

pub struct InferenceInfo<'db, 'cx> {
    pub(crate) type_parameter: tsrs_core::SharedCell<P<'cx, Type<'db, 'cx>>>, // Type parameter for which inferences are being made
    pub(crate) candidates: LazyVec<'cx, P<'cx, Type<'db, 'cx>>>, // Candidates in covariant positions in decreasing depth order
    pub(crate) contra_candidates: LazyVec<'cx, P<'cx, Type<'db, 'cx>>>, // Candidates in contravariant positions
    pub(crate) inferred_type: tsrs_core::SharedCell<Option<P<'cx, Type<'db, 'cx>>>>, // Cache for resolved inferred type
    pub(crate) priority: tsrs_core::SharedCell<InferencePriority>, // Priority of current inference set
    pub(crate) top_level: tsrs_core::SharedCell<bool>, // True if all inferences are to top level occurrences
    pub(crate) is_fixed: tsrs_core::SharedCell<bool>,  // True if inferences are fixed
    pub(crate) implied_arity: OptionalCountCell,
}

impl<'db: 'cx, 'cx> InferenceInfo<'db, 'cx> {
    pub fn type_parameter(&self) -> P<'cx, Type<'db, 'cx>> {
        self.type_parameter.get()
    }

    pub(crate) fn reset(&self, parameter: P<'cx, Type<'db, 'cx>>) {
        self.type_parameter.set(parameter);
        self.candidates.clear();
        self.contra_candidates.clear();
        self.inferred_type.set(None);
        self.is_fixed.set(false);
        self.priority.set(InferencePriority::MAX_VALUE);
        self.top_level.set(true);
        self.implied_arity.set(None);
    }

    pub(crate) fn copy_from(&self, db: crate::CheckerDb<'db, 'cx>, info: &Self) {
        self.type_parameter.set(info.type_parameter());
        self.candidates.copy_from(db, &info.candidates);
        self.contra_candidates.copy_from(db, &info.contra_candidates);
        self.inferred_type.set(info.inferred_type.get());
        self.is_fixed.set(info.is_fixed.get());
        self.priority.set(info.priority.get());
        self.top_level.set(info.top_level.get());
        self.implied_arity.set(info.implied_arity.get());
    }
}

#[cfg(target_pointer_width = "64")]
// Four pointer-sized fields plus eight bytes of priority, arity and flags.
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<InferenceInfo>() == 40);
};
#[cfg(target_pointer_width = "32")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<InferenceInfo>() == 24);
};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum InferencePriorityRepr {
    Circularity,
    // Store (bits << 1) | 1 so zero remains the niche for `Circularity` and finite OR operates
    // directly on the encoding. The constants and their OR combinations use only bits 0..=11.
    Bits(std::num::NonZeroU16),
}

#[derive(Clone, Copy, Eq, Debug)]
pub struct InferencePriority(InferencePriorityRepr);

impl InferencePriority {
    pub const CIRCULARITY: Self = Self(InferencePriorityRepr::Circularity);
    pub(crate) const NONE: Self = Self::from_bits(0);
    pub(crate) const NAKED_TYPE_VARIABLE: Self = Self::from_bits(1 << 0); // Naked type variable in union or intersection type
    pub(crate) const SPECULATIVE_TUPLE: Self = Self::from_bits(1 << 1); // Speculative tuple inference
    pub(crate) const SUBSTITUTE_SOURCE: Self = Self::from_bits(1 << 2); // Source of inference originated within a substitution type's substitute
    pub(crate) const HOMOMORPHIC_MAPPED_TYPE: Self = Self::from_bits(1 << 3); // Reverse inference for homomorphic mapped type
    pub(crate) const PARTIAL_HOMOMORPHIC_MAPPED_TYPE: Self = Self::from_bits(1 << 4); // Partial reverse inference for homomorphic mapped type
    pub(crate) const MAPPED_TYPE_CONSTRAINT: Self = Self::from_bits(1 << 5); // Reverse inference for mapped type
    pub(crate) const CONTRAVARIANT_CONDITIONAL: Self = Self::from_bits(1 << 6); // Conditional type in contravariant position
    pub(crate) const RETURN_TYPE: Self = Self::from_bits(1 << 7); // Inference made from return type of generic function
    pub(crate) const LITERAL_KEYOF: Self = Self::from_bits(1 << 8); // Inference made from a string literal to a keyof T
    // These priorities imply that the resulting type should be a combination of all candidates.
    pub(crate) const PRIORITY_IMPLIES_COMBINATION: Self =
        Self::from_bits((1 << 7) | (1 << 5) | (1 << 8));
    pub(crate) const NO_CONSTRAINTS: Self = Self::from_bits(1 << 9); // Don't infer from constraints of instantiable types
    pub(crate) const ALWAYS_STRICT: Self = Self::from_bits(1 << 10); // Always use strict rules for contravariant inferences
    pub(crate) const MAX_VALUE: Self = Self::from_bits(1 << 11); // Seed for inference priority tracking

    pub const fn from_bits(bits: u16) -> Self {
        assert!(bits <= u16::MAX >> 1, "inference priority exceeds u16 storage");
        Self(InferencePriorityRepr::Bits(
            std::num::NonZeroU16::new((bits << 1) | 1)
                .expect("encoded inference priority is nonzero"),
        ))
    }

    const fn bits(self) -> Option<u16> {
        match self.0 {
            InferencePriorityRepr::Circularity => None,
            InferencePriorityRepr::Bits(bits) => Some(bits.get() >> 1),
        }
    }

    // Circularity sorts first; each finite priority keeps its order in the odd encoding.
    // This safe match also gives equality a single value to compare instead of separate variants.
    #[inline]
    const fn order_key(self) -> u16 {
        match self.0 {
            InferencePriorityRepr::Circularity => 0,
            InferencePriorityRepr::Bits(bits) => bits.get(),
        }
    }

    pub fn intersects(self, other: Self) -> bool {
        // The low bit marks finite values, not a flag. Circularity's zero key intersects nothing.
        self.order_key() & other.order_key() & !1 != 0
    }

    pub fn memo_bits(self) -> u32 {
        self.bits().map_or(u32::MAX, u32::from)
    }
}

impl Default for InferencePriority {
    fn default() -> Self {
        Self::NONE
    }
}

const _: () = assert!(std::mem::size_of::<InferencePriority>() == 2);

impl PartialEq for InferencePriority {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.order_key() == other.order_key()
    }
}

impl std::hash::Hash for InferencePriority {
    #[inline]
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(&self.0, state);
    }
}

impl Ord for InferencePriority {
    #[inline]
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.order_key().cmp(&other.order_key())
    }
}

impl PartialOrd for InferencePriority {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl std::ops::BitOr for InferencePriority {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        match (self.0, rhs.0) {
            (InferencePriorityRepr::Bits(left), InferencePriorityRepr::Bits(right)) => {
                Self(InferencePriorityRepr::Bits(left | right))
            }
            _ => Self::CIRCULARITY,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct IntraExpressionInferenceSite<'db, 'cx> {
    pub(crate) node: P<'db, Node<'db>>,
    pub(crate) t: P<'cx, Type<'db, 'cx>>,
}

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct DeclarationMeaning: u32 {
        const GetAccessor = 1 << 0;
        const SetAccessor = 1 << 1;
        const PropertyAssignment = 1 << 2;
        const Method = 1 << 3;
        const PrivateStatic = 1 << 4;
        const GetOrSetAccessor = Self::GetAccessor.bits() | Self::SetAccessor.bits();
        const PropertyAssignmentOrMethod = Self::PropertyAssignment.bits() | Self::Method.bits();
    }
}

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct DeclarationSpaces: u32 {
        const None = 0;
        const ExportValue = 1 << 0;
        const ExportType = 1 << 1;
        const ExportNamespace = 1 << 2;
    }
}

// IntrinsicTypeKind

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub enum IntrinsicTypeKind {
    #[default]
    Unknown,
    Uppercase,
    Lowercase,
    Capitalize,
    Uncapitalize,
    NoInfer,
}

pub(crate) static INTRINSIC_TYPE_KINDS: LazyLock<FxHashMap<&'static str, IntrinsicTypeKind>> =
    LazyLock::new(|| {
        FxHashMap::from_iter([
            ("Uppercase", IntrinsicTypeKind::Uppercase),
            ("Lowercase", IntrinsicTypeKind::Lowercase),
            ("Capitalize", IntrinsicTypeKind::Capitalize),
            ("Uncapitalize", IntrinsicTypeKind::Uncapitalize),
            ("NoInfer", IntrinsicTypeKind::NoInfer),
        ])
    });

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct MappedTypeModifiers: u32 {
        const IncludeReadonly = 1 << 0;
        const ExcludeReadonly = 1 << 1;
        const IncludeOptional = 1 << 2;
        const ExcludeOptional = 1 << 3;
    }
}

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub enum MappedTypeNameTypeKind {
    #[default]
    None,
    Filtering,
    Remapping,
}

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub enum ReferenceHint {
    #[default]
    Unspecified,
    Identifier,
    Property,
    ExportAssignment,
    Jsx,
    ExportImportEquals,
    ExportSpecifier,
    Decorator,
}

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct TypeFacts: u32 {
        const None = 0;
        const TypeofEQString = 1 << 0;
        const TypeofEQNumber = 1 << 1;
        const TypeofEQBigInt = 1 << 2;
        const TypeofEQBoolean = 1 << 3;
        const TypeofEQSymbol = 1 << 4;
        const TypeofEQObject = 1 << 5;
        const TypeofEQFunction = 1 << 6;
        const TypeofEQHostObject = 1 << 7;
        const TypeofNEString = 1 << 8;
        const TypeofNENumber = 1 << 9;
        const TypeofNEBigInt = 1 << 10;
        const TypeofNEBoolean = 1 << 11;
        const TypeofNESymbol = 1 << 12;
        const TypeofNEObject = 1 << 13;
        const TypeofNEFunction = 1 << 14;
        const TypeofNEHostObject = 1 << 15;
        const EQUndefined = 1 << 16;
        const EQNull = 1 << 17;
        const EQUndefinedOrNull = 1 << 18;
        const NEUndefined = 1 << 19;
        const NENull = 1 << 20;
        const NEUndefinedOrNull = 1 << 21;
        const Truthy = 1 << 22;
        const Falsy = 1 << 23;
        const IsUndefined = 1 << 24;
        const IsNull = 1 << 25;
        const IsUndefinedOrNull = Self::IsUndefined.bits() | Self::IsNull.bits();
        const All = (1 << 27) - 1;
        // The following members encode facts about particular kinds of types for use in the getTypeFacts function.
        // The presence of a particular fact means that the given test is true for some (and possibly all) values
        // of that kind of type.
        const BaseStringStrictFacts = Self::TypeofEQString.bits() | Self::TypeofNENumber.bits() | Self::TypeofNEBigInt.bits() | Self::TypeofNEBoolean.bits() | Self::TypeofNESymbol.bits() | Self::TypeofNEObject.bits() | Self::TypeofNEFunction.bits() | Self::TypeofNEHostObject.bits() | Self::NEUndefined.bits() | Self::NENull.bits() | Self::NEUndefinedOrNull.bits();
        const BaseStringFacts = Self::BaseStringStrictFacts.bits() | Self::EQUndefined.bits() | Self::EQNull.bits() | Self::EQUndefinedOrNull.bits() | Self::Falsy.bits();
        const StringStrictFacts = Self::BaseStringStrictFacts.bits() | Self::Truthy.bits() | Self::Falsy.bits();
        const StringFacts = Self::BaseStringFacts.bits() | Self::Truthy.bits();
        const EmptyStringStrictFacts = Self::BaseStringStrictFacts.bits() | Self::Falsy.bits();
        const EmptyStringFacts = Self::BaseStringFacts.bits();
        const NonEmptyStringStrictFacts = Self::BaseStringStrictFacts.bits() | Self::Truthy.bits();
        const NonEmptyStringFacts = Self::BaseStringFacts.bits() | Self::Truthy.bits();
        const BaseNumberStrictFacts = Self::TypeofEQNumber.bits() | Self::TypeofNEString.bits() | Self::TypeofNEBigInt.bits() | Self::TypeofNEBoolean.bits() | Self::TypeofNESymbol.bits() | Self::TypeofNEObject.bits() | Self::TypeofNEFunction.bits() | Self::TypeofNEHostObject.bits() | Self::NEUndefined.bits() | Self::NENull.bits() | Self::NEUndefinedOrNull.bits();
        const BaseNumberFacts = Self::BaseNumberStrictFacts.bits() | Self::EQUndefined.bits() | Self::EQNull.bits() | Self::EQUndefinedOrNull.bits() | Self::Falsy.bits();
        const NumberStrictFacts = Self::BaseNumberStrictFacts.bits() | Self::Truthy.bits() | Self::Falsy.bits();
        const NumberFacts = Self::BaseNumberFacts.bits() | Self::Truthy.bits();
        const ZeroNumberStrictFacts = Self::BaseNumberStrictFacts.bits() | Self::Falsy.bits();
        const ZeroNumberFacts = Self::BaseNumberFacts.bits();
        const NonZeroNumberStrictFacts = Self::BaseNumberStrictFacts.bits() | Self::Truthy.bits();
        const NonZeroNumberFacts = Self::BaseNumberFacts.bits() | Self::Truthy.bits();
        const BaseBigIntStrictFacts = Self::TypeofEQBigInt.bits() | Self::TypeofNEString.bits() | Self::TypeofNENumber.bits() | Self::TypeofNEBoolean.bits() | Self::TypeofNESymbol.bits() | Self::TypeofNEObject.bits() | Self::TypeofNEFunction.bits() | Self::TypeofNEHostObject.bits() | Self::NEUndefined.bits() | Self::NENull.bits() | Self::NEUndefinedOrNull.bits();
        const BaseBigIntFacts = Self::BaseBigIntStrictFacts.bits() | Self::EQUndefined.bits() | Self::EQNull.bits() | Self::EQUndefinedOrNull.bits() | Self::Falsy.bits();
        const BigIntStrictFacts = Self::BaseBigIntStrictFacts.bits() | Self::Truthy.bits() | Self::Falsy.bits();
        const BigIntFacts = Self::BaseBigIntFacts.bits() | Self::Truthy.bits();
        const ZeroBigIntStrictFacts = Self::BaseBigIntStrictFacts.bits() | Self::Falsy.bits();
        const ZeroBigIntFacts = Self::BaseBigIntFacts.bits();
        const NonZeroBigIntStrictFacts = Self::BaseBigIntStrictFacts.bits() | Self::Truthy.bits();
        const NonZeroBigIntFacts = Self::BaseBigIntFacts.bits() | Self::Truthy.bits();
        const BaseBooleanStrictFacts = Self::TypeofEQBoolean.bits() | Self::TypeofNEString.bits() | Self::TypeofNENumber.bits() | Self::TypeofNEBigInt.bits() | Self::TypeofNESymbol.bits() | Self::TypeofNEObject.bits() | Self::TypeofNEFunction.bits() | Self::TypeofNEHostObject.bits() | Self::NEUndefined.bits() | Self::NENull.bits() | Self::NEUndefinedOrNull.bits();
        const BaseBooleanFacts = Self::BaseBooleanStrictFacts.bits() | Self::EQUndefined.bits() | Self::EQNull.bits() | Self::EQUndefinedOrNull.bits() | Self::Falsy.bits();
        const BooleanStrictFacts = Self::BaseBooleanStrictFacts.bits() | Self::Truthy.bits() | Self::Falsy.bits();
        const BooleanFacts = Self::BaseBooleanFacts.bits() | Self::Truthy.bits();
        const FalseStrictFacts = Self::BaseBooleanStrictFacts.bits() | Self::Falsy.bits();
        const FalseFacts = Self::BaseBooleanFacts.bits();
        const TrueStrictFacts = Self::BaseBooleanStrictFacts.bits() | Self::Truthy.bits();
        const TrueFacts = Self::BaseBooleanFacts.bits() | Self::Truthy.bits();
        const SymbolStrictFacts = Self::TypeofEQSymbol.bits() | Self::TypeofNEString.bits() | Self::TypeofNENumber.bits() | Self::TypeofNEBigInt.bits() | Self::TypeofNEBoolean.bits() | Self::TypeofNEObject.bits() | Self::TypeofNEFunction.bits() | Self::TypeofNEHostObject.bits() | Self::NEUndefined.bits() | Self::NENull.bits() | Self::NEUndefinedOrNull.bits() | Self::Truthy.bits();
        const SymbolFacts = Self::SymbolStrictFacts.bits() | Self::EQUndefined.bits() | Self::EQNull.bits() | Self::EQUndefinedOrNull.bits() | Self::Falsy.bits();
        const ObjectStrictFacts = Self::TypeofEQObject.bits() | Self::TypeofEQHostObject.bits() | Self::TypeofNEString.bits() | Self::TypeofNENumber.bits() | Self::TypeofNEBigInt.bits() | Self::TypeofNEBoolean.bits() | Self::TypeofNESymbol.bits() | Self::TypeofNEFunction.bits() | Self::NEUndefined.bits() | Self::NENull.bits() | Self::NEUndefinedOrNull.bits() | Self::Truthy.bits();
        const ObjectFacts = Self::ObjectStrictFacts.bits() | Self::EQUndefined.bits() | Self::EQNull.bits() | Self::EQUndefinedOrNull.bits() | Self::Falsy.bits();
        const FunctionStrictFacts = Self::TypeofEQFunction.bits() | Self::TypeofEQHostObject.bits() | Self::TypeofNEString.bits() | Self::TypeofNENumber.bits() | Self::TypeofNEBigInt.bits() | Self::TypeofNEBoolean.bits() | Self::TypeofNESymbol.bits() | Self::TypeofNEObject.bits() | Self::NEUndefined.bits() | Self::NENull.bits() | Self::NEUndefinedOrNull.bits() | Self::Truthy.bits();
        const FunctionFacts = Self::FunctionStrictFacts.bits() | Self::EQUndefined.bits() | Self::EQNull.bits() | Self::EQUndefinedOrNull.bits() | Self::Falsy.bits();
        const VoidFacts = Self::TypeofNEString.bits() | Self::TypeofNENumber.bits() | Self::TypeofNEBigInt.bits() | Self::TypeofNEBoolean.bits() | Self::TypeofNESymbol.bits() | Self::TypeofNEObject.bits() | Self::TypeofNEFunction.bits() | Self::TypeofNEHostObject.bits() | Self::EQUndefined.bits() | Self::EQUndefinedOrNull.bits() | Self::NENull.bits() | Self::Falsy.bits();
        const UndefinedFacts = Self::TypeofNEString.bits() | Self::TypeofNENumber.bits() | Self::TypeofNEBigInt.bits() | Self::TypeofNEBoolean.bits() | Self::TypeofNESymbol.bits() | Self::TypeofNEObject.bits() | Self::TypeofNEFunction.bits() | Self::TypeofNEHostObject.bits() | Self::EQUndefined.bits() | Self::EQUndefinedOrNull.bits() | Self::NENull.bits() | Self::Falsy.bits() | Self::IsUndefined.bits();
        const NullFacts = Self::TypeofEQObject.bits() | Self::TypeofNEString.bits() | Self::TypeofNENumber.bits() | Self::TypeofNEBigInt.bits() | Self::TypeofNEBoolean.bits() | Self::TypeofNESymbol.bits() | Self::TypeofNEFunction.bits() | Self::TypeofNEHostObject.bits() | Self::EQNull.bits() | Self::EQUndefinedOrNull.bits() | Self::NEUndefined.bits() | Self::Falsy.bits() | Self::IsNull.bits();
        const EmptyObjectStrictFacts = Self::All.bits() & !(Self::EQUndefined.bits() | Self::EQNull.bits() | Self::EQUndefinedOrNull.bits() | Self::IsUndefinedOrNull.bits());
        const EmptyObjectFacts = Self::All.bits() & !Self::IsUndefinedOrNull.bits();
        const UnknownFacts = Self::All.bits() & !Self::IsUndefinedOrNull.bits();
        const AllTypeofNE = Self::TypeofNEString.bits() | Self::TypeofNENumber.bits() | Self::TypeofNEBigInt.bits() | Self::TypeofNEBoolean.bits() | Self::TypeofNESymbol.bits() | Self::TypeofNEObject.bits() | Self::TypeofNEFunction.bits() | Self::NEUndefined.bits();
        // Masks
        const OrFactsMask = Self::TypeofEQFunction.bits() | Self::TypeofNEObject.bits();
        const AndFactsMask = Self::All.bits() & !Self::OrFactsMask.bits();
    }
}

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct IterationUse: u32 {
        const AllowsSyncIterablesFlag = 1 << 0;
        const AllowsAsyncIterablesFlag = 1 << 1;
        const AllowsStringInputFlag = 1 << 2;
        const ForOfFlag = 1 << 3;
        const YieldStarFlag = 1 << 4;
        const SpreadFlag = 1 << 5;
        const DestructuringFlag = 1 << 6;
        const PossiblyOutOfBounds = 1 << 7;
        // Spread, Destructuring, Array element assignment
        const Element = Self::AllowsSyncIterablesFlag.bits();
        const Spread = Self::AllowsSyncIterablesFlag.bits() | Self::SpreadFlag.bits();
        const Destructuring = Self::AllowsSyncIterablesFlag.bits() | Self::DestructuringFlag.bits();
        const ForOf = Self::AllowsSyncIterablesFlag.bits() | Self::AllowsStringInputFlag.bits() | Self::ForOfFlag.bits();
        const ForAwaitOf = Self::AllowsSyncIterablesFlag.bits() | Self::AllowsAsyncIterablesFlag.bits() | Self::AllowsStringInputFlag.bits() | Self::ForOfFlag.bits();
        const YieldStar = Self::AllowsSyncIterablesFlag.bits() | Self::YieldStarFlag.bits();
        const AsyncYieldStar = Self::AllowsSyncIterablesFlag.bits() | Self::AllowsAsyncIterablesFlag.bits() | Self::YieldStarFlag.bits();
        const GeneratorReturnType = Self::AllowsSyncIterablesFlag.bits();
        const AsyncGeneratorReturnType = Self::AllowsAsyncIterablesFlag.bits();
        const CacheFlags = Self::AllowsSyncIterablesFlag.bits() | Self::AllowsAsyncIterablesFlag.bits() | Self::ForOfFlag.bits();
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct IterationTypes<'db, 'cx> {
    pub(crate) yield_type: Option<P<'cx, Type<'db, 'cx>>>,
    pub(crate) return_type: Option<P<'cx, Type<'db, 'cx>>>,
    pub(crate) next_type: Option<P<'cx, Type<'db, 'cx>>>,
}

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub enum IterationTypeKind {
    #[default]
    Yield,
    Return,
    Next,
}

/// Go `IterationTypesResolver`. Its function-valued fields are methods taking the checker; `is_async` selects
/// between the two resolvers Go builds in `initializeIterationResolvers`.
pub struct IterationTypesResolver<'db> {
    pub(crate) is_async: bool,
    pub(crate) iterator_symbol_name: &'db str,
    pub(crate) must_have_a_next_method_diagnostic: &'static Message,
    pub(crate) must_be_a_method_diagnostic: &'static Message,
    pub(crate) must_have_a_value_diagnostic: &'static Message,
}

impl<'db: 'cx, 'cx> IterationTypesResolver<'db> {
    pub(crate) fn get_global_iterator_type(
        &self,
        c: &mut Checker<'db, 'cx>,
    ) -> P<'cx, Type<'db, 'cx>> {
        if self.is_async {
            c.get_global_async_iterator_type()
        } else {
            c.get_global_iterator_type()
        }
    }
    pub(crate) fn get_global_iterable_type(
        &self,
        c: &mut Checker<'db, 'cx>,
    ) -> P<'cx, Type<'db, 'cx>> {
        if self.is_async {
            c.get_global_async_iterable_type()
        } else {
            c.get_global_iterable_type()
        }
    }
    pub(crate) fn get_global_iterable_type_checked(
        &self,
        c: &mut Checker<'db, 'cx>,
    ) -> P<'cx, Type<'db, 'cx>> {
        if self.is_async {
            c.get_global_async_iterable_type_checked()
        } else {
            c.get_global_iterable_type_checked()
        }
    }
    pub(crate) fn get_global_iterable_iterator_type(
        &self,
        c: &mut Checker<'db, 'cx>,
    ) -> P<'cx, Type<'db, 'cx>> {
        if self.is_async {
            c.get_global_async_iterable_iterator_type()
        } else {
            c.get_global_iterable_iterator_type()
        }
    }
    pub(crate) fn get_global_iterable_iterator_type_checked(
        &self,
        c: &mut Checker<'db, 'cx>,
    ) -> P<'cx, Type<'db, 'cx>> {
        if self.is_async {
            c.get_global_async_iterable_iterator_type_checked()
        } else {
            c.get_global_iterable_iterator_type_checked()
        }
    }
    pub(crate) fn get_global_iterator_object_type(
        &self,
        c: &mut Checker<'db, 'cx>,
    ) -> P<'cx, Type<'db, 'cx>> {
        if self.is_async {
            c.get_global_async_iterator_object_type()
        } else {
            c.get_global_iterator_object_type()
        }
    }
    pub(crate) fn get_global_generator_type(
        &self,
        c: &mut Checker<'db, 'cx>,
    ) -> P<'cx, Type<'db, 'cx>> {
        if self.is_async {
            c.get_global_async_generator_type()
        } else {
            c.get_global_generator_type()
        }
    }
    pub(crate) fn get_global_builtin_iterator_types(
        &self,
        c: &mut Checker<'db, 'cx>,
    ) -> &'cx [P<'cx, Type<'db, 'cx>>] {
        if self.is_async {
            if let Some(types) = c.global_builtin_async_iterator_types_cache {
                return types;
            }
            let types = c.get_global_types(
                &["ReadableStreamAsyncIterator"],
                1,
                false, /*reportErrors*/
            );
            c.global_builtin_async_iterator_types_cache = Some(types);
            types
        } else {
            if let Some(types) = c.global_builtin_iterator_types_cache {
                return types;
            }
            let types = c.get_global_types(
                &["ArrayIterator", "MapIterator", "SetIterator", "StringIterator"],
                1,
                false, /*reportErrors*/
            );
            c.global_builtin_iterator_types_cache = Some(types);
            types
        }
    }
    pub(crate) fn resolve_iteration_type(
        &self,
        c: &mut Checker<'db, 'cx>,
        t: P<'cx, Type<'db, 'cx>>,
        error_node: Option<P<'db, Node<'db>>>,
    ) -> Option<P<'cx, Type<'db, 'cx>>> {
        if self.is_async {
            return c.get_awaited_type_ex(
                t,
                error_node,
                Some(&diagnostics::TYPE_OF_AWAIT_OPERAND_MUST_EITHER_BE_A_VALID_PROMISE_OR_MUST_NOT_CONTAIN_A_CALLABLE_THEN_MEMBER),
                &[],
            );
        }
        Some(t)
    }
}

#[derive(Default)]
pub struct WideningContext<'db, 'cx> {
    pub(crate) parent: Option<P<'cx, WideningContext<'db, 'cx>>>, // Parent context
    pub(crate) property_name: &'db str,                           // Name of property in parent
    pub(crate) siblings: crate::storage::OptionListCell<'cx, P<'cx, Type<'db, 'cx>>>, // Types of siblings (nil = not computed)
    pub(crate) resolved_properties: crate::storage::OptionListCell<'cx, P<'db, Symbol<'db>>>, // Properties occurring in sibling object literals (nil = not computed)
    pub(crate) child_contexts: GoMap<'cx, &'db str, P<'cx, WideningContext<'db, 'cx>>>,
    pub(crate) widened_types: GoMap<'cx, P<'cx, Type<'db, 'cx>>, P<'cx, Type<'db, 'cx>>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct VarianceStackEntry<'db, 'cx> {
    pub(crate) symbol: P<'db, Symbol<'db>>,
    pub(crate) type_parameters: &'cx [P<'cx, Type<'db, 'cx>>],
}

pub(crate) struct ResolvingObjectType<'db, 'cx> {
    pub(crate) t: P<'cx, Type<'db, 'cx>>, // Type being resolved
    pub(crate) mapper: Option<P<'cx, TypeMapper<'db, 'cx>>>, // Instantiation mapper
    pub(crate) base_types: &'cx [P<'cx, Type<'db, 'cx>>], // Instantiated base types
    pub(crate) resolved_members: Option<SymbolTable<'db>>, // Members resolved by getDeclaredPropertyOfResolvingType
}

pub(crate) struct UnionRefArgIndex<'db, 'cx> {
    pub(crate) by_literal: FxHashMap<P<'cx, Type<'db, 'cx>>, Vec<u32>>,
    pub(crate) fallback: Vec<u32>,
}

pub(crate) const MAX_SERIALIZATION_LEVEL: u32 = 2;

// Checker

pub(crate) fn next_checker_id() -> u32 {
    static NEXT_CHECKER_ID: AtomicU32 = AtomicU32::new(0);
    // Relaxed on both success and retry. The counter only supplies unique IDs.
    // The pool mutex publishes the checker and protects access to its slot.
    NEXT_CHECKER_ID
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .expect("checker ID space exhausted")
        + 1
}

/// Go `symbolTableID` (symbolaccessibility.go); the `stKind*` constants live with the printer port.
pub type SymbolTableID = u64;

/// Synthetic expression nodes keep an index into this checker or its seed.
/// Keeping the seed prefix length prevents a new local slot from accepting a
/// later ID from the seed at the same offset.
pub struct SyntheticTypes<'db, 'cx> {
    owner: u32,
    seed: u32,
    inherited: usize,
    types: Vec<P<'cx, Type<'db, 'cx>>>,
}

impl Default for SyntheticTypes<'_, '_> {
    fn default() -> Self {
        Self { owner: next_checker_id(), seed: 0, inherited: 0, types: Vec::new() }
    }
}

impl<'db: 'cx, 'cx> SyntheticTypes<'db, 'cx> {
    #[must_use]
    pub fn fork(&self) -> Self {
        assert_eq!(self.seed, 0, "cannot fork a synthetic type fork");
        Self {
            owner: next_checker_id(),
            seed: self.owner,
            inherited: self.types.len(),
            types: self.types.clone(),
        }
    }

    pub fn insert(&mut self, t: P<'cx, Type<'db, 'cx>>) -> ast::SyntheticTypeId {
        let slot = u32::try_from(self.types.len()).expect("too many synthetic types");
        self.types.push(t);
        ast::SyntheticTypeId { checker: self.owner, slot }
    }

    pub fn get(&self, id: ast::SyntheticTypeId) -> P<'cx, Type<'db, 'cx>> {
        let slot = id.slot as usize;
        let owner = if slot < self.inherited { self.seed } else { self.owner };
        assert_eq!(id.checker, owner, "synthetic expression belongs to another checker");
        self.types[slot]
    }
}

pub struct Checker<'db, 'cx> {
    pub(crate) batches: crate::types::payload::Batches<'db, 'cx>,
    pub db: crate::CheckerDb<'db, 'cx>,
    pub(crate) pool: MapperPool<'db, 'cx>,
    pub(crate) synthetic_types: SyntheticTypes<'db, 'cx>,

    pub(crate) compiler_options: P<'db, CompilerOptions>,
    pub(crate) file_index_map: FxHashMap<P<'db, SourceFile<'db>>, usize>,
    /// `source_file_and_index_of_node` (utilities.rs): (node key, file key, file index); key 0 is an empty slot.
    pub(crate) node_file_cache: Vec<(tsrs_core::ptr::PKey, tsrs_core::ptr::PKey, usize)>,
    pub(crate) symbol_sort_keys: Vec<SymbolSortKey<'db>>,
    pub type_count: u32,
    pub symbol_count: u32,
    pub(crate) signature_count: u32,
    pub total_instantiation_count: u32,
    pub(crate) instantiation_count: u32,
    /// `TSRS_WORK_CENSUS` (workcensus.rs); None unless the variable is set.
    pub(crate) census: Option<Box<crate::workcensus::Census<'db, 'cx>>>,
    /// `TSRS_UNION_CACHE` (unioncache.rs; on by default, off under Go-compatible history).
    pub(crate) union_front_cache: crate::unioncache::UnionFrontCache<'db, 'cx>,
    /// `TSRS_INFER_MEMO` (infermemo.rs; on by default in every mode).
    pub(crate) keyof_memo: crate::keyofmemo::KeyofMemo<'db, 'cx>,
    pub(crate) infer_memo: crate::infermemo::InferMemo<'db, 'cx>,
    /// `TSRS_DEAD_RETURN_INFERENCE` (deadreturn.rs; a step budget in fast mode, `None` under Go-compatible history).
    pub(crate) dead_return_budget: Option<u32>,
    /// `TSRS_SHARED_RESULTS` (sharedresults.rs; off by default, a research prototype).
    pub(crate) shared_results: crate::sharedresults::SharedResultsMode,
    pub(crate) shared_track: Box<crate::sharedresults::Track<'db>>,
    /// Calls of `add_diagnostic` and `add_suggestion_diagnostic`, duplicates included (wrapping): the inference memo
    /// stores only walks that added none.
    pub(crate) diagnostic_adds: u32,
    /// tsrs-only: TS2590 reports so far (wrapping; `Checker::too_complex_since`).
    pub(crate) too_complex_reports: u32,
    /// tsrs-only: the TS2590 sites recorded since the last flush, reported when the file being checked is done
    /// (`Checker::flush_too_complex_reports`).
    pub(crate) too_complex_nodes: Vec<P<'db, Node<'db>>>,
    /// tsrs-only: the (file, too-complex evaluation) pairs this checker has reported (`Checker::too_complex_key`), so
    /// that a file reports each too-complex type once, at its first site, whichever file's check evaluated it.
    pub(crate) too_complex_reported: rustc_hash::FxHashSet<(P<'db, SourceFile<'db>>, u64)>,
    /// Calls of `check_expression_ex`, each of which resets `instantiation_count` (wrapping; the inference memo).
    pub(crate) expression_checks: u32,
    pub(crate) instantiation_stack: Vec<P<'cx, Type<'db, 'cx>>>,
    pub(crate) conditional_constraint_depth: u32,
    pub(crate) inline_level: u32,
    pub(crate) serialization_level: u32,
    pub(crate) current_node: Option<P<'db, Node<'db>>>,
    /// tsrs-only: the file `check_source_file` is checking. The one check leaf (`SourceFile::is_check_leaf`) whose tree
    /// this checker may read.
    pub(crate) checking_file: Option<P<'db, SourceFile<'db>>>,
    /// tsrs-only: a check leaf this checker may read without checking it: the one whose lint rules it is running
    /// (`set_readable_leaf`, and `is_unreadable_check_leaf` says why). Not `checking_file`, which would also change
    /// what a rule's type queries defer.
    pub(crate) readable_leaf: Option<P<'db, SourceFile<'db>>>,
    /// tsrs-only: a file whose statements this checker and others already checked in pieces
    /// (`check_source_file_piece`); the next `check_source_file` of it runs only the file-level steps.
    pub(crate) statements_checked_in_pieces: Option<P<'db, SourceFile<'db>>>,
    /// tsrs-only: the type parameter and property name of element `i` of every tuple target
    /// (`create_tuple_target_type`).
    pub(crate) tuple_elements: Vec<(P<'cx, Type<'db, 'cx>>, &'db str)>,
    /// tsrs-only: type references whose type-argument constraint check was reached while this checker computed a type
    /// in a file it had not started checking (`defer_type_argument_constraints`), by file. Run when this checker checks
    /// the file; dropped with the checker otherwise.
    pub(crate) deferred_type_argument_checks:
        FxHashMap<P<'db, SourceFile<'db>>, Vec<P<'db, Node<'db>>>>,
    pub(crate) variance_type_parameter: Option<P<'cx, Type<'db, 'cx>>>,
    pub(crate) language_version: ScriptTarget,
    pub(crate) module_kind: ModuleKind,
    pub(crate) module_resolution_kind: ModuleResolutionKind,
    pub(crate) is_inference_partially_blocked: bool,
    pub(crate) legacy_decorators: bool,
    pub(crate) emit_standard_class_fields: bool,
    pub(crate) strict_null_checks: bool,
    /// tsrs-only: false in CLI commands that never print suggestion diagnostics.
    pub(crate) wants_suggestions: bool,
    /// tsrs-only: whether unreachable code is reported as an error or suggestion.
    pub(crate) reports_unreachable_code: bool,
    /// tsrs-only: whether unused names are reported as errors or suggestions.
    pub(crate) reports_unused: bool,
    pub(crate) strict_function_types: bool,
    pub(crate) strict_bind_call_apply: bool,
    pub(crate) strict_property_initialization: bool,
    pub(crate) strict_builtin_iterator_return: bool,
    pub(crate) no_implicit_any: bool,
    pub(crate) no_implicit_this: bool,
    pub(crate) use_unknown_in_catch_variables: bool,
    pub(crate) exact_optional_property_types: bool,
    pub(crate) can_collect_symbol_alias_accessibility_data: bool,
    pub(crate) was_canceled: bool,
    pub(crate) array_variances: &'static [VarianceFlags],
    pub(crate) globals: P<'db, SymbolTable<'db>>,
    pub(crate) string_literal_types: StringLiteralTypes<'db, 'cx>,
    pub(crate) number_literal_types: FxHashMap<Number, P<'cx, Type<'db, 'cx>>>,
    pub(crate) nan_type: Option<P<'cx, Type<'db, 'cx>>>,
    // hashbrown's map, so the API can look a value up by borrowed digits (`get_big_int_literal_type_exported`).
    pub(crate) bigint_literal_types:
        hashbrown::HashMap<PseudoBigInt<'db>, P<'cx, Type<'db, 'cx>>, rustc_hash::FxBuildHasher>,
    pub(crate) enum_literal_types: FxHashMap<EnumLiteralKey<'db>, P<'cx, Type<'db, 'cx>>>,
    pub(crate) enum_nan_literal_types: FxHashMap<P<'db, Symbol<'db>>, P<'cx, Type<'db, 'cx>>>,
    pub(crate) indexed_access_pairs: crate::packedmap::AccessPairs<'db, 'cx>,
    pub(crate) indexed_access_types:
        crate::basedmap::Based<PackedMap<CacheHashKey, P<'cx, Type<'db, 'cx>>>>,
    /// `get_indexed_access_type_by_union_memoized` (`checker_13.rs`).
    pub(crate) indexed_access_union_memo: FxHashMap<
        (P<'cx, Type<'db, 'cx>>, P<'cx, Type<'db, 'cx>>, u32),
        Option<P<'cx, Type<'db, 'cx>>>,
    >,
    /// tsrs-only (`--fast`): cached `get_index_type` results for mapped and union types with steady-state instantiation cost.
    pub(crate) index_type_memo:
        FxHashMap<u64, crate::checker_13::SteadyMemoEntry<P<'cx, Type<'db, 'cx>>>>,
    /// tsrs-only (`--fast`): cached `is_generic_mapped_type` results for mapped types with `as` clauses.
    pub(crate) generic_mapped_memo:
        FxHashMap<P<'cx, Type<'db, 'cx>>, crate::checker_13::SteadyMemoEntry<bool>>,
    /// tsrs-only (`--fast`): depth-scoped `generic_mapped_memo` while `members_resolving > 0` (cleared as each depth exits).
    pub(crate) resolving_generic_mapped_memo:
        Vec<FxHashMap<P<'cx, Type<'db, 'cx>>, crate::checker_13::SteadyMemoEntry<bool>>>,
    /// tsrs-only (`--fast`): depth-scoped `alias_instantiation_memo` while `members_resolving > 0` (cleared as each depth exits).
    pub(crate) resolving_alias_memo: Vec<
        FxHashMap<
            crate::checker_11::AliasInstantiationMemoKey,
            crate::checker_13::SteadyMemoEntry<P<'cx, Type<'db, 'cx>>>,
        >,
    >,
    /// tsrs-only (`--fast`): expensive union/intersection/indexed-access types verified at creation to belong to a
    /// top-level `TypeAlias` whose free type variables are completely determined by `t.alias().type_arguments()`.
    pub(crate) verified_top_level_alias_types: Set<P<'cx, Type<'db, 'cx>>>,
    /// tsrs-only (`--fast`): bumped whenever a `members_resolving` frame exits, to detect nested member resolutions during a call.
    pub(crate) members_resolving_gen: u32,
    /// How many times `forget_indexed_access_memo` emptied `indexed_access_union_memo`.
    pub(crate) indexed_access_memo_resets: u32,
    pub(crate) template_literal_types: PackedMap<CacheHashKey, P<'cx, Type<'db, 'cx>>>,
    /// tsrs: `get_template_literal_type` results by its texts and types, keyed like `template_literal_types`.
    pub(crate) template_literal_results: PackedMap<CacheHashKey, P<'cx, Type<'db, 'cx>>>,
    pub(crate) string_mapping_types: FxHashMap<StringMappingKey<'db, 'cx>, P<'cx, Type<'db, 'cx>>>,
    pub(crate) unique_es_symbol_types: FxHashMap<P<'db, Symbol<'db>>, P<'cx, Type<'db, 'cx>>>,
    pub(crate) this_expando_kinds: FxHashMap<P<'db, Symbol<'db>>, ThisAssignmentDeclarationKind>,
    pub(crate) this_expando_locations: FxHashMap<P<'db, Symbol<'db>>, Option<P<'db, Node<'db>>>>,
    pub(crate) subtype_reduction_cache: FxHashMap<CacheHashKey, &'cx [P<'cx, Type<'db, 'cx>>]>,
    pub(crate) cached_types: crate::packedmap::TypeCaches<'db, 'cx>,
    pub(crate) cached_signatures:
        PackedMap<CachedSignatureKey<'db, 'cx>, P<'cx, Signature<'db, 'cx>>>,
    pub(crate) undefined_properties: FxHashMap<P<'db, Symbol<'db>>, P<'db, Symbol<'db>>>,
    pub(crate) narrowed_types: FxHashMap<NarrowedTypeKey<'db, 'cx>, P<'cx, Type<'db, 'cx>>>,
    pub(crate) assignment_reduced_types: FxHashMap<AssignmentReducedKey, P<'cx, Type<'db, 'cx>>>,
    pub(crate) discriminated_contextual_types:
        FxHashMap<DiscriminatedContextualTypeKey, P<'cx, Type<'db, 'cx>>>,
    pub(crate) instantiation_expression_types:
        FxHashMap<InstantiationExpressionKey, P<'cx, Type<'db, 'cx>>>,
    pub(crate) substitution_types: FxHashMap<SubstitutionTypeKey, P<'cx, Type<'db, 'cx>>>,
    pub(crate) reverse_mapped_cache:
        FxHashMap<ReverseMappedTypeKey, Option<P<'cx, Type<'db, 'cx>>>>, // Go stores nil results (lookup uses comma-ok)
    pub(crate) reverse_homomorphic_mapped_cache:
        FxHashMap<ReverseMappedTypeKey, P<'cx, Type<'db, 'cx>>>,
    pub(crate) iteration_types_cache: FxHashMap<IterationTypesKey, IterationTypes<'db, 'cx>>,
    pub(crate) marker_types: Set<P<'cx, Type<'db, 'cx>>>,
    pub(crate) resolving_explicit_type_of_symbol: Set<P<'db, Symbol<'db>>>,
    pub(crate) constructor_or_function_checked: Set<P<'db, Symbol<'db>>>,
    pub(crate) undefined_symbol: P<'db, Symbol<'db>>,
    pub(crate) arguments_symbol: P<'db, Symbol<'db>>,
    pub(crate) require_symbol: P<'db, Symbol<'db>>,
    pub(crate) unknown_symbol: P<'db, Symbol<'db>>,
    pub(crate) unresolved_symbols: FxHashMap<String, P<'db, Symbol<'db>>>,
    pub(crate) error_types: PackedMap<CacheHashKey, P<'cx, Type<'db, 'cx>>>,
    module_symbols: FxHashMap<P<'db, Node<'db>>, P<'db, Symbol<'db>>>,
    /// `Program::get_source_file_for_resolved_module` by the address and length of the resolved file name (the
    /// resolver's string, alive and unchanged as long as the program): `resolve_external_module`.
    pub(crate) resolved_module_source_files:
        FxHashMap<(usize, usize), Option<P<'db, SourceFile<'db>>>>,
    pub(crate) global_this_symbol: P<'db, Symbol<'db>>,
    pub(crate) symbol_table_alias_cache: FxHashMap<SymbolTableID, &'cx [P<'db, Symbol<'db>>]>,
    pub(crate) class_expression_name_tables: FxHashMap<NodeId, P<'db, SymbolTable<'db>>>,
    /// Go `resolveName = c.createNameResolver().Resolve`; call through `resolve_name`.
    name_resolver: P<'cx, NameResolver<'db, Checker<'db, 'cx>>>,
    /// Go `resolveNameForSymbolSuggestion`; call through `resolve_name_for_symbol_suggestion`.
    name_resolver_for_suggestion: P<'cx, NameResolver<'db, Checker<'db, 'cx>>>,
    pub(crate) tuple_types: crate::basedmap::Based<PackedMap<CacheHashKey, P<'cx, Type<'db, 'cx>>>>,
    pub(crate) union_types:
        crate::packedmap::TypeSetCache<'db, 'cx, { crate::checker_09::UNION_PAIR_HI }>,
    pub(crate) union_of_union_types:
        crate::basedmap::Based<FxHashMap<UnionOfUnionKey, P<'cx, Type<'db, 'cx>>>, UnionOfUnionKey>,
    pub(crate) intersection_types:
        crate::packedmap::TypeSetCache<'db, 'cx, { crate::checker_09::INTERSECTION_PAIR_HI }>,
    pub(crate) properties_types: FxHashMap<PropertiesTypesKey, P<'cx, Type<'db, 'cx>>>,
    pub(crate) diagnostics: ast::DiagnosticsCollection<'db>,
    pub(crate) suggestion_diagnostics: ast::DiagnosticsCollection<'db>,
    pub(crate) published_library_symbols: Option<crate::library::PublishedSymbols<'db>>,
    pub(crate) merged_symbols: SymbolLinkStore<'db, Cell<Option<P<'db, Symbol<'db>>>>>,
    pub(crate) merged_exports_checked: Set<P<'db, Symbol<'db>>>,
    pub(crate) node_links: LinkStore<'db, Node<'db>, NodeLinks>,
    pub(crate) signature_links: NodeValueLinkStore<SignatureLinks<'db, 'cx>>,
    pub(crate) symbol_node_links: NodeLinkStore<'db, SymbolNodeLinks<'db>>,
    pub(crate) type_node_links: NodeValueLinkStore<TypeNodeLinks<'db, 'cx>>,
    pub(crate) enum_member_links: LinkStore<'db, Node<'db>, EnumMemberLinks<'db>>,
    pub(crate) assertion_links: LinkStore<'db, Node<'db>, AssertionLinks<'db, 'cx>>,
    pub(crate) array_literal_links: LinkStore<'db, Node<'db>, ArrayLiteralLinks>,
    pub(crate) switch_statement_links: LinkStore<'db, Node<'db>, SwitchStatementLinks<'db, 'cx>>,
    pub(crate) jsx_element_links: LinkStore<'db, Node<'db>, JsxElementLinks<'db, 'cx>>,
    pub(crate) computed_name_links: LinkStore<'db, Node<'db>, ComputedNameNodeLinks<'db>>,
    pub(crate) symbol_reference_links: SymbolReferenceLinkStore<'db>,
    pub(crate) value_symbol_links: SymbolArenaLinkStore<'db, ValueSymbolLinks<'db, 'cx>>,
    // Mapped and spread properties already have a value link and its symbol ID.
    pub(crate) deferred_symbol_links: LinkStore<'db, Symbol<'db>, DeferredSymbolLinks<'db, 'cx>>,
    pub(crate) alias_symbol_links: LinkStore<'db, Symbol<'db>, AliasSymbolLinks<'db>>,
    pub(crate) module_symbol_links: LinkStore<'db, Symbol<'db>, ModuleSymbolLinks<'db, 'cx>>,
    pub(crate) late_bound_links: LinkStore<'db, Symbol<'db>, LateBoundLinks<'db>>,
    pub(crate) export_type_links: LinkStore<'db, Symbol<'db>, ExportTypeLinks<'db>>,
    pub(crate) members_and_exports_links: LinkStore<'db, Symbol<'db>, MembersAndExportsLinks<'db>>,
    pub(crate) type_alias_links: LinkStore<'db, Symbol<'db>, TypeAliasLinks<'db, 'cx>>,
    pub(crate) declared_type_links: LinkStore<'db, Symbol<'db>, DeclaredTypeLinks<'db, 'cx>>,
    pub(crate) spread_links: LinkStore<'db, Symbol<'db>, SpreadLinks<'db>>,
    pub(crate) variance_links: LinkStore<'db, Symbol<'db>, VarianceLinks<'cx>>,
    pub(crate) reverse_mapped_symbol_links:
        LinkStore<'db, Symbol<'db>, ReverseMappedSymbolLinks<'db, 'cx>>,
    pub(crate) marked_assignment_symbol_links:
        LinkStore<'db, Symbol<'db>, MarkedAssignmentSymbolLinks>,
    pub(crate) symbol_container_links: LinkStore<'db, Symbol<'db>, ContainingSymbolLinks<'db, 'cx>>,
    pub(crate) source_file_links: LinkStore<'db, SourceFile<'db>, SourceFileLinks<'db, 'cx>>,
    pub(crate) pattern_for_type: FxHashMap<P<'cx, Type<'db, 'cx>>, P<'db, Node<'db>>>,
    // Go `memberLayoutCount`, `memberLayoutCache`, `layoutMembers` and `layoutBaseIndices` (member layouts of
    // classes, interfaces and their references, `resolve_object_type_members`).
    pub(crate) member_layout_count: u32,
    pub(crate) member_layout_cache:
        crate::basedmap::Based<PackedMap<CacheHashKey, P<'cx, MemberLayout<'db, 'cx>>>>,
    pub(crate) layout_members: ast::LayoutMembers<'db>,
    /// Reused while building the inherited suffix of a member layout.
    pub(crate) inherited_members: Vec<InheritedMember>,
    /// tsrs: bases of member layouts whose properties another base with the same shape repeats, by shape
    /// (`get_layout_base_exemplar`).
    pub(crate) layout_base_exemplars: FxHashMap<CacheHashKey, P<'cx, Type<'db, 'cx>>>,
    /// tsrs: member layouts created with exemplars in place of bases, by the key of those bases
    /// (`create_member_layout_of_layout_bases`).
    pub(crate) layout_base_exemplar_layouts:
        FxHashMap<CacheHashKey, P<'cx, MemberLayout<'db, 'cx>>>,
    /// tsrs: mapped types whose index infos are known to be empty before their members are resolved: the
    /// mapped constituents of bases that `get_layout_base_exemplar` replaced.
    pub(crate) mapped_types_without_index_infos: rustc_hash::FxHashSet<P<'cx, Type<'db, 'cx>>>,
    /// tsrs: the parts of the base `get_layout_base_types` is listing that it watches (`note_layout_part_resolution`),
    /// empty when it lists none, and whether one was resolved while other work on members was in progress.
    pub(crate) layout_listing_parts: Vec<P<'cx, Type<'db, 'cx>>>,
    pub(crate) layout_listing_tainted: bool,
    /// Symbols created by instantiating declared members of member layouts (`get_lazy_property_at`; the infer memo's
    /// shadow check allows them).
    pub(crate) layout_member_symbols_created: u64,
    // Go `StructuredType.objectTypeWithoutAbstractConstructSignatures`: set only by the node builder, for few types,
    // so kept here instead of in every object, union and intersection type.
    pub(crate) object_types_without_abstract_construct_signatures:
        FxHashMap<P<'cx, Type<'db, 'cx>>, P<'cx, Type<'db, 'cx>>>,
    // Go `StructuredType.resolvedBaseConstraint` (see `resolved_base_constraint_of`).
    pub(crate) structured_type_base_constraints:
        FxHashMap<P<'cx, Type<'db, 'cx>>, P<'cx, Type<'db, 'cx>>>,
    // Go `ObjectType.instantiations` of object types that are not interfaces or tuples (see `ObjectType`).
    pub(crate) object_type_instantiations: crate::basedmap::Based<
        FxHashMap<
            P<'cx, Type<'db, 'cx>>,
            crate::packedmap::ObjectInstantiations<P<'cx, Type<'db, 'cx>>>,
        >,
        P<'cx, Type<'db, 'cx>>,
    >,
    pub(crate) lazy_mapped_tables: crate::basedmap::Based<
        FxHashMap<P<'cx, Type<'db, 'cx>>, Box<LazyMappedTable<'db, 'cx>>>,
        P<'cx, Type<'db, 'cx>>,
    >,
    /// `tsrs_core::lazymembers::enabled()` (`--fast` / `--lazyMembers`; `TSRS_LAZY_MEMBERS` overrides the preset): no lazy
    /// mapped table is created when false.
    pub(crate) lazy_members: bool,
    /// `TSRS_DEEP_NESTED=shadow`: every deeply-nested test on a relater stack is also made without the
    /// stack's kept recursion identities, and the kept identities are recomputed; any difference panics
    /// (`relater_1.rs`).
    pub(crate) deep_nested_shadow: bool,
    /// site-counts profile: creation site of each instantiated symbol until its type is resolved.
    #[cfg(feature = "site-counts")]
    pub(crate) inst_symbol_sites:
        FxHashMap<P<'db, Symbol<'db>>, &'static std::panic::Location<'static>>,
    /// notes/mem-lazy.md L5: conditional type instantiation without the composite mapper.
    pub(crate) lazy_cond_mapper: bool,
    pub lazy_member_stats: tsrs_core::lazymembers::LazyMemberStats,
    /// The member names of `Function`, `CallableFunction`, `NewableFunction` and `Object`, once all four are
    /// resolved (`may_be_augment_member`).
    pub(crate) augment_filter: Option<tsrs_ast::NameFilter>,
    pub(crate) long_property_lists:
        FxHashMap<(bool, u32), crate::relater_types::LongPropertyList<'db, 'cx>>,
    /// Reused buffers for `get_unmatched_property_recording` (`relater_1.rs`), one per nested
    /// `propertiesRelatedTo`.
    #[expect(
        clippy::option_option,
        reason = "The outer option records whether a result is available; the inner option records an absent value."
    )]
    pub(crate) unmatched_found_pool: Vec<Vec<Option<Option<P<'db, Symbol<'db>>>>>>,
    /// Reused buffers for `some_property_reduces_to_never` (`checker_11.rs`), one per nested call.
    pub(crate) name_counts_pool: Vec<crate::checker_11::NameCounts<'db, 'cx>>,
    /// `contextual_property_type_of_large_union` (`checker_15.rs`): per (union, name hash), the name, the
    /// `members_reset_epoch` it was computed in and the positions of the constituents that can contribute.
    pub(crate) contextual_relevant: FxHashMap<
        (P<'cx, Type<'db, 'cx>>, u32),
        Vec<(&'cx str, u32, ContextualPositions<'db, 'cx>)>,
    >,
    /// `discriminant_property_types` (`relater_1.rs`): per (union, name hash), the name (a checker-owned copy),
    /// the `members_reset_epoch` it was computed in and, by constituent, the property type when known for good.
    pub(crate) discriminant_property_types: FxHashMap<
        (P<'cx, Type<'db, 'cx>>, u32),
        Vec<(&'db str, u32, DiscriminantPropertyTypes<'db, 'cx>)>,
    >,
    /// `constituent_flags` (`checker_13.rs`): the flags of the constituents of a large union or intersection,
    /// nested ones included.
    pub(crate) constituent_flags: FxHashMap<P<'cx, Type<'db, 'cx>>, TypeFlags>,
    /// `intersection_recursion_ids` (`relater_1.rs`): the recursion identities of an intersection's
    /// constituents, computed in Go's order as far as the deeply-nested tests have needed them.
    pub(crate) intersection_recursion_ids:
        FxHashMap<P<'cx, Type<'db, 'cx>>, crate::relater_1::IntersectionRecursionKeys<'db, 'cx>>,
    /// Bumped whenever a type's resolved members are reset (`get_base_types`, `canonicalize_base_type_cycles`).
    pub(crate) members_reset_epoch: u32,
    /// Structured type member resolutions in progress, counting a lazy mapped-type member or index-info lookup
    /// (`get_lazy_mapped_type_member`, `get_lazy_mapped_type_index_infos`) as one: while any is, a member table may be
    /// incomplete.
    pub(crate) members_resolving: u32,
    /// tsrs: `get_base_types`, `resolve_declared_members` and `get_resolved_members_or_exports_of_symbol` calls in
    /// progress, the work on members that `members_resolving` does not count. While any is, a member table can be read
    /// before it is final: members resolved meanwhile are reset when the base types are done, declared members show
    /// before their index infos, and a symbol's early-bound members before its late-bound ones (`get_member_layout`).
    pub(crate) member_tables_resolving: u32,
    /// Active checks that mark their "computed" flag up front, so re-entrant readers see provisional state:
    /// never-intersection reduction, enum member values, and whether a union is `undefined | null | {}`.
    pub(crate) early_marked: u32,
    /// tsrs-only: in-progress resolutions `find_resolution_cycle_start_index` found (wrapping; `effect_free_since`).
    pub(crate) resolution_cycles: u32,
    /// The last `program.get_emit_module_format_of_file` answer (`emit_module_format_of_file`).
    pub(crate) last_emit_module_format: Option<(P<'db, SourceFile<'db>>, ModuleKind)>,
    pub(crate) context_free_types: FxHashMap<P<'db, Node<'db>>, P<'cx, Type<'db, 'cx>>>,
    pub(crate) any_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) auto_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) wildcard_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) blocked_string_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) error_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) unresolved_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) non_inferrable_any_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) intrinsic_marker_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) unknown_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) undefined_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) undefined_widening_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) missing_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) undefined_or_missing_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) optional_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) null_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) null_widening_type: P<'cx, Type<'db, 'cx>>,
    pub string_type: P<'cx, Type<'db, 'cx>>,
    pub number_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) bigint_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) regular_false_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) false_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) regular_true_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) true_type: P<'cx, Type<'db, 'cx>>,
    pub boolean_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) es_symbol_type: P<'cx, Type<'db, 'cx>>,
    pub void_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) never_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) silent_never_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) implicit_never_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) unreachable_never_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) non_primitive_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) string_or_number_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) string_number_symbol_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) number_or_big_int_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) template_constraint_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) numeric_string_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) unique_literal_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) unique_literal_mapper: P<'cx, TypeMapper<'db, 'cx>>,
    pub(crate) reliability_flags: RelationComparisonResult,
    pub(crate) report_unreliable_mapper: P<'cx, TypeMapper<'db, 'cx>>,
    pub(crate) report_unmeasurable_mapper: P<'cx, TypeMapper<'db, 'cx>>,
    pub(crate) restrictive_mapper: P<'cx, TypeMapper<'db, 'cx>>,
    pub(crate) permissive_mapper: P<'cx, TypeMapper<'db, 'cx>>,
    pub(crate) empty_object_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) empty_jsx_object_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) empty_fresh_jsx_object_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) empty_type_literal_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) unknown_empty_object_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) unknown_union_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) empty_generic_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) any_function_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) no_constraint_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) circular_constraint_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) resolving_default_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) marker_super_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) marker_sub_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) marker_other_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) marker_super_type_for_check: P<'cx, Type<'db, 'cx>>,
    pub(crate) marker_sub_type_for_check: P<'cx, Type<'db, 'cx>>,
    pub(crate) no_type_predicate: P<'cx, TypePredicate<'db, 'cx>>,
    pub(crate) any_signature: P<'cx, Signature<'db, 'cx>>,
    pub(crate) unknown_signature: P<'cx, Signature<'db, 'cx>>,
    pub(crate) resolving_signature: P<'cx, Signature<'db, 'cx>>,
    pub(crate) silent_never_signature: P<'cx, Signature<'db, 'cx>>,
    pub(crate) types_at_locations: Option<FxHashMap<P<'db, Node<'db>>, P<'cx, Type<'db, 'cx>>>>,
    pub(crate) cached_arguments_referenced: FxHashMap<P<'db, Node<'db>>, bool>,
    pub(crate) enum_number_index_info: P<'cx, IndexInfo<'db, 'cx>>,
    pub(crate) any_base_type_index_info: P<'cx, IndexInfo<'db, 'cx>>,
    pub(crate) pattern_ambient_modules: Vec<P<'db, ast::PatternAmbientModule<'db>>>,
    pub(crate) pattern_ambient_module_augmentations: Option<P<'db, SymbolTable<'db>>>,
    pub(crate) pattern_ambient_module_augmentation_targets: Option<P<'db, SymbolTable<'db>>>,
    pub(crate) module_import_attributes_types:
        FxHashMap<P<'db, Symbol<'db>>, P<'cx, Type<'db, 'cx>>>,
    pub(crate) global_object_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) global_function_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) global_callable_function_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) global_newable_function_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) global_array_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) global_readonly_array_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) global_string_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) global_number_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) global_boolean_type: P<'cx, Type<'db, 'cx>>,
    pub global_reg_exp_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) global_this_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) any_array_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) auto_array_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) any_readonly_array_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) deferred_global_import_meta_expression_type: Option<P<'cx, Type<'db, 'cx>>>,
    pub(crate) contextual_binding_patterns: Vec<P<'db, Node<'db>>>,
    pub(crate) empty_string_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) zero_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) zero_big_int_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) typeof_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) type_resolutions: Vec<TypeResolution<'db, 'cx>>,
    // Canonical base-type cycles (`canonicalize_base_type_cycles`): first resolutions of base types in progress, the
    // types they resolved, the ones found circular, and the constraints cached meanwhile (a reset clears them).
    pub(crate) base_types_depth: u32,
    pub(crate) base_types_resolved_log: Vec<P<'cx, Type<'db, 'cx>>>,
    pub(crate) base_types_circular: Vec<P<'cx, Type<'db, 'cx>>>,
    pub(crate) base_types_constraint_log: Vec<WindowConstraint<'db, 'cx>>,
    pub(crate) resolution_start: usize,
    pub(crate) variance_stack: Vec<VarianceStackEntry<'db, 'cx>>,
    pub(crate) call_resolution_stack: Vec<P<'db, Node<'db>>>,
    pub(crate) apparent_argument_count: Option<usize>,
    pub(crate) last_get_combined_node_flags_node: Option<P<'db, Node<'db>>>,
    pub(crate) last_get_combined_node_flags_result: NodeFlags,
    pub(crate) last_get_combined_modifier_flags_node: Option<P<'db, Node<'db>>>,
    pub(crate) last_get_combined_modifier_flags_result: ModifierFlags,
    pub(crate) inference_stacks: Vec<InferenceStacks<'db, 'cx>>,
    pub(crate) free_flow_state: Option<Box<FlowState<'db, 'cx>>>,
    pub(crate) flow_loop_cache: FxHashMap<FlowLoopKey<'db>, P<'cx, Type<'db, 'cx>>>,
    pub(crate) flow_loop_stack: Vec<FlowLoopInfo<'db, 'cx>>,
    pub(crate) shared_flows: Vec<SharedFlow<'db, 'cx>>,
    pub(crate) antecedent_types: Vec<P<'cx, Type<'db, 'cx>>>,
    pub(crate) flow_analysis_disabled: bool,
    pub(crate) flow_invocation_count: u32,
    pub(crate) flow_type_cache: Option<FxHashMap<P<'db, Node<'db>>, P<'cx, Type<'db, 'cx>>>>, // Go nil map, saved/restored as a whole
    /// The flow memo (flowmemo.rs). Boxed: the checker's hot fields keep their offsets.
    pub(crate) flow_memo: Box<crate::flowmemo::FlowMemo<'db, 'cx>>,
    pub(crate) last_flow_node: Option<P<'db, FlowNode<'db>>>,
    pub(crate) last_flow_node_reachable: bool,
    pub(crate) flow_node_reachable: Reachability<'db>,
    pub(crate) flow_node_post_super: FxHashMap<P<'db, FlowNode<'db>>, bool>,
    pub(crate) renamed_binding_elements_in_types: Vec<P<'db, Node<'db>>>,
    pub(crate) contextual_infos: Vec<ContextualInfo<'db, 'cx>>,
    pub(crate) inference_context_infos: Vec<InferenceContextInfo<'db, 'cx>>,
    pub(crate) awaited_type_stack: Vec<P<'cx, Type<'db, 'cx>>>,
    pub(crate) reverse_mapped_source_stack: Vec<P<'cx, Type<'db, 'cx>>>,
    pub(crate) reverse_mapped_target_stack: Vec<P<'cx, Type<'db, 'cx>>>,
    pub(crate) resolving_object_type_stack: Vec<ResolvingObjectType<'db, 'cx>>,
    pub(crate) reverse_expanding_flags: ExpandingFlags,
    // Each fork starts with empty caches and pools, including forks of a frozen seed.
    pub(crate) free_relater: [Option<P<'cx, Relater<'db, 'cx>>>; Relation::COUNT],
    pub(crate) relations: [RelationTable; Relation::COUNT],
    pub(crate) enum_relation: FxHashMap<EnumRelationKey, RelationComparisonResult>,
    get_global_es_symbol_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_big_int_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_import_meta_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_import_attributes_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_import_attributes_type_checked_cache: Option<P<'cx, Type<'db, 'cx>>>,
    #[expect(
        clippy::option_option,
        reason = "The outer option records whether a result is available; the inner option records an absent value."
    )]
    get_global_non_nullable_type_alias_or_nil_cache: Option<Option<P<'db, Symbol<'db>>>>,
    #[expect(
        clippy::option_option,
        reason = "The outer option records whether a result is available; the inner option records an absent value."
    )]
    get_global_extract_symbol_cache: Option<Option<P<'db, Symbol<'db>>>>,
    get_global_disposable_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_async_disposable_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    #[expect(
        clippy::option_option,
        reason = "The outer option records whether a result is available; the inner option records an absent value."
    )]
    get_global_awaited_symbol_cache: Option<Option<P<'db, Symbol<'db>>>>,
    #[expect(
        clippy::option_option,
        reason = "The outer option records whether a result is available; the inner option records an absent value."
    )]
    get_global_awaited_symbol_or_nil_cache: Option<Option<P<'db, Symbol<'db>>>>,
    #[expect(
        clippy::option_option,
        reason = "The outer option records whether a result is available; the inner option records an absent value."
    )]
    get_global_nan_symbol_or_nil_cache: Option<Option<P<'db, Symbol<'db>>>>,
    #[expect(
        clippy::option_option,
        reason = "The outer option records whether a result is available; the inner option records an absent value."
    )]
    get_global_record_symbol_cache: Option<Option<P<'db, Symbol<'db>>>>,
    get_global_template_strings_array_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    #[expect(
        clippy::option_option,
        reason = "The outer option records whether a result is available; the inner option records an absent value."
    )]
    get_global_es_symbol_constructor_symbol_or_nil_cache: Option<Option<P<'db, Symbol<'db>>>>,
    #[expect(
        clippy::option_option,
        reason = "The outer option records whether a result is available; the inner option records an absent value."
    )]
    get_global_es_symbol_constructor_type_symbol_or_nil_cache: Option<Option<P<'db, Symbol<'db>>>>,
    get_global_import_call_options_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_import_call_options_type_checked_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_promise_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_promise_type_checked_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_promise_like_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_abstract_module_source_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    #[expect(
        clippy::option_option,
        reason = "The outer option records whether a result is available; the inner option records an absent value."
    )]
    get_global_promise_constructor_symbol_cache: Option<Option<P<'db, Symbol<'db>>>>,
    #[expect(
        clippy::option_option,
        reason = "The outer option records whether a result is available; the inner option records an absent value."
    )]
    get_global_promise_constructor_symbol_or_nil_cache: Option<Option<P<'db, Symbol<'db>>>>,
    #[expect(
        clippy::option_option,
        reason = "The outer option records whether a result is available; the inner option records an absent value."
    )]
    get_global_omit_symbol_cache: Option<Option<P<'db, Symbol<'db>>>>,
    get_global_iterator_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_iterable_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_iterable_type_checked_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_iterable_iterator_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_iterable_iterator_type_checked_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_iterator_object_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_generator_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_async_iterator_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_async_iterable_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_async_iterable_type_checked_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_async_iterable_iterator_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_async_iterable_iterator_type_checked_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_async_iterator_object_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_async_generator_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_iterator_yield_result_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_iterator_return_result_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_typed_property_descriptor_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_class_decorator_context_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_class_method_decorator_context_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_class_getter_decorator_context_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_class_setter_decorator_context_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_class_accessor_decorator_context_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_class_accessor_decorator_target_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_class_accessor_decorator_result_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    get_global_class_field_decorator_context_type_cache: Option<P<'cx, Type<'db, 'cx>>>,
    global_builtin_iterator_types_cache: Option<&'cx [P<'cx, Type<'db, 'cx>>]>,
    global_builtin_async_iterator_types_cache: Option<&'cx [P<'cx, Type<'db, 'cx>>]>,
    pub(crate) sync_iteration_types_resolver: P<'cx, IterationTypesResolver<'db>>,
    pub(crate) async_iteration_types_resolver: P<'cx, IterationTypesResolver<'db>>,
    pub(crate) jsx_namespace: String,
    pub(crate) jsx_factory_entity: Option<P<'db, Node<'db>>>,
    pub(crate) skip_direct_inference_nodes: Set<P<'db, Node<'db>>>,
    pub(crate) ctx: Option<Context>, // Go nil until checkSourceFile
    pub(crate) active_mappers: Vec<P<'cx, TypeMapper<'db, 'cx>>>,
    /// One cache per depth of `active_mappers`; the ones past its length are cleared, kept for the next push (as Go
    /// keeps them in the slice capacity).
    pub(crate) active_type_mappers_caches: Vec<crate::clearablemap::ActiveMapperCache<'db, 'cx>>,
    // Mappers and inference contexts `getConditionalType` made, recycled when it returns (notes/mem-recycle.md).
    pub(crate) scratch_mappers: Vec<P<'cx, TypeMapper<'db, 'cx>>>,
    pub(crate) scratch_contexts: Vec<P<'cx, InferenceContext<'db, 'cx>>>,
    /// `getTailRecursionRoot` mappers with the type-argument lists made for them, recycled with `scratch_mappers`.
    pub(crate) scratch_mapper_lists: Vec<ConditionalMapper<'db, 'cx>>,
    pub(crate) free_type_lists: Vec<Vec<P<'cx, Type<'db, 'cx>>>>, // Rust-only: empty buffers for `instantiate_types_changed`
    pub(crate) free_strings: Vec<String>, // Rust-only: empty buffers for text built and dropped in one call
    pub(crate) ambient_modules_once: bool, // Go sync.Once: true once ambient_modules has been computed
    pub(crate) ambient_modules: Vec<P<'db, Symbol<'db>>>,
    pub(crate) within_unreachable_code: bool,
    pub(crate) reported_unreachable_nodes: Set<P<'db, Node<'db>>>,
    pub(crate) non_existent_properties: Set<NonExistentPropertyKey<'db, 'cx>>,
    pub(crate) deferred_diagnostic_callbacks:
        Vec<Box<dyn FnOnce(&mut Checker<'db, 'cx>) + Send + 'cx>>,
    /// tsrs-only: export tables indexed by resolved target, for `get_alias_for_symbol_in_container` (printer.rs).
    pub(crate) exports_by_target_index:
        FxHashMap<P<'db, SymbolTable<'db>>, crate::printer::ExportsByTarget<'db>>,
    /// tsrs-only: the external modules by what they export, for `get_alternative_containing_modules` (printer.rs).
    pub(crate) module_export_index: crate::printer::ModuleExportIndex<'db>,
    /// tsrs-only: self-contained `export *` barrel results reused across parent barrels when their subtrees are
    /// disjoint from the current traversal's visited set.
    pub(crate) export_star_cache: FxHashMap<P<'db, Symbol<'db>>, ExportStarCacheEntry<'db, 'cx>>,
    /// tsrs-only: `export_star_cache` is neither read nor written until `initialize_checker` has merged the module
    /// augmentations: merging one walks its target's `export *` chain, and a later augmentation can still add exports
    /// to a module in that chain.
    pub(crate) export_star_cache_enabled: bool,
    /// tsrs-only: the caches above are bypassed while this is nonzero: one per `resolve_alias` and module export
    /// table computation in progress, plus one until `initialize_checker` has merged the global and augmentation
    /// symbol tables.
    pub(crate) alias_cache_blockers: u32,
    /// The placeholder that `P<Type>` fields hold until Go would assign them (Go nil). Compare against it where Go
    /// tests such a field against nil (`c.globalObjectType != nil`).
    pub(crate) unassigned_type: P<'cx, Type<'db, 'cx>>,
    pub(crate) emit_resolver_links: EmitResolverLinks<'db>,
    /// Shared graph (`tsrs_core::sharedgraph`): this checker's values for lazy fields of frozen objects.
    pub overlay: Box<tsrs_core::sharedgraph::Overlay>,
    /// Shared graph: this checker is the seed whose graph will be frozen (symbol ids are assigned eagerly).
    pub seed_mode: bool,
    /// Shared graph: made by `fork` from the frozen seed.
    pub is_fork: bool,
    /// Per-union index over a generic `TypeReference` argument for distributive conditionals (`checker_11.rs`).
    pub(crate) union_ref_arg_indices: FxHashMap<
        (P<'cx, Type<'db, 'cx>>, P<'cx, Type<'db, 'cx>>, usize),
        UnionRefArgIndex<'db, 'cx>,
    >,

    // A checker can move out of its pool slot through a mutable borrow. Keep
    // its original allocation owners with the value, including any seed
    // records inherited by a fork. Drop these after the graph and before
    // releasing the host that owns its source files.
    regions: Vec<tsrs_core::arena::Region>,
    pub(crate) program: std::sync::Arc<dyn Program<'db> + 'db>,
}

// checker.go:911
/// Go `NewChecker(program, tracer)`. The tracer and the returned mutex are not ported.
pub fn new_checker<'db: 'cx, 'cx>(
    db: crate::CheckerDb<'db, 'cx>,
    program: std::sync::Arc<dyn Program<'db> + 'db>,
) -> Box<Checker<'db, 'cx>> {
    new_checker_with_library(db, program, None)
}

/// Project and watch checkers can reuse their graph's library bindings.
pub fn new_checker_with_library<'db: 'cx, 'cx>(
    db: crate::CheckerDb<'db, 'cx>,
    program: std::sync::Arc<dyn Program<'db> + 'db>,
    library: Option<&LibraryBindings<'db>>,
) -> Box<Checker<'db, 'cx>> {
    program.bind_source_files();
    let scope = crate::library::GlobalScope::prepare(library, program.as_ref());

    // Placeholders for pointer fields Go leaves nil until they are assigned below.
    let compiler_options = program.options();
    let wants_suggestions = program.wants_suggestions();
    let dummy_type =
        Type::alloc(db, TypeFlags::None, ObjectFlags::None, TypeId(0), IntrinsicType::default());
    let dummy_symbol = Symbol::new(db.config, SymbolFlags::None, "");
    let pool = MapperPool::new(db);
    let dummy_mapper = new_simple_type_mapper(&pool, dummy_type, dummy_type);
    let dummy_signature = db.record(Signature::default());
    let dummy_index_info = P::new(&db.data, IndexInfo::default());
    let dummy_resolver =
        P::new(&db.data, NameResolver::<'db, Checker<'db, 'cx>>::new(compiler_options, None));
    let dummy_iteration_resolver = P::new(&db.data, IterationTypesResolver {
        is_async: false,
        iterator_symbol_name: "",
        must_have_a_next_method_diagnostic: &diagnostics::AN_ITERATOR_MUST_HAVE_A_NEXT_METHOD,
        must_be_a_method_diagnostic: &diagnostics::THE_0_PROPERTY_OF_AN_ITERATOR_MUST_BE_A_METHOD,
        must_have_a_value_diagnostic: &diagnostics::THE_TYPE_RETURNED_BY_THE_0_METHOD_OF_AN_ITERATOR_MUST_HAVE_A_VALUE_PROPERTY,
    });

    let files = program.source_files();
    let file_index_map = create_file_index_map(files);
    let globals = match &scope {
        crate::library::GlobalScope::Reuse(saved) => saved.globals,
        crate::library::GlobalScope::Build(_) => {
            SymbolTable::with_capacity(db.config, count_global_symbols(files))
        }
    };
    let (shared_results, shared_track) = crate::sharedresults::join(program.as_ref());
    let synthetic_types = SyntheticTypes::default();
    let mut c = Box::new(Checker {
        batches: crate::types::payload::Batches::default(),
        db,
        pool,
        regions: tsrs_core::arena::allocation_regions(),
        synthetic_types,
        program,
        compiler_options,
        file_index_map,
        node_file_cache: Vec::new(),
        symbol_sort_keys: Vec::new(),
        type_count: 0,
        symbol_count: 0,
        signature_count: 0,
        total_instantiation_count: 0,
        instantiation_count: 0,
        census: crate::workcensus::census_path().map(|_| crate::workcensus::Census::new()),
        union_front_cache: crate::unioncache::UnionFrontCache::new(),
        infer_memo: crate::infermemo::InferMemo::new(),
        keyof_memo: crate::keyofmemo::KeyofMemo::default(),
        dead_return_budget: crate::deadreturn::dead_return_budget(),
        shared_results,
        shared_track,
        diagnostic_adds: 0,
        too_complex_reports: 0,
        too_complex_nodes: Vec::new(),
        too_complex_reported: rustc_hash::FxHashSet::default(),
        expression_checks: 0,
        instantiation_stack: Vec::new(),
        conditional_constraint_depth: 0,
        inline_level: 0,
        serialization_level: 0,
        current_node: None,
        checking_file: None,
        readable_leaf: None,
        statements_checked_in_pieces: None,
        tuple_elements: Vec::new(),
        deferred_type_argument_checks: FxHashMap::default(),
        variance_type_parameter: None,
        language_version: compiler_options.get_emit_script_target(),
        module_kind: compiler_options.get_emit_module_kind(),
        module_resolution_kind: compiler_options.get_module_resolution_kind(),
        is_inference_partially_blocked: false,
        legacy_decorators: compiler_options.experimental_decorators == Tristate::True,
        emit_standard_class_fields: compiler_options.get_emit_standard_class_fields(),
        strict_null_checks: compiler_options
            .get_strict_option_value(compiler_options.strict_null_checks),
        wants_suggestions,
        reports_unreachable_code: match compiler_options.allow_unreachable_code {
            Tristate::True => false,
            Tristate::False => true,
            Tristate::Unknown => wants_suggestions,
        },
        reports_unused: compiler_options.no_unused_locals.is_true()
            || compiler_options.no_unused_parameters.is_true()
            || wants_suggestions,
        strict_function_types: compiler_options
            .get_strict_option_value(compiler_options.strict_function_types),
        strict_bind_call_apply: compiler_options
            .get_strict_option_value(compiler_options.strict_bind_call_apply),
        strict_property_initialization: compiler_options
            .get_strict_option_value(compiler_options.strict_property_initialization),
        strict_builtin_iterator_return: compiler_options
            .get_strict_option_value(compiler_options.strict_builtin_iterator_return),
        no_implicit_any: compiler_options.get_strict_option_value(compiler_options.no_implicit_any),
        no_implicit_this: compiler_options
            .get_strict_option_value(compiler_options.no_implicit_this),
        use_unknown_in_catch_variables: compiler_options
            .get_strict_option_value(compiler_options.use_unknown_in_catch_variables),
        exact_optional_property_types: compiler_options.exact_optional_property_types
            == Tristate::True,
        can_collect_symbol_alias_accessibility_data: compiler_options
            .verbatim_module_syntax
            .is_false_or_unknown(),
        was_canceled: false,
        array_variances: &[VarianceFlags::Covariant],
        globals,
        string_literal_types: StringLiteralTypes::default(),
        number_literal_types: FxHashMap::default(),
        nan_type: None,
        bigint_literal_types: hashbrown::HashMap::default(),
        enum_literal_types: FxHashMap::default(),
        enum_nan_literal_types: FxHashMap::default(),
        indexed_access_pairs: Default::default(),
        indexed_access_types: crate::basedmap::Based::default(),
        indexed_access_union_memo: FxHashMap::default(),
        index_type_memo: FxHashMap::default(),
        generic_mapped_memo: FxHashMap::default(),
        resolving_generic_mapped_memo: Vec::new(),
        resolving_alias_memo: Vec::new(),
        verified_top_level_alias_types: Set::default(),
        members_resolving_gen: 0,
        union_ref_arg_indices: FxHashMap::default(),
        indexed_access_memo_resets: 0,
        template_literal_types: PackedMap::default(),
        template_literal_results: PackedMap::default(),
        string_mapping_types: FxHashMap::default(),
        unique_es_symbol_types: FxHashMap::default(),
        this_expando_kinds: FxHashMap::default(),
        this_expando_locations: FxHashMap::default(),
        subtype_reduction_cache: FxHashMap::default(),
        cached_types: crate::packedmap::TypeCaches::default(),
        cached_signatures: PackedMap::default(),
        undefined_properties: FxHashMap::default(),
        narrowed_types: FxHashMap::default(),
        assignment_reduced_types: FxHashMap::default(),
        discriminated_contextual_types: FxHashMap::default(),
        instantiation_expression_types: FxHashMap::default(),
        substitution_types: FxHashMap::default(),
        reverse_mapped_cache: FxHashMap::default(),
        reverse_homomorphic_mapped_cache: FxHashMap::default(),
        iteration_types_cache: FxHashMap::default(),
        marker_types: Set::new(),
        resolving_explicit_type_of_symbol: Set::new(),
        constructor_or_function_checked: Set::new(),
        undefined_symbol: dummy_symbol,
        arguments_symbol: dummy_symbol,
        require_symbol: dummy_symbol,
        unknown_symbol: dummy_symbol,
        unresolved_symbols: FxHashMap::default(),
        error_types: PackedMap::default(),
        module_symbols: FxHashMap::default(),
        resolved_module_source_files: FxHashMap::default(),
        global_this_symbol: dummy_symbol,
        symbol_table_alias_cache: FxHashMap::default(),
        class_expression_name_tables: FxHashMap::default(),
        name_resolver: dummy_resolver,
        name_resolver_for_suggestion: dummy_resolver,
        tuple_types: crate::basedmap::Based::default(),
        union_types: crate::packedmap::TypeSetCache::default(),
        union_of_union_types: crate::basedmap::Based::default(),
        intersection_types: crate::packedmap::TypeSetCache::default(),
        properties_types: FxHashMap::default(),
        diagnostics: ast::DiagnosticsCollection::default(),
        suggestion_diagnostics: ast::DiagnosticsCollection::default(),
        published_library_symbols: None,
        merged_symbols: SymbolLinkStore::default(),
        merged_exports_checked: Set::new(),
        node_links: LinkStore::default(),
        signature_links: NodeValueLinkStore::default(),
        symbol_node_links: NodeLinkStore::default(),
        type_node_links: NodeValueLinkStore::default(),
        enum_member_links: LinkStore::default(),
        assertion_links: LinkStore::default(),
        array_literal_links: LinkStore::default(),
        switch_statement_links: LinkStore::default(),
        jsx_element_links: LinkStore::default(),
        computed_name_links: LinkStore::default(),
        symbol_reference_links: SymbolReferenceLinkStore::default(),
        value_symbol_links: SymbolArenaLinkStore::default(),
        deferred_symbol_links: LinkStore::default(),
        alias_symbol_links: LinkStore::default(),
        module_symbol_links: LinkStore::default(),
        late_bound_links: LinkStore::default(),
        export_type_links: LinkStore::default(),
        members_and_exports_links: LinkStore::default(),
        type_alias_links: LinkStore::default(),
        declared_type_links: LinkStore::default(),
        spread_links: LinkStore::default(),
        variance_links: LinkStore::default(),
        reverse_mapped_symbol_links: LinkStore::default(),
        marked_assignment_symbol_links: LinkStore::default(),
        symbol_container_links: LinkStore::default(),
        source_file_links: LinkStore::default(),
        pattern_for_type: FxHashMap::default(),
        member_layout_count: 0,
        member_layout_cache: crate::basedmap::Based::default(),
        layout_members: ast::LayoutMembers::default(),
        inherited_members: Vec::new(),
        layout_base_exemplars: FxHashMap::default(),
        layout_base_exemplar_layouts: FxHashMap::default(),
        mapped_types_without_index_infos: rustc_hash::FxHashSet::default(),
        layout_listing_parts: Vec::new(),
        layout_listing_tainted: false,
        layout_member_symbols_created: 0,
        object_types_without_abstract_construct_signatures: FxHashMap::default(),
        structured_type_base_constraints: FxHashMap::default(),
        object_type_instantiations: crate::basedmap::Based::default(),
        lazy_mapped_tables: crate::basedmap::Based::default(),
        lazy_members: tsrs_core::lazymembers::enabled(),
        deep_nested_shadow: std::env::var("TSRS_DEEP_NESTED").is_ok_and(|v| v == "shadow"),
        #[cfg(feature = "site-counts")]
        inst_symbol_sites: FxHashMap::default(),
        lazy_cond_mapper: tsrs_core::lazymembers::lazy_cond_mapper(),
        lazy_member_stats: tsrs_core::lazymembers::LazyMemberStats::default(),
        augment_filter: None,
        unmatched_found_pool: Vec::new(),
        long_property_lists: FxHashMap::default(),
        name_counts_pool: Vec::new(),
        contextual_relevant: FxHashMap::default(),
        discriminant_property_types: FxHashMap::default(),
        constituent_flags: FxHashMap::default(),
        intersection_recursion_ids: FxHashMap::default(),
        members_reset_epoch: 0,
        members_resolving: 0,
        member_tables_resolving: 0,
        early_marked: 0,
        resolution_cycles: 0,
        last_emit_module_format: None,
        context_free_types: FxHashMap::default(),
        any_type: dummy_type,
        auto_type: dummy_type,
        wildcard_type: dummy_type,
        blocked_string_type: dummy_type,
        error_type: dummy_type,
        unresolved_type: dummy_type,
        non_inferrable_any_type: dummy_type,
        intrinsic_marker_type: dummy_type,
        unknown_type: dummy_type,
        undefined_type: dummy_type,
        undefined_widening_type: dummy_type,
        missing_type: dummy_type,
        undefined_or_missing_type: dummy_type,
        optional_type: dummy_type,
        null_type: dummy_type,
        null_widening_type: dummy_type,
        string_type: dummy_type,
        number_type: dummy_type,
        bigint_type: dummy_type,
        regular_false_type: dummy_type,
        false_type: dummy_type,
        regular_true_type: dummy_type,
        true_type: dummy_type,
        boolean_type: dummy_type,
        es_symbol_type: dummy_type,
        void_type: dummy_type,
        never_type: dummy_type,
        silent_never_type: dummy_type,
        implicit_never_type: dummy_type,
        unreachable_never_type: dummy_type,
        non_primitive_type: dummy_type,
        string_or_number_type: dummy_type,
        string_number_symbol_type: dummy_type,
        number_or_big_int_type: dummy_type,
        template_constraint_type: dummy_type,
        numeric_string_type: dummy_type,
        unique_literal_type: dummy_type,
        unique_literal_mapper: dummy_mapper,
        reliability_flags: RelationComparisonResult::None,
        report_unreliable_mapper: dummy_mapper,
        report_unmeasurable_mapper: dummy_mapper,
        restrictive_mapper: dummy_mapper,
        permissive_mapper: dummy_mapper,
        empty_object_type: dummy_type,
        empty_jsx_object_type: dummy_type,
        empty_fresh_jsx_object_type: dummy_type,
        empty_type_literal_type: dummy_type,
        unknown_empty_object_type: dummy_type,
        unknown_union_type: dummy_type,
        empty_generic_type: dummy_type,
        any_function_type: dummy_type,
        no_constraint_type: dummy_type,
        circular_constraint_type: dummy_type,
        resolving_default_type: dummy_type,
        marker_super_type: dummy_type,
        marker_sub_type: dummy_type,
        marker_other_type: dummy_type,
        marker_super_type_for_check: dummy_type,
        marker_sub_type_for_check: dummy_type,
        no_type_predicate: P::new(&db.data, TypePredicate::default()),
        any_signature: dummy_signature,
        unknown_signature: dummy_signature,
        resolving_signature: dummy_signature,
        silent_never_signature: dummy_signature,
        cached_arguments_referenced: FxHashMap::default(),
        types_at_locations: None,
        enum_number_index_info: dummy_index_info,
        any_base_type_index_info: dummy_index_info,
        pattern_ambient_modules: Vec::new(),
        pattern_ambient_module_augmentations: None,
        pattern_ambient_module_augmentation_targets: None,
        module_import_attributes_types: FxHashMap::default(),
        global_object_type: dummy_type,
        global_function_type: dummy_type,
        global_callable_function_type: dummy_type,
        global_newable_function_type: dummy_type,
        global_array_type: dummy_type,
        global_readonly_array_type: dummy_type,
        global_string_type: dummy_type,
        global_number_type: dummy_type,
        global_boolean_type: dummy_type,
        global_reg_exp_type: dummy_type,
        global_this_type: dummy_type,
        any_array_type: dummy_type,
        auto_array_type: dummy_type,
        any_readonly_array_type: dummy_type,
        deferred_global_import_meta_expression_type: None,
        contextual_binding_patterns: Vec::new(),
        empty_string_type: dummy_type,
        zero_type: dummy_type,
        zero_big_int_type: dummy_type,
        typeof_type: dummy_type,
        type_resolutions: Vec::new(),
        base_types_depth: 0,
        base_types_resolved_log: Vec::new(),
        base_types_circular: Vec::new(),
        base_types_constraint_log: Vec::new(),
        resolution_start: 0,
        variance_stack: Vec::new(),
        call_resolution_stack: Vec::new(),
        apparent_argument_count: None,
        last_get_combined_node_flags_node: None,
        last_get_combined_node_flags_result: NodeFlags::None,
        last_get_combined_modifier_flags_node: None,
        last_get_combined_modifier_flags_result: ModifierFlags::None,
        inference_stacks: Vec::new(),
        free_flow_state: None,
        flow_loop_cache: FxHashMap::default(),
        flow_loop_stack: Vec::new(),
        shared_flows: Vec::new(),
        antecedent_types: Vec::new(),
        flow_analysis_disabled: false,
        flow_invocation_count: 0,
        flow_type_cache: None,
        flow_memo: Box::new(crate::flowmemo::FlowMemo::new()),
        last_flow_node: None,
        last_flow_node_reachable: false,
        flow_node_reachable: Reachability::default(),
        flow_node_post_super: FxHashMap::default(),
        renamed_binding_elements_in_types: Vec::new(),
        contextual_infos: Vec::new(),
        inference_context_infos: Vec::new(),
        awaited_type_stack: Vec::new(),
        reverse_mapped_source_stack: Vec::new(),
        reverse_mapped_target_stack: Vec::new(),
        resolving_object_type_stack: Vec::new(),
        reverse_expanding_flags: ExpandingFlags::None,
        free_relater: [None; Relation::COUNT],
        relations: Default::default(),
        enum_relation: FxHashMap::default(),
        get_global_es_symbol_type_cache: None,
        get_global_big_int_type_cache: None,
        get_global_import_meta_type_cache: None,
        get_global_import_attributes_type_cache: None,
        get_global_import_attributes_type_checked_cache: None,
        get_global_non_nullable_type_alias_or_nil_cache: None,
        get_global_extract_symbol_cache: None,
        get_global_disposable_type_cache: None,
        get_global_async_disposable_type_cache: None,
        get_global_awaited_symbol_cache: None,
        get_global_awaited_symbol_or_nil_cache: None,
        get_global_nan_symbol_or_nil_cache: None,
        get_global_record_symbol_cache: None,
        get_global_template_strings_array_type_cache: None,
        get_global_es_symbol_constructor_symbol_or_nil_cache: None,
        get_global_es_symbol_constructor_type_symbol_or_nil_cache: None,
        get_global_import_call_options_type_cache: None,
        get_global_import_call_options_type_checked_cache: None,
        get_global_promise_type_cache: None,
        get_global_promise_type_checked_cache: None,
        get_global_promise_like_type_cache: None,
        get_global_abstract_module_source_type_cache: None,
        get_global_promise_constructor_symbol_cache: None,
        get_global_promise_constructor_symbol_or_nil_cache: None,
        get_global_omit_symbol_cache: None,
        get_global_iterator_type_cache: None,
        get_global_iterable_type_cache: None,
        get_global_iterable_type_checked_cache: None,
        get_global_iterable_iterator_type_cache: None,
        get_global_iterable_iterator_type_checked_cache: None,
        get_global_iterator_object_type_cache: None,
        get_global_generator_type_cache: None,
        get_global_async_iterator_type_cache: None,
        get_global_async_iterable_type_cache: None,
        get_global_async_iterable_type_checked_cache: None,
        get_global_async_iterable_iterator_type_cache: None,
        get_global_async_iterable_iterator_type_checked_cache: None,
        get_global_async_iterator_object_type_cache: None,
        get_global_async_generator_type_cache: None,
        get_global_iterator_yield_result_type_cache: None,
        get_global_iterator_return_result_type_cache: None,
        get_global_typed_property_descriptor_type_cache: None,
        get_global_class_decorator_context_type_cache: None,
        get_global_class_method_decorator_context_type_cache: None,
        get_global_class_getter_decorator_context_type_cache: None,
        get_global_class_setter_decorator_context_type_cache: None,
        get_global_class_accessor_decorator_context_type_cache: None,
        get_global_class_accessor_decorator_target_type_cache: None,
        get_global_class_accessor_decorator_result_type_cache: None,
        get_global_class_field_decorator_context_type_cache: None,
        global_builtin_iterator_types_cache: None,
        global_builtin_async_iterator_types_cache: None,
        sync_iteration_types_resolver: dummy_iteration_resolver,
        async_iteration_types_resolver: dummy_iteration_resolver,
        jsx_namespace: String::new(),
        jsx_factory_entity: None,
        skip_direct_inference_nodes: Set::new(),
        ctx: None,
        active_mappers: Vec::new(),
        active_type_mappers_caches: Vec::new(),
        scratch_mappers: Vec::new(),
        scratch_contexts: Vec::new(),
        scratch_mapper_lists: Vec::new(),
        free_type_lists: Vec::new(),
        free_strings: Vec::new(),
        ambient_modules_once: false,
        ambient_modules: Vec::new(),
        within_unreachable_code: false,
        reported_unreachable_nodes: Set::new(),
        non_existent_properties: Set::new(),
        deferred_diagnostic_callbacks: Vec::new(),
        exports_by_target_index: FxHashMap::default(),
        module_export_index: ModuleExportIndex::default(),
        export_star_cache: FxHashMap::default(),
        export_star_cache_enabled: false,
        alias_cache_blockers: 1,
        unassigned_type: dummy_type,
        emit_resolver_links: EmitResolverLinks::default(),

        overlay: Box::default(),
        seed_mode: false,
        is_fork: false,
    });
    c.undefined_symbol = match &scope {
        crate::library::GlobalScope::Reuse(saved) => saved.undefined,
        crate::library::GlobalScope::Build(_) => c.new_symbol(SymbolFlags::Property, "undefined"),
    };
    c.arguments_symbol = c.new_symbol(SymbolFlags::Property, "arguments");
    c.require_symbol = c.new_symbol(SymbolFlags::Property, "require");
    c.unknown_symbol = c.new_symbol(SymbolFlags::Property, "unknown");
    if let crate::library::GlobalScope::Reuse(saved) = &scope {
        c.global_this_symbol = saved.global_this;
        // Count the two built-ins even when their file records already exist.
        c.symbol_count += 2;
    } else {
        c.global_this_symbol =
            c.new_symbol_ex(SymbolFlags::Module, "globalThis", CheckFlags::Readonly);
        c.global_this_symbol.set_exports(db.config, Some(c.globals));
        c.globals.set(db.config, c.global_this_symbol.name(), c.global_this_symbol);
    }
    c.name_resolver = c.create_name_resolver();
    c.name_resolver_for_suggestion = c.create_name_resolver_for_suggestion();
    c.any_type = c.new_intrinsic_type(TypeFlags::Any, "any");
    c.auto_type = c.new_intrinsic_type_ex(TypeFlags::Any, "any", ObjectFlags::NonInferrableType);
    c.wildcard_type = c.new_intrinsic_type(TypeFlags::Any, "any");
    c.blocked_string_type = c.new_intrinsic_type(TypeFlags::Any, "any");
    c.error_type = c.new_intrinsic_type(TypeFlags::Any, "error");
    c.unresolved_type = c.new_intrinsic_type(TypeFlags::Any, "unresolved");
    c.non_inferrable_any_type =
        c.new_intrinsic_type_ex(TypeFlags::Any, "any", ObjectFlags::ContainsWideningType);
    c.intrinsic_marker_type = c.new_intrinsic_type(TypeFlags::Any, "intrinsic");
    c.unknown_type = c.new_intrinsic_type(TypeFlags::Unknown, "unknown");
    c.undefined_type = c.new_intrinsic_type(TypeFlags::Undefined, "undefined");
    c.undefined_widening_type = c.create_widening_type(c.undefined_type);
    c.missing_type = c.new_intrinsic_type(TypeFlags::Undefined, "undefined");
    c.undefined_or_missing_type =
        if c.exact_optional_property_types { c.missing_type } else { c.undefined_type };
    c.optional_type = c.new_intrinsic_type(TypeFlags::Undefined, "undefined");
    c.null_type = c.new_intrinsic_type(TypeFlags::Null, "null");
    c.null_widening_type = c.create_widening_type(c.null_type);
    c.string_type = c.new_intrinsic_type(TypeFlags::String, "string");
    c.number_type = c.new_intrinsic_type(TypeFlags::Number, "number");
    c.bigint_type = c.new_intrinsic_type(TypeFlags::BigInt, "bigint");
    c.regular_false_type =
        c.new_literal_type(TypeFlags::BooleanLiteral, Some(LiteralValue::Boolean(false)));
    c.false_type = c.new_fresh_literal_type(c.regular_false_type);
    c.regular_true_type =
        c.new_literal_type(TypeFlags::BooleanLiteral, Some(LiteralValue::Boolean(true)));
    c.true_type = c.new_fresh_literal_type(c.regular_true_type);
    c.boolean_type = c.get_union_type(&[c.regular_false_type, c.regular_true_type]);
    c.es_symbol_type = c.new_intrinsic_type(TypeFlags::ESSymbol, "symbol");
    c.void_type = c.new_intrinsic_type(TypeFlags::Void, "void");
    c.never_type = c.new_intrinsic_type(TypeFlags::Never, "never");
    c.silent_never_type =
        c.new_intrinsic_type_ex(TypeFlags::Never, "never", ObjectFlags::NonInferrableType);
    c.implicit_never_type = c.new_intrinsic_type(TypeFlags::Never, "never");
    c.unreachable_never_type = c.new_intrinsic_type(TypeFlags::Never, "never");
    c.non_primitive_type = c.new_intrinsic_type(TypeFlags::NonPrimitive, "object");
    c.string_or_number_type = c.get_union_type(&[c.string_type, c.number_type]);
    c.string_number_symbol_type =
        c.get_union_type(&[c.string_type, c.number_type, c.es_symbol_type]);
    c.number_or_big_int_type = c.get_union_type(&[c.number_type, c.bigint_type]);
    c.numeric_string_type = c.get_template_literal_type(&["", ""], &[c.number_type]); // The `${number}` type
    c.template_constraint_type = c.get_union_type(&[
        c.string_type,
        c.number_type,
        c.boolean_type,
        c.bigint_type,
        c.null_type,
        c.undefined_type,
    ]);
    c.unique_literal_type = c.new_intrinsic_type(TypeFlags::Never, "never"); // Special `never` flagged by union reduction to behave as a literal
    c.unique_literal_mapper =
        new_function_type_mapper(db, Checker::get_unique_literal_type_for_type_parameter);
    c.report_unreliable_mapper = new_function_type_mapper(db, Checker::report_unreliable_worker);
    c.report_unmeasurable_mapper =
        new_function_type_mapper(db, Checker::report_unmeasurable_worker);
    c.restrictive_mapper = new_function_type_mapper(db, Checker::restrictive_mapper_worker);
    c.permissive_mapper = new_function_type_mapper(db, Checker::permissive_mapper_worker);
    c.empty_object_type = c.new_anonymous_type(None /*symbol*/, None, &[], &[], &[]);
    c.empty_jsx_object_type = c.new_anonymous_type(None /*symbol*/, None, &[], &[], &[]);
    c.empty_fresh_jsx_object_type = c.new_anonymous_type(None /*symbol*/, None, &[], &[], &[]);
    let type_literal_symbol =
        c.new_symbol(SymbolFlags::TypeLiteral, ast::INTERNAL_SYMBOL_NAME_TYPE);
    c.empty_type_literal_type =
        c.new_anonymous_type(Some(type_literal_symbol), None, &[], &[], &[]);
    c.unknown_empty_object_type = c.new_anonymous_type(None /*symbol*/, None, &[], &[], &[]);
    c.unknown_union_type = c.create_unknown_union_type();
    c.empty_generic_type = c.new_anonymous_type(None /*symbol*/, None, &[], &[], &[]);
    c.object_type_instantiations
        .insert(c.empty_generic_type, crate::packedmap::ObjectInstantiations::default());
    c.any_function_type = c.new_anonymous_type(None /*symbol*/, None, &[], &[], &[]);
    c.any_function_type
        .set_object_flags(c.any_function_type.object_flags_lazy() | ObjectFlags::NonInferrableType);
    c.no_constraint_type = c.new_anonymous_type(None /*symbol*/, None, &[], &[], &[]);
    c.circular_constraint_type = c.new_anonymous_type(None /*symbol*/, None, &[], &[], &[]);
    c.resolving_default_type = c.new_anonymous_type(None /*symbol*/, None, &[], &[], &[]);
    c.marker_super_type = c.new_type_parameter(None);
    c.marker_sub_type = c.new_type_parameter(None);
    c.marker_sub_type.as_type_parameter().constraint.set(Some(c.marker_super_type));
    c.marker_other_type = c.new_type_parameter(None);
    c.marker_super_type_for_check = c.new_type_parameter(None);
    c.marker_sub_type_for_check = c.new_type_parameter(None);
    c.marker_sub_type_for_check
        .as_type_parameter()
        .constraint
        .set(Some(c.marker_super_type_for_check));
    c.no_type_predicate = P::new(
        &db.data,
        TypePredicate {
            kind: TypePredicateKind::Identifier,
            parameter_index: Some(0),
            parameter_name: "<<unresolved>>",
            t: Some(c.any_type),
        },
    );
    c.any_signature =
        c.new_signature(SignatureFlags::None, None, &[], None, &[], Some(c.any_type), None, 0);
    c.unknown_signature =
        c.new_signature(SignatureFlags::None, None, &[], None, &[], Some(c.error_type), None, 0);
    c.resolving_signature =
        c.new_signature(SignatureFlags::None, None, &[], None, &[], Some(c.any_type), None, 0);
    c.silent_never_signature = c.new_signature(
        SignatureFlags::None,
        None,
        &[],
        None,
        &[],
        Some(c.silent_never_type),
        None,
        0,
    );
    c.enum_number_index_info = P::new(
        &db.data,
        IndexInfo {
            key_type: Some(c.number_type),
            value_type: Some(c.string_type),
            is_readonly: true,
            ..Default::default()
        },
    );
    c.any_base_type_index_info = P::new(
        &db.data,
        IndexInfo {
            key_type: Some(c.string_type),
            value_type: Some(c.any_type),
            is_readonly: false,
            ..Default::default()
        },
    );
    c.empty_string_type = c.get_string_literal_type("");
    c.zero_type = c.get_number_literal_type(Number(0.0));
    c.zero_big_int_type = c.get_big_int_literal_type(PseudoBigInt::default());
    let mut typeof_names: Vec<&'db str> = TYPEOF_NE_FACTS.keys().copied().collect();
    typeof_names.sort_unstable();
    let typeof_types: Vec<P<'cx, Type<'db, 'cx>>> =
        typeof_names.iter().map(|name| c.get_string_literal_type(name)).collect();
    c.typeof_type = c.get_union_type(&typeof_types);
    c.initialize_closures();
    c.initialize_iteration_resolvers();
    c.initialize_checker(scope);
    c.alias_cache_blockers -= 1;
    c.export_star_cache_enabled = true;
    c
}

// Methods for Go's function-valued Checker fields.

impl<'db: 'cx, 'cx> Checker<'db, 'cx> {
    /// The same immutable identity used for pool leases and synthetic types.
    pub fn owner_id(&self) -> u32 {
        self.synthetic_types.owner
    }

    /// Transfer this seed's exclusive scratch owner to the process-wide
    /// frozen graph. Consuming the checker prevents a failed publication
    /// from leaving a live checker with its owner removed.
    #[must_use]
    pub fn freeze_seed(self: Box<Self>) -> Box<Self> {
        self.assert_freezable();
        assert_eq!(self.regions.len(), 1, "the seed must have one allocation region");
        tsrs_core::sharedgraph::publish_seed();
        self
    }

    /// Shared graph (`tsrs_core::sharedgraph`): a checker whose history is the frozen seed `base`'s, then
    /// its own. Interning and identity maps are cloned (their keys and values point into the frozen graph), pure memos
    /// start empty, link stores read through to the base's and copy a record on first access, stacks start empty.
    pub fn fork(base: &mut Checker<'db, 'cx>) -> Box<Checker<'db, 'cx>> {
        base.assert_freezable();
        let (shared_results, shared_track) = crate::sharedresults::join(base.program.as_ref());
        let synthetic_types = base.synthetic_types.fork();
        let mut regions = tsrs_core::arena::allocation_regions();
        for region in &base.regions {
            if !regions.iter().any(|r| region.ptr_eq(r)) {
                regions.push(region.clone());
            }
        }
        let mut c = Box::new(Checker {
            batches: crate::types::payload::Batches::default(),
            db: base.db,
            pool: MapperPool::new(base.db),
            regions,
            synthetic_types,
            program: std::sync::Arc::clone(&base.program),
            compiler_options: base.compiler_options,
            file_index_map: base.file_index_map.clone(),
            type_count: base.type_count,
            symbol_count: base.symbol_count,
            signature_count: base.signature_count,
            total_instantiation_count: base.total_instantiation_count,
            instantiation_count: base.instantiation_count,
            census: crate::workcensus::census_path().map(|_| crate::workcensus::Census::new()),
            union_front_cache: crate::unioncache::UnionFrontCache::new(),
            infer_memo: crate::infermemo::InferMemo::new(),
            keyof_memo: crate::keyofmemo::KeyofMemo::default(),
            dead_return_budget: crate::deadreturn::dead_return_budget(),
            shared_results,
            shared_track,
            // A fork's history is the seed's, then its own (`fork`): it continues the seed's TS2590 bookkeeping and
            // shares its tuple element type parameters (frozen types).
            too_complex_reports: base.too_complex_reports,
            too_complex_nodes: base.too_complex_nodes.clone(),
            too_complex_reported: base.too_complex_reported.clone(),
            tuple_elements: base.tuple_elements.clone(),
            diagnostic_adds: base.diagnostic_adds,
            expression_checks: base.expression_checks,
            instantiation_stack: Vec::new(),
            conditional_constraint_depth: base.conditional_constraint_depth,
            inline_level: base.inline_level,
            serialization_level: base.serialization_level,
            current_node: None,
            checking_file: None,
            readable_leaf: None,
            statements_checked_in_pieces: None,
            // The seed's history: its checks deferred to files it did not check run in the fork that checks them.
            deferred_type_argument_checks: base.deferred_type_argument_checks.clone(),
            variance_type_parameter: None,
            language_version: base.language_version,
            module_kind: base.module_kind,
            module_resolution_kind: base.module_resolution_kind,
            is_inference_partially_blocked: base.is_inference_partially_blocked,
            legacy_decorators: base.legacy_decorators,
            emit_standard_class_fields: base.emit_standard_class_fields,
            strict_null_checks: base.strict_null_checks,
            wants_suggestions: base.wants_suggestions,
            reports_unreachable_code: base.reports_unreachable_code,
            reports_unused: base.reports_unused,
            strict_function_types: base.strict_function_types,
            strict_bind_call_apply: base.strict_bind_call_apply,
            strict_property_initialization: base.strict_property_initialization,
            strict_builtin_iterator_return: base.strict_builtin_iterator_return,
            no_implicit_any: base.no_implicit_any,
            no_implicit_this: base.no_implicit_this,
            use_unknown_in_catch_variables: base.use_unknown_in_catch_variables,
            exact_optional_property_types: base.exact_optional_property_types,
            can_collect_symbol_alias_accessibility_data: base
                .can_collect_symbol_alias_accessibility_data,
            was_canceled: base.was_canceled,
            array_variances: base.array_variances,
            globals: base.globals,
            string_literal_types: base.string_literal_types.fork(),
            number_literal_types: base.number_literal_types.clone(),
            nan_type: base.nan_type,
            bigint_literal_types: base.bigint_literal_types.clone(),
            enum_literal_types: base.enum_literal_types.clone(),
            enum_nan_literal_types: base.enum_nan_literal_types.clone(),
            indexed_access_pairs: base
                .indexed_access_pairs
                .each_mut()
                .map(crate::basedmap::Based::fork),
            indexed_access_types: base.indexed_access_types.fork(),
            node_file_cache: Vec::new(),
            symbol_sort_keys: Vec::new(),
            last_emit_module_format: None,
            indexed_access_union_memo: FxHashMap::default(),
            index_type_memo: FxHashMap::default(),
            generic_mapped_memo: FxHashMap::default(),
            resolving_generic_mapped_memo: Vec::new(),
            resolving_alias_memo: Vec::new(),
            verified_top_level_alias_types: base.verified_top_level_alias_types.clone(),
            members_resolving_gen: 0,
            union_ref_arg_indices: FxHashMap::default(),
            indexed_access_memo_resets: 0,
            template_literal_types: base.template_literal_types.clone(),
            template_literal_results: PackedMap::default(),
            string_mapping_types: base.string_mapping_types.clone(),
            unique_es_symbol_types: base.unique_es_symbol_types.clone(),
            this_expando_kinds: base.this_expando_kinds.clone(),
            this_expando_locations: base.this_expando_locations.clone(),
            subtype_reduction_cache: base.subtype_reduction_cache.clone(),
            cached_types: base.cached_types.clone(),
            cached_signatures: base.cached_signatures.clone(),
            undefined_properties: base.undefined_properties.clone(),
            narrowed_types: base.narrowed_types.clone(),
            assignment_reduced_types: base.assignment_reduced_types.clone(),
            discriminated_contextual_types: base.discriminated_contextual_types.clone(),
            instantiation_expression_types: base.instantiation_expression_types.clone(),
            substitution_types: base.substitution_types.clone(),
            reverse_mapped_cache: base.reverse_mapped_cache.clone(),
            reverse_homomorphic_mapped_cache: base.reverse_homomorphic_mapped_cache.clone(),
            iteration_types_cache: base.iteration_types_cache.clone(),
            marker_types: base.marker_types.clone(),
            resolving_explicit_type_of_symbol: base.resolving_explicit_type_of_symbol.clone(),
            constructor_or_function_checked: base.constructor_or_function_checked.clone(),
            undefined_symbol: base.undefined_symbol,
            arguments_symbol: base.arguments_symbol,
            require_symbol: base.require_symbol,
            unknown_symbol: base.unknown_symbol,
            unresolved_symbols: base.unresolved_symbols.clone(),
            error_types: base.error_types.clone(),
            module_symbols: base.module_symbols.clone(),
            resolved_module_source_files: base.resolved_module_source_files.clone(),
            global_this_symbol: base.global_this_symbol,
            symbol_table_alias_cache: base.symbol_table_alias_cache.clone(),
            class_expression_name_tables: base.class_expression_name_tables.clone(),
            name_resolver: base.name_resolver,
            name_resolver_for_suggestion: base.name_resolver_for_suggestion,
            tuple_types: base.tuple_types.fork(),
            union_types: base.union_types.fork(),
            union_of_union_types: base.union_of_union_types.fork(),
            intersection_types: base.intersection_types.fork(),
            properties_types: base.properties_types.clone(),
            diagnostics: base.diagnostics.clone(),
            suggestion_diagnostics: base.suggestion_diagnostics.clone(),
            published_library_symbols: base.published_library_symbols.clone(),
            merged_symbols: base.merged_symbols.fork(),
            merged_exports_checked: base.merged_exports_checked.clone(),
            node_links: base.node_links.fork(),
            signature_links: base.signature_links.fork(),
            symbol_node_links: base.symbol_node_links.fork(),
            type_node_links: base.type_node_links.fork(),
            enum_member_links: base.enum_member_links.fork(),
            assertion_links: base.assertion_links.fork(),
            array_literal_links: base.array_literal_links.fork(),
            switch_statement_links: base.switch_statement_links.fork(),
            jsx_element_links: base.jsx_element_links.fork(),
            computed_name_links: base.computed_name_links.fork(),
            symbol_reference_links: base.symbol_reference_links.fork(),
            value_symbol_links: base.value_symbol_links.fork(),
            deferred_symbol_links: base.deferred_symbol_links.fork(),
            alias_symbol_links: base.alias_symbol_links.fork(),
            module_symbol_links: base.module_symbol_links.fork(),
            late_bound_links: base.late_bound_links.fork(),
            export_type_links: base.export_type_links.fork(),
            members_and_exports_links: base.members_and_exports_links.fork(),
            type_alias_links: base.type_alias_links.fork(),
            declared_type_links: base.declared_type_links.fork(),
            spread_links: base.spread_links.fork(),
            variance_links: base.variance_links.fork(),
            reverse_mapped_symbol_links: base.reverse_mapped_symbol_links.fork(),
            marked_assignment_symbol_links: base.marked_assignment_symbol_links.fork(),
            symbol_container_links: base.symbol_container_links.fork(),
            source_file_links: base.source_file_links.fork(),
            pattern_for_type: base.pattern_for_type.clone(),
            member_layout_count: base.member_layout_count,
            member_layout_cache: base.member_layout_cache.fork(),
            layout_members: ast::LayoutMembers::default(),
            inherited_members: Vec::new(),
            // A fork starts without exemplars: the seed's layouts are reached through `member_layout_cache`.
            layout_base_exemplars: FxHashMap::default(),
            layout_base_exemplar_layouts: FxHashMap::default(),
            mapped_types_without_index_infos: rustc_hash::FxHashSet::default(),
            layout_listing_parts: Vec::new(),
            layout_listing_tainted: false,
            layout_member_symbols_created: base.layout_member_symbols_created,
            object_types_without_abstract_construct_signatures: base
                .object_types_without_abstract_construct_signatures
                .clone(),
            structured_type_base_constraints: base.structured_type_base_constraints.clone(),
            object_type_instantiations: base.object_type_instantiations.fork(),
            lazy_mapped_tables: base.lazy_mapped_tables.fork(),
            lazy_members: base.lazy_members,
            deep_nested_shadow: base.deep_nested_shadow,
            #[cfg(feature = "site-counts")]
            inst_symbol_sites: base.inst_symbol_sites.clone(),
            lazy_cond_mapper: base.lazy_cond_mapper,
            lazy_member_stats: base.lazy_member_stats,
            augment_filter: base.augment_filter,
            unmatched_found_pool: Vec::new(),
            long_property_lists: FxHashMap::default(),
            name_counts_pool: Vec::new(),
            contextual_relevant: FxHashMap::default(),
            discriminant_property_types: FxHashMap::default(),
            constituent_flags: FxHashMap::default(),
            intersection_recursion_ids: FxHashMap::default(),
            members_reset_epoch: 0,
            members_resolving: 0,
            member_tables_resolving: 0,
            early_marked: 0,
            resolution_cycles: 0,
            context_free_types: base.context_free_types.clone(),
            any_type: base.any_type,
            auto_type: base.auto_type,
            wildcard_type: base.wildcard_type,
            blocked_string_type: base.blocked_string_type,
            error_type: base.error_type,
            unresolved_type: base.unresolved_type,
            non_inferrable_any_type: base.non_inferrable_any_type,
            intrinsic_marker_type: base.intrinsic_marker_type,
            unknown_type: base.unknown_type,
            undefined_type: base.undefined_type,
            undefined_widening_type: base.undefined_widening_type,
            missing_type: base.missing_type,
            undefined_or_missing_type: base.undefined_or_missing_type,
            optional_type: base.optional_type,
            null_type: base.null_type,
            null_widening_type: base.null_widening_type,
            string_type: base.string_type,
            number_type: base.number_type,
            bigint_type: base.bigint_type,
            regular_false_type: base.regular_false_type,
            false_type: base.false_type,
            regular_true_type: base.regular_true_type,
            true_type: base.true_type,
            boolean_type: base.boolean_type,
            es_symbol_type: base.es_symbol_type,
            void_type: base.void_type,
            never_type: base.never_type,
            silent_never_type: base.silent_never_type,
            implicit_never_type: base.implicit_never_type,
            unreachable_never_type: base.unreachable_never_type,
            non_primitive_type: base.non_primitive_type,
            string_or_number_type: base.string_or_number_type,
            string_number_symbol_type: base.string_number_symbol_type,
            number_or_big_int_type: base.number_or_big_int_type,
            template_constraint_type: base.template_constraint_type,
            numeric_string_type: base.numeric_string_type,
            unique_literal_type: base.unique_literal_type,
            unique_literal_mapper: base.unique_literal_mapper,
            reliability_flags: base.reliability_flags,
            report_unreliable_mapper: base.report_unreliable_mapper,
            report_unmeasurable_mapper: base.report_unmeasurable_mapper,
            restrictive_mapper: base.restrictive_mapper,
            permissive_mapper: base.permissive_mapper,
            empty_object_type: base.empty_object_type,
            empty_jsx_object_type: base.empty_jsx_object_type,
            empty_fresh_jsx_object_type: base.empty_fresh_jsx_object_type,
            empty_type_literal_type: base.empty_type_literal_type,
            unknown_empty_object_type: base.unknown_empty_object_type,
            unknown_union_type: base.unknown_union_type,
            empty_generic_type: base.empty_generic_type,
            any_function_type: base.any_function_type,
            no_constraint_type: base.no_constraint_type,
            circular_constraint_type: base.circular_constraint_type,
            resolving_default_type: base.resolving_default_type,
            marker_super_type: base.marker_super_type,
            marker_sub_type: base.marker_sub_type,
            marker_other_type: base.marker_other_type,
            marker_super_type_for_check: base.marker_super_type_for_check,
            marker_sub_type_for_check: base.marker_sub_type_for_check,
            no_type_predicate: base.no_type_predicate,
            any_signature: base.any_signature,
            unknown_signature: base.unknown_signature,
            resolving_signature: base.resolving_signature,
            silent_never_signature: base.silent_never_signature,
            cached_arguments_referenced: base.cached_arguments_referenced.clone(),
            types_at_locations: None,
            enum_number_index_info: base.enum_number_index_info,
            any_base_type_index_info: base.any_base_type_index_info,
            pattern_ambient_modules: base.pattern_ambient_modules.clone(),
            pattern_ambient_module_augmentations: base.pattern_ambient_module_augmentations,
            pattern_ambient_module_augmentation_targets: base
                .pattern_ambient_module_augmentation_targets,
            module_import_attributes_types: base.module_import_attributes_types.clone(),
            global_object_type: base.global_object_type,
            global_function_type: base.global_function_type,
            global_callable_function_type: base.global_callable_function_type,
            global_newable_function_type: base.global_newable_function_type,
            global_array_type: base.global_array_type,
            global_readonly_array_type: base.global_readonly_array_type,
            global_string_type: base.global_string_type,
            global_number_type: base.global_number_type,
            global_boolean_type: base.global_boolean_type,
            global_reg_exp_type: base.global_reg_exp_type,
            global_this_type: base.global_this_type,
            any_array_type: base.any_array_type,
            auto_array_type: base.auto_array_type,
            any_readonly_array_type: base.any_readonly_array_type,
            deferred_global_import_meta_expression_type: base
                .deferred_global_import_meta_expression_type,
            contextual_binding_patterns: Vec::new(),
            empty_string_type: base.empty_string_type,
            zero_type: base.zero_type,
            zero_big_int_type: base.zero_big_int_type,
            typeof_type: base.typeof_type,
            // Not always empty between files (webpack: 102 left on the stack); a fork continues the seed's history.
            type_resolutions: base.type_resolutions.clone(),
            base_types_depth: base.base_types_depth,
            base_types_resolved_log: Vec::new(),
            base_types_circular: Vec::new(),
            base_types_constraint_log: Vec::new(),
            resolution_start: base.resolution_start,
            variance_stack: Vec::new(),
            call_resolution_stack: Vec::new(),
            apparent_argument_count: base.apparent_argument_count,
            last_get_combined_node_flags_node: None,
            last_get_combined_node_flags_result: NodeFlags::None,
            last_get_combined_modifier_flags_node: None,
            last_get_combined_modifier_flags_result: ModifierFlags::None,
            inference_stacks: Vec::new(),
            free_flow_state: None,
            flow_loop_cache: FxHashMap::default(),
            flow_loop_stack: Vec::new(),
            shared_flows: Vec::new(),
            antecedent_types: Vec::new(),
            flow_analysis_disabled: base.flow_analysis_disabled,
            flow_invocation_count: base.flow_invocation_count,
            flow_type_cache: None,
            flow_memo: Box::new(crate::flowmemo::FlowMemo::new()),
            last_flow_node: None,
            last_flow_node_reachable: false,
            flow_node_reachable: Reachability::default(),
            flow_node_post_super: FxHashMap::default(),
            renamed_binding_elements_in_types: Vec::new(),
            contextual_infos: Vec::new(),
            inference_context_infos: Vec::new(),
            awaited_type_stack: Vec::new(),
            reverse_mapped_source_stack: Vec::new(),
            reverse_mapped_target_stack: Vec::new(),
            resolving_object_type_stack: Vec::new(),
            reverse_expanding_flags: base.reverse_expanding_flags,
            free_relater: [None; Relation::COUNT],
            relations: Default::default(),
            enum_relation: base.enum_relation.clone(),
            get_global_es_symbol_type_cache: base.get_global_es_symbol_type_cache,
            get_global_big_int_type_cache: base.get_global_big_int_type_cache,
            get_global_import_meta_type_cache: base.get_global_import_meta_type_cache,
            get_global_import_attributes_type_cache: base.get_global_import_attributes_type_cache,
            get_global_import_attributes_type_checked_cache: base
                .get_global_import_attributes_type_checked_cache,
            get_global_non_nullable_type_alias_or_nil_cache: base
                .get_global_non_nullable_type_alias_or_nil_cache,
            get_global_extract_symbol_cache: base.get_global_extract_symbol_cache,
            get_global_disposable_type_cache: base.get_global_disposable_type_cache,
            get_global_async_disposable_type_cache: base.get_global_async_disposable_type_cache,
            get_global_awaited_symbol_cache: base.get_global_awaited_symbol_cache,
            get_global_awaited_symbol_or_nil_cache: base.get_global_awaited_symbol_or_nil_cache,
            get_global_nan_symbol_or_nil_cache: base.get_global_nan_symbol_or_nil_cache,
            get_global_record_symbol_cache: base.get_global_record_symbol_cache,
            get_global_template_strings_array_type_cache: base
                .get_global_template_strings_array_type_cache,
            get_global_es_symbol_constructor_symbol_or_nil_cache: base
                .get_global_es_symbol_constructor_symbol_or_nil_cache,
            get_global_es_symbol_constructor_type_symbol_or_nil_cache: base
                .get_global_es_symbol_constructor_type_symbol_or_nil_cache,
            get_global_import_call_options_type_cache: base
                .get_global_import_call_options_type_cache,
            get_global_import_call_options_type_checked_cache: base
                .get_global_import_call_options_type_checked_cache,
            get_global_promise_type_cache: base.get_global_promise_type_cache,
            get_global_promise_type_checked_cache: base.get_global_promise_type_checked_cache,
            get_global_promise_like_type_cache: base.get_global_promise_like_type_cache,
            get_global_abstract_module_source_type_cache: base
                .get_global_abstract_module_source_type_cache,
            get_global_promise_constructor_symbol_cache: base
                .get_global_promise_constructor_symbol_cache,
            get_global_promise_constructor_symbol_or_nil_cache: base
                .get_global_promise_constructor_symbol_or_nil_cache,
            get_global_omit_symbol_cache: base.get_global_omit_symbol_cache,
            get_global_iterator_type_cache: base.get_global_iterator_type_cache,
            get_global_iterable_type_cache: base.get_global_iterable_type_cache,
            get_global_iterable_type_checked_cache: base.get_global_iterable_type_checked_cache,
            get_global_iterable_iterator_type_cache: base.get_global_iterable_iterator_type_cache,
            get_global_iterable_iterator_type_checked_cache: base
                .get_global_iterable_iterator_type_checked_cache,
            get_global_iterator_object_type_cache: base.get_global_iterator_object_type_cache,
            get_global_generator_type_cache: base.get_global_generator_type_cache,
            get_global_async_iterator_type_cache: base.get_global_async_iterator_type_cache,
            get_global_async_iterable_type_cache: base.get_global_async_iterable_type_cache,
            get_global_async_iterable_type_checked_cache: base
                .get_global_async_iterable_type_checked_cache,
            get_global_async_iterable_iterator_type_cache: base
                .get_global_async_iterable_iterator_type_cache,
            get_global_async_iterable_iterator_type_checked_cache: base
                .get_global_async_iterable_iterator_type_checked_cache,
            get_global_async_iterator_object_type_cache: base
                .get_global_async_iterator_object_type_cache,
            get_global_async_generator_type_cache: base.get_global_async_generator_type_cache,
            get_global_iterator_yield_result_type_cache: base
                .get_global_iterator_yield_result_type_cache,
            get_global_iterator_return_result_type_cache: base
                .get_global_iterator_return_result_type_cache,
            get_global_typed_property_descriptor_type_cache: base
                .get_global_typed_property_descriptor_type_cache,
            get_global_class_decorator_context_type_cache: base
                .get_global_class_decorator_context_type_cache,
            get_global_class_method_decorator_context_type_cache: base
                .get_global_class_method_decorator_context_type_cache,
            get_global_class_getter_decorator_context_type_cache: base
                .get_global_class_getter_decorator_context_type_cache,
            get_global_class_setter_decorator_context_type_cache: base
                .get_global_class_setter_decorator_context_type_cache,
            get_global_class_accessor_decorator_context_type_cache: base
                .get_global_class_accessor_decorator_context_type_cache,
            get_global_class_accessor_decorator_target_type_cache: base
                .get_global_class_accessor_decorator_target_type_cache,
            get_global_class_accessor_decorator_result_type_cache: base
                .get_global_class_accessor_decorator_result_type_cache,
            get_global_class_field_decorator_context_type_cache: base
                .get_global_class_field_decorator_context_type_cache,
            global_builtin_iterator_types_cache: base.global_builtin_iterator_types_cache,
            global_builtin_async_iterator_types_cache: base
                .global_builtin_async_iterator_types_cache,
            sync_iteration_types_resolver: base.sync_iteration_types_resolver,
            async_iteration_types_resolver: base.async_iteration_types_resolver,
            jsx_namespace: base.jsx_namespace.clone(),
            jsx_factory_entity: base.jsx_factory_entity,
            skip_direct_inference_nodes: base.skip_direct_inference_nodes.clone(),
            ctx: None,
            active_mappers: Vec::new(),
            active_type_mappers_caches: Vec::new(),
            scratch_mappers: Vec::new(),
            scratch_contexts: Vec::new(),
            scratch_mapper_lists: Vec::new(),
            free_type_lists: Vec::new(),
            free_strings: Vec::new(),
            ambient_modules_once: base.ambient_modules_once,
            ambient_modules: base.ambient_modules.clone(),
            within_unreachable_code: base.within_unreachable_code,
            reported_unreachable_nodes: base.reported_unreachable_nodes.clone(),
            non_existent_properties: base.non_existent_properties.clone(),
            deferred_diagnostic_callbacks: Vec::new(),
            exports_by_target_index: FxHashMap::default(),
            module_export_index: ModuleExportIndex::default(),
            export_star_cache: FxHashMap::default(),
            export_star_cache_enabled: base.export_star_cache_enabled,
            alias_cache_blockers: base.alias_cache_blockers,
            unassigned_type: base.unassigned_type,
            emit_resolver_links: EmitResolverLinks::default(),

            overlay: Box::default(),
            seed_mode: false,
            is_fork: true,
        });
        c.name_resolver = c.create_name_resolver();
        c.name_resolver_for_suggestion = c.create_name_resolver_for_suggestion();
        c
    }

    /// Shared graph: the checker is between files, so its graph can be frozen.
    pub fn assert_freezable(&self) {
        assert!(
            self.instantiation_stack.is_empty()
                && self.variance_stack.is_empty()
                && self.call_resolution_stack.is_empty()
                && self.flow_loop_stack.is_empty()
                && self.current_node.is_none()
                && self.deferred_diagnostic_callbacks.is_empty(),
            "shared graph: the seed checker is not at a file boundary: resolutions {} instantiations {} variances {} calls {} flow loops {} node {} deferred {}",
            self.type_resolutions.len(),
            self.instantiation_stack.len(),
            self.variance_stack.len(),
            self.call_resolution_stack.len(),
            self.flow_loop_stack.len(),
            self.current_node.is_some(),
            self.deferred_diagnostic_callbacks.len()
        );
    }

    pub(crate) fn compare_symbols(
        &mut self,
        s1: Option<P<'db, Symbol<'db>>>,
        s2: Option<P<'db, Symbol<'db>>>,
    ) -> std::cmp::Ordering {
        self.compare_symbols_worker(s1, s2)
    }

    pub(crate) fn compare_symbol_chains(
        &mut self,
        a: &[P<'db, Symbol<'db>>],
        b: &[P<'db, Symbol<'db>>],
    ) -> std::cmp::Ordering {
        self.compare_symbol_chains_worker(a, b)
    }

    pub(crate) fn resolve_name(
        &mut self,
        location: Option<P<'db, Node<'db>>>,
        name: &str,
        meaning: SymbolFlags,
        name_not_found_message: Option<&'static Message>,
        is_use: bool,
        exclude_globals: bool,
    ) -> Option<P<'db, Symbol<'db>>> {
        let r = self.name_resolver;
        r.resolve(
            self.db.config,
            self,
            location,
            name,
            meaning,
            name_not_found_message.map(tsrs_binder::NameNotFoundMessage::Message),
            is_use,
            exclude_globals,
        )
    }

    pub(crate) fn resolve_name_lazy(
        &mut self,
        location: Option<P<'db, Node<'db>>>,
        name: &str,
        meaning: SymbolFlags,
        name_not_found_message: Option<tsrs_binder::NameNotFoundMessage<'db>>,
        is_use: bool,
        exclude_globals: bool,
    ) -> Option<P<'db, Symbol<'db>>> {
        let r = self.name_resolver;
        r.resolve(
            self.db.config,
            self,
            location,
            name,
            meaning,
            name_not_found_message,
            is_use,
            exclude_globals,
        )
    }

    pub(crate) fn resolve_name_for_symbol_suggestion(
        &mut self,
        location: Option<P<'db, Node<'db>>>,
        name: &str,
        meaning: SymbolFlags,
        name_not_found_message: Option<&'static Message>,
        is_use: bool,
        exclude_globals: bool,
    ) -> Option<P<'db, Symbol<'db>>> {
        let r = self.name_resolver_for_suggestion;
        r.resolve(
            self.db.config,
            self,
            location,
            name,
            meaning,
            name_not_found_message.map(tsrs_binder::NameNotFoundMessage::Message),
            is_use,
            exclude_globals,
        )
    }

    /// Go `c.evaluate = evaluator.NewEvaluator(c.evaluateEntity, ast.OEKParentheses)`.
    pub(crate) fn evaluate(
        &mut self,
        expr: P<'db, Node<'db>>,
        location: P<'db, Node<'db>>,
    ) -> evaluator::Result<'db> {
        evaluator::evaluate(
            self.db.config,
            self,
            |c, expr, location| c.evaluate_entity(expr, Some(location)),
            ast::OuterExpressionKinds::Parentheses,
            expr,
            location,
        )
    }

    pub(crate) fn is_primitive_or_object_or_empty_type(
        &mut self,
        t: P<'cx, Type<'db, 'cx>>,
    ) -> bool {
        t.flags().intersects(TypeFlags::Primitive | TypeFlags::NonPrimitive)
            || self.is_empty_anonymous_object_type(t)
    }

    pub(crate) fn contains_missing_type(&self, t: P<'cx, Type<'db, 'cx>>) -> bool {
        t == self.missing_type
            || t.flags().intersects(TypeFlags::Union) && t.types()[0] == self.missing_type
    }

    /// The worker's two cached answers inline (most calls); the worker repeats them.
    #[inline]
    pub(crate) fn could_contain_type_variables(&mut self, t: P<'cx, Type<'db, 'cx>>) -> bool {
        if !t.flags().intersects(TypeFlags::StructuredOrInstantiable) {
            return false;
        }
        let object_flags = t.object_flags_lazy();
        if object_flags.intersects(ObjectFlags::CouldContainTypeVariablesComputed) {
            return object_flags.intersects(ObjectFlags::CouldContainTypeVariables);
        }
        self.could_contain_type_variables_worker(t)
    }

    pub(crate) fn is_string_index_signature_only_type(
        &mut self,
        t: P<'cx, Type<'db, 'cx>>,
    ) -> bool {
        self.is_string_index_signature_only_type_worker(t)
    }

    pub(crate) fn mark_node_assignments(&mut self, node: P<'db, Node<'db>>) -> bool {
        self.mark_node_assignments_worker(node)
    }

    #[inline]
    pub(crate) fn compare_types_assignable_comparer() -> TypeComparison<'db, 'cx> {
        TypeComparison::Assignable
    }

    /// The closure built by Go `getGlobalTypesResolver(names, arity, reportErrors)`.
    fn get_global_types(
        &mut self,
        names: &[&str],
        arity: usize,
        report_errors: bool,
    ) -> &'cx [P<'cx, Type<'db, 'cx>>] {
        let types: Vec<P<'cx, Type<'db, 'cx>>> =
            names.iter().map(|name| self.get_global_type(name, arity, report_errors)).collect();
        alloc_slice(&self.db.data, &types)
    }

    // Lazily resolved globals (Go: `c.getGlobalXxx = c.getGlobalTypeResolver(...)` etc. in NewChecker).

    pub(crate) fn get_global_es_symbol_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_es_symbol_type_cache {
            return t;
        }
        let t = self.get_global_type("Symbol", 0 /*arity*/, false /*reportErrors*/);
        self.get_global_es_symbol_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_big_int_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_big_int_type_cache {
            return t;
        }
        let t = self.get_global_type("BigInt", 0 /*arity*/, false /*reportErrors*/);
        self.get_global_big_int_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_import_meta_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_import_meta_type_cache {
            return t;
        }
        let t = self.get_global_type("ImportMeta", 0 /*arity*/, true /*reportErrors*/);
        self.get_global_import_meta_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_import_attributes_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_import_attributes_type_cache {
            return t;
        }
        let t =
            self.get_global_type("ImportAttributes", 0 /*arity*/, false /*reportErrors*/);
        self.get_global_import_attributes_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_import_attributes_type_checked(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_import_attributes_type_checked_cache {
            return t;
        }
        let t =
            self.get_global_type("ImportAttributes", 0 /*arity*/, true /*reportErrors*/);
        self.get_global_import_attributes_type_checked_cache = Some(t);
        t
    }

    pub(crate) fn get_global_non_nullable_type_alias_or_nil(
        &mut self,
    ) -> Option<P<'db, Symbol<'db>>> {
        if let Some(s) = self.get_global_non_nullable_type_alias_or_nil_cache {
            return s;
        }
        let s = self.get_global_type_alias_symbol(
            "NonNullable",
            1,     /*arity*/
            false, /*reportErrors*/
        );
        self.get_global_non_nullable_type_alias_or_nil_cache = Some(s);
        s
    }

    pub(crate) fn get_global_extract_symbol(&mut self) -> Option<P<'db, Symbol<'db>>> {
        if let Some(s) = self.get_global_extract_symbol_cache {
            return s;
        }
        let s = self
            .get_global_type_alias_symbol("Extract", 2 /*arity*/, true /*reportErrors*/);
        self.get_global_extract_symbol_cache = Some(s);
        s
    }

    pub(crate) fn get_global_disposable_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_disposable_type_cache {
            return t;
        }
        let t = self.get_global_type("Disposable", 0 /*arity*/, true /*reportErrors*/);
        self.get_global_disposable_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_async_disposable_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_async_disposable_type_cache {
            return t;
        }
        let t =
            self.get_global_type("AsyncDisposable", 0 /*arity*/, true /*reportErrors*/);
        self.get_global_async_disposable_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_awaited_symbol(&mut self) -> Option<P<'db, Symbol<'db>>> {
        if let Some(s) = self.get_global_awaited_symbol_cache {
            return s;
        }
        let s = self
            .get_global_type_alias_symbol("Awaited", 1 /*arity*/, true /*reportErrors*/);
        self.get_global_awaited_symbol_cache = Some(s);
        s
    }

    pub(crate) fn get_global_awaited_symbol_or_nil(&mut self) -> Option<P<'db, Symbol<'db>>> {
        if let Some(s) = self.get_global_awaited_symbol_or_nil_cache {
            return s;
        }
        let s = self
            .get_global_type_alias_symbol("Awaited", 1 /*arity*/, false /*reportErrors*/);
        self.get_global_awaited_symbol_or_nil_cache = Some(s);
        s
    }

    pub(crate) fn get_global_nan_symbol_or_nil(&mut self) -> Option<P<'db, Symbol<'db>>> {
        if let Some(s) = self.get_global_nan_symbol_or_nil_cache {
            return s;
        }
        let s = self.get_global_symbol(
            "NaN",
            SymbolFlags::Value,
            if false { Some(&diagnostics::CANNOT_FIND_GLOBAL_VALUE_0) } else { None },
        );
        self.get_global_nan_symbol_or_nil_cache = Some(s);
        s
    }

    pub(crate) fn get_global_record_symbol(&mut self) -> Option<P<'db, Symbol<'db>>> {
        if let Some(s) = self.get_global_record_symbol_cache {
            return s;
        }
        let s = self
            .get_global_type_alias_symbol("Record", 2 /*arity*/, true /*reportErrors*/);
        self.get_global_record_symbol_cache = Some(s);
        s
    }

    pub(crate) fn get_global_template_strings_array_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_template_strings_array_type_cache {
            return t;
        }
        let t = self.get_global_type(
            "TemplateStringsArray",
            0,    /*arity*/
            true, /*reportErrors*/
        );
        self.get_global_template_strings_array_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_es_symbol_constructor_symbol_or_nil(
        &mut self,
    ) -> Option<P<'db, Symbol<'db>>> {
        if let Some(s) = self.get_global_es_symbol_constructor_symbol_or_nil_cache {
            return s;
        }
        let s = self.get_global_symbol(
            "Symbol",
            SymbolFlags::Value,
            if false { Some(&diagnostics::CANNOT_FIND_GLOBAL_VALUE_0) } else { None },
        );
        self.get_global_es_symbol_constructor_symbol_or_nil_cache = Some(s);
        s
    }

    pub(crate) fn get_global_es_symbol_constructor_type_symbol_or_nil(
        &mut self,
    ) -> Option<P<'db, Symbol<'db>>> {
        if let Some(s) = self.get_global_es_symbol_constructor_type_symbol_or_nil_cache {
            return s;
        }
        let s = self.get_global_symbol(
            "SymbolConstructor",
            SymbolFlags::Type,
            if false { Some(&diagnostics::CANNOT_FIND_GLOBAL_TYPE_0) } else { None },
        );
        self.get_global_es_symbol_constructor_type_symbol_or_nil_cache = Some(s);
        s
    }

    pub(crate) fn get_global_import_call_options_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_import_call_options_type_cache {
            return t;
        }
        let t = self.get_global_type(
            "ImportCallOptions",
            0,     /*arity*/
            false, /*reportErrors*/
        );
        self.get_global_import_call_options_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_import_call_options_type_checked(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_import_call_options_type_checked_cache {
            return t;
        }
        let t =
            self.get_global_type("ImportCallOptions", 0 /*arity*/, true /*reportErrors*/);
        self.get_global_import_call_options_type_checked_cache = Some(t);
        t
    }

    pub(crate) fn get_global_promise_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_promise_type_cache {
            return t;
        }
        let t = self.get_global_type("Promise", 1 /*arity*/, false /*reportErrors*/);
        self.get_global_promise_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_promise_type_checked(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_promise_type_checked_cache {
            return t;
        }
        let t = self.get_global_type("Promise", 1 /*arity*/, true /*reportErrors*/);
        self.get_global_promise_type_checked_cache = Some(t);
        t
    }

    pub(crate) fn get_global_promise_like_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_promise_like_type_cache {
            return t;
        }
        let t = self.get_global_type("PromiseLike", 1 /*arity*/, true /*reportErrors*/);
        self.get_global_promise_like_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_abstract_module_source_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_abstract_module_source_type_cache {
            return t;
        }
        let t = self.get_global_type(
            "AbstractModuleSource",
            0,    /*arity*/
            true, /*reportErrors*/
        );
        self.get_global_abstract_module_source_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_promise_constructor_symbol(&mut self) -> Option<P<'db, Symbol<'db>>> {
        if let Some(s) = self.get_global_promise_constructor_symbol_cache {
            return s;
        }
        let s = self.get_global_symbol(
            "Promise",
            SymbolFlags::Value,
            if true { Some(&diagnostics::CANNOT_FIND_GLOBAL_VALUE_0) } else { None },
        );
        self.get_global_promise_constructor_symbol_cache = Some(s);
        s
    }

    pub(crate) fn get_global_promise_constructor_symbol_or_nil(
        &mut self,
    ) -> Option<P<'db, Symbol<'db>>> {
        if let Some(s) = self.get_global_promise_constructor_symbol_or_nil_cache {
            return s;
        }
        let s = self.get_global_symbol(
            "Promise",
            SymbolFlags::Value,
            if false { Some(&diagnostics::CANNOT_FIND_GLOBAL_VALUE_0) } else { None },
        );
        self.get_global_promise_constructor_symbol_or_nil_cache = Some(s);
        s
    }

    pub(crate) fn get_global_omit_symbol(&mut self) -> Option<P<'db, Symbol<'db>>> {
        if let Some(s) = self.get_global_omit_symbol_cache {
            return s;
        }
        let s =
            self.get_global_type_alias_symbol("Omit", 2 /*arity*/, true /*reportErrors*/);
        self.get_global_omit_symbol_cache = Some(s);
        s
    }

    fn get_global_iterator_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_iterator_type_cache {
            return t;
        }
        let t = self.get_global_type("Iterator", 3 /*arity*/, false /*reportErrors*/);
        self.get_global_iterator_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_iterable_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_iterable_type_cache {
            return t;
        }
        let t = self.get_global_type("Iterable", 3 /*arity*/, false /*reportErrors*/);
        self.get_global_iterable_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_iterable_type_checked(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_iterable_type_checked_cache {
            return t;
        }
        let t = self.get_global_type("Iterable", 3 /*arity*/, true /*reportErrors*/);
        self.get_global_iterable_type_checked_cache = Some(t);
        t
    }

    pub(crate) fn get_global_iterable_iterator_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_iterable_iterator_type_cache {
            return t;
        }
        let t =
            self.get_global_type("IterableIterator", 3 /*arity*/, false /*reportErrors*/);
        self.get_global_iterable_iterator_type_cache = Some(t);
        t
    }

    fn get_global_iterable_iterator_type_checked(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_iterable_iterator_type_checked_cache {
            return t;
        }
        let t =
            self.get_global_type("IterableIterator", 3 /*arity*/, true /*reportErrors*/);
        self.get_global_iterable_iterator_type_checked_cache = Some(t);
        t
    }

    fn get_global_iterator_object_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_iterator_object_type_cache {
            return t;
        }
        let t =
            self.get_global_type("IteratorObject", 3 /*arity*/, false /*reportErrors*/);
        self.get_global_iterator_object_type_cache = Some(t);
        t
    }

    fn get_global_generator_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_generator_type_cache {
            return t;
        }
        let t = self.get_global_type("Generator", 3 /*arity*/, false /*reportErrors*/);
        self.get_global_generator_type_cache = Some(t);
        t
    }

    fn get_global_async_iterator_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_async_iterator_type_cache {
            return t;
        }
        let t =
            self.get_global_type("AsyncIterator", 3 /*arity*/, false /*reportErrors*/);
        self.get_global_async_iterator_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_async_iterable_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_async_iterable_type_cache {
            return t;
        }
        let t =
            self.get_global_type("AsyncIterable", 3 /*arity*/, false /*reportErrors*/);
        self.get_global_async_iterable_type_cache = Some(t);
        t
    }

    fn get_global_async_iterable_type_checked(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_async_iterable_type_checked_cache {
            return t;
        }
        let t = self.get_global_type("AsyncIterable", 3 /*arity*/, true /*reportErrors*/);
        self.get_global_async_iterable_type_checked_cache = Some(t);
        t
    }

    pub(crate) fn get_global_async_iterable_iterator_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_async_iterable_iterator_type_cache {
            return t;
        }
        let t = self.get_global_type(
            "AsyncIterableIterator",
            3,     /*arity*/
            false, /*reportErrors*/
        );
        self.get_global_async_iterable_iterator_type_cache = Some(t);
        t
    }

    fn get_global_async_iterable_iterator_type_checked(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_async_iterable_iterator_type_checked_cache {
            return t;
        }
        let t = self.get_global_type(
            "AsyncIterableIterator",
            3,    /*arity*/
            true, /*reportErrors*/
        );
        self.get_global_async_iterable_iterator_type_checked_cache = Some(t);
        t
    }

    fn get_global_async_iterator_object_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_async_iterator_object_type_cache {
            return t;
        }
        let t = self.get_global_type(
            "AsyncIteratorObject",
            3,     /*arity*/
            false, /*reportErrors*/
        );
        self.get_global_async_iterator_object_type_cache = Some(t);
        t
    }

    fn get_global_async_generator_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_async_generator_type_cache {
            return t;
        }
        let t =
            self.get_global_type("AsyncGenerator", 3 /*arity*/, false /*reportErrors*/);
        self.get_global_async_generator_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_iterator_yield_result_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_iterator_yield_result_type_cache {
            return t;
        }
        let t = self.get_global_type(
            "IteratorYieldResult",
            1,     /*arity*/
            false, /*reportErrors*/
        );
        self.get_global_iterator_yield_result_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_iterator_return_result_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_iterator_return_result_type_cache {
            return t;
        }
        let t = self.get_global_type(
            "IteratorReturnResult",
            1,     /*arity*/
            false, /*reportErrors*/
        );
        self.get_global_iterator_return_result_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_typed_property_descriptor_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_typed_property_descriptor_type_cache {
            return t;
        }
        let t = self.get_global_type(
            "TypedPropertyDescriptor",
            1,    /*arity*/
            true, /*reportErrors*/
        );
        self.get_global_typed_property_descriptor_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_class_decorator_context_type(&mut self) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_class_decorator_context_type_cache {
            return t;
        }
        let t = self.get_global_type(
            "ClassDecoratorContext",
            1,    /*arity*/
            true, /*reportErrors*/
        );
        self.get_global_class_decorator_context_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_class_method_decorator_context_type(
        &mut self,
    ) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_class_method_decorator_context_type_cache {
            return t;
        }
        let t = self.get_global_type(
            "ClassMethodDecoratorContext",
            2,    /*arity*/
            true, /*reportErrors*/
        );
        self.get_global_class_method_decorator_context_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_class_getter_decorator_context_type(
        &mut self,
    ) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_class_getter_decorator_context_type_cache {
            return t;
        }
        let t = self.get_global_type(
            "ClassGetterDecoratorContext",
            2,    /*arity*/
            true, /*reportErrors*/
        );
        self.get_global_class_getter_decorator_context_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_class_setter_decorator_context_type(
        &mut self,
    ) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_class_setter_decorator_context_type_cache {
            return t;
        }
        let t = self.get_global_type(
            "ClassSetterDecoratorContext",
            2,    /*arity*/
            true, /*reportErrors*/
        );
        self.get_global_class_setter_decorator_context_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_class_accessor_decorator_context_type(
        &mut self,
    ) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_class_accessor_decorator_context_type_cache {
            return t;
        }
        let t = self.get_global_type(
            "ClassAccessorDecoratorContext",
            2,    /*arity*/
            true, /*reportErrors*/
        );
        self.get_global_class_accessor_decorator_context_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_class_accessor_decorator_target_type(
        &mut self,
    ) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_class_accessor_decorator_target_type_cache {
            return t;
        }
        let t = self.get_global_type(
            "ClassAccessorDecoratorTarget",
            2,    /*arity*/
            true, /*reportErrors*/
        );
        self.get_global_class_accessor_decorator_target_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_class_accessor_decorator_result_type(
        &mut self,
    ) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_class_accessor_decorator_result_type_cache {
            return t;
        }
        let t = self.get_global_type(
            "ClassAccessorDecoratorResult",
            2,    /*arity*/
            true, /*reportErrors*/
        );
        self.get_global_class_accessor_decorator_result_type_cache = Some(t);
        t
    }

    pub(crate) fn get_global_class_field_decorator_context_type(
        &mut self,
    ) -> P<'cx, Type<'db, 'cx>> {
        if let Some(t) = self.get_global_class_field_decorator_context_type_cache {
            return t;
        }
        let t = self.get_global_type(
            "ClassFieldDecoratorContext",
            2,    /*arity*/
            true, /*reportErrors*/
        );
        self.get_global_class_field_decorator_context_type_cache = Some(t);
        t
    }
}

/// Go `var primitiveTypeAliasSuggestions = sync.OnceValue(...)`.
///
/// Go builds a map and ranges over it in random order; a list in declaration order gives the spelling
/// suggestion one answer when two of these tie.
pub(crate) fn primitive_type_alias_suggestions<'db: 'cx, 'cx>(
    db: crate::CheckerDb<'db, 'cx>,
) -> &'cx [(&'static str, P<'db, Symbol<'db>>)] {
    db.primitive_aliases.get_or_init(|| {
        [
            ("string", "String"),
            ("number", "Number"),
            ("boolean", "Boolean"),
            ("object", "Object"),
            ("bigint", "BigInt"),
            ("symbol", "Symbol"),
        ]
        .map(|(primitive, builtin)| {
            let sym =
                Symbol::new(db.config, SymbolFlags::TypeAlias | SymbolFlags::Transient, primitive);
            (builtin, sym)
        })
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct InheritanceInfo<'db, 'cx> {
    pub(crate) prop: P<'db, Symbol<'db>>,
    pub(crate) containing_type: P<'cx, Type<'db, 'cx>>,
}

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub enum UnusedKind {
    #[default]
    Local,
    Parameter,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ConstructorAccessibilityError<'db, 'cx> {
    pub(crate) kind: ModifierFlags,
    pub(crate) declaring_class: P<'cx, Type<'db, 'cx>>,
}

/// Local state of `resolveCall`, passed as `&mut CallState`.
#[derive(Clone, Default)]
pub struct CallState<'db, 'cx> {
    pub(crate) node: Option<P<'db, Node<'db>>>,
    pub(crate) type_arguments: Vec<P<'db, Node<'db>>>,
    pub(crate) args: Vec<P<'db, Node<'db>>>,
    pub(crate) candidates: Vec<P<'cx, Signature<'db, 'cx>>>,
    pub(crate) arg_check_mode: CheckMode,
    pub(crate) is_single_non_generic_candidate: bool,
    pub(crate) signature_help_trailing_comma: bool,
    pub(crate) recursive_resolution: bool,
    pub(crate) candidates_for_argument_error: Vec<P<'cx, Signature<'db, 'cx>>>,
    pub(crate) candidate_for_argument_arity_error: Option<P<'cx, Signature<'db, 'cx>>>,
    pub(crate) candidate_for_type_argument_error: Option<P<'cx, Signature<'db, 'cx>>>,
}

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct PredicateSemantics: u32 {
        const None = 0;
        const Always = 1 << 0;
        const Never = 1 << 1;
        const Sometimes = Self::Always.bits() | Self::Never.bits();
    }
}

/// Cached resolved exports of a self-contained `export *` barrel (every module resolved, no diagnostics, and no
/// dependency on symbols already visited outside its own traversal).
pub(crate) struct ExportStarCacheEntry<'db, 'cx> {
    pub(crate) exports: P<'db, SymbolTable<'db>>,
    pub(crate) subtree: Box<[P<'db, Symbol<'db>>]>,
    /// `None` when the traversal reached no `export type *`: it then visited every subtree member as non-type-only.
    pub(crate) type_only: Option<Box<ExportStarTypeOnly<'db, 'cx>>>,
}

/// Go `typeOnlyExportStarMap` as `getExportsOfModuleWorker` builds it, shared until written to.
pub(crate) type TypeOnlyExportStarMap<'db, 'cx> =
    P<'cx, tsrs_core::FrozenCell<FxHashMap<&'db str, P<'db, Node<'db>>>>>;

/// What a cached traversal that reached an `export type *` adds to Go's `typeOnlyExportStarMap` and
/// `nonTypeOnlyNames`, so that a cache hit can replay it.
pub(crate) struct ExportStarTypeOnly<'db, 'cx> {
    /// The traversal's type-only names, without the names it adds to `nonTypeOnlyNames`; `None` if that leaves none.
    pub(crate) map: Option<TypeOnlyExportStarMap<'db, 'cx>>,
    /// Where the traversal's `nonTypeOnlyNames` come from: the export tables of the modules it visited as
    /// non-type-only, and the cached barrels it reused.
    pub(crate) non_type_only_tables: Box<[P<'db, SymbolTable<'db>>]>,
    pub(crate) non_type_only_cached: Box<[P<'db, Symbol<'db>>]>,
}

/// Go `type CacheHashKey xxh3.Uint128`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub struct CacheHashKey {
    pub(crate) hi: u64,
    pub(crate) lo: u64,
}

impl CacheHashKey {
    pub const fn from_u128(v: u128) -> CacheHashKey {
        CacheHashKey { hi: (v >> 64) as u64, lo: v as u64 }
    }
    /// Go `xxh3.Hash128(b)`.
    pub fn hash_128(b: &[u8]) -> CacheHashKey {
        CacheHashKey::from_u128(xxhash_rust::xxh3::xxh3_128(b))
    }
    /// Go `xxh3.HashString128(s)` (usable in constants).
    pub(crate) const fn hash_string_128(s: &str) -> CacheHashKey {
        CacheHashKey::from_u128(xxhash_rust::const_xxh3::xxh3_128(s.as_bytes()))
    }
}

/// Go `keyBuilder`; its methods are in `checker_09.rs`.
pub struct KeyBuilder {
    pub(crate) inline_length: usize,
    pub overflow_buffer: Option<Vec<u8>>, // Go nil slice = no overflow yet
    pub inline_buffer: [u8; 192],
}

impl Default for KeyBuilder {
    fn default() -> Self {
        KeyBuilder { inline_length: 0, overflow_buffer: None, inline_buffer: [0; 192] }
    }
}

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub enum ThisAssignmentDeclarationKind {
    #[default]
    None, // not (all) this.property assignments
    Typed,       // typed; use the type annotation
    Constructor, // at least one in the constructor; use control flow
    Method, // methods only; look in base first, and if not found, union all declaration types plus undefined
}

/// Go `TupleNormalizer`; the `c` field is dropped (methods take `c: &mut Checker`).
#[derive(Default)]
pub struct TupleNormalizer<'db, 'cx> {
    pub(crate) types: Vec<P<'cx, Type<'db, 'cx>>>,
    pub(crate) infos: Vec<TupleElementInfo<'db>>,
    pub(crate) last_required_index: Option<usize>,
    pub(crate) first_rest_index: Option<usize>,
    pub(crate) last_optional_or_rest_index: Option<usize>,
}

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub enum UnionReduction {
    #[default]
    None,
    Literal,
    Subtype,
}

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct IntersectionFlags: u32 {
        const None = 0;
        const NoSupertypeReduction = 1 << 0;
        const NoConstraintReduction = 1 << 1;
    }
}

// Limits on the size of a template literal type produced by getTemplateLiteralType. Recursive instantiations
// such as `Recur<any, `${S}_${S}`>` double the text (or the number of placeholders) on every iteration and
// exhaust memory long before the tail recursion limit in getConditionalType is reached (see #63271).
pub(crate) const MAX_TEMPLATE_LITERAL_TYPE_LENGTH: usize = 50_000_000;
pub(crate) const MAX_TEMPLATE_LITERAL_TYPE_SPANS: usize = 100_000;

/// Go `ObjectLiteralDiscriminator`; the `c` field is dropped (methods take `c: &mut Checker`).
#[derive(Default)]
pub struct ObjectLiteralDiscriminator<'db> {
    pub(crate) props: Vec<P<'db, Node<'db>>>,
    pub(crate) members: Vec<P<'db, Symbol<'db>>>,
}

impl Checker<'_, '_> {
    /// tsrs-only (`--maxMemory`, notes/mem-recycle-checkers.md): entries in the relation caches.
    pub fn relation_cache_entries(&self) -> usize {
        self.relations.iter().map(RelationTable::size).sum()
    }

    /// tsrs-only (`--maxMemory`): empties the relation caches between two files (results are recomputed on
    /// demand).
    pub fn clear_relation_caches(&mut self) {
        for table in &mut self.relations {
            table.clear();
        }
    }
}

tsrs_core::shared_scalar!(InferenceFlags, InferencePriority);

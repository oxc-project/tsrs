use std::fmt;
use std::hash::Hash;
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::direct_bitflags as bitflags;
use tsrs_core::sharedgraph::{OvCell, OvExact, OvOptionThinSliceCell};
use tsrs_core::{OptionThinSliceCell, TextPos, ThinSlice, ThinSliceCell};

use crate::*;

#[derive(Default)]
pub struct CountCell(tsrs_core::SharedCell<u32>);

impl CountCell {
    #[inline]
    pub(crate) fn get(&self) -> usize {
        self.0.get() as usize
    }

    #[inline]
    pub(crate) fn set(&self, value: usize) {
        self.0.set(u32::try_from(value).expect("count exceeds u32 storage"));
    }
}

pub struct OptionalCountCell(OvExact<Option<NonZeroU32>>);

impl Clone for OptionalCountCell {
    fn clone(&self) -> Self {
        Self(OvExact::new(self.0.get()))
    }
}

impl Default for OptionalCountCell {
    fn default() -> Self {
        Self(OvExact::new(None))
    }
}

impl OptionalCountCell {
    #[inline]
    pub(crate) fn get(&self) -> Option<usize> {
        self.0.get().map(|value| value.get() as usize - 1)
    }

    #[inline]
    pub(crate) fn set(&self, value: Option<usize>) {
        let value = value.map(|value| {
            let value = u32::try_from(value).expect("count exceeds u32 storage");
            NonZeroU32::new(value.checked_add(1).expect("count exceeds optional u32 storage"))
                .unwrap()
        });
        self.0.set(value);
    }
}

// GoMap: a Go `map[K]V` field (a nil-able reference to a shared hash table), pointer-sized.

pub struct GoMap<'db, K: 'db, V: 'db>(
    OvExact<Option<P<'db, tsrs_core::FrozenCell<FxHashMap<K, V>>>>>,
);

// A fork reads the frozen seed table until the first write.
impl<K, V> Clone for GoMap<'_, K, V> {
    fn clone(&self) -> Self {
        Self(OvExact::new(self.0.get()))
    }
}

impl<'db, K: 'db, V: 'db> Default for GoMap<'db, K, V> {
    #[inline]
    fn default() -> Self {
        GoMap(OvExact::new(None))
    }
}

impl<'db, K: Eq + Hash + Clone + Send + Sync + 'db, V: Clone + Send + Sync + 'db> GoMap<'db, K, V>
where
    tsrs_core::FrozenCell<FxHashMap<K, V>>: crate::storage::CheckerRecord<'db>,
{
    /// Go `m = make(map[K]V)`.
    #[inline]
    pub(crate) fn make(&self, db: crate::CheckerDb<'db>) {
        self.0.set(Some(db.record(tsrs_core::FrozenCell::new(FxHashMap::default()))));
    }
    /// Shared graph: the table, copied into this checker's arena first if it is frozen.
    #[inline]
    fn for_write(
        &self,
        db: crate::CheckerDb<'db>,
    ) -> Option<P<'db, tsrs_core::FrozenCell<FxHashMap<K, V>>>> {
        let m = self.0.get()?;
        if !tsrs_core::sharedgraph::frozen(m.get()) {
            return Some(m);
        }
        let copy = db
            .record(tsrs_core::FrozenCell::new(tsrs_core::sharedgraph::with_ref(&m, Clone::clone)));
        self.0.set(Some(copy));
        Some(copy)
    }
    #[inline]
    pub(crate) fn is_nil(&self) -> bool {
        self.0.get().is_none()
    }
    /// Go `v, ok := m[k]` (reading a nil map is allowed).
    #[inline]
    pub(crate) fn get<Q: ?Sized + Hash + Eq>(&self, key: &Q) -> Option<V>
    where
        K: std::borrow::Borrow<Q>,
    {
        let m = self.0.get()?;
        tsrs_core::sharedgraph::with_ref(&m, |m| m.get(key).cloned())
    }

    /// Go `m[k] = v`. Creates the map if it is nil (Go would panic; faithful code always `make`s first).
    #[inline]
    pub(crate) fn set(&self, db: crate::CheckerDb<'db>, key: K, value: V) {
        let m = if let Some(m) = self.for_write(db) {
            m
        } else {
            self.make(db);
            self.0.get().unwrap()
        };
        m.borrow_mut().insert(key, value);
    }

    #[inline]
    pub(crate) fn set_ref(&self, m: Option<P<'db, tsrs_core::FrozenCell<FxHashMap<K, V>>>>) {
        self.0.set(m);
    }
    /// Go `a.m = someFreshlyBuiltMap`.
    #[inline]
    pub(crate) fn assign(&self, db: crate::CheckerDb<'db>, m: FxHashMap<K, V>) {
        self.0.set(Some(db.record(tsrs_core::FrozenCell::new(m))));
    }
}

// types.go:17
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct RelationCacheSizes {
    pub assignable: usize,
    pub identity: usize,
    pub subtype: usize,
    pub strict_subtype: usize,
}

// ParseFlags

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct ParseFlags: u32 {
        const None = 0;
        const Yield = 1 << 0;
        const Await = 1 << 1;
        const Type = 1 << 2;
        const IgnoreMissingOpenBrace = 1 << 4;
        const JSDoc = 1 << 5;
    }
}

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub enum SignatureKind {
    #[default]
    Call,
    Construct,
}

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub enum IndexKind {
    #[default]
    String,
    Number,
}

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub enum MemberOverrideStatus {
    #[default]
    None,
    NeedsOverride,
    HasInvalidOverride,
}

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct ContextFlags: u32 {
        const None = 0;
        const Signature = 1 << 0; // Obtaining contextual signature
        const NoConstraints = 1 << 1; // Don't obtain type variable constraints
        const IgnoreNodeInferences = 1 << 2; // Ignore inference to current node and parent nodes out to the containing call for, for example, completions
        const SkipBindingPatterns = 1 << 3; // Ignore contextual types applied by binding patterns
    }
}

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct TypeFormatFlags: u32 {
        const None = 0;
        const NoTruncation = 1 << 0;
        const WriteArrayAsGenericType = 1 << 1;
        const GenerateNamesForShadowedTypeParams = 1 << 2;
        const UseStructuralFallback = 1 << 3;
        const WriteTypeArgumentsOfSignature = 1 << 5;
        const UseFullyQualifiedType = 1 << 6;
        const SuppressAnyReturnType = 1 << 8;
        const MultilineObjectLiterals = 1 << 10;
        const WriteClassExpressionAsTypeLiteral = 1 << 11;
        const UseTypeOfFunction = 1 << 12;
        const OmitParameterModifiers = 1 << 13;
        const UseAliasDefinedOutsideCurrentScope = 1 << 14;
        const UseSingleQuotesForStringLiteralType = 1 << 28;
        const NoTypeReduction = 1 << 29;
        const UseInstantiationExpressions = 1 << 30;
        const OmitThisParameter = 1 << 25;
        const WriteCallStyleSignature = 1 << 27;
        const AllowUniqueESSymbolType = 1 << 20;
        const AddUndefined = 1 << 17;
        const WriteArrowStyleSignature = 1 << 18;
        const InArrayType = 1 << 19;
        const InElementType = 1 << 21;
        const InFirstTypeArgument = 1 << 22;
        const InTypeAlias = 1 << 23;

        const NodeBuilderFlagsMask = Self::NoTruncation.bits() | Self::WriteArrayAsGenericType.bits() | Self::GenerateNamesForShadowedTypeParams.bits() | Self::UseStructuralFallback.bits() | Self::WriteTypeArgumentsOfSignature.bits() |
            Self::UseFullyQualifiedType.bits() | Self::SuppressAnyReturnType.bits() | Self::MultilineObjectLiterals.bits() | Self::WriteClassExpressionAsTypeLiteral.bits() |
            Self::UseTypeOfFunction.bits() | Self::OmitParameterModifiers.bits() | Self::UseAliasDefinedOutsideCurrentScope.bits() | Self::AllowUniqueESSymbolType.bits() | Self::InTypeAlias.bits() |
            Self::UseInstantiationExpressions.bits() | Self::UseSingleQuotesForStringLiteralType.bits() | Self::NoTypeReduction.bits() | Self::OmitThisParameter.bits();
    }
}

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct SymbolFormatFlags: u32 {
        const None = 0;
        const WriteTypeParametersOrArguments = 1 << 0;
        const UseOnlyExternalAliasing = 1 << 1;
        const AllowAnyNodeKind = 1 << 2;
        const UseAliasDefinedOutsideCurrentScope = 1 << 3;
        const WriteComputedProps = 1 << 4;
        const DoNotIncludeSymbolChain = 1 << 5;
    }
}

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct ExternalEmitHelpers: u32 {
        const None = 0;
        const Rest = 1 << 0; // __rest (used by ESNext object rest transformation)
        const Decorate = 1 << 1; // __decorate (used by TypeScript decorators transformation)
        const Metadata = 1 << 2; // __metadata (used by TypeScript decorators transformation)
        const Param = 1 << 3; // __param (used by TypeScript decorators transformation)
        const Awaiter = 1 << 4; // __awaiter (used by ES2017 async functions transformation)
        const Await = 1 << 5; // __await (used by ES2017 async generator transformation)
        const AsyncGenerator = 1 << 6; // __asyncGenerator (used by ES2017 async generator transformation)
        const AsyncDelegator = 1 << 7; // __asyncDelegator (used by ES2017 async generator yield* transformation)
        const AsyncValues = 1 << 8; // __asyncValues (used by ES2017 for..await..of transformation)
        const ExportStar = 1 << 9; // __exportStar (used by CommonJS/AMD/UMD module transformation)
        const ImportStar = 1 << 10; // __importStar (used by CommonJS/AMD/UMD module transformation)
        const ImportDefault = 1 << 11; // __importDefault (used by CommonJS/AMD/UMD module transformation)
        const MakeTemplateObject = 1 << 12; // __makeTemplateObject (used for constructing template string array objects)
        const ClassPrivateFieldGet = 1 << 13; // __classPrivateFieldGet (used by the class private field transformation)
        const ClassPrivateFieldSet = 1 << 14; // __classPrivateFieldSet (used by the class private field transformation)
        const ClassPrivateFieldIn = 1 << 15; // __classPrivateFieldIn (used by the class private field transformation)
        const SetFunctionName = 1 << 16; // __setFunctionName (used by class fields and ECMAScript decorators)
        const PropKey = 1 << 17; // __propKey (used by class fields and ECMAScript decorators)
        const AddDisposableResourceAndDisposeResources = 1 << 18; // __addDisposableResource and __disposeResources (used by ESNext transformations)
        const RewriteRelativeImportExtension = 1 << 19; // __rewriteRelativeImportExtension (used by --rewriteRelativeImportExtensions)
        const ESDecorateAndRunInitializers = Self::Decorate.bits(); // __esDecorate and __runInitializers (used by ECMAScript decorators transformation)

        const FirstEmitHelper = Self::Rest.bits();
        const LastEmitHelper = Self::RewriteRelativeImportExtension.bits();

        // Helpers included by ES2017 for..await..of
        const ForAwaitOfIncludes = Self::AsyncValues.bits();

        // Helpers included by ES2017 async generators
        const AsyncGeneratorIncludes = Self::Await.bits() | Self::AsyncGenerator.bits();

        // Helpers included by yield* in ES2017 async generators
        const AsyncDelegatorIncludes = Self::Await.bits() | Self::AsyncDelegator.bits() | Self::AsyncValues.bits();
    }
}

pub(crate) const EXTERNAL_HELPERS_MODULE_NAME_TEXT: &str = "tslib";

// Ids

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub struct TypeId(pub u32);

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub struct SignatureId(pub u32);

// Links for referenced symbols: Go's `SymbolReferenceLinks` has one field, `referenceKinds` (the meanings the symbol
// was referenced with), which `SymbolReferenceLinkStore` (links.rs) keeps in its slots.

// These links belong to a single checker, including after a fork. Their
// fields use local cells, so even a multiword value needs no shared lock.
// Keep the common pair inline. A symbol requiring both pairs, or a write type, gets
// a private tail. The discriminant records the layout without erasing pointer types.
#[derive(Default)]
pub struct ValueSymbolLinks<'db> {
    pub(crate) resolved_type: Cell<Option<P<'db, Type<'db>>>>,
    fields: Cell<ValueSymbolFields<'db>>,
}

#[derive(Clone, Copy)]
#[repr(u8)]
enum ValueSymbolFields<'db> {
    Plain { mapper: Option<P<'db, TypeMapper<'db>>>, target: Option<P<'db, Symbol<'db>>> },
    Synthetic { containing_type: Option<P<'db, Type<'db>>>, name_type: Option<P<'db, Type<'db>>> },
    Tail(P<'db, ValueSymbolLinksTail<'db>>),
}

impl Default for ValueSymbolFields<'_> {
    fn default() -> Self {
        Self::Plain { target: None, mapper: None }
    }
}

#[derive(Default)]
struct ValueSymbolLinksTail<'db> {
    db: Option<crate::CheckerDb<'db>>,
    target: tsrs_core::SharedCell<Option<P<'db, Symbol<'db>>>>,
    mapper: MapperCell<'db>,
    write_type: tsrs_core::SharedCell<Option<P<'db, Type<'db>>>>,
    name_type: tsrs_core::SharedCell<Option<P<'db, Type<'db>>>>,
    containing_type: tsrs_core::SharedCell<Option<P<'db, Type<'db>>>>, // Mapped type for mapped type property, containing union or intersection type for synthetic property
}

const _: () = {
    use std::mem::{needs_drop, offset_of};
    assert!(size_of::<ValueSymbolLinks>() == size_of::<ast::LinksRoom>());
    assert!(align_of::<ValueSymbolLinks>() <= align_of::<ast::LinksRoom>());
    assert!(offset_of!(ValueSymbolLinks, state) == offset_of!(ast::LinksRoom, state));
    assert!(!needs_drop::<ValueSymbolLinks>());
};
#[cfg(target_pointer_width = "64")]
const _: () = assert!(
    std::mem::size_of::<ValueSymbolLinks>() == if tsrs_core::COMPRESSED_PTRS { 16 } else { 32 }
);
#[cfg(target_pointer_width = "64")]
const _: () = assert!(
    std::mem::size_of::<ValueSymbolLinksTail>() == if tsrs_core::COMPRESSED_PTRS { 32 } else { 48 }
);
#[cfg(target_pointer_width = "32")]
const _: () = assert!(std::mem::size_of::<ValueSymbolLinks>() == 16);
#[cfg(target_pointer_width = "32")]
const _: () = assert!(std::mem::size_of::<ValueSymbolLinksTail>() == 24);

impl<'db> ValueSymbolLinks<'db> {
    #[inline]
    pub(crate) fn synthetic(
        containing_type: P<'db, Type<'db>>,
        name_type: P<'db, Type<'db>>,
    ) -> Self {
        Self {
            resolved_type: Cell::new(None),
            fields: Cell::new(ValueSymbolFields::Synthetic {
                containing_type: Some(containing_type),
                name_type: Some(name_type),
            }),
        }
    }

    #[inline]
    pub(crate) fn resolved(t: P<'db, Type<'db>>) -> Self {
        Self { resolved_type: Cell::new(Some(t)), ..Self::default() }
    }

    #[inline]
    pub(crate) fn instantiated(
        db: crate::CheckerDb<'db>,
        target: P<'db, Symbol<'db>>,
        mapper: P<'db, TypeMapper<'db>>,
        name_type: Option<P<'db, Type<'db>>>,
    ) -> Self {
        let fields = if let Some(name_type) = name_type {
            ValueSymbolFields::Tail(P::new(
                db,
                ValueSymbolLinksTail {
                    db: Some(db),
                    target: tsrs_core::SharedCell::new(Some(target)),
                    mapper: MapperCell::new(Some(mapper)),
                    name_type: tsrs_core::SharedCell::new(Some(name_type)),
                    ..Default::default()
                },
            ))
        } else {
            escape_mapper(mapper);
            ValueSymbolFields::Plain { target: Some(target), mapper: Some(mapper) }
        };
        Self { resolved_type: Cell::new(None), fields: Cell::new(fields) }
    }

    #[inline]
    fn tail_for_write(&self, db: crate::CheckerDb<'db>) -> P<'db, ValueSymbolLinksTail<'db>> {
        if let ValueSymbolFields::Tail(tail) = self.fields.get() {
            return tail;
        }
        let tail = P::new(db, ValueSymbolLinksTail { db: Some(db), ..Default::default() });
        tail.target.set(self.target());
        tail.mapper.set(self.mapper());
        tail.containing_type.set(self.containing_type());
        tail.name_type.set(self.name_type());
        self.fields.set(ValueSymbolFields::Tail(tail));
        tail
    }

    #[inline]
    pub fn target(&self) -> Option<P<'db, Symbol<'db>>> {
        match self.fields.get() {
            ValueSymbolFields::Plain { target, .. } => target,
            ValueSymbolFields::Synthetic { .. } => None,
            ValueSymbolFields::Tail(tail) => tail.target.get(),
        }
    }

    #[inline]
    pub fn set_target(&self, db: crate::CheckerDb<'db>, target: Option<P<'db, Symbol<'db>>>) {
        match self.fields.get() {
            ValueSymbolFields::Plain { mapper, .. } => {
                self.fields.set(ValueSymbolFields::Plain { target, mapper });
            }
            ValueSymbolFields::Synthetic { .. } if target.is_none() => {}
            _ => self.tail_for_write(db).target.set(target),
        }
    }

    #[inline]
    pub fn mapper(&self) -> Option<P<'db, TypeMapper<'db>>> {
        match self.fields.get() {
            ValueSymbolFields::Plain { mapper, .. } => mapper,
            ValueSymbolFields::Synthetic { .. } => None,
            ValueSymbolFields::Tail(tail) => tail.mapper.get(),
        }
    }

    #[inline]
    pub fn set_mapper(&self, db: crate::CheckerDb<'db>, mapper: Option<P<'db, TypeMapper<'db>>>) {
        match self.fields.get() {
            ValueSymbolFields::Plain { target, .. } => {
                if let Some(m) = mapper {
                    escape_mapper(m);
                }
                self.fields.set(ValueSymbolFields::Plain { target, mapper });
            }
            ValueSymbolFields::Synthetic { .. } if mapper.is_none() => {}
            _ => self.tail_for_write(db).mapper.set(mapper),
        }
    }

    #[inline]
    pub fn containing_type(&self) -> Option<P<'db, Type<'db>>> {
        match self.fields.get() {
            ValueSymbolFields::Plain { .. } => None,
            ValueSymbolFields::Synthetic { containing_type, .. } => containing_type,
            ValueSymbolFields::Tail(tail) => tail.containing_type.get(),
        }
    }

    #[inline]
    pub fn set_containing_type(
        &self,
        db: crate::CheckerDb<'db>,
        containing_type: Option<P<'db, Type<'db>>>,
    ) {
        let name_type = match self.fields.get() {
            ValueSymbolFields::Plain { .. } if containing_type.is_none() => return,
            ValueSymbolFields::Plain { target: None, mapper: None } => None,
            ValueSymbolFields::Synthetic { name_type, .. } => name_type,
            _ => return self.tail_for_write(db).containing_type.set(containing_type),
        };
        self.fields.set(ValueSymbolFields::Synthetic { containing_type, name_type });
    }

    #[inline]
    pub fn name_type(&self) -> Option<P<'db, Type<'db>>> {
        match self.fields.get() {
            ValueSymbolFields::Plain { .. } => None,
            ValueSymbolFields::Synthetic { name_type, .. } => name_type,
            ValueSymbolFields::Tail(tail) => tail.name_type.get(),
        }
    }

    #[inline]
    pub fn set_name_type(&self, db: crate::CheckerDb<'db>, name_type: Option<P<'db, Type<'db>>>) {
        let containing_type = match self.fields.get() {
            ValueSymbolFields::Plain { .. } if name_type.is_none() => return,
            ValueSymbolFields::Plain { target: None, mapper: None } => None,
            ValueSymbolFields::Synthetic { containing_type, .. } => containing_type,
            _ => return self.tail_for_write(db).name_type.set(name_type),
        };
        self.fields.set(ValueSymbolFields::Synthetic { containing_type, name_type });
    }

    #[inline]
    pub fn write_type(&self) -> Option<P<'db, Type<'db>>> {
        match self.fields.get() {
            ValueSymbolFields::Tail(tail) => tail.write_type.get(),
            _ => None,
        }
    }

    #[inline]
    pub fn set_write_type(&self, db: crate::CheckerDb<'db>, t: Option<P<'db, Type<'db>>>) {
        if t.is_some() || matches!(self.fields.get(), ValueSymbolFields::Tail(_)) {
            self.tail_for_write(db).write_type.set(t);
        }
    }
}

// Additional links for mapped symbols (`ValueLinkStore::mapped`). In front of a symbol they begin as zeros, like
// `ValueSymbolLinks`.

#[derive(Clone, Default)]
pub struct MappedSymbolLinks<'db> {
    pub(crate) key_type: tsrs_core::SharedCell<Option<P<'db, Type<'db>>>>, // Key type for mapped type member
    pub(crate) synthetic_origin: tsrs_core::SharedCell<Option<P<'db, Symbol<'db>>>>, // For a property on a mapped or spread type, points back to the original property
}

const _: () = {
    assert!(size_of::<MappedSymbolLinks>() == size_of::<ast::MappedLinksRoom>());
    assert!(align_of::<MappedSymbolLinks>() <= align_of::<ast::MappedLinksRoom>());
    assert!(!std::mem::needs_drop::<MappedSymbolLinks>());
};

// Additional links for deferred type symbols

#[derive(Clone, Default)]
pub struct DeferredSymbolLinks<'db> {
    pub(crate) parent: Cell<Option<P<'db, Type<'db>>>>, // Source union/intersection of a deferred type
    pub(crate) constituents: Cell<&'db [P<'db, Type<'db>>]>, // Calculated list of constituents for a deferred type
    pub(crate) write_constituents: Cell<&'db [P<'db, Type<'db>>]>, // Constituents of a deferred `writeType`
}

// Links for alias symbols

#[derive(Clone, Default)]
pub struct AliasSymbolLinks<'db> {
    pub(crate) immediate_target: tsrs_core::SharedCell<Option<P<'db, Symbol<'db>>>>, // Immediate target of an alias. May be another alias. Do not access directly, use `checker.getImmediateAliasedSymbol` instead.
    pub(crate) alias_target: tsrs_core::SharedCell<Option<P<'db, Symbol<'db>>>>, // Resolved (non-alias) target of an alias
    pub(crate) referenced: Cell<bool>, // True if alias symbol has been referenced as a value that can be emitted
    pub(crate) type_only_declaration: Cell<Option<P<'db, Node<'db>>>>, // First resolved alias declaration that makes the symbol only usable in type constructs
}

// Links for module symbols

#[derive(Clone, Default)]
pub struct ModuleSymbolLinks<'db> {
    pub(crate) resolved_exports: Cell<Option<P<'db, SymbolTable<'db>>>>, // Resolved exports of module or combined early- and late-bound static members of a class.
    pub(crate) type_only_export_star_map: GoMap<'db, &'db str, P<'db, Node<'db>>>, // Set on a module symbol when some of its exports were resolved through a 'export type * from "mod"' declaration
    pub(crate) exports_checked: Cell<bool>,
}

#[derive(Clone, Default)]
pub struct ReverseMappedSymbolLinks<'db> {
    pub(crate) property_type: Cell<Option<P<'db, Type<'db>>>>,
    pub(crate) mapped_type: tsrs_core::SharedCell<Option<P<'db, Type<'db>>>>, // References a mapped type
    pub(crate) constraint_type: tsrs_core::SharedCell<Option<P<'db, Type<'db>>>>, // References an index type
}

// Links for late-bound symbols

#[derive(Clone, Default)]
pub struct LateBoundLinks<'db> {
    pub(crate) late_symbol: tsrs_core::SharedCell<Option<P<'db, Symbol<'db>>>>,
}

// Links for export type symbols

#[derive(Clone, Default)]
pub struct ExportTypeLinks<'db> {
    pub(crate) target: tsrs_core::SharedCell<Option<P<'db, Symbol<'db>>>>, // Target symbol
    pub(crate) originating_import: Cell<Option<P<'db, Node<'db>>>>, // Import declaration which produced the symbol, present if the symbol is marked as uncallable but had call signatures in `resolveESModuleSymbol`
}

// Links for type aliases

#[derive(Clone, Default)]
pub struct TypeAliasLinks<'db> {
    pub(crate) declared_type: Cell<Option<P<'db, Type<'db>>>>,
    pub(crate) type_parameters: Cell<&'db [P<'db, Type<'db>>]>, // Type parameters of type alias (undefined if non-generic)
    pub(crate) instantiations: GoPackedMap<'db>, // Instantiations of generic type alias (undefined if non-generic)
}

// Links for declared types (type parameters, class types, interface types, enums)

#[derive(Clone, Default)]
pub struct DeclaredTypeLinks<'db> {
    pub(crate) declared_type: Cell<Option<P<'db, Type<'db>>>>,
    pub(crate) interface_checked: Cell<bool>,
    pub(crate) index_signatures_checked: Cell<bool>,
    pub(crate) type_parameters_checked: Cell<bool>,
    pub(crate) enum_checked: Cell<bool>,
}

// Links for switch clauses

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub enum ExhaustiveState {
    #[default]
    Unknown, // Exhaustive state not computed
    Computing, // Exhaustive state computation in progress
    False,     // Switch statement is not exhaustive
    True,      // Switch statement is exhaustive
}

#[derive(Clone, Default)]
pub struct SwitchStatementLinks<'db> {
    pub(crate) exhaustive_state: Cell<ExhaustiveState>, // Switch statement exhaustiveness
    pub(crate) switch_types_computed: Cell<bool>,
    pub(crate) witnesses_computed: Cell<bool>,
    pub(crate) switch_types: Cell<&'db [P<'db, Type<'db>>]>,
    pub(crate) witnesses: Cell<Option<&'db [&'db str]>>, // Go nil (non-literal case) vs empty
}

#[derive(Clone, Default)]
pub struct ArrayLiteralLinks {
    pub(crate) indices_computed: Cell<bool>,
    pub(crate) first_spread_index: OptionalCountCell,
    pub(crate) last_spread_index: OptionalCountCell,
}

// Links for late-binding containers

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub enum MembersOrExportsResolutionKind {
    #[default]
    ResolvedExports = 0,
    ResolvedMembers = 1,
}

/// Go `[2]ast.SymbolTable`, indexed by `MembersOrExportsResolutionKind as usize`.
#[derive(Clone, Default)]
pub struct MembersAndExportsLinks<'db>([Cell<Option<P<'db, SymbolTable<'db>>>>; 2]);

impl<'db> std::ops::Deref for MembersAndExportsLinks<'db> {
    type Target = [Cell<Option<P<'db, SymbolTable<'db>>>>; 2];
    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

// Links for synthetic spread properties

#[derive(Clone, Default)]
pub struct SpreadLinks<'db> {
    pub(crate) left_spread: tsrs_core::SharedCell<Option<P<'db, Symbol<'db>>>>, // Left source for synthetic spread property
    pub(crate) right_spread: tsrs_core::SharedCell<Option<P<'db, Symbol<'db>>>>, // Right source for synthetic spread property
}

// Links for variances of type aliases and interface types

#[derive(Clone, Default)]
pub struct VarianceLinks<'db> {
    pub(crate) variances: Cell<Option<&'db [VarianceFlags]>>, // nil = not computed (Go distinguishes nil from empty)
}

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct VarianceFlags: u32 {
        const Invariant = 0; // Neither covariant nor contravariant
        const Covariant = 1 << 0; // Covariant
        const Contravariant = 1 << 1; // Contravariant
        const Bivariant = Self::Covariant.bits() | Self::Contravariant.bits(); // Both covariant and contravariant
        const Independent = 1 << 2; // Unwitnessed type parameter
        const VarianceMask = Self::Invariant.bits() | Self::Covariant.bits() | Self::Contravariant.bits() | Self::Independent.bits(); // Mask containing all measured variances without the unmeasurable flag
        const Unmeasurable = 1 << 3; // Variance result is unusable - relationship relies on structural comparisons which are not reflected in generic relationships
        const Unreliable = 1 << 4; // Variance result is unreliable - checking may produce false negatives, but not false positives
        const AllowsStructuralFallback = Self::Unmeasurable.bits() | Self::Unreliable.bits();
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum LastAssignmentPosition {
    #[default]
    None,
    Position(TextPos),
    BeyondAll,
}

#[derive(Clone, Default)]
pub struct MarkedAssignmentSymbolLinks {
    pub(crate) last_assignment_pos: Cell<LastAssignmentPosition>,
    pub(crate) has_definite_assignment: Cell<bool>, // Symbol is definitely assigned somewhere
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct AccessibleChainCacheKey<'db> {
    pub(crate) use_only_external_aliasing: bool,
    pub(crate) location: Option<P<'db, Node<'db>>>,
    pub(crate) meaning: SymbolFlags,
}

#[derive(Clone, Default)]
pub struct ContainingSymbolLinks<'db> {
    pub(crate) extended_containers_by_file: FxHashMap<NodeId, &'db [P<'db, Symbol<'db>>]>, // Symbols of nodes which which logically contain this one, cached by file the request is made within
    pub(crate) extended_containers: Cell<Option<&'db [P<'db, Symbol<'db>>]>>, // Containers (other than the parent) which this symbol is aliased in
    pub(crate) accessible_chain_cache:
        FxHashMap<AccessibleChainCacheKey<'db>, &'db [P<'db, Symbol<'db>>]>,
}

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct AccessFlags: u32 {
        const None = 0;
        const IncludeUndefined = 1 << 0;
        const NoIndexSignatures = 1 << 1;
        const Writing = 1 << 2;
        const CacheSymbol = 1 << 3;
        const AllowMissing = 1 << 4;
        const ExpressionPosition = 1 << 5;
        const ReportDeprecated = 1 << 6;
        const SuppressNoImplicitAnyError = 1 << 7;
        const Contextual = 1 << 8;
        const Persistent = Self::IncludeUndefined.bits();
    }
}

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct NodeCheckFlags: u32 {
        const None = 0;
        const TypeChecked = 1 << 0; // Node has been type checked
        const ContextChecked = 1 << 6; // Contextual types have been assigned
        const EnumValuesComputed = 1 << 10; // Values for enum members have been computed, and any errors have been reported for them.
        const AssignmentsMarked = 1 << 17; // Parameter assignments have been marked
        const ContainsClassWithPrivateIdentifiers = 1 << 20; // Marked on all block-scoped containers containing a class with private identifiers.
        const ContainsSuperPropertyInStaticInitializer = 1 << 21; // Marked on all block-scoped containers containing a static initializer with 'super.x' or 'super[x]'.
        const InCheckIdentifier = 1 << 22;
        const InitializerIsUndefined = 1 << 24;
        const InitializerIsUndefinedComputed = 1 << 25;
    }
}

// Common links

#[derive(Clone, Default)]
pub struct NodeLinks {
    pub(crate) flags: Cell<NodeCheckFlags>, // Set of flags specific to Node
    pub(crate) declaration_requires_scope_change: Cell<Tristate>, // Set by `useOuterVariableScopeInParameter` in checker when downlevel emit would change the name resolution scope inside of a parameter.
    pub(crate) has_reported_statement_in_ambient_context: Cell<bool>, // Cache boolean if we report statements in ambient context
}

#[derive(Clone, Default)]
pub struct SymbolNodeLinks<'db> {
    pub(crate) resolved_symbol: tsrs_core::SharedCell<Option<P<'db, Symbol<'db>>>>, // Resolved symbol associated with node
}

pub struct OuterTypeParameters<'db> {
    db: crate::CheckerDb<'db>,
    list: ThinSliceCell<'db, P<'db, Type<'db>>>,
}
#[derive(Default)]
pub struct TypeNodeLinks<'db> {
    pub resolved_type: Cell<Option<P<'db, Type<'db>>>>, // Resolved type associated with node
    pub outer_type_parameters: Cell<Option<P<'db, OuterTypeParameters<'db>>>>, // Outer type parameters of anonymous object type; nil means not computed
}

impl<'db> TypeNodeLinks<'db> {
    #[inline]
    pub fn outer_type_parameters(&self) -> Option<&'db [P<'db, Type<'db>>]> {
        self.outer_type_parameters.get().map(|types| types.list.get())
    }

    #[inline]
    pub fn set_outer_type_parameters(
        &self,
        db: crate::CheckerDb<'db>,
        types: Option<&'db [P<'db, Type<'db>>]>,
    ) {
        match types {
            Some(types) => {
                if let Some(stored) = self.outer_type_parameters.get() {
                    stored.list.set(db, types);
                } else {
                    self.outer_type_parameters.set(Some(P::new(
                        db,
                        OuterTypeParameters { db, list: ThinSliceCell::new(db, types) },
                    )));
                }
            }
            None => self.outer_type_parameters.set(None),
        }
    }
}

// The optional outer list stays in one handle, alongside the resolved type.
#[cfg(target_pointer_width = "64")]
const _: () = assert!(
    std::mem::size_of::<TypeNodeLinks>() == if tsrs_core::COMPRESSED_PTRS { 8 } else { 16 }
);
#[cfg(target_pointer_width = "32")]
const _: () = assert!(std::mem::size_of::<TypeNodeLinks>() == 8);

#[derive(Clone, Default)]
pub struct ComputedNameNodeLinks<'db> {
    pub(crate) has_name: Cell<Tristate>, // If the node has a computable name
    pub(crate) name: Cell<&'db str>,     // Resolved name associated with the type of the node
}

// Links for enum members

#[derive(Clone, Default)]
pub struct EnumMemberLinks<'db> {
    pub(crate) value: Cell<evaluator::Result<'db>>, // Constant value of enum member
}

// Links for assertion expressions

#[derive(Clone, Default)]
pub struct AssertionLinks<'db> {
    pub(crate) expr_type: Cell<Option<P<'db, Type<'db>>>>, // Assertion expression type
}

// SourceFile links

#[derive(Clone, Default)]
pub struct SourceFileLinks<'db> {
    pub(crate) type_checked: Cell<bool>,
    pub(crate) unused_checked: Cell<bool>,
    pub(crate) external_helpers_module: tsrs_core::SharedCell<Option<P<'db, Symbol<'db>>>>,
    pub(crate) requested_external_emit_helpers: Cell<ExternalEmitHelpers>,
    pub(crate) deferred_nodes: OrderedSet<P<'db, Node<'db>>>,
    pub(crate) identifier_check_nodes: Vec<P<'db, Node<'db>>>,
    pub(crate) local_jsx_namespace: Cell<&'db str>,
    pub(crate) local_jsx_fragment_namespace: Cell<&'db str>,
    pub(crate) local_jsx_factory: Cell<Option<P<'db, Node<'db>>>>,
    pub(crate) local_jsx_fragment_factory: Cell<Option<P<'db, Node<'db>>>>,
    pub(crate) jsx_fragment_type: Cell<Option<P<'db, Type<'db>>>>,
}

// Signature specific links

#[derive(Clone, Default)]
pub struct SignatureLinks<'db> {
    pub resolved_signature: Cell<Option<P<'db, Signature<'db>>>>, // Cached signature of signature node or call expression
    // Go keeps these in separate fields: effects belong to call/binary expressions, while decorator signatures
    // belong to the decorated declarations. Their node kinds never overlap, so they can share one handle.
    effects_or_decorator_signature: Cell<Option<P<'db, Signature<'db>>>>,
}

impl<'db> SignatureLinks<'db> {
    #[inline]
    pub(crate) fn effects_signature(
        &self,
        node: P<'db, Node<'db>>,
    ) -> &Cell<Option<P<'db, Signature<'db>>>> {
        debug_assert!(ast::is_call_expression(node) || ast::is_binary_expression(node));
        &self.effects_or_decorator_signature
    }

    #[inline]
    pub(crate) fn decorator_signature(
        &self,
        node: P<'db, Node<'db>>,
    ) -> &Cell<Option<P<'db, Signature<'db>>>> {
        // Invalid decorator parents still cache the `any_signature` sentinel before returning no signature.
        debug_assert!(!ast::is_call_expression(node) && !ast::is_binary_expression(node));
        &self.effects_or_decorator_signature
    }
}

// Two optional handles fit in one compressed arena slot, rather than rounding three handles up to 16 bytes.
#[cfg(target_pointer_width = "64")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(
        std::mem::size_of::<SignatureLinks>() == if tsrs_core::COMPRESSED_PTRS { 8 } else { 16 }
    );
};
#[cfg(target_pointer_width = "32")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<SignatureLinks>() == 8);
};

// Note that for types of different kinds, the numeric values of TypeFlags determine the order
// computed by the CompareTypes function and therefore the order of constituent types in union types.
// Since union type processing often bails out early when a result is known, it is important to order
// TypeFlags in increasing order of potential type complexity. In particular, indexed access and
// conditional types should sort last as those types are potentially recursive and possibly infinite.

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct TypeFlags: u32 {
        const None = 0;
        const Any = 1 << 0;
        const Unknown = 1 << 1;
        const Undefined = 1 << 2;
        const Null = 1 << 3;
        const Void = 1 << 4;
        const String = 1 << 5;
        const Number = 1 << 6;
        const BigInt = 1 << 7;
        const Boolean = 1 << 8;
        const ESSymbol = 1 << 9; // Type of symbol primitive introduced in ES6
        const StringLiteral = 1 << 10;
        const NumberLiteral = 1 << 11;
        const BigIntLiteral = 1 << 12;
        const BooleanLiteral = 1 << 13;
        const UniqueESSymbol = 1 << 14; // unique symbol
        const EnumLiteral = 1 << 15; // Always combined with StringLiteral, NumberLiteral, or Union
        const Enum = 1 << 16; // Numeric computed enum member value (must be right after EnumLiteral, see getSortOrderFlags)
        const NonPrimitive = 1 << 17; // intrinsic object type
        const Never = 1 << 18; // Never type
        const TypeParameter = 1 << 19; // Type parameter
        const Object = 1 << 20; // Object type
        const Index = 1 << 21; // keyof T
        const TemplateLiteral = 1 << 22; // Template literal type
        const StringMapping = 1 << 23; // Uppercase/Lowercase type
        const Substitution = 1 << 24; // Type parameter substitution
        const IndexedAccess = 1 << 25; // T[K]
        const Conditional = 1 << 26; // T extends U ? X : Y
        const Union = 1 << 27; // Union (T | U)
        const Intersection = 1 << 28; // Intersection (T & U)
        const Reserved1 = 1 << 29; // Used by union/intersection type construction
        const Reserved2 = 1 << 30; // Used by union/intersection type construction
        const Reserved3 = 1 << 31;

        const AnyOrUnknown = Self::Any.bits() | Self::Unknown.bits();
        const Nullable = Self::Undefined.bits() | Self::Null.bits();
        const Literal = Self::StringLiteral.bits() | Self::NumberLiteral.bits() | Self::BigIntLiteral.bits() | Self::BooleanLiteral.bits();
        const Unit = Self::Enum.bits() | Self::Literal.bits() | Self::UniqueESSymbol.bits() | Self::Nullable.bits();
        const Freshable = Self::Enum.bits() | Self::Literal.bits();
        const StringOrNumberLiteral = Self::StringLiteral.bits() | Self::NumberLiteral.bits();
        const StringOrNumberLiteralOrUnique = Self::StringLiteral.bits() | Self::NumberLiteral.bits() | Self::UniqueESSymbol.bits();
        const DefinitelyFalsy = Self::StringLiteral.bits() | Self::NumberLiteral.bits() | Self::BigIntLiteral.bits() | Self::BooleanLiteral.bits() | Self::Void.bits() | Self::Undefined.bits() | Self::Null.bits();
        const PossiblyFalsy = Self::DefinitelyFalsy.bits() | Self::String.bits() | Self::Number.bits() | Self::BigInt.bits() | Self::Boolean.bits();
        const Intrinsic = Self::Any.bits() | Self::Unknown.bits() | Self::String.bits() | Self::Number.bits() | Self::BigInt.bits() | Self::ESSymbol.bits() | Self::Void.bits() | Self::Undefined.bits() | Self::Null.bits() | Self::Never.bits() | Self::NonPrimitive.bits();
        const StringLike = Self::String.bits() | Self::StringLiteral.bits() | Self::TemplateLiteral.bits() | Self::StringMapping.bits();
        const NumberLike = Self::Number.bits() | Self::NumberLiteral.bits() | Self::Enum.bits();
        const BigIntLike = Self::BigInt.bits() | Self::BigIntLiteral.bits();
        const BooleanLike = Self::Boolean.bits() | Self::BooleanLiteral.bits();
        const EnumLike = Self::Enum.bits() | Self::EnumLiteral.bits();
        const ESSymbolLike = Self::ESSymbol.bits() | Self::UniqueESSymbol.bits();
        const VoidLike = Self::Void.bits() | Self::Undefined.bits();
        const Primitive = Self::StringLike.bits() | Self::NumberLike.bits() | Self::BigIntLike.bits() | Self::BooleanLike.bits() | Self::EnumLike.bits() | Self::ESSymbolLike.bits() | Self::VoidLike.bits() | Self::Null.bits();
        const DefinitelyNonNullable = Self::StringLike.bits() | Self::NumberLike.bits() | Self::BigIntLike.bits() | Self::BooleanLike.bits() | Self::EnumLike.bits() | Self::ESSymbolLike.bits() | Self::Object.bits() | Self::NonPrimitive.bits();
        const DisjointDomains = Self::NonPrimitive.bits() | Self::StringLike.bits() | Self::NumberLike.bits() | Self::BigIntLike.bits() | Self::BooleanLike.bits() | Self::ESSymbolLike.bits() | Self::VoidLike.bits() | Self::Null.bits();
        const UnionOrIntersection = Self::Union.bits() | Self::Intersection.bits();
        const StructuredType = Self::Object.bits() | Self::Union.bits() | Self::Intersection.bits();
        const TypeVariable = Self::TypeParameter.bits() | Self::IndexedAccess.bits();
        const InstantiableNonPrimitive = Self::TypeVariable.bits() | Self::Conditional.bits() | Self::Substitution.bits();
        const InstantiablePrimitive = Self::Index.bits() | Self::TemplateLiteral.bits() | Self::StringMapping.bits();
        const Instantiable = Self::InstantiableNonPrimitive.bits() | Self::InstantiablePrimitive.bits();
        const StructuredOrInstantiable = Self::StructuredType.bits() | Self::Instantiable.bits();
        const ObjectFlagsType = Self::Any.bits() | Self::Nullable.bits() | Self::Never.bits() | Self::Object.bits() | Self::Union.bits() | Self::Intersection.bits();
        const Simplifiable = Self::IndexedAccess.bits() | Self::Conditional.bits() | Self::Index.bits();
        const Singleton = Self::Any.bits() | Self::Unknown.bits() | Self::String.bits() | Self::Number.bits() | Self::Boolean.bits() | Self::BigInt.bits() | Self::ESSymbol.bits() | Self::Void.bits() | Self::Undefined.bits() | Self::Null.bits() | Self::Never.bits() | Self::NonPrimitive.bits();
        // 'TypeFlagsNarrowable' types are types where narrowing actually narrows.
        // This *should* be every type other than null, undefined, void, and never
        const Narrowable = Self::Any.bits() | Self::Unknown.bits() | Self::StructuredOrInstantiable.bits() | Self::StringLike.bits() | Self::NumberLike.bits() | Self::BigIntLike.bits() | Self::BooleanLike.bits() | Self::ESSymbol.bits() | Self::UniqueESSymbol.bits() | Self::NonPrimitive.bits();
        // The following flags are aggregated during union and intersection type construction
        const IncludesMask = Self::Any.bits() | Self::Unknown.bits() | Self::Primitive.bits() | Self::Never.bits() | Self::Object.bits() | Self::Union.bits() | Self::Intersection.bits() | Self::NonPrimitive.bits() | Self::TemplateLiteral.bits() | Self::StringMapping.bits();
        // The following flags are used for different purposes during union and intersection type construction
        const IncludesMissingType = Self::TypeParameter.bits();
        const IncludesNonWideningType = Self::Index.bits();
        const IncludesWildcard = Self::IndexedAccess.bits();
        const IncludesEmptyObject = Self::Conditional.bits();
        const IncludesInstantiable = Self::Substitution.bits();
        const IncludesConstrainedTypeVariable = Self::Reserved1.bits();
        const IncludesError = Self::Reserved2.bits();
        const NotPrimitiveUnion = Self::Any.bits() | Self::Unknown.bits() | Self::Void.bits() | Self::Never.bits() | Self::Object.bits() | Self::Intersection.bits() | Self::IncludesInstantiable.bits();
    }
}

static TYPE_FLAG_NAMES: [(TypeFlags, &str); 29] = [
    (TypeFlags::Any, "Any"),
    (TypeFlags::Unknown, "Unknown"),
    (TypeFlags::Undefined, "Undefined"),
    (TypeFlags::Null, "Null"),
    (TypeFlags::Void, "Void"),
    (TypeFlags::String, "String"),
    (TypeFlags::Number, "Number"),
    (TypeFlags::BigInt, "BigInt"),
    (TypeFlags::Boolean, "Boolean"),
    (TypeFlags::ESSymbol, "ESSymbol"),
    (TypeFlags::StringLiteral, "StringLiteral"),
    (TypeFlags::NumberLiteral, "NumberLiteral"),
    (TypeFlags::BigIntLiteral, "BigIntLiteral"),
    (TypeFlags::BooleanLiteral, "BooleanLiteral"),
    (TypeFlags::UniqueESSymbol, "UniqueESSymbol"),
    (TypeFlags::EnumLiteral, "EnumLiteral"),
    (TypeFlags::Enum, "Enum"),
    (TypeFlags::NonPrimitive, "NonPrimitive"),
    (TypeFlags::Never, "Never"),
    (TypeFlags::TypeParameter, "TypeParameter"),
    (TypeFlags::Object, "Object"),
    (TypeFlags::Index, "Index"),
    (TypeFlags::TemplateLiteral, "TemplateLiteral"),
    (TypeFlags::StringMapping, "StringMapping"),
    (TypeFlags::Substitution, "Substitution"),
    (TypeFlags::IndexedAccess, "IndexedAccess"),
    (TypeFlags::Conditional, "Conditional"),
    (TypeFlags::Union, "Union"),
    (TypeFlags::Intersection, "Intersection"),
];

/// `FormatTypeFlags` returns the individual flag names as a slice of strings.
fn format_type_flags<'db>(flags: TypeFlags) -> Vec<&'db str> {
    let mut result = Vec::with_capacity(flags.bits().count_ones() as usize);
    result.extend(
        TYPE_FLAG_NAMES.iter().filter_map(
            |(flag, name)| {
                if flags.intersects(*flag) { Some(*name) } else { None }
            },
        ),
    );
    if result.is_empty() {
        result.push("None");
    }
    result
}

/// Go `TypeFlags.String()`: a pipe-separated string of flag names.
impl fmt::Display for TypeFlags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&format_type_flags(*self).join("|"))
    }
}

/// Go `VarianceFlags.String()`.
impl fmt::Display for VarianceFlags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let variance = *self & VarianceFlags::VarianceMask;
        let mut result = String::from(if variance == VarianceFlags::Invariant {
            "in out"
        } else if variance == VarianceFlags::Bivariant {
            "[bivariant]"
        } else if variance == VarianceFlags::Contravariant {
            "in"
        } else if variance == VarianceFlags::Covariant {
            "out"
        } else if variance == VarianceFlags::Independent {
            "[independent]"
        } else {
            ""
        });
        if self.intersects(VarianceFlags::Unmeasurable) {
            result.push_str(" (unmeasurable)");
        } else if self.intersects(VarianceFlags::Unreliable) {
            result.push_str(" (unreliable)");
        }
        f.write_str(&result)
    }
}

// Types included in TypeFlags.ObjectFlagsType have an objectFlags property. Some ObjectFlags
// are specific to certain types and reuse the same bit position. Those ObjectFlags require a check
// for a certain TypeFlags value to determine their meaning.
bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct ObjectFlags: u32 {
        const None = 0;
        const Class = 1 << 0; // Class
        const Interface = 1 << 1; // Interface
        const Reference = 1 << 2; // Generic type reference
        const Tuple = 1 << 3; // Synthesized generic tuple type
        const Anonymous = 1 << 4; // Anonymous
        const Mapped = 1 << 5; // Mapped
        const Instantiated = 1 << 6; // Instantiated anonymous or mapped type
        const ObjectLiteral = 1 << 7; // Originates in an object literal
        const EvolvingArray = 1 << 8; // Evolving array type
        const ObjectLiteralPatternWithComputedProperties = 1 << 9; // Object literal pattern with computed properties
        const ReverseMapped = 1 << 10; // Object contains a property from a reverse-mapped type
        const JsxAttributes = 1 << 11; // Jsx attributes type
        const JSLiteral = 1 << 12; // Object type declared in JS - disables errors on read/write of nonexisting members
        const FreshLiteral = 1 << 13; // Fresh object literal
        const ArrayLiteral = 1 << 14; // Originates in an array literal
        const PrimitiveUnion = 1 << 15; // Union of only primitive types
        const ContainsWideningType = 1 << 16; // Type is or contains undefined or null widening type
        const ContainsObjectOrArrayLiteral = 1 << 17; // Type is or contains object literal type
        const NonInferrableType = 1 << 18; // Type is or contains anyFunctionType or silentNeverType
        const CouldContainTypeVariablesComputed = 1 << 19; // CouldContainTypeVariables flag has been computed
        const CouldContainTypeVariables = 1 << 20; // Type could contain a type variable
        const MembersResolved = 1 << 21; // Members have been resolved

        const ClassOrInterface = Self::Class.bits() | Self::Interface.bits();
        const RequiresWidening = Self::ContainsWideningType.bits() | Self::ContainsObjectOrArrayLiteral.bits();
        const PropagatingFlags = Self::ContainsWideningType.bits() | Self::ContainsObjectOrArrayLiteral.bits() | Self::NonInferrableType.bits();
        const InstantiatedMapped = Self::Mapped.bits() | Self::Instantiated.bits();
        // Object flags that uniquely identify the kind of ObjectType
        const ObjectTypeKindMask = Self::ClassOrInterface.bits() | Self::Reference.bits() | Self::Tuple.bits() | Self::Anonymous.bits() | Self::Mapped.bits() | Self::ReverseMapped.bits() | Self::EvolvingArray.bits() | Self::InstantiationExpressionType.bits() | Self::SingleSignatureType.bits();
        // Flags that require TypeFlags.Object
        const ContainsSpread = 1 << 22; // Object literal contains spread operation
        const ObjectRestType = 1 << 23; // Originates in object rest declaration
        const InstantiationExpressionType = 1 << 24; // Originates in instantiation expression
        const SingleSignatureType = 1 << 25; // A single signature type extracted from a potentially broader type
        const IsClassInstanceClone = 1 << 26; // Type is a clone of a class instance type
        // Flags that require TypeFlags.Object and ObjectFlags.Reference
        const IdenticalBaseTypeCalculated = 1 << 27; // has had `getSingleBaseForNonAugmentingSubtype` invoked on it already
        const IdenticalBaseTypeExists = 1 << 28; // has a defined cachedEquivalentBaseType member (tsrs: the `EquivalentBaseType` entry in `cached_types`; read before the map is probed)
        const FromTypeNode = 1 << 29; // Originates in resolution of AST type node
        // Flags that require TypeFlags.UnionOrIntersection or TypeFlags.Substitution
        const IsGenericTypeComputed = 1 << 22; // IsGenericObjectType flag has been computed
        const IsGenericObjectType = 1 << 23; // Union or intersection contains generic object type
        const IsGenericIndexType = 1 << 24; // Union or intersection contains generic index type
        const IsGenericType = Self::IsGenericObjectType.bits() | Self::IsGenericIndexType.bits();
        // Flags that require TypeFlags.Union
        const ContainsIntersections = 1 << 25; // Union contains intersections
        const IsUnknownLikeUnionComputed = 1 << 26; // IsUnknownLikeUnion flag has been computed
        const IsUnknownLikeUnion = 1 << 27; // Union of null, undefined, and empty object type
        const IsUniformEnumComputed = 1 << 28; // IsUniformEnum flag has been computed
        const IsUniformEnum = 1 << 29; // Union contains uniform literal types
        // Flags that require TypeFlags.Intersection
        const IsNeverIntersectionComputed = 1 << 25; // IsNeverLike flag has been computed
        const IsNeverIntersection = 1 << 26; // Intersection reduces to never
        const IsConstrainedTypeVariable = 1 << 27; // T & C, where T's constraint and C are primitives, object, or {}
        // tsrs-only, intersections: shouldNormalizeIntersection memoized (its answer depends only on the constituents).
        const ShouldNormalizeComputed = 1 << 30;
        const ShouldNormalize = 1 << 31;
        // tsrs-only, unions: every constituent is a string, number, bigint, boolean, enum, symbol, object or
        // non-primitive kind (no nullable, void, intersection or instantiable constituent), so the union has no
        // nullability type fact and `get_type_facts_worker` answers those without the walk. Set by
        // `get_union_type_from_sorted_list` from the constituents (`new_type` drops the bit, see `WeakTypeMemo`).
        const NonNullableUnion = 1 << 30;
        // tsrs-only, object types: isWeakType memoized; cleared with MembersResolved (`WeakTypeMemo`).
        const IsWeakTypeComputed = 1 << 30;
        const IsWeakType = 1 << 31;
        const WeakTypeMemo = Self::IsWeakTypeComputed.bits() | Self::IsWeakType.bits(); // also the intersection memo and union summary bits: new_type drops them
    }
}

// TypeAlias

#[derive(Default)]
pub struct TypeAlias<'db> {
    pub(crate) symbol: Option<P<'db, Symbol<'db>>>,
    pub(crate) type_arguments: ThinSliceCell<'db, P<'db, Type<'db>>>,
}

impl<'db> TypeAlias<'db> {
    #[inline]
    pub fn symbol(&self) -> Option<P<'db, Symbol<'db>>> {
        self.symbol
    }
    #[inline]
    pub fn type_arguments(&self) -> &'db [P<'db, Type<'db>>] {
        self.type_arguments.get()
    }
}

/// The alias argument of the type constructors that look up a cache before they create a type (union,
/// intersection, indexed access, object type instantiation; Go passes a `*TypeAlias`).
///
/// `Pending` is an instantiated alias (Go's `instantiateTypeAlias` result) that is allocated only when a type
/// is created with it: the cache key needs only its symbol and type arguments, and most calls return a cached
/// type (on the private monorepo 1.79M of the 2.34M instantiated aliases were dropped that way). A pending
/// alias is allocated at most once, so every type created with it shares one `TypeAlias`, as before.
#[derive(Clone, Copy, Default)]
pub enum AliasArg<'db, 'a> {
    #[default]
    None,
    Some(P<'db, TypeAlias<'db>>),
    /// Tag a declared enum union before it enters the union cache.
    DeclaredEnum(P<'db, TypeAlias<'db>>),
    Pending(&'a PendingTypeAlias<'db>),
}

pub struct PendingTypeAlias<'db> {
    pub(crate) symbol: Option<P<'db, Symbol<'db>>>,
    pub(crate) type_arguments: Vec<P<'db, Type<'db>>>,
    alias: tsrs_core::SharedCell<Option<P<'db, TypeAlias<'db>>>>,
}

impl<'db> PendingTypeAlias<'db> {
    #[inline]
    pub(crate) fn new(
        symbol: Option<P<'db, Symbol<'db>>>,
        type_arguments: Vec<P<'db, Type<'db>>>,
    ) -> PendingTypeAlias<'db> {
        PendingTypeAlias { symbol, type_arguments, alias: tsrs_core::SharedCell::new(None) }
    }
}

impl<'db> From<Option<P<'db, TypeAlias<'db>>>> for AliasArg<'db, '_> {
    #[inline]
    fn from(alias: Option<P<'db, TypeAlias<'db>>>) -> Self {
        alias.map_or(AliasArg::None, AliasArg::Some)
    }
}

impl<'db, 'a> AliasArg<'db, 'a> {
    /// `alias` if given, else the pending one (Go: `if alias == nil { alias = c.instantiateTypeAlias(...) }`).
    #[inline]
    pub(crate) fn given_or_pending(
        alias: Option<P<'db, TypeAlias<'db>>>,
        pending: Option<&'a PendingTypeAlias<'db>>,
    ) -> AliasArg<'db, 'a> {
        match (alias, pending) {
            (Some(alias), _) => AliasArg::Some(alias),
            (None, Some(pending)) => AliasArg::Pending(pending),
            (None, None) => AliasArg::None,
        }
    }

    #[inline]
    pub(crate) fn is_none(self) -> bool {
        matches!(self, AliasArg::None)
    }

    /// The alias to store in a created type: a pending alias is allocated on the first call.
    #[inline]
    pub(crate) fn alias(self, db: crate::CheckerDb<'db>) -> Option<P<'db, TypeAlias<'db>>> {
        match self {
            AliasArg::None => None,
            AliasArg::Some(a) | AliasArg::DeclaredEnum(a) => Some(a),
            AliasArg::Pending(p) => Some(p.alias.get().unwrap_or_else(|| {
                let a = P::new(
                    db,
                    TypeAlias {
                        symbol: p.symbol,
                        type_arguments: ThinSliceCell::new(db, alloc_slice(db, &p.type_arguments)),
                    },
                );
                p.alias.set(Some(a));
                a
            })),
        }
    }
}

/// Go's nil-receiver `(*TypeAlias).Symbol()` / `TypeArguments()`: `t.alias().symbol()` works on `Option<P<TypeAlias>>`.
pub trait TypeAliasOptExt<'db> {
    fn symbol(self) -> Option<P<'db, Symbol<'db>>>;
    fn type_arguments(self) -> &'db [P<'db, Type<'db>>];
}

impl<'db> TypeAliasOptExt<'db> for Option<P<'db, TypeAlias<'db>>> {
    #[inline]
    fn symbol(self) -> Option<P<'db, Symbol<'db>>> {
        self?.symbol
    }
    #[inline]
    fn type_arguments(self) -> &'db [P<'db, Type<'db>>] {
        self.map_or(&[], |a| a.type_arguments.get())
    }
}

// Type
//
// Attach the payload directly to the header. The type's symbol and alias
// are shared by all variants and fit alongside the flags without a body link.
#[derive(ref_cast::RefCast)]
#[repr(transparent)]
pub struct Type<'db>(payload::Header<'db>);

pub struct TypeFields<'db> {
    flags: TypeFlags,
    object_flags: tsrs_core::SharedCell<ObjectFlags>,
    pub id: TypeId,
    alias: tsrs_core::SharedCell<Option<P<'db, TypeAlias<'db>>>>,
    symbol: tsrs_core::SharedCell<Option<P<'db, Symbol<'db>>>>,
}
impl<'db> std::ops::Deref for Type<'db> {
    type Target = TypeFields<'db>;
    #[inline]
    fn deref(&self) -> &Self::Target {
        self.0.fields()
    }
}
const _: () = assert!(
    std::mem::size_of::<Type>() == if std::mem::size_of::<P<Type>>() == 4 { 24 } else { 40 }
);

pub(crate) mod payload {
    use super::*;
    use tsrs_core::ptr::record;
    pub struct Family<'db>(std::marker::PhantomData<&'db ()>);
    impl<'db> record::Family for Family<'db> {
        const BITS: u8 = 5;
        type Tree = (
            (
                (
                    (
                        (record::Leaf<IntrinsicType<'db>>, record::Leaf<LiteralType<'db>>),
                        (record::Leaf<UniqueESSymbolType<'db>>, record::Leaf<ObjectType<'db>>),
                    ),
                    (
                        (record::Leaf<TypeReference<'db>>, record::Leaf<InterfaceType<'db>>),
                        (
                            record::Leaf<TupleType<'db>>,
                            record::Leaf<InstantiationExpressionType<'db>>,
                        ),
                    ),
                ),
                (
                    (
                        (record::Leaf<MappedType<'db>>, record::Leaf<ReverseMappedType<'db>>),
                        (record::Leaf<EvolvingArrayType<'db>>, record::Leaf<UnionType<'db>>),
                    ),
                    (
                        (record::Leaf<IntersectionType<'db>>, record::Leaf<TypeParameter<'db>>),
                        (record::Leaf<IndexType<'db>>, record::Leaf<IndexedAccessType<'db>>),
                    ),
                ),
            ),
            (
                (
                    (
                        (
                            record::Leaf<TemplateLiteralType<'db>>,
                            record::Leaf<StringMappingType<'db>>,
                        ),
                        (record::Leaf<SubstitutionType<'db>>, record::Leaf<ConditionalType<'db>>),
                    ),
                    (),
                ),
                (),
            ),
        );
    }
    type Label = record::Choice<TypeDataTag>;
    pub type Header<'db> = record::Record<Family<'db>, TypeFields<'db>, Label>;
    pub type Block<'db, D> = record::Block<Family<'db>, TypeFields<'db>, Label, D>;

    pub struct Distribution(pub(super) bool);
    pub trait Sealed<'db> {
        fn into_type(
            self,
            db: crate::CheckerDb<'db>,
            flags: TypeFlags,
            object_flags: ObjectFlags,
            id: TypeId,
            distributed: Distribution,
        ) -> P<'db, Type<'db>>;
    }
}

/// A concrete record in the semantic type graph.
pub trait TypePayload<'db>: payload::Sealed<'db> + Send + Sync + Sized + 'db {
    const TAG: TypeDataTag;
}

macro_rules! type_payloads {
    ($($tag:ident => $record:ident [$($branch:tt)+],)+) => {
        #[repr(u8)]
        #[derive(Clone, Copy, PartialEq, Eq, Debug, zerocopy::IntoBytes, zerocopy::Immutable)]
        pub enum TypeDataTag {
            $($tag = $record::<'static>::PATH.index(),)+
        }
        #[derive(Clone, Copy)]
        pub enum TypeData<'db,'a> { $($tag(&'a $record<'db>),)+ }
        $(
            impl<'db> $record<'db> {
                const PATH: tsrs_core::ptr::record::Variant<payload::Family<'db>,Self> =
                    tsrs_core::ptr::record::Path::<payload::Family<'db>,_>::root()$(.split().$branch)+;
            }
            impl<'db> payload::Sealed<'db> for $record<'db> {
                #[inline]
                fn into_type(self,db:crate::CheckerDb<'db>,flags: TypeFlags,object_flags: ObjectFlags,id:TypeId,distributed:payload::Distribution)->P<'db,Type<'db>> {
                    use crate::storage::CheckerRecord;
                    use ref_cast::RefCast;
                    let fields = TypeFields {
                        flags, id,
                        object_flags: tsrs_core::SharedCell::new(object_flags),
                        alias: Default::default(),
                        symbol: Default::default(),
                    };
                    let label = tsrs_core::ptr::record::Choice { kind:Self::TAG, flag:distributed.0 };
                    let block=Self::PATH.pack(fields,label,self);
                    let header=block.allocate(&payload::Block::<Self>::writer(db));
                    header.handle(Type::ref_cast(header))
                }
            }
            impl<'db> TypePayload<'db> for $record<'db> {
                const TAG: TypeDataTag = TypeDataTag::$tag;
            }
        )+
        impl<'db> Type<'db> {
            #[inline]
            pub fn data(&self) -> TypeData<'db,'_> {
                match self.data_tag() {
                    $(TypeDataTag::$tag=>TypeData::$tag(self.0.payload($record::PATH)),)+
                }
            }
            #[inline]
            pub fn data_tag(&self)->TypeDataTag { self.0.label().kind }
            #[inline]
            pub(crate) fn is_distributed(&self)->bool {self.0.label().flag}
        }
    };
}

type_payloads! {
    Intrinsic => IntrinsicType [0 0 0 0 0],
    Literal => LiteralType [0 0 0 0 1],
    UniqueESSymbol => UniqueESSymbolType [0 0 0 1 0],
    Object => ObjectType [0 0 0 1 1],
    TypeReference => TypeReference [0 0 1 0 0],
    Interface => InterfaceType [0 0 1 0 1],
    Tuple => TupleType [0 0 1 1 0],
    InstantiationExpression => InstantiationExpressionType [0 0 1 1 1],
    Mapped => MappedType [0 1 0 0 0],
    ReverseMapped => ReverseMappedType [0 1 0 0 1],
    EvolvingArray => EvolvingArrayType [0 1 0 1 0],
    Union => UnionType [0 1 0 1 1],
    Intersection => IntersectionType [0 1 1 0 0],
    TypeParameter => TypeParameter [0 1 1 0 1],
    Index => IndexType [0 1 1 1 0],
    IndexedAccess => IndexedAccessType [0 1 1 1 1],
    TemplateLiteral => TemplateLiteralType [1 0 0 0 0],
    StringMapping => StringMappingType [1 0 0 0 1],
    Substitution => SubstitutionType [1 0 0 1 0],
    Conditional => ConditionalType [1 0 0 1 1],
}

impl<'db> Type<'db> {
    /// The concrete payload determines the variant independently of the semantic flags.
    #[inline]
    pub fn alloc<T: TypePayload<'db>>(
        db: crate::CheckerDb<'db>,
        flags: TypeFlags,
        object_flags: ObjectFlags,
        id: TypeId,
        data: T,
    ) -> P<'db, Type<'db>> {
        data.into_type(db, flags, object_flags, id, payload::Distribution(false))
    }

    pub(crate) fn alloc_distributed_parameter(
        db: crate::CheckerDb<'db>,
        id: TypeId,
        source: P<'db, Type<'db>>,
    ) -> P<'db, Type<'db>> {
        let data = TypeParameter::default();
        data.constraint.set(Some(source));
        let t = payload::Sealed::into_type(
            data,
            db,
            TypeFlags::TypeParameter,
            ObjectFlags::None,
            id,
            payload::Distribution(true),
        );
        t.set_symbol(source.symbol());
        t
    }

    #[inline]
    pub fn id(&self) -> TypeId {
        self.id
    }

    #[inline]
    pub fn flags(&self) -> TypeFlags {
        self.flags
    }

    #[inline]
    pub fn object_flags(&self) -> ObjectFlags {
        self.object_flags.get()
    }

    /// Read this checker's lazy flags in addition to the flags present at
    /// publication. The dirty bitmap uses the address of the flag word, while
    /// the per-checker overlay is indexed by the owning type's ID.
    #[inline]
    pub(crate) fn object_flags_lazy(&self) -> ObjectFlags {
        let flags = self.object_flags();
        if !tsrs_core::sharedgraph::dirty(std::ptr::from_ref(&self.object_flags).addr()) {
            return flags;
        }
        self.frozen_object_flags(flags)
    }

    #[cold]
    #[inline(never)]
    fn frozen_object_flags(&self, seed: ObjectFlags) -> ObjectFlags {
        match tsrs_core::sharedgraph::current_id_word(self.id.0) {
            Some(w) => ObjectFlags::from_bits_retain(w as u32),
            None => seed,
        }
    }

    #[inline]
    pub(crate) fn set_object_flags(&self, flags: ObjectFlags) {
        if tsrs_core::sharedgraph::frozen(self) {
            tsrs_core::sharedgraph::set_id_word_frozen(
                std::ptr::from_ref(&self.object_flags).addr(),
                self.id.0,
                flags.bits() as u64,
            );
            return;
        }
        self.object_flags.set(flags);
    }

    // Casts for concrete struct types

    #[inline]
    pub fn as_intrinsic_type(&self) -> &IntrinsicType<'db> {
        self.0.payload::<IntrinsicType>(IntrinsicType::PATH)
    }
    #[inline]
    pub fn as_literal_type(&self) -> &LiteralType<'db> {
        self.0.payload::<LiteralType>(LiteralType::PATH)
    }
    #[inline]
    pub fn as_unique_es_symbol_type(&self) -> &UniqueESSymbolType<'db> {
        self.0.payload::<UniqueESSymbolType>(UniqueESSymbolType::PATH)
    }
    #[inline]
    pub fn as_tuple_type(&self) -> &TupleType<'db> {
        self.0.payload::<TupleType>(TupleType::PATH)
    }
    #[inline]
    pub fn as_instantiation_expression_type(&self) -> &InstantiationExpressionType<'db> {
        self.0.payload::<InstantiationExpressionType>(InstantiationExpressionType::PATH)
    }
    #[inline]
    pub fn as_mapped_type(&self) -> &MappedType<'db> {
        self.0.payload::<MappedType>(MappedType::PATH)
    }
    #[inline]
    pub fn as_reverse_mapped_type(&self) -> &ReverseMappedType<'db> {
        self.0.payload::<ReverseMappedType>(ReverseMappedType::PATH)
    }
    #[inline]
    pub fn as_evolving_array_type(&self) -> &EvolvingArrayType<'db> {
        self.0.payload::<EvolvingArrayType>(EvolvingArrayType::PATH)
    }
    #[inline]
    pub fn as_type_parameter(&self) -> &TypeParameter<'db> {
        self.0.payload::<TypeParameter>(TypeParameter::PATH)
    }
    #[inline]
    pub fn as_union_type(&self) -> &UnionType<'db> {
        self.0.payload::<UnionType>(UnionType::PATH)
    }
    #[inline]
    pub fn as_intersection_type(&self) -> &IntersectionType<'db> {
        self.0.payload::<IntersectionType>(IntersectionType::PATH)
    }
    #[inline]
    pub fn as_index_type(&self) -> &IndexType<'db> {
        self.0.payload::<IndexType>(IndexType::PATH)
    }
    #[inline]
    pub fn as_indexed_access_type(&self) -> &IndexedAccessType<'db> {
        self.0.payload::<IndexedAccessType>(IndexedAccessType::PATH)
    }
    #[inline]
    pub fn as_template_literal_type(&self) -> &TemplateLiteralType<'db> {
        self.0.payload::<TemplateLiteralType>(TemplateLiteralType::PATH)
    }
    #[inline]
    pub fn as_string_mapping_type(&self) -> &StringMappingType<'db> {
        self.0.payload::<StringMappingType>(StringMappingType::PATH)
    }
    #[inline]
    pub fn as_substitution_type(&self) -> &SubstitutionType<'db> {
        self.0.payload::<SubstitutionType>(SubstitutionType::PATH)
    }
    #[inline]
    pub fn as_conditional_type(&self) -> &ConditionalType<'db> {
        self.0.payload::<ConditionalType>(ConditionalType::PATH)
    }

    // Casts for embedded struct types. `as_*` panics where Go would return nil; `try_as_*` mirrors Go's nil result.

    #[inline]
    pub fn as_structured_type(&self) -> &StructuredType<'db> {
        self.try_as_structured_type().expect("as_structured_type: wrong type data")
    }
    #[inline]
    pub fn as_object_type(&self) -> &ObjectType<'db> {
        self.try_as_object_type().expect("as_object_type: wrong type data")
    }
    #[inline]
    pub fn as_type_reference(&self) -> &TypeReference<'db> {
        self.try_as_type_reference().expect("as_type_reference: wrong type data")
    }
    #[inline]
    pub fn as_interface_type(&self) -> &InterfaceType<'db> {
        self.try_as_interface_type().expect("as_interface_type: wrong type data")
    }
    #[inline]
    pub fn as_union_or_intersection_type(&self) -> &UnionOrIntersectionType<'db> {
        self.try_as_union_or_intersection_type()
            .expect("as_union_or_intersection_type: wrong type data")
    }
    #[inline]
    pub fn try_as_constrained_type(&self) -> Option<&ConstrainedType<'db>> {
        Some(match self.data_tag() {
            TypeDataTag::TypeParameter => self.0.payload::<TypeParameter>(TypeParameter::PATH),
            TypeDataTag::Index => self.0.payload::<IndexType>(IndexType::PATH),
            TypeDataTag::IndexedAccess => {
                self.0.payload::<IndexedAccessType>(IndexedAccessType::PATH)
            }
            TypeDataTag::TemplateLiteral => {
                self.0.payload::<TemplateLiteralType>(TemplateLiteralType::PATH)
            }
            TypeDataTag::StringMapping => {
                self.0.payload::<StringMappingType>(StringMappingType::PATH)
            }
            TypeDataTag::Substitution => self.0.payload::<SubstitutionType>(SubstitutionType::PATH),
            TypeDataTag::Conditional => self.0.payload::<ConditionalType>(ConditionalType::PATH),
            _ => return None,
        })
    }
    #[inline]
    pub fn try_as_structured_type(&self) -> Option<&StructuredType<'db>> {
        Some(match self.data_tag() {
            TypeDataTag::Object => self.0.payload::<ObjectType>(ObjectType::PATH),
            TypeDataTag::TypeReference => self.0.payload::<TypeReference>(TypeReference::PATH),
            TypeDataTag::Interface => self.0.payload::<InterfaceType>(InterfaceType::PATH),
            TypeDataTag::Tuple => self.0.payload::<TupleType>(TupleType::PATH),
            TypeDataTag::InstantiationExpression => {
                self.0.payload::<InstantiationExpressionType>(InstantiationExpressionType::PATH)
            }
            TypeDataTag::Mapped => self.0.payload::<MappedType>(MappedType::PATH),
            TypeDataTag::ReverseMapped => {
                self.0.payload::<ReverseMappedType>(ReverseMappedType::PATH)
            }
            TypeDataTag::EvolvingArray => {
                self.0.payload::<EvolvingArrayType>(EvolvingArrayType::PATH)
            }
            TypeDataTag::Union => self.0.payload::<UnionType>(UnionType::PATH),
            TypeDataTag::Intersection => self.0.payload::<IntersectionType>(IntersectionType::PATH),
            _ => return None,
        })
    }
    #[inline]
    pub fn try_as_object_type(&self) -> Option<&ObjectType<'db>> {
        Some(match self.data_tag() {
            TypeDataTag::Object => self.0.payload::<ObjectType>(ObjectType::PATH),
            TypeDataTag::TypeReference => self.0.payload::<TypeReference>(TypeReference::PATH),
            TypeDataTag::Interface => self.0.payload::<InterfaceType>(InterfaceType::PATH),
            TypeDataTag::Tuple => self.0.payload::<TupleType>(TupleType::PATH),
            TypeDataTag::InstantiationExpression => {
                self.0.payload::<InstantiationExpressionType>(InstantiationExpressionType::PATH)
            }
            TypeDataTag::Mapped => self.0.payload::<MappedType>(MappedType::PATH),
            TypeDataTag::ReverseMapped => {
                self.0.payload::<ReverseMappedType>(ReverseMappedType::PATH)
            }
            TypeDataTag::EvolvingArray => {
                self.0.payload::<EvolvingArrayType>(EvolvingArrayType::PATH)
            }
            _ => return None,
        })
    }
    #[inline]
    pub fn try_as_type_reference(&self) -> Option<&TypeReference<'db>> {
        Some(match self.data_tag() {
            TypeDataTag::TypeReference => self.0.payload::<TypeReference>(TypeReference::PATH),
            TypeDataTag::Interface => self.0.payload::<InterfaceType>(InterfaceType::PATH),
            TypeDataTag::Tuple => self.0.payload::<TupleType>(TupleType::PATH),
            _ => return None,
        })
    }
    #[inline]
    pub fn try_as_interface_type(&self) -> Option<&InterfaceType<'db>> {
        Some(match self.data_tag() {
            TypeDataTag::Interface => self.0.payload::<InterfaceType>(InterfaceType::PATH),
            TypeDataTag::Tuple => self.0.payload::<TupleType>(TupleType::PATH),
            _ => return None,
        })
    }
    #[inline]
    pub fn try_as_union_or_intersection_type(&self) -> Option<&UnionOrIntersectionType<'db>> {
        Some(match self.data_tag() {
            TypeDataTag::Union => self.0.payload::<UnionType>(UnionType::PATH),
            TypeDataTag::Intersection => self.0.payload::<IntersectionType>(IntersectionType::PATH),
            _ => return None,
        })
    }

    // Common accessors

    #[inline]
    pub fn target(&self) -> Option<P<'db, Type<'db>>> {
        let flags = self.flags;
        if flags.intersects(TypeFlags::Object) {
            return self.as_object_type().target.get();
        }
        if flags.intersects(TypeFlags::TypeParameter) {
            return self.as_type_parameter().target.get();
        }
        if flags.intersects(TypeFlags::Index) {
            return self.as_index_type().target;
        }
        if flags.intersects(TypeFlags::StringMapping) {
            return self.as_string_mapping_type().target;
        }
        panic!("Unhandled case in Type.Target")
    }

    /// `target()` of an object type, without the flag dispatch (`target()` is out of line at most call sites).
    #[inline]
    pub(crate) fn object_target(&self) -> Option<P<'db, Type<'db>>> {
        self.as_object_type().target.get()
    }

    #[inline]
    pub(crate) fn mapper(&self) -> Option<P<'db, TypeMapper<'db>>> {
        let flags = self.flags;
        if flags.intersects(TypeFlags::Object) {
            return self.as_object_type().mapper.get();
        }
        if flags.intersects(TypeFlags::TypeParameter) {
            return self.as_type_parameter().mapper.get();
        }
        if flags.intersects(TypeFlags::Conditional) {
            return self.as_conditional_type().mapper.get();
        }
        panic!("Unhandled case in Type.Mapper")
    }

    #[inline]
    pub fn types(&self) -> &'db [P<'db, Type<'db>>] {
        match self.data_tag() {
            TypeDataTag::Union => self.0.payload::<UnionType>(UnionType::PATH).types.get(),
            TypeDataTag::Intersection => {
                self.0.payload::<IntersectionType>(IntersectionType::PATH).types.get()
            }
            TypeDataTag::TemplateLiteral => {
                self.0.payload::<TemplateLiteralType>(TemplateLiteralType::PATH).types.get()
            }
            _ => panic!("Unhandled case in Type.Types"),
        }
    }

    #[inline]
    pub(crate) fn target_tuple_type(&self) -> TupleTarget<'db> {
        TupleTarget(self.as_type_reference().target.get().unwrap())
    }

    #[inline]
    pub fn symbol(&self) -> Option<P<'db, Symbol<'db>>> {
        self.symbol.get()
    }

    #[inline]
    pub(crate) fn set_symbol(&self, symbol: Option<P<'db, Symbol<'db>>>) {
        self.symbol.set(symbol);
    }

    #[inline]
    pub fn alias(&self) -> Option<P<'db, TypeAlias<'db>>> {
        self.alias.get()
    }

    #[inline]
    pub(crate) fn set_alias(&self, alias: Option<P<'db, TypeAlias<'db>>>) {
        self.alias.set(alias);
    }

    #[inline]
    pub fn is_union(&self) -> bool {
        self.flags.intersects(TypeFlags::Union)
    }

    #[inline]
    pub fn is_string(&self) -> bool {
        self.flags.intersects(TypeFlags::String)
    }

    #[inline]
    pub fn is_intersection(&self) -> bool {
        self.flags.intersects(TypeFlags::Intersection)
    }

    #[inline]
    pub fn is_string_literal(&self) -> bool {
        self.flags.intersects(TypeFlags::StringLiteral)
    }

    #[inline]
    pub fn is_number_literal(&self) -> bool {
        self.flags.intersects(TypeFlags::NumberLiteral)
    }

    #[inline]
    pub fn is_big_int_literal(&self) -> bool {
        self.flags.intersects(TypeFlags::BigIntLiteral)
    }

    #[inline]
    pub fn is_enum_literal(&self) -> bool {
        self.flags.intersects(TypeFlags::EnumLiteral)
    }

    #[inline]
    pub fn is_boolean_like(&self) -> bool {
        self.flags.intersects(TypeFlags::BooleanLike)
    }

    #[inline]
    pub fn is_string_like(&self) -> bool {
        self.flags.intersects(TypeFlags::StringLike)
    }

    #[inline]
    pub fn is_class(&self) -> bool {
        self.object_flags.get().intersects(ObjectFlags::Class)
    }

    #[inline]
    pub fn is_type_parameter(&self) -> bool {
        self.flags.intersects(TypeFlags::TypeParameter)
    }

    #[inline]
    pub(crate) fn is_index(&self) -> bool {
        self.flags.intersects(TypeFlags::Index)
    }

    /// Go `t.IsTupleType()` (= `isTupleType(t)`).
    #[inline]
    pub fn is_tuple_type(&self) -> bool {
        self.object_flags.get().intersects(ObjectFlags::Reference)
            && self
                .as_type_reference()
                .target
                .get()
                .is_some_and(|t| t.object_flags.get().intersects(ObjectFlags::Tuple))
    }
}

/// Methods Go defines on `*Type` that need the pointer itself.
pub trait TypeExt<'db> {
    /// Go `t.Distributed()`.
    fn distributed(self) -> Vec<P<'db, Type<'db>>>;
    /// `distributed()` without the vector, for iterating over it.
    fn distributed_iter(self) -> DistributedIter<'db>;
}

/// The types of `TypeExt::distributed_iter`: a union's constituents, nothing for `never`, or the type itself.
pub struct DistributedIter<'db> {
    one: Option<P<'db, Type<'db>>>,
    many: std::slice::Iter<'db, P<'db, Type<'db>>>,
}

impl<'db> Iterator for DistributedIter<'db> {
    type Item = P<'db, Type<'db>>;
    #[inline]
    fn next(&mut self) -> Option<P<'db, Type<'db>>> {
        if let Some(t) = self.one.take() {
            return Some(t);
        }
        self.many.next().copied()
    }
}

impl<'db> TypeExt<'db> for P<'db, Type<'db>> {
    #[inline]
    fn distributed_iter(self) -> DistributedIter<'db> {
        if self.flags.intersects(TypeFlags::Union) {
            return DistributedIter { one: None, many: self.as_union_type().types.get().iter() };
        }
        let one = (!self.flags.intersects(TypeFlags::Never)).then_some(self);
        DistributedIter { one, many: [].iter() }
    }

    #[inline]
    fn distributed(self) -> Vec<P<'db, Type<'db>>> {
        if self.flags.intersects(TypeFlags::Union) {
            return self.as_union_type().types.get().to_vec();
        }
        if self.flags.intersects(TypeFlags::Never) {
            return Vec::new();
        }
        vec![self]
    }
}

/// Keep the target handle while borrowing a tuple's payload.
pub(crate) struct TupleTarget<'db>(P<'db, Type<'db>>);
impl<'db> std::ops::Deref for TupleTarget<'db> {
    type Target = TupleType<'db>;
    #[inline]
    fn deref(&self) -> &TupleType<'db> {
        self.0.as_tuple_type()
    }
}

impl<'db, 'a> TypeData<'db, 'a> {
    #[inline]
    pub fn as_object_type(&self) -> Option<&'a ObjectType<'db>> {
        Some(match *self {
            TypeData::Object(d) => d,
            TypeData::TypeReference(d) => d,
            TypeData::Interface(d) => d,
            TypeData::Tuple(d) => d,
            TypeData::InstantiationExpression(d) => d,
            TypeData::Mapped(d) => d,
            TypeData::ReverseMapped(d) => d,
            TypeData::EvolvingArray(d) => d,
            _ => return None,
        })
    }
}

macro_rules! embeds {
    ($t:ident, $field:ident, $parent:ident) => {
        impl<'db> std::ops::Deref for $t<'db> {
            type Target = $parent<'db>;
            #[inline]
            fn deref(&self) -> &$parent<'db> {
                &self.$field
            }
        }
    };
}

// IntrinsicTypeData

#[derive(Default)]
#[repr(C)]
pub struct IntrinsicType<'db> {
    pub(crate) intrinsic_name: &'db str,
}

impl<'db> IntrinsicType<'db> {
    #[inline]
    pub fn intrinsic_name(&self) -> &'db str {
        self.intrinsic_name
    }
}

// LiteralTypeData

/// Go `any` value of a literal type: `string | jsnum.Number | bool | PseudoBigInt`. Go's nil is `Option::None`
/// (`Option<LiteralValue>`), matching how the generated signatures map a nil-able `any`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum LiteralValue<'db> {
    String(&'db str),
    Number(jsnum::Number),
    Boolean(bool),
    BigInt(jsnum::PseudoBigInt<'db>),
}

// A four-byte regular link fits between the literal's tag and its
// eight-byte value. The fresh link is written through the checker overlay.
type RegularLink<'db> = tsrs_core::SharedCell<Option<P<'db, Type<'db>>>>;

#[repr(u8)]
enum LiteralRecord<'db> {
    Computed(RegularLink<'db>),
    String(RegularLink<'db>, &'db str),
    Number(RegularLink<'db>, jsnum::Number),
    Boolean(RegularLink<'db>, bool),
    BigInt(bool, RegularLink<'db>, &'db str),
}

impl Default for LiteralRecord<'_> {
    fn default() -> Self {
        Self::Computed(RegularLink::default())
    }
}

#[derive(Default)]
#[repr(C)]
pub struct LiteralType<'db> {
    pub(crate) fresh_type: OvCell<Option<P<'db, Type<'db>>>>,
    record: LiteralRecord<'db>,
}

const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(!tsrs_core::COMPRESSED_PTRS || std::mem::size_of::<LiteralType>() == 32);
};

impl<'db> LiteralType<'db> {
    #[inline]
    pub(crate) fn new(value: Option<LiteralValue<'db>>) -> Self {
        let link = RegularLink::default();
        let record = match value {
            None => LiteralRecord::Computed(link),
            Some(LiteralValue::String(s)) => LiteralRecord::String(link, s),
            Some(LiteralValue::Number(n)) => LiteralRecord::Number(link, n),
            Some(LiteralValue::Boolean(b)) => LiteralRecord::Boolean(link, b),
            Some(LiteralValue::BigInt(n)) => {
                LiteralRecord::BigInt(n.negative, link, n.base10_value)
            }
        };
        Self { record, ..Default::default() }
    }

    #[inline]
    pub(crate) fn regular_link(&self) -> &RegularLink<'db> {
        match &self.record {
            LiteralRecord::Computed(link)
            | LiteralRecord::String(link, _)
            | LiteralRecord::Number(link, _)
            | LiteralRecord::Boolean(link, _)
            | LiteralRecord::BigInt(_, link, _) => link,
        }
    }

    #[inline]
    pub fn value(&self) -> Option<LiteralValue<'db>> {
        Some(match self.record {
            LiteralRecord::Computed(_) => return None,
            LiteralRecord::String(_, value) => LiteralValue::String(value),
            LiteralRecord::Number(_, value) => LiteralValue::Number(value),
            LiteralRecord::Boolean(_, value) => LiteralValue::Boolean(value),
            LiteralRecord::BigInt(negative, _, base10_value) => {
                LiteralValue::BigInt(jsnum::PseudoBigInt { negative, base10_value })
            }
        })
    }

    /// Compare stored values without materializing the whole literal enum for numeric pairs.
    #[inline]
    pub(crate) fn value_equals(&self, other: &LiteralType<'db>) -> bool {
        match self.value() {
            Some(LiteralValue::Number(left)) => {
                matches!(other.value(), Some(LiteralValue::Number(right)) if left == right)
            }
            value => value == other.value(),
        }
    }
    #[inline]
    pub fn fresh_type(&self) -> Option<P<'db, Type<'db>>> {
        self.fresh_type.get()
    }
    #[inline]
    pub fn regular_type(&self) -> Option<P<'db, Type<'db>>> {
        self.regular_link().get()
    }
}

// UniqueESSymbolTypeData

#[derive(Default)]
#[repr(C)]
pub struct UniqueESSymbolType<'db> {
    pub(crate) name: &'db str,
}

impl<'db> UniqueESSymbolType<'db> {
    // types.go:1119
    pub fn name(&self) -> &'db str {
        self.name
    }
}

// ConstrainedType (type with computed base constraint)

#[derive(Default)]
#[repr(C)]
pub struct ConstrainedType<'db> {
    pub(crate) resolved_base_constraint: OvCell<Option<P<'db, Type<'db>>>>,
}

// StructuredType (base of all types with members)

// Go's StructuredType embeds ConstrainedType; here the base constraint of a structured type is kept in
// `Checker::structured_type_base_constraints` (`resolved_base_constraint_of`; an intersection keeps its own in
// `IntersectionRare`), and
// `try_as_constrained_type()` is None for structured types.
//
// Go now keeps members and properties inline, with optional signatures, index infos, and abstract-construct cache
// in a cold extra record. Rust keeps all resolved members in one `StructuredMembers` record allocated on first write.
// Many remain unresolved as unqueried union/intersection members, carrying one pointer instead of 48 bytes.
// Reads of an absent record return the zero values (nil members, empty slices, count 0).
#[derive(Default)]
#[repr(C)]
pub struct StructuredType<'db> {
    resolved: OvCell<Option<P<'db, StructuredMembers<'db>>>>,
    // Go's objectTypeWithoutAbstractConstructSignatures is `Checker::object_types_without_abstract_construct_signatures`.
}

#[derive(Default)]
pub(crate) struct StructuredMembers<'db> {
    // Overlay cells: a lazily laid out type writes these after it is resolved (`get_members`, `get_properties`).
    members: OvCell<Option<P<'db, SymbolTable<'db>>>>,
    // On 64-bit targets these packed slices are one word each. On 32-bit
    // targets each fat slice needs a checked borrow counter.
    // For a lazy layout the list is absent until all slots were visited.
    // Some(&[]) means resolution finished without a single value member.
    properties: OvOptionThinSliceCell<'db, P<'db, Symbol<'db>>>,
    signatures: ThinSliceCell<'db, P<'db, Signature<'db>>>, // Signatures (call + construct)
    // Without an extra record all signatures are calls and there are no index infos.
    extra: tsrs_core::SharedCell<Option<P<'db, StructuredMembersExtra<'db>>>>,
}

const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<StructuredType>() == std::mem::size_of::<P<Type>>());
};
#[cfg(target_pointer_width = "64")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(
        std::mem::size_of::<StructuredMembers>()
            == if tsrs_core::COMPRESSED_PTRS { 24 } else { 32 }
    );
};
#[cfg(target_pointer_width = "32")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<StructuredMembers>() == 32);
};

struct StructuredMembersExtra<'db> {
    index_infos: ThinSliceCell<'db, P<'db, IndexInfo<'db>>>,
    call_signature_count: CountCell,
}

impl<'db> StructuredMembers<'db> {
    #[inline]
    fn init_extra(
        &self,
        db: crate::CheckerDb<'db>,
        index_infos: &'db [P<'db, IndexInfo<'db>>],
        call_count: usize,
    ) {
        let extra = P::new(
            db,
            StructuredMembersExtra {
                index_infos: ThinSliceCell::new(db, index_infos),
                call_signature_count: CountCell::default(),
            },
        );
        extra.call_signature_count.set(call_count);
        self.extra.set(Some(extra));
    }
}

impl<'db> StructuredType<'db> {
    #[inline]
    pub(crate) fn has_member_storage(&self) -> bool {
        self.resolved.get().is_some()
    }

    #[inline]
    fn resolved_for_write(&self, db: crate::CheckerDb<'db>) -> P<'db, StructuredMembers<'db>> {
        if let Some(resolved) = self.resolved.get() {
            resolved
        } else {
            let resolved = db.record(StructuredMembers::default());
            self.resolved.set(Some(resolved));
            resolved
        }
    }

    #[inline]
    pub(crate) fn members(&self) -> Option<P<'db, SymbolTable<'db>>> {
        self.resolved.get()?.members.get()
    }
    #[inline]
    pub(crate) fn set_members(
        &self,
        db: crate::CheckerDb<'db>,
        members: Option<P<'db, SymbolTable<'db>>>,
    ) {
        self.resolved_for_write(db).members.set(members);
    }
    /// Go's `properties` field. For a class, interface or reference with a member layout it holds the properties
    /// only once `Checker::get_properties` has instantiated them all; read them through that.
    #[inline]
    pub(crate) fn properties(&self) -> &'db [P<'db, Symbol<'db>>] {
        self.resolved_properties().unwrap_or_default()
    }
    #[inline]
    fn resolved_properties(&self) -> Option<&'db [P<'db, Symbol<'db>>]> {
        self.resolved.get()?.properties.get()
    }
    #[inline]
    pub(crate) fn set_properties(
        &self,
        db: crate::CheckerDb<'db>,
        properties: Option<&'db [P<'db, Symbol<'db>>]>,
    ) {
        self.resolved_for_write(db).properties.set(db, properties);
    }
    /// Call signatures followed by construct signatures.
    #[inline]
    pub(crate) fn signatures(&self) -> &'db [P<'db, Signature<'db>>] {
        self.resolved.get().map_or(&[], |r| r.signatures.get())
    }
    #[inline]
    pub(crate) fn set_signatures(
        &self,
        db: crate::CheckerDb<'db>,
        signatures: &'db [P<'db, Signature<'db>>],
        call_count: usize,
    ) {
        debug_assert!(call_count <= signatures.len());
        let resolved = self.resolved_for_write(db);
        resolved.signatures.set(db, signatures);
        if let Some(extra) = resolved.extra.get() {
            extra.call_signature_count.set(call_count);
        } else if call_count != signatures.len() {
            resolved.init_extra(db, &[], call_count);
        }
    }
    #[inline]
    pub(crate) fn index_infos(&self) -> &'db [P<'db, IndexInfo<'db>>] {
        self.resolved.get().and_then(|r| r.extra.get()).map_or(&[], |extra| extra.index_infos.get())
    }
    #[inline]
    pub(crate) fn set_index_infos(
        &self,
        db: crate::CheckerDb<'db>,
        index_infos: &'db [P<'db, IndexInfo<'db>>],
    ) {
        let resolved = self.resolved_for_write(db);
        if let Some(extra) = resolved.extra.get() {
            extra.index_infos.set(db, index_infos);
        } else if !index_infos.is_empty() {
            resolved.init_extra(db, index_infos, resolved.signatures.get().len());
        }
    }
    #[inline]
    fn signature_lists(&self) -> (&'db [P<'db, Signature<'db>>], &'db [P<'db, Signature<'db>>]) {
        let Some(resolved) = self.resolved.get() else {
            return (&[], &[]);
        };
        let signatures = resolved.signatures.get();
        let count = resolved.extra.get().map_or(signatures.len(), |e| e.call_signature_count.get());
        signatures.split_at(count)
    }
    #[inline]
    pub(crate) fn call_signatures(&self) -> &'db [P<'db, Signature<'db>>] {
        self.signature_lists().0
    }
    #[inline]
    pub(crate) fn construct_signatures(&self) -> &'db [P<'db, Signature<'db>>] {
        self.signature_lists().1
    }
}

// Go's `StructuredType` member accessors that read its member layout (`getMember`, `getMembers`, `getPropertyAt`,
// `getProperties`, `hasProperties`, `getLazyState`). They take the type, whose object flags say whether it has a
// layout, and the checker that instantiates members on demand (Go's `t.checker`).
impl<'db> Checker<'db> {
    // types.go:1146
    pub(crate) fn get_member(
        &mut self,
        t: P<'db, Type<'db>>,
        name: &str,
    ) -> Option<P<'db, Symbol<'db>>> {
        self.get_member_hashed(t, ast::HashedName::new(name))
    }

    /// `get_member` of a name hashed beforehand.
    pub(crate) fn get_member_hashed(
        &mut self,
        t: P<'db, Type<'db>>,
        key: ast::HashedName<'_>,
    ) -> Option<P<'db, Symbol<'db>>> {
        self.get_member_hashed_inlined(t, key)
    }

    /// `get_member_hashed`, always inlined, for `get_property_of_object_type_hashed`, its hottest caller. It is part of
    /// the recursive member lookups (`get_lazy_property_at` calls back into it through base types), and whether LLVM inlined
    /// it there changed with unrelated edits to them (`#[inline]` did not bring it back).
    #[expect(
        clippy::inline_always,
        reason = "out of line it cost freeCodeCamp's e2e config 1.2% of its instructions; inlined into every caller of get_member_hashed instead, others lost up to 2.6%"
    )]
    #[inline(always)]
    pub(crate) fn get_member_hashed_inlined(
        &mut self,
        t: P<'db, Type<'db>>,
        key: ast::HashedName<'_>,
    ) -> Option<P<'db, Symbol<'db>>> {
        if let Some(members) = t.as_structured_type().members() {
            return members.lookup_hashed(key);
        }
        self.get_lazy_member_hashed(t, key)
    }

    /// No materialized table was present at this lookup. There is no
    /// intervening checker call that could have installed one.
    #[inline]
    pub(crate) fn get_lazy_member_hashed(
        &mut self,
        t: P<'db, Type<'db>>,
        key: ast::HashedName<'_>,
    ) -> Option<P<'db, Symbol<'db>>> {
        let lazy = get_lazy_state(t)?;
        let (index, symbol) = lazy.layout.members.find_hashed(key)?;
        self.get_lazy_property_at(lazy, index, symbol)
    }

    // types.go:1161
    pub(crate) fn get_members(&mut self, t: P<'db, Type<'db>>) -> Option<P<'db, SymbolTable<'db>>> {
        let data = t.as_structured_type();
        if let Some(members) = data.members() {
            return Some(members);
        }
        let properties = self.get_properties(t);
        if !properties.is_empty() {
            let members = SymbolTable::from_entries(
                self.db,
                properties.iter().map(|&member| (member.name(), member)),
            );
            data.set_members(self.db, Some(members));
        }
        data.members()
    }

    // types.go:1173
    /// Keep a layout already checked by the caller. Recursive resolution can
    /// replace it, so the next independent lookup still loads the current layout.
    pub(crate) fn get_lazy_property_at(
        &mut self,
        lazy: P<'db, LazyState<'db>>,
        index: usize,
        symbol: P<'db, Symbol<'db>>,
    ) -> Option<P<'db, Symbol<'db>>> {
        let slot = &lazy.get_slots(self.db)[index];
        slot.get().or_else(|| self.fill_lazy_slot(lazy, index, symbol, slot))
    }

    fn fill_lazy_slot(
        &mut self,
        lazy: P<'db, LazyState<'db>>,
        index: usize,
        symbol: P<'db, Symbol<'db>>,
        slot: &MemberSlot<'db>,
    ) -> Option<P<'db, Symbol<'db>>> {
        let base_index = lazy.layout.base_indices.get()[index];
        let member = if base_index < 0 {
            let symbol_count = self.symbol_count;
            let member = self.instantiate_symbol(symbol, lazy.mapper);
            self.layout_member_symbols_created += u64::from(self.symbol_count - symbol_count);
            Some(member)
        } else {
            self.get_inherited_layout_member(lazy, index, base_index as usize, symbol)
        };
        slot.set(member);
        member
    }

    // types.go:1194
    pub(crate) fn get_properties(&mut self, t: P<'db, Type<'db>>) -> &'db [P<'db, Symbol<'db>>] {
        let data = t.as_structured_type();
        'resolve: loop {
            if let Some(properties) = data.resolved_properties() {
                return properties;
            }
            let Some(reference) = t.try_as_type_reference() else { return &[] };
            let Some(lazy) = reference.lazy.get() else { return &[] };
            // Empty layouts need neither slots nor a structured member record.
            if lazy.layout.members.is_empty() {
                return &[];
            }
            let slots = lazy.get_slots(self.db);
            for (index, slot) in slots.iter().enumerate() {
                if slot.get().is_some() {
                    continue;
                }
                self.fill_lazy_slot(lazy, index, lazy.layout.members.symbol_at(index), slot);
                // Resolving a base can replace this layout. Its successor
                // can have different indices and must supply the entire list.
                if reference.lazy.get() != Some(lazy) {
                    continue 'resolve;
                }
            }
            let properties = alloc_vec(self.db, slots.iter().filter_map(OvCell::get).collect());
            data.set_properties(self.db, Some(properties));
            return properties;
        }
    }
}

/// tsrs: what `get_member(t, key.name)` returns when that is known without instantiating a member: `Some(None)`
/// for no member, `Some(Some(member))` for a member in `t`'s members or an instantiated layout slot, `None` when the
/// lookup would instantiate the member.
#[expect(
    clippy::option_option,
    reason = "The outer option records whether a result is available; the inner option records an absent value."
)]
pub(crate) fn peek_member_hashed<'db>(
    t: P<'db, Type<'db>>,
    key: ast::HashedName<'_>,
) -> Option<Option<P<'db, Symbol<'db>>>> {
    if let Some(members) = t.as_structured_type().members() {
        return Some(members.lookup_hashed(key));
    }
    let Some(lazy) = get_lazy_state(t) else {
        return Some(None);
    };
    let Some(index) = lazy.layout.members.index_of_hashed(key) else {
        return Some(None);
    };
    lazy.slots().and_then(|slots| slots[index].get()).map(Some)
}

// types.go:1204
pub(crate) fn has_properties<'db>(t: P<'db, Type<'db>>) -> bool {
    if !t.as_structured_type().properties().is_empty() {
        return true;
    }
    let Some(lazy) = get_lazy_state(t) else {
        return false;
    };
    !lazy.layout.members.is_empty()
}

// types.go:1215
#[inline]
pub(crate) fn get_lazy_state<'db>(t: P<'db, Type<'db>>) -> Option<P<'db, LazyState<'db>>> {
    // Only TypeReference, Interface and Tuple carry this field. The immutable
    // payload tag selects those directly, including a non-generic interface.
    t.try_as_type_reference()?.lazy.get()
}

// Except for tuple type references and reverse mapped types, all object types have an associated symbol.
// Possible object type instances are listed in the following.

// InterfaceType:
// ObjectFlagsClass: Originating non-generic class type
// ObjectFlagsClass|ObjectFlagsReference: Originating generic class type
// ObjectFlagsInterface: Originating non-generic interface type
// ObjectFlagsInterface|ObjectFlagsReference: Originating generic interface type

// TupleType:
// ObjectFlagsReference|ObjectFlagsTuple: Originating generic tuple type (synthesized)

// TypeReference
// ObjectFlagsReference: Instantiated generic class, interface, or tuple type

// ObjectType:
// ObjectFlagsAnonymous: Originating anonymous object type
// ObjectFlagsAnonymous|ObjectFlagsInstantiated: Instantiated anonymous object type

// MappedType:
// ObjectFlagsMapped: Originating mapped type
// ObjectFlagsMapped|ObjectFlagsInstantiated: Instantiated mapped type

// InstantiationExpressionType:
// ObjectFlagsAnonymous|ObjectFlagsInstantiationExpression: Originating instantiation expression type
// ObjectFlagsAnonymous|ObjectFlagsInstantiated|ObjectFlagsInstantiationExpression: Instantiated instantiation expression type

// ReverseMappedType:
// ObjectFlagsAnonymous|ObjectFlagsReverseMapped: Reverse mapped type

// EvolvingArrayType:
// ObjectFlagsEvolvingArray: Evolving array type

/// Each object variant starts with the same structured data, including
/// the symbol. The enum can project shared fields with one range check.
#[derive(Default)]
#[repr(C)]
pub struct ObjectType<'db> {
    structured_type: StructuredType<'db>,
    pub(crate) target: tsrs_core::SharedCell<Option<P<'db, Type<'db>>>>, // Target of instantiated type
    pub(crate) mapper: MapperCell<'db>, // Type mapper for instantiated type
                                        // Go's `instantiations` map is used only by the targets of instantiations: generic interfaces and tuples keep
                                        // it in `InterfaceType`, other object types (declared anonymous and mapped types, deferred type references) in
                                        // `Checker::object_type_instantiations`, so the millions of instantiated object types and references do not
                                        // carry it.
}
embeds!(ObjectType, structured_type, StructuredType);

// TypeReference (instantiation of an InterfaceType)

#[derive(Default)]
#[repr(C)]
pub struct TypeReference<'db> {
    object_type: ObjectType<'db>,
    pub(crate) node: Option<P<'db, Node<'db>>>, // TypeReferenceNode | ArrayTypeNode | TupleTypeNode when deferred, else nil
    pub(crate) lazy: OvCell<Option<P<'db, LazyState<'db>>>>, // Resolved member layout and instantiation state
    pub(crate) resolved_type_arguments: OvOptionThinSliceCell<'db, P<'db, Type<'db>>>, // nil = not computed (Go tests against nil)
}
embeds!(TypeReference, object_type, ObjectType);

impl<'db> TypeReference<'db> {
    /// Non-deferred references are published with the complete cache key.
    #[inline]
    pub(crate) fn instantiated(
        db: crate::CheckerDb<'db>,
        target: P<'db, Type<'db>>,
        arguments: &[P<'db, Type<'db>>],
    ) -> Self {
        Self {
            object_type: ObjectType {
                target: tsrs_core::SharedCell::new(Some(target)),
                ..Default::default()
            },
            resolved_type_arguments: OvOptionThinSliceCell::new(
                db,
                Some(alloc_slice(db, arguments)),
            ),
            ..Default::default()
        }
    }

    pub(crate) fn deferred(node: P<'db, Node<'db>>) -> Self {
        Self { node: Some(node), ..Self::default() }
    }
}

pub(crate) type MemberSlot<'db> = OvCell<Option<P<'db, Symbol<'db>>>>;

/// Go `LazyState`.
pub struct LazyState<'db> {
    pub(crate) layout: P<'db, MemberLayout<'db>>,
    mapper: Option<P<'db, TypeMapper<'db>>>,
    pub(crate) base_types: ThinSlice<'db, P<'db, Type<'db>>>,
    // Go fills `t.properties` slot by slot; here the slots live in the state, and `t.properties` is set from them
    // once all are filled (`Checker::get_properties`). Allocated on first use, like Go's list.
    // The overlay identifies frozen cells by their addresses. Keep the slots
    // themselves in the arena, including any left empty when a seed is frozen.
    slots: OvOptionThinSliceCell<'db, MemberSlot<'db>>,
}

#[cfg(target_pointer_width = "64")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<LazyState>() == if tsrs_core::COMPRESSED_PTRS { 24 } else { 32 });
};
#[cfg(target_pointer_width = "32")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<LazyState>() == 28);
};

impl<'db> LazyState<'db> {
    #[inline]
    pub(crate) fn new(
        db: tsrs_ast::Db<'db>,
        layout: P<'db, MemberLayout<'db>>,
        mapper: Option<P<'db, TypeMapper<'db>>>,
        base_types: &'db [P<'db, Type<'db>>],
    ) -> Self {
        // The layout can outlive the operation that created its mapper.
        // A new layout replaces this whole state, so the mapper is immutable.
        if let Some(mapper) = mapper {
            escape_mapper(mapper);
        }
        Self {
            layout,
            mapper,
            base_types: ThinSlice::new(db, base_types),
            slots: OvOptionThinSliceCell::default(),
        }
    }

    #[inline]
    fn slots(&self) -> Option<&[MemberSlot<'db>]> {
        self.slots.get()
    }

    /// Go allocates `t.properties` with a nil slot per member on first use; the slots are kept in the lazy state
    /// here, and `Checker::get_properties` stores the filled list in `t.properties`.
    pub(crate) fn get_slots(&self, db: crate::CheckerDb<'db>) -> &[MemberSlot<'db>] {
        self.slots().unwrap_or_else(|| {
            let slots = <MemberSlot<'db> as crate::storage::CheckerRecord<'db>>::writer(db)
                .alloc_vec(
                    std::iter::repeat_with(OvCell::default)
                        .take(self.layout.members.len())
                        .collect::<Vec<_>>(),
                );
            self.slots.set(db, Some(slots));
            slots
        })
    }
}

/// Go `MemberLayout`.
pub struct MemberLayout<'db> {
    pub(crate) id: u32, // Unique identifier for the member layout
    pub(crate) members: ast::LayoutMembers<'db>, // Uninstantiated symbols keyed by property name; an entry's position is its slot
    pub(crate) base_indices: ThinSlice<'db, i32>, // Indices of base types for each member (-1 if locally declared)
    /// tsrs: for each member, its slot in the layout of the base type it is inherited from (`u16::MAX` for a declared
    /// member, one from a base without a layout, or a slot past `u16::MAX`); empty when no base has a layout. Two bytes
    /// a member: four cost large projects about 0.5% of their peak memory. See `Checker::get_inherited_layout_member`.
    pub(crate) base_slots: ThinSlice<'db, u16>,
    pub(crate) layout_properties: OvOptionThinSliceCell<'db, P<'db, Symbol<'db>>>, // Lazily created list of layout properties (the symbols in members)
}

#[derive(Copy, Clone)]
pub(crate) struct ReferenceKey<'db>(P<'db, Type<'db>>);
impl<'db> std::borrow::Borrow<[P<'db, Type<'db>>]> for ReferenceKey<'db> {
    #[inline]
    fn borrow(&self) -> &[P<'db, Type<'db>>] {
        ReferenceInstantiations::arguments_of(self.0)
    }
}
impl PartialEq for ReferenceKey<'_> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        ReferenceInstantiations::arguments_of(self.0)
            == ReferenceInstantiations::arguments_of(other.0)
    }
}
impl Eq for ReferenceKey<'_> {}
impl std::hash::Hash for ReferenceKey<'_> {
    #[inline]
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        ReferenceInstantiations::arguments_of(self.0).hash(h);
    }
}
// InterfaceType (when generic, serves as reference to instantiation of itself)

/// Go's `instantiations` map of a generic class, interface or tuple target (`map[CacheHashKey]*Type`, keyed
/// by `getTypeListKey(typeArguments)`).
///
/// Every value is a non-deferred reference whose `resolved_type_arguments` are exactly the list its key was
/// made from (the target itself for its type parameters), and they never change, so the table stores only the
/// references and compares type-argument lists: one word per slot instead of the 128-bit key plus the value,
/// and a lookup hashes the type ids instead of xxh3 over the key bytes. Exact list equality maps lists to
/// references like Go's collision-free 128-bit key does. Nil until `make()`, like the Go map.
#[derive(Default)]
pub struct ReferenceInstantiations<'db>(
    OvExact<Option<P<'db, tsrs_core::FrozenCell<rustc_hash::FxHashSet<ReferenceKey<'db>>>>>>,
);

impl<'db> ReferenceInstantiations<'db> {
    #[inline]
    fn arguments_of(reference: P<'db, Type<'db>>) -> &'db [P<'db, Type<'db>>] {
        reference.as_type_reference().resolved_type_arguments.get().unwrap()
    }

    /// Go `m = make(map[CacheHashKey]*Type)`.
    #[inline]
    pub(crate) fn make(&self, db: crate::CheckerDb<'db>) {
        self.0.set(Some(db.record(tsrs_core::FrozenCell::new(rustc_hash::FxHashSet::default()))));
    }

    /// The new reference holds exactly the arguments used for lookup. Keep
    /// the hash across the miss, releasing the read guard before construction.
    #[inline]
    pub(crate) fn get_or_insert_with(
        &self,
        db: crate::CheckerDb<'db>,
        arguments: &[P<'db, Type<'db>>],
        create: impl FnOnce() -> P<'db, Type<'db>>,
    ) -> P<'db, Type<'db>> {
        if let Some(cell) = self.0.get()
            && let Some(t) =
                tsrs_core::sharedgraph::with_ref(&cell, |table| table.get(arguments).map(|r| r.0))
        {
            return t;
        }
        let reference = create();
        debug_assert_eq!(Self::arguments_of(reference), arguments);
        self.add(db, reference);
        reference
    }

    /// Seed the table with its target's own type parameters.
    pub(crate) fn add(&self, db: crate::CheckerDb<'db>, reference: P<'db, Type<'db>>) {
        if self.0.get().is_none() {
            self.make(db);
        }
        let mut cell = self.0.get().unwrap();
        if tsrs_core::sharedgraph::frozen(cell.get()) {
            // Shared graph: this checker's copy of a frozen table.
            cell = db.record(tsrs_core::FrozenCell::new(tsrs_core::sharedgraph::with_ref(
                &cell,
                Clone::clone,
            )));
            self.0.set(Some(cell));
        }
        let mut table = cell.borrow_mut();
        let inserted = table.insert(ReferenceKey(reference));
        debug_assert!(inserted);
    }
}

/// These interface lists use empty for both unset and empty. The optional
/// overlay already handles long slices and leaves the seed's empty value
/// available to a checker that later resolves the list.
pub(crate) struct InterfaceList<'db, T: 'db>(OvOptionThinSliceCell<'db, P<'db, T>>);

impl<T> Default for InterfaceList<'_, T> {
    fn default() -> Self {
        Self(OvOptionThinSliceCell::default())
    }
}

impl<'db, T: Sync> InterfaceList<'db, T> {
    #[inline]
    pub(crate) fn get(&self) -> &'db [P<'db, T>] {
        self.0.get().unwrap_or(&[])
    }

    #[inline]
    pub(crate) fn set(&self, db: tsrs_ast::Db<'db>, items: &'db [P<'db, T>]) {
        self.0.set(db, (!items.is_empty()).then_some(items));
    }
}

#[derive(Default)]
#[repr(C)]
pub struct InterfaceType<'db> {
    type_reference: TypeReference<'db>,
    pub(crate) all_type_parameters: tsrs_core::ThinSliceCell<'db, P<'db, Type<'db>>>, // Type parameters (outer + local + thisType)
    pub(crate) resolved_base_types: InterfaceList<'db, Type<'db>>,
    pub(crate) declared_call_signatures: InterfaceList<'db, Signature<'db>>, // Declared call signatures
    pub(crate) declared_construct_signatures: InterfaceList<'db, Signature<'db>>, // Declared construct signatures
    pub(crate) declared_index_infos: InterfaceList<'db, IndexInfo<'db>>, // Declared index signatures
    pub(crate) outer_type_parameter_count: CountCell, // Count of outer type parameters
    pub(crate) this_type: tsrs_core::SharedCell<Option<P<'db, Type<'db>>>>, // The "this" type (nil if none)
    pub(crate) resolved_base_constructor_type: OvCell<Option<P<'db, Type<'db>>>>,
    pub(crate) declared_members: OvCell<Option<P<'db, SymbolTable<'db>>>>, // Declared members
    pub(crate) instantiations: ReferenceInstantiations<'db>, // Map of type instantiations (Go: in ObjectType)
    pub(crate) base_types_resolved: OvCell<bool>,
    pub(crate) declared_members_resolved: OvCell<bool>,
}
embeds!(InterfaceType, type_reference, TypeReference);

impl<'db> InterfaceType<'db> {
    #[inline]
    pub fn outer_type_parameters(&self) -> &'db [P<'db, Type<'db>>] {
        let all = self.all_type_parameters.get();
        if all.is_empty() {
            return &[];
        }
        &all[..self.outer_type_parameter_count.get()]
    }

    #[inline]
    pub fn local_type_parameters(&self) -> &'db [P<'db, Type<'db>>] {
        let all = self.all_type_parameters.get();
        if all.is_empty() {
            return &[];
        }
        &all[self.outer_type_parameter_count.get()..all.len() - 1]
    }

    #[inline]
    pub fn type_parameters(&self) -> &'db [P<'db, Type<'db>>] {
        let all = self.all_type_parameters.get();
        if all.is_empty() {
            return &[];
        }
        &all[..all.len() - 1]
    }

    #[inline]
    pub fn this_type(&self) -> Option<P<'db, Type<'db>>> {
        self.this_type.get()
    }
}

// TupleType

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct ElementFlags: u32 {
        const None = 0;
        const Required = 1 << 0; // T
        const Optional = 1 << 1; // T?
        const Rest = 1 << 2; // ...T[]
        const Variadic = 1 << 3; // ...T
        const Fixed = Self::Required.bits() | Self::Optional.bits();
        const Variable = Self::Rest.bits() | Self::Variadic.bits();
        const NonRequired = Self::Optional.bits() | Self::Rest.bits() | Self::Variadic.bits();
        const NonRest = Self::Required.bits() | Self::Optional.bits() | Self::Variadic.bits();
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct TupleElementInfo<'db> {
    pub(crate) flags: ElementFlags,
    pub(crate) labeled_declaration: Option<P<'db, Node<'db>>>, // NamedTupleMember | ParameterDeclaration | nil
}

impl<'db> TupleElementInfo<'db> {
    #[inline]
    pub fn tuple_element_flags(self) -> ElementFlags {
        self.flags
    }
    #[inline]
    pub fn labeled_declaration(self) -> Option<P<'db, Node<'db>>> {
        self.labeled_declaration
    }
}

#[derive(Default)]
#[repr(C)]
pub struct TupleType<'db> {
    interface_type: InterfaceType<'db>,
    pub(crate) element_infos: ThinSlice<'db, TupleElementInfo<'db>>,
    pub(crate) min_length: u32, // Number of required or variadic elements
    pub(crate) fixed_length: u32, // Number of initial required or optional elements
    pub(crate) combined_flags: ElementFlags,
    pub(crate) readonly: bool,
}
embeds!(TupleType, interface_type, InterfaceType);

impl<'db> TupleType<'db> {
    pub(crate) fn new(
        db: crate::CheckerDb<'db>,
        elements: &[TupleElementInfo<'db>],
        min_length: usize,
        fixed_length: usize,
        combined_flags: ElementFlags,
        readonly: bool,
    ) -> Self {
        Self {
            element_infos: ThinSlice::new(db, alloc_slice(db, elements)),
            min_length: u32::try_from(min_length).expect("count exceeds u32 storage"),
            fixed_length: u32::try_from(fixed_length).expect("count exceeds u32 storage"),
            combined_flags,
            readonly,
            ..Default::default()
        }
    }

    #[inline]
    pub fn min_length(&self) -> usize {
        self.min_length as usize
    }
    #[inline]
    pub fn fixed_length(&self) -> usize {
        self.fixed_length as usize
    }
    #[inline]
    pub fn combined_flags(&self) -> ElementFlags {
        self.combined_flags
    }
    #[inline]
    pub fn is_readonly(&self) -> bool {
        self.readonly
    }
    #[inline]
    pub fn element_flags(&self) -> Vec<ElementFlags> {
        self.element_infos.get().iter().map(|info| info.flags).collect()
    }
    #[inline]
    pub fn element_infos(&self) -> &'db [TupleElementInfo<'db>] {
        self.element_infos.get()
    }
}

// InstantiationExpressionType

#[derive(Default)]
#[repr(C)]
pub struct InstantiationExpressionType<'db> {
    object_type: ObjectType<'db>,
    pub(crate) node: tsrs_core::SharedCell<Option<P<'db, Node<'db>>>>,
}
embeds!(InstantiationExpressionType, object_type, ObjectType);

// MappedType

#[derive(Default)]
#[repr(C)]
pub struct MappedType<'db> {
    object_type: ObjectType<'db>,
    pub(crate) declaration: tsrs_core::SharedCell<Option<P<'db, Node<'db>>>>, // MappedTypeNode
    pub(crate) type_parameter: tsrs_core::SharedCell<Option<P<'db, Type<'db>>>>,
    pub(crate) constraint_type: OvCell<Option<P<'db, Type<'db>>>>,
    pub(crate) name_type: OvCell<Option<P<'db, Type<'db>>>>,
    pub(crate) template_type: OvCell<Option<P<'db, Type<'db>>>>,
    pub(crate) modifiers_type: OvCell<Option<P<'db, Type<'db>>>>,
    pub(crate) resolved_apparent_type: OvCell<Option<P<'db, Type<'db>>>>,
    pub(crate) contains_error: tsrs_core::SharedCell<bool>,
}
embeds!(MappedType, object_type, ObjectType);

impl<'db> MappedType<'db> {
    #[inline]
    pub fn type_parameter(&self) -> Option<P<'db, Type<'db>>> {
        self.type_parameter.get()
    }
    #[inline]
    pub fn constraint_type(&self) -> Option<P<'db, Type<'db>>> {
        self.constraint_type.get()
    }
    #[inline]
    pub fn name_type(&self) -> Option<P<'db, Type<'db>>> {
        self.name_type.get()
    }
    #[inline]
    pub fn template_type(&self) -> Option<P<'db, Type<'db>>> {
        self.template_type.get()
    }
    #[inline]
    pub fn resolve_components(c: &mut Checker<'db>, typ: P<'db, Type<'db>>) {
        c.get_type_parameter_from_mapped_type(typ);
        c.get_constraint_type_from_mapped_type(typ);
        c.get_name_type_from_mapped_type(typ);
        c.get_template_type_from_mapped_type(typ);
    }
}

// ReverseMappedType

#[derive(Default)]
#[repr(C)]
pub struct ReverseMappedType<'db> {
    object_type: ObjectType<'db>,
    pub(crate) source: tsrs_core::SharedCell<Option<P<'db, Type<'db>>>>,
    pub(crate) mapped_type: tsrs_core::SharedCell<Option<P<'db, Type<'db>>>>,
    pub(crate) constraint_type: tsrs_core::SharedCell<Option<P<'db, Type<'db>>>>,
}
embeds!(ReverseMappedType, object_type, ObjectType);

// EvolvingArrayType

#[derive(Default)]
#[repr(C)]
pub struct EvolvingArrayType<'db> {
    object_type: ObjectType<'db>,
    pub(crate) element_type: tsrs_core::SharedCell<Option<P<'db, Type<'db>>>>,
    pub(crate) final_array_type: OvCell<Option<P<'db, Type<'db>>>>,
}
embeds!(EvolvingArrayType, object_type, ObjectType);

// UnionOrIntersectionTypeData

/// Keeps uncommon union and intersection metadata out of the common fields.
///
/// Most types never need these fields. The variant records which tail to allocate on
/// the first write. A missing tail reads as the zero value for each Go field.
#[derive(Default)]
#[repr(C)]
pub struct UnionOrIntersectionType<'db> {
    structured_type: StructuredType<'db>,
    pub(crate) types: ThinSlice<'db, P<'db, Type<'db>>>,
    rare: OvExact<TypeTail<'db>>,
}
embeds!(UnionOrIntersectionType, structured_type, StructuredType);

#[derive(Default)]
#[repr(C)]
struct UnionOrIntersectionRare<'db> {
    resolved_properties: OvOptionThinSliceCell<'db, P<'db, Symbol<'db>>>, // nil = not computed (Go tests against nil)
    property_cache: OvExact<Option<P<'db, SymbolTable<'db>>>>,
    property_cache_without_function_property_augment: OvExact<Option<P<'db, SymbolTable<'db>>>>,
}

#[derive(Default)]
#[repr(C)]
pub(crate) struct UnionRare<'db> {
    shared: UnionOrIntersectionRare<'db>,
    resolved_reduced_type: OvCell<Option<P<'db, Type<'db>>>>,
    regular_type: OvCell<Option<P<'db, Type<'db>>>>,
    origin: tsrs_core::SharedCell<Option<P<'db, Type<'db>>>>, // Denormalized union, intersection, or index type in which union originates
    key_property_name: OvCell<&'db str>, // Property with unique unit type that exists in every object/intersection in union type
    constituent_map: GoMap<'db, P<'db, Type<'db>>, P<'db, Type<'db>>>, // Constituents keyed by unit type discriminants
}

#[derive(Default)]
#[repr(C)]
pub(crate) struct IntersectionRare<'db> {
    shared: UnionOrIntersectionRare<'db>,
    resolved_apparent_type: OvCell<Option<P<'db, Type<'db>>>>,
    unique_literal_filled_instantiation: OvCell<Option<P<'db, Type<'db>>>>, // Instantiation with type parameters mapped to never type
    // Go `resolvedBaseConstraint`. Other structured types keep it in `Checker::structured_type_base_constraints`; an
    // intersection keeps it here because `getTypeFacts` reads it for every intersection it meets.
    resolved_base_constraint: OvCell<Option<P<'db, Type<'db>>>>,
}

// A tag and an optional compressed handle fit one atomic word. Natural alignment
// of four would make AtomicCell take its global lock on every access.
#[cfg_attr(target_pointer_width = "64", repr(u32, align(8)))]
#[derive(Clone, Copy)]
enum TypeTail<'db> {
    Union(Option<P<'db, UnionRare<'db>>>),
    Intersection(Option<P<'db, IntersectionRare<'db>>>),
}

enum PresentTail<'db> {
    Union(P<'db, UnionRare<'db>>),
    Intersection(P<'db, IntersectionRare<'db>>),
}

impl<'db> std::ops::Deref for PresentTail<'db> {
    type Target = UnionOrIntersectionRare<'db>;
    #[inline]
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Union(tail) => &tail.shared,
            Self::Intersection(tail) => &tail.shared,
        }
    }
}

impl Default for TypeTail<'_> {
    fn default() -> Self {
        Self::Union(None)
    }
}

impl<'db> UnionOrIntersectionType<'db> {
    fn new(db: crate::CheckerDb<'db>, types: &[P<'db, Type<'db>>]) -> Self {
        Self { types: ThinSlice::new(db, alloc_slice(db, types)), ..Self::default() }
    }

    #[inline]
    pub fn types(&self) -> &'db [P<'db, Type<'db>>] {
        self.types.get()
    }
    #[inline]
    fn rare(&self) -> Option<PresentTail<'db>> {
        match self.rare.get() {
            TypeTail::Union(tail) => tail.map(PresentTail::Union),
            TypeTail::Intersection(tail) => tail.map(PresentTail::Intersection),
        }
    }

    fn rare_for_write(&self, db: crate::CheckerDb<'db>) -> PresentTail<'db> {
        match self.rare.get() {
            TypeTail::Union(tail) => {
                PresentTail::Union(tail.unwrap_or_else(|| self.new_union_tail(db)))
            }
            TypeTail::Intersection(tail) => {
                PresentTail::Intersection(tail.unwrap_or_else(|| self.new_intersection_tail(db)))
            }
        }
    }

    fn new_union_tail(&self, db: crate::CheckerDb<'db>) -> P<'db, UnionRare<'db>> {
        let tail = db.record(UnionRare::default());
        self.rare.set(TypeTail::Union(Some(tail)));
        tail
    }

    fn new_intersection_tail(&self, db: crate::CheckerDb<'db>) -> P<'db, IntersectionRare<'db>> {
        let tail = db.record(IntersectionRare::default());
        self.rare.set(TypeTail::Intersection(Some(tail)));
        tail
    }

    #[inline]
    pub(crate) fn resolved_properties(&self) -> Option<&'db [P<'db, Symbol<'db>>]> {
        self.rare()?.resolved_properties.get()
    }
    #[inline]
    pub(crate) fn set_resolved_properties(
        &self,
        db: crate::CheckerDb<'db>,
        properties: Option<&'db [P<'db, Symbol<'db>>]>,
    ) {
        if properties.is_some() || self.rare().is_some() {
            self.rare_for_write(db).resolved_properties.set(db, properties);
        }
    }
    /// Go `t.propertyCacheWithoutObjectFunctionPropertyAugment` when `skip_object_function_property_augment`, else
    /// `t.propertyCache`.
    #[inline]
    pub fn property_cache(
        &self,
        skip_object_function_property_augment: bool,
    ) -> Option<P<'db, SymbolTable<'db>>> {
        let r = self.rare()?;
        if skip_object_function_property_augment {
            r.property_cache_without_function_property_augment.get()
        } else {
            r.property_cache.get()
        }
    }
    /// `property_cache`, created empty if it is nil (Go `getSymbolTable(&cache)`).
    #[inline]
    pub fn property_cache_for_write(
        &self,
        db: crate::CheckerDb<'db>,
        skip_object_function_property_augment: bool,
    ) -> P<'db, SymbolTable<'db>> {
        let r = self.rare_for_write(db);
        let cell = if skip_object_function_property_augment {
            &r.property_cache_without_function_property_augment
        } else {
            &r.property_cache
        };
        ov_symbol_table(db, cell)
    }
}

// UnionType

#[derive(Default)]
#[repr(C)]
pub struct UnionType<'db> {
    union_or_intersection_type: UnionOrIntersectionType<'db>,
}
embeds!(UnionType, union_or_intersection_type, UnionOrIntersectionType);

#[cfg(target_pointer_width = "64")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(
        std::mem::size_of::<UnionType>()
            == std::mem::size_of::<StructuredType>().next_multiple_of(8)
                + 8
                + std::mem::size_of::<OvExact<TypeTail>>()
    );
};
#[cfg(target_pointer_width = "32")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<UnionType>() == 24);
};

impl<'db> UnionType<'db> {
    pub(crate) fn new(db: crate::CheckerDb<'db>, types: &[P<'db, Type<'db>>]) -> Self {
        Self { union_or_intersection_type: UnionOrIntersectionType::new(db, types) }
    }

    #[inline]
    fn union_rare(&self) -> Option<P<'db, UnionRare<'db>>> {
        let TypeTail::Union(tail) = self.union_or_intersection_type.rare.get() else {
            unreachable!("incorrect union tail");
        };
        tail
    }
    #[inline]
    fn union_rare_for_write(&self, db: crate::CheckerDb<'db>) -> P<'db, UnionRare<'db>> {
        self.union_rare().unwrap_or_else(|| self.union_or_intersection_type.new_union_tail(db))
    }
    #[inline]
    pub(crate) fn resolved_reduced_type(&self) -> Option<P<'db, Type<'db>>> {
        self.union_rare()?.resolved_reduced_type.get()
    }
    #[inline]
    pub(crate) fn set_resolved_reduced_type(
        &self,
        db: crate::CheckerDb<'db>,
        t: Option<P<'db, Type<'db>>>,
    ) {
        if t.is_some() || self.union_rare().is_some() {
            self.union_rare_for_write(db).resolved_reduced_type.set(t);
        }
    }
    #[inline]
    pub(crate) fn regular_type(&self) -> Option<P<'db, Type<'db>>> {
        self.union_rare()?.regular_type.get()
    }
    #[inline]
    pub(crate) fn set_regular_type(&self, db: crate::CheckerDb<'db>, t: Option<P<'db, Type<'db>>>) {
        if t.is_some() || self.union_rare().is_some() {
            self.union_rare_for_write(db).regular_type.set(t);
        }
    }
    // types.go:1496
    #[inline]
    pub fn origin(&self) -> Option<P<'db, Type<'db>>> {
        self.union_rare()?.origin.get()
    }
    #[inline]
    pub(crate) fn set_origin(&self, db: crate::CheckerDb<'db>, t: Option<P<'db, Type<'db>>>) {
        if t.is_some() || self.union_rare().is_some() {
            self.union_rare_for_write(db).origin.set(t);
        }
    }
    #[inline]
    pub(crate) fn key_property_name(&self) -> &'db str {
        self.union_rare().map_or("", |r| r.key_property_name.get())
    }
    #[inline]
    pub(crate) fn set_key_property_name(&self, db: crate::CheckerDb<'db>, name: &'db str) {
        if !name.is_empty() || self.union_rare().is_some() {
            self.union_rare_for_write(db).key_property_name.set(name);
        }
    }
    /// Go `t.constituentMap` for reading (nil while there is no tail).
    #[inline]
    pub(crate) fn constituent(&self, key: P<'db, Type<'db>>) -> Option<P<'db, Type<'db>>> {
        self.union_rare()?.constituent_map.get(&key)
    }
    pub(crate) fn clear_constituents(&self) {
        if let Some(data) = self.union_rare() {
            data.constituent_map.set_ref(None);
        }
    }
    pub(crate) fn set_constituents(
        &self,
        db: crate::CheckerDb<'db>,
        map: FxHashMap<P<'db, Type<'db>>, P<'db, Type<'db>>>,
    ) {
        self.union_rare_for_write(db).constituent_map.assign(db, map);
    }
}

// IntersectionType

#[repr(C)]
pub struct IntersectionType<'db> {
    union_or_intersection_type: UnionOrIntersectionType<'db>,
}
embeds!(IntersectionType, union_or_intersection_type, UnionOrIntersectionType);

#[cfg(target_pointer_width = "64")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(
        std::mem::size_of::<IntersectionType>()
            == std::mem::size_of::<StructuredType>().next_multiple_of(8)
                + 8
                + std::mem::size_of::<OvExact<TypeTail>>()
    );
};
#[cfg(target_pointer_width = "32")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<IntersectionType>() == 24);
};

impl Default for IntersectionType<'_> {
    #[inline]
    fn default() -> Self {
        let data = UnionOrIntersectionType::default();
        data.rare.set(TypeTail::Intersection(None));
        Self { union_or_intersection_type: data }
    }
}

impl<'db> IntersectionType<'db> {
    pub(crate) fn new(db: crate::CheckerDb<'db>, types: &[P<'db, Type<'db>>]) -> Self {
        let data = UnionOrIntersectionType::new(db, types);
        data.rare.set(TypeTail::Intersection(None));
        Self { union_or_intersection_type: data }
    }

    #[inline]
    fn intersection_rare(&self) -> Option<P<'db, IntersectionRare<'db>>> {
        let TypeTail::Intersection(tail) = self.union_or_intersection_type.rare.get() else {
            unreachable!("incorrect intersection tail");
        };
        tail
    }
    #[inline]
    fn intersection_rare_for_write(
        &self,
        db: crate::CheckerDb<'db>,
    ) -> P<'db, IntersectionRare<'db>> {
        self.intersection_rare()
            .unwrap_or_else(|| self.union_or_intersection_type.new_intersection_tail(db))
    }
    #[inline]
    pub(crate) fn resolved_apparent_type(&self) -> Option<P<'db, Type<'db>>> {
        self.intersection_rare()?.resolved_apparent_type.get()
    }
    #[inline]
    pub(crate) fn set_resolved_apparent_type(
        &self,
        db: crate::CheckerDb<'db>,
        t: Option<P<'db, Type<'db>>>,
    ) {
        if t.is_some() || self.intersection_rare().is_some() {
            self.intersection_rare_for_write(db).resolved_apparent_type.set(t);
        }
    }
    #[inline]
    pub(crate) fn resolved_base_constraint(&self) -> Option<P<'db, Type<'db>>> {
        self.intersection_rare()?.resolved_base_constraint.get()
    }
    #[inline]
    pub(crate) fn set_resolved_base_constraint(
        &self,
        db: crate::CheckerDb<'db>,
        t: Option<P<'db, Type<'db>>>,
    ) {
        if t.is_some() || self.intersection_rare().is_some() {
            self.intersection_rare_for_write(db).resolved_base_constraint.set(t);
        }
    }
    #[inline]
    pub(crate) fn unique_literal_filled_instantiation(&self) -> Option<P<'db, Type<'db>>> {
        self.intersection_rare()?.unique_literal_filled_instantiation.get()
    }
    #[inline]
    pub(crate) fn set_unique_literal_filled_instantiation(
        &self,
        db: crate::CheckerDb<'db>,
        t: Option<P<'db, Type<'db>>>,
    ) {
        if t.is_some() || self.intersection_rare().is_some() {
            self.intersection_rare_for_write(db).unique_literal_filled_instantiation.set(t);
        }
    }
}

// TypeParameter

#[derive(Default)]
#[repr(C)]
pub struct TypeParameter<'db> {
    constrained_type: ConstrainedType<'db>,
    pub(crate) constraint: OvCell<Option<P<'db, Type<'db>>>>,
    pub(crate) target: tsrs_core::SharedCell<Option<P<'db, Type<'db>>>>,
    pub(crate) mapper: MapperCell<'db>,
    pub is_this_type: tsrs_core::SharedCell<bool>,
    pub(crate) resolved_default_type: OvCell<Option<P<'db, Type<'db>>>>,
    pub(crate) distributed_type: OvCell<Option<P<'db, Type<'db>>>>,
}
embeds!(TypeParameter, constrained_type, ConstrainedType);

impl TypeParameter<'_> {
    #[inline]
    pub fn is_this_type(&self) -> bool {
        self.is_this_type.get()
    }
}

// IndexFlags

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct IndexFlags: u32 {
        const None = 0;
        const StringsOnly = 1 << 0;
        const NoIndexSignatures = 1 << 1;
        const NoReducibleCheck = 1 << 2;
    }
}

// IndexType

#[derive(Default)]
#[repr(C)]
pub struct IndexType<'db> {
    constrained_type: ConstrainedType<'db>,
    pub(crate) target: Option<P<'db, Type<'db>>>,
    pub(crate) index_flags: IndexFlags,
}
embeds!(IndexType, constrained_type, ConstrainedType);

impl<'db> IndexType<'db> {
    pub(crate) fn new(target: P<'db, Type<'db>>, index_flags: IndexFlags) -> Self {
        Self { target: Some(target), index_flags, ..Default::default() }
    }

    #[inline]
    pub fn target(&self) -> Option<P<'db, Type<'db>>> {
        self.target
    }
}

// IndexedAccessType

#[derive(Default)]
#[repr(C)]
pub struct IndexedAccessType<'db> {
    constrained_type: ConstrainedType<'db>,
    pub(crate) object_type: Option<P<'db, Type<'db>>>,
    pub(crate) index_type: Option<P<'db, Type<'db>>>,
    pub(crate) access_flags: AccessFlags, // Only includes AccessFlags.Persistent
    pub(crate) resolved_constraint: OvCell<Option<P<'db, Type<'db>>>>,
}
embeds!(IndexedAccessType, constrained_type, ConstrainedType);

impl<'db> IndexedAccessType<'db> {
    pub(crate) fn new(
        object: P<'db, Type<'db>>,
        index: P<'db, Type<'db>>,
        access_flags: AccessFlags,
    ) -> Self {
        Self {
            object_type: Some(object),
            index_type: Some(index),
            access_flags,
            ..Default::default()
        }
    }

    #[inline]
    pub fn object_type(&self) -> Option<P<'db, Type<'db>>> {
        self.object_type
    }
    #[inline]
    pub fn index_type(&self) -> Option<P<'db, Type<'db>>> {
        self.index_type
    }
}

#[derive(Default)]
#[repr(C)]
pub struct TemplateLiteralType<'db> {
    constrained_type: ConstrainedType<'db>,
    pub(crate) types: ThinSlice<'db, P<'db, Type<'db>>>, // Same offset as UnionOrIntersectionType.types
    pub(crate) texts: ThinSlice<'db, &'db str>,          // Always one element longer than types
}
embeds!(TemplateLiteralType, constrained_type, ConstrainedType);

impl<'db> TemplateLiteralType<'db> {
    pub(crate) fn new(
        db: tsrs_ast::Db<'db>,
        texts: &'db [&'db str],
        types: &'db [P<'db, Type<'db>>],
    ) -> Self {
        Self {
            texts: ThinSlice::new(db, texts),
            types: ThinSlice::new(db, types),
            ..Default::default()
        }
    }

    #[inline]
    pub fn texts(&self) -> &'db [&'db str] {
        self.texts.get()
    }
    #[inline]
    pub(crate) fn types(&self) -> &'db [P<'db, Type<'db>>] {
        self.types.get()
    }
}

#[derive(Default)]
#[repr(C)]
pub struct StringMappingType<'db> {
    constrained_type: ConstrainedType<'db>,
    pub(crate) target: Option<P<'db, Type<'db>>>,
}
embeds!(StringMappingType, constrained_type, ConstrainedType);

impl<'db> StringMappingType<'db> {
    pub(crate) fn new(target: P<'db, Type<'db>>) -> Self {
        Self { target: Some(target), ..Default::default() }
    }

    #[inline]
    pub fn target(&self) -> Option<P<'db, Type<'db>>> {
        self.target
    }
}

#[derive(Default)]
#[repr(C)]
pub struct SubstitutionType<'db> {
    constrained_type: ConstrainedType<'db>,
    pub(crate) base_type: Option<P<'db, Type<'db>>>, // Target type
    pub(crate) constraint: Option<P<'db, Type<'db>>>, // Constraint that target type is known to satisfy
}
embeds!(SubstitutionType, constrained_type, ConstrainedType);

impl<'db> SubstitutionType<'db> {
    pub(crate) fn new(base_type: P<'db, Type<'db>>, constraint: P<'db, Type<'db>>) -> Self {
        Self { base_type: Some(base_type), constraint: Some(constraint), ..Default::default() }
    }

    #[inline]
    pub fn base_type(&self) -> Option<P<'db, Type<'db>>> {
        self.base_type
    }
    #[inline]
    pub fn subst_constraint(&self) -> Option<P<'db, Type<'db>>> {
        self.constraint
    }
}

#[derive(Default)]
pub struct ConditionalRoot<'db> {
    pub(crate) node: Option<P<'db, Node<'db>>>, // ConditionalTypeNode
    pub(crate) check_type: Option<P<'db, Type<'db>>>,
    pub(crate) extends_type: Option<P<'db, Type<'db>>>,
    pub(crate) is_distributive: bool,
    pub(crate) infer_type_parameters: ThinSlice<'db, P<'db, Type<'db>>>,
    pub(crate) outer_type_parameters: ThinSlice<'db, P<'db, Type<'db>>>,
    pub(crate) instantiations: GoPackedMap<'db>,
    pub(crate) alias: Option<P<'db, TypeAlias<'db>>>,
}

// types.go:1591
impl<'db> ConditionalRoot<'db> {
    #[inline]
    pub fn node(&self) -> Option<P<'db, Node<'db>>> {
        self.node
    }
    #[inline]
    pub fn check_type(&self) -> Option<P<'db, Type<'db>>> {
        self.check_type
    }
    #[inline]
    pub fn extends_type(&self) -> Option<P<'db, Type<'db>>> {
        self.extends_type
    }
    #[inline]
    pub fn is_distributive(&self) -> bool {
        self.is_distributive
    }
    #[inline]
    pub fn infer_type_parameters(&self) -> &'db [P<'db, Type<'db>>] {
        self.infer_type_parameters.get()
    }
    #[inline]
    pub fn outer_type_parameters(&self) -> &'db [P<'db, Type<'db>>] {
        self.outer_type_parameters.get()
    }
    #[inline]
    pub fn alias(&self) -> Option<P<'db, TypeAlias<'db>>> {
        self.alias
    }
}

#[derive(Default)]
#[repr(C)]
pub struct ConditionalType<'db> {
    constrained_type: ConstrainedType<'db>,
    pub(crate) root: Option<P<'db, ConditionalRoot<'db>>>,
    pub(crate) check_type: Option<P<'db, Type<'db>>>,
    pub(crate) extends_type: Option<P<'db, Type<'db>>>,
    pub(crate) resolved_true_type: OvCell<Option<P<'db, Type<'db>>>>,
    pub(crate) resolved_false_type: OvCell<Option<P<'db, Type<'db>>>>,
    pub(crate) resolved_inferred_true_type: OvCell<Option<P<'db, Type<'db>>>>, // The `trueType` instantiated with the `combinedMapper`, if present
    pub(crate) resolved_default_constraint: OvCell<Option<P<'db, Type<'db>>>>,
    pub(crate) resolved_constraint_of_distributive: OvCell<Option<P<'db, Type<'db>>>>,
    pub(crate) mapper: MapperCell<'db>,
    pub(crate) combined_mapper: MapperCell<'db>,
}
embeds!(ConditionalType, constrained_type, ConstrainedType);

impl<'db> ConditionalType<'db> {
    pub(crate) fn new(
        root: P<'db, ConditionalRoot<'db>>,
        check_type: P<'db, Type<'db>>,
        extends_type: P<'db, Type<'db>>,
    ) -> Self {
        Self {
            root: Some(root),
            check_type: Some(check_type),
            extends_type: Some(extends_type),
            ..Default::default()
        }
    }

    #[inline]
    pub fn root(&self) -> Option<P<'db, ConditionalRoot<'db>>> {
        self.root
    }
    #[inline]
    pub fn check_type(&self) -> Option<P<'db, Type<'db>>> {
        self.check_type
    }
    #[inline]
    pub fn extends_type(&self) -> Option<P<'db, Type<'db>>> {
        self.extends_type
    }
}

// SignatureFlags

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct SignatureFlags: u32 {
        const None = 0;
        // Propagating flags
        const HasRestParameter = 1 << 0; // Indicates last parameter is rest parameter
        const HasLiteralTypes = 1 << 1; // Indicates signature is specialized
        const Construct = 1 << 2; // Indicates signature is a construct signature
        const Abstract = 1 << 3; // Indicates signature comes from an abstract class, abstract construct signature, or abstract constructor type
        // Non-propagating flags
        const IsInnerCallChain = 1 << 4; // Indicates signature comes from a CallChain nested in an outer OptionalChain
        const IsOuterCallChain = 1 << 5; // Indicates signature comes from a CallChain that is the outermost chain of an optional expression
        const IsUntypedSignatureInJSFile = 1 << 6; // Indicates signature is from a js file and has no types
        const IsNonInferrable = 1 << 7; // Indicates signature comes from a non-inferrable type
        const IsSignatureCandidateForOverloadFailure = 1 << 8;
        // tsrs: the cached answer of `return_type_names_no_type_parameter` (deadreturn.rs), never propagated.
        const ReturnTypeNamesChecked = 1 << 9;
        const ReturnTypeNamesNoTypeParameter = 1 << 10;
        // We do not propagate `IsInnerCallChain` or `IsOuterCallChain` to instantiated signatures, as that would result in us
        // attempting to add `| undefined` on each recursive call to `getReturnTypeOfSignature` when
        // instantiating the return type.
        const PropagatingFlags = Self::HasRestParameter.bits() | Self::HasLiteralTypes.bits() | Self::Construct.bits() | Self::Abstract.bits() | Self::IsUntypedSignatureInJSFile.bits() | Self::IsSignatureCandidateForOverloadFailure.bits();
        const CallChainFlags = Self::IsInnerCallChain.bits() | Self::IsOuterCallChain.bits();
    }
}

// Signature

#[derive(Default)]
pub struct Signature<'db> {
    pub id: tsrs_core::SharedCell<SignatureId>,
    pub flags: tsrs_core::SharedCell<SignatureFlags>,
    pub(crate) min_argument_count: CountCell,
    pub(crate) resolved_min_argument_count: OptionalCountCell,
    pub(crate) declaration: tsrs_core::SharedCell<Option<P<'db, Node<'db>>>>,
    pub(crate) parameters: ThinSliceCell<'db, P<'db, Symbol<'db>>>,
    pub resolved_return_type: OvCell<Option<P<'db, Type<'db>>>>,
    pub(crate) target: tsrs_core::SharedCell<Option<P<'db, Signature<'db>>>>,
    pub(crate) mapper: MapperCell<'db>,
    // Type parameters, `thisParameter`, `isolatedSignatureType`, `composite` and a resolved type predicate other
    // than the checker's `noTypePredicate` live in a tail allocated on the first non-nil write.
    // `this_parameter()` / `set_this_parameter()` & co. read nil when it is absent. `resolvedTypePredicate ==
    // c.noTypePredicate` does not need a tail.
    pub rare: SignatureRareWord<'db>,
}

#[cfg(target_pointer_width = "64")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<Signature>() == if tsrs_core::COMPRESSED_PTRS { 48 } else { 72 });
};
#[cfg(target_pointer_width = "32")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<Signature>() == 52);
};

#[derive(Default)]
pub struct SignatureRare<'db> {
    type_parameters: OptionThinSliceCell<'db, P<'db, Type<'db>>>,
    this_parameter: tsrs_core::SharedCell<Option<P<'db, Symbol<'db>>>>,
    isolated_signature_type: OvCell<Option<P<'db, Type<'db>>>>,
    composite: tsrs_core::SharedCell<Option<P<'db, CompositeSignature<'db>>>>,
    resolved_type_predicate: OvCell<Option<P<'db, TypePredicate<'db>>>>, // never the checker's `noTypePredicate`
}

#[cfg(target_pointer_width = "64")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(
        std::mem::size_of::<SignatureRare>() == if tsrs_core::COMPRESSED_PTRS { 24 } else { 40 }
    );
};
#[cfg(target_pointer_width = "32")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<SignatureRare>() == 28);
};

/// A signature can resolve to the checker's sentinel before any other tail fields are needed.
#[derive(Default)]
pub struct SignatureRareWord<'db> {
    tail: OvExact<Option<P<'db, SignatureRare<'db>>>>,
    no_type_predicate: OvExact<bool>,
}

impl<'db> SignatureRareWord<'db> {
    #[inline]
    pub fn tail(&self) -> Option<P<'db, SignatureRare<'db>>> {
        self.tail.get()
    }
}

impl<'db> Signature<'db> {
    #[inline]
    pub fn id(&self) -> SignatureId {
        self.id.get()
    }
    #[inline]
    pub fn flags(&self) -> SignatureFlags {
        self.flags.get()
    }
    #[inline]
    pub fn type_parameters(&self) -> &'db [P<'db, Type<'db>>] {
        self.type_parameters_option().unwrap_or(&[])
    }
    #[inline]
    pub fn type_parameters_option(&self) -> Option<&'db [P<'db, Type<'db>>]> {
        self.rare.tail()?.type_parameters.get()
    }
    #[inline]
    pub fn set_type_parameters(
        &self,
        db: crate::CheckerDb<'db>,
        types: Option<&'db [P<'db, Type<'db>>]>,
    ) {
        if types.is_some() || self.rare.tail().is_some() {
            self.rare_for_write(db).type_parameters.set(db, types);
        }
    }
    #[inline]
    pub fn declaration(&self) -> Option<P<'db, Node<'db>>> {
        self.declaration.get()
    }
    #[inline]
    pub fn target(&self) -> Option<P<'db, Signature<'db>>> {
        self.target.get()
    }
    #[inline]
    fn rare_for_write(&self, db: crate::CheckerDb<'db>) -> P<'db, SignatureRare<'db>> {
        if let Some(rare) = self.rare.tail() {
            rare
        } else {
            let rare = db.record(SignatureRare::default());
            self.rare.tail.set(Some(rare));
            rare
        }
    }
    /// Go `sig.resolvedTypePredicate`; `no_type_predicate` is the checker's `noTypePredicate`.
    #[inline]
    pub fn resolved_type_predicate(
        &self,
        no_type_predicate: P<'db, TypePredicate<'db>>,
    ) -> Option<P<'db, TypePredicate<'db>>> {
        if self.rare.no_type_predicate.get() {
            return Some(no_type_predicate);
        }
        self.rare.tail()?.resolved_type_predicate.get()
    }
    /// Go `sig.resolvedTypePredicate = predicate`; `no_type_predicate` is the checker's `noTypePredicate`.
    #[inline]
    pub fn set_resolved_type_predicate(
        &self,
        db: crate::CheckerDb<'db>,
        predicate: Option<P<'db, TypePredicate<'db>>>,
        no_type_predicate: P<'db, TypePredicate<'db>>,
    ) {
        let none = predicate == Some(no_type_predicate);
        self.rare.no_type_predicate.set(none);
        let stored = if none { None } else { predicate };
        if stored.is_some() || self.rare.tail().is_some() {
            self.rare_for_write(db).resolved_type_predicate.set(stored);
        }
    }
    #[inline]
    pub fn this_parameter(&self) -> Option<P<'db, Symbol<'db>>> {
        self.rare.tail()?.this_parameter.get()
    }
    #[inline]
    pub fn set_this_parameter(
        &self,
        db: crate::CheckerDb<'db>,
        this_parameter: Option<P<'db, Symbol<'db>>>,
    ) {
        if this_parameter.is_some() || self.rare.tail().is_some() {
            self.rare_for_write(db).this_parameter.set(this_parameter);
        }
    }
    #[inline]
    pub fn isolated_signature_type(&self) -> Option<P<'db, Type<'db>>> {
        self.rare.tail()?.isolated_signature_type.get()
    }
    #[inline]
    pub fn set_isolated_signature_type(
        &self,
        db: crate::CheckerDb<'db>,
        t: Option<P<'db, Type<'db>>>,
    ) {
        if t.is_some() || self.rare.tail().is_some() {
            self.rare_for_write(db).isolated_signature_type.set(t);
        }
    }
    #[inline]
    pub fn composite(&self) -> Option<P<'db, CompositeSignature<'db>>> {
        self.rare.tail()?.composite.get()
    }
    #[inline]
    pub fn set_composite(
        &self,
        db: crate::CheckerDb<'db>,
        composite: Option<P<'db, CompositeSignature<'db>>>,
    ) {
        if composite.is_some() || self.rare.tail().is_some() {
            self.rare_for_write(db).composite.set(composite);
        }
    }
    #[inline]
    pub fn parameters(&self) -> &'db [P<'db, Symbol<'db>>] {
        self.parameters.get()
    }
    #[inline]
    pub fn has_rest_parameter(&self) -> bool {
        self.flags.get().intersects(SignatureFlags::HasRestParameter)
    }
    #[inline]
    pub fn min_argument_count(&self) -> usize {
        self.min_argument_count.get()
    }
}

#[derive(Default)]
pub struct CompositeSignature<'db> {
    pub(crate) is_union: tsrs_core::SharedCell<bool>, // True for union, false for intersection
    pub(crate) signatures: tsrs_core::ThinSliceCell<'db, P<'db, Signature<'db>>>, // Individual signatures
}

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub enum TypePredicateKind {
    #[default]
    This,
    Identifier,
    AssertsThis,
    AssertsIdentifier,
}

#[derive(Default)]
pub struct TypePredicate<'db> {
    pub(crate) kind: TypePredicateKind,
    pub(crate) parameter_index: Option<usize>,
    pub(crate) parameter_name: &'db str,
    pub(crate) t: Option<P<'db, Type<'db>>>,
}

// types.go:1774
pub fn new_type_predicate<'db>(
    db: crate::CheckerDb<'db>,
    kind: TypePredicateKind,
    parameter_name: &str,
    parameter_index: Option<usize>,
    t: Option<P<'db, Type<'db>>>,
) -> P<'db, TypePredicate<'db>> {
    P::new(
        db,
        TypePredicate { kind, parameter_index, parameter_name: alloc_str(db, parameter_name), t },
    )
}

impl<'db> TypePredicate<'db> {
    #[inline]
    pub fn type_(&self) -> Option<P<'db, Type<'db>>> {
        self.t
    }
    #[inline]
    pub fn kind(&self) -> TypePredicateKind {
        self.kind
    }
    #[inline]
    pub fn parameter_index(&self) -> Option<usize> {
        self.parameter_index
    }
    #[inline]
    pub fn parameter_name(&self) -> &'db str {
        self.parameter_name
    }
}

// IndexInfo

#[derive(Default)]
pub struct IndexInfo<'db> {
    pub(crate) key_type: Option<P<'db, Type<'db>>>,
    pub value_type: Option<P<'db, Type<'db>>>,
    pub(crate) is_readonly: bool,
    pub(crate) declaration: Option<P<'db, Node<'db>>>, // IndexSignatureDeclaration
    pub(crate) index_symbol: tsrs_core::SharedCell<Option<P<'db, Symbol<'db>>>>, // Synthetic property symbol for this index signature
    pub(crate) components: ThinSlice<'db, P<'db, Node<'db>>>, // ElementWithComputedPropertyName
}

// types.go:1805
pub fn new_index_info<'db>(
    db: crate::CheckerDb<'db>,
    key_type: P<'db, Type<'db>>,
    value_type: P<'db, Type<'db>>,
    is_readonly: bool,
    declaration: Option<P<'db, Node<'db>>>,
) -> P<'db, IndexInfo<'db>> {
    P::new(
        db,
        IndexInfo {
            key_type: Some(key_type),
            value_type: Some(value_type),
            is_readonly,
            declaration,
            ..Default::default()
        },
    )
}

impl<'db> IndexInfo<'db> {
    #[inline]
    pub fn key_type(&self) -> P<'db, Type<'db>> {
        self.key_type.unwrap()
    }
    #[inline]
    pub fn value_type(&self) -> P<'db, Type<'db>> {
        self.value_type.unwrap()
    }
    #[inline]
    pub fn is_readonly(&self) -> bool {
        self.is_readonly
    }
    #[inline]
    pub fn declaration(&self) -> Option<P<'db, Node<'db>>> {
        self.declaration
    }
}

/// Ternary values are defined such that x & y picks the lesser in the order False < Unknown < Maybe < True,
/// and x | y picks the greater in the order False < Unknown < Maybe < True.
///
/// Generally, Ternary.Maybe is used as the result of a relation that depends on itself, and Ternary.Unknown
/// is used as the result of a variance check that depends on itself. We make a distinction because we don't
/// want to cache circular variance check results.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
pub struct Ternary(i8);

impl Ternary {
    pub(crate) const FALSE: Ternary = Ternary(0);
    pub(crate) const UNKNOWN: Ternary = Ternary(1);
    pub(crate) const MAYBE: Ternary = Ternary(3);
    pub const TRUE: Ternary = Ternary(-1);
}

impl std::ops::BitAnd for Ternary {
    type Output = Ternary;
    #[inline]
    fn bitand(self, rhs: Ternary) -> Ternary {
        Ternary(self.0 & rhs.0)
    }
}
impl std::ops::BitOr for Ternary {
    type Output = Ternary;
    #[inline]
    fn bitor(self, rhs: Ternary) -> Ternary {
        Ternary(self.0 | rhs.0)
    }
}
impl std::ops::BitAndAssign for Ternary {
    #[inline]
    fn bitand_assign(&mut self, rhs: Ternary) {
        self.0 &= rhs.0;
    }
}
impl std::ops::BitOrAssign for Ternary {
    #[inline]
    fn bitor_assign(&mut self, rhs: Ternary) {
        self.0 |= rhs.0;
    }
}

/// Caller-provided callback for `Checker::new_inference_context_worker`.
pub type TypeComparer<'db> = &'db (
         dyn Fn(&mut Checker<'db>, P<'db, Type<'db>>, P<'db, Type<'db>>, bool) -> Ternary
             + Sync
             + Send
     );

#[derive(Clone, Copy, Debug)]
pub struct LanguageFeatureMinimumTargetMap {
    pub(crate) async_functions: ScriptTarget,
    pub(crate) for_await_of: ScriptTarget,
    pub(crate) async_generators: ScriptTarget,
    pub(crate) object_spread_rest: ScriptTarget,
    pub(crate) private_names_and_class_static_blocks: ScriptTarget,
    pub(crate) using_and_await_using: ScriptTarget,
    pub(crate) class_and_class_element_decorators: ScriptTarget,
}

pub(crate) static LANGUAGE_FEATURE_MINIMUM_TARGET: LanguageFeatureMinimumTargetMap =
    LanguageFeatureMinimumTargetMap {
        async_functions: ScriptTarget::ES2017,
        for_await_of: ScriptTarget::ES2018,
        async_generators: ScriptTarget::ES2018,
        object_spread_rest: ScriptTarget::ES2018,
        private_names_and_class_static_blocks: ScriptTarget::ES2022,
        using_and_await_using: ScriptTarget::ES_NEXT,
        class_and_class_element_decorators: ScriptTarget::ES_NEXT,
    };

// Each checker owns the mutable indirection as well as the link record.
impl Clone for TypeNodeLinks<'_> {
    fn clone(&self) -> Self {
        let copy = Self {
            resolved_type: self.resolved_type.clone(),
            outer_type_parameters: Cell::new(None),
        };
        if let Some(stored) = self.outer_type_parameters.get() {
            copy.set_outer_type_parameters(stored.db, Some(stored.list.get()));
        }
        copy
    }
}

impl Clone for ValueSymbolLinks<'_> {
    fn clone(&self) -> Self {
        let fields = match self.fields.get() {
            ValueSymbolFields::Tail(src) => {
                let db = src.db.unwrap();
                let tail = P::new(db, ValueSymbolLinksTail { db: Some(db), ..Default::default() });
                tail.target.set(src.target.get());
                tail.mapper.set(src.mapper.get());
                tail.write_type.set(src.write_type.get());
                tail.name_type.set(src.name_type.get());
                tail.containing_type.set(src.containing_type.get());
                ValueSymbolFields::Tail(tail)
            }
            inline => inline,
        };
        Self { resolved_type: self.resolved_type.clone(), fields: Cell::new(fields) }
    }
}

/// Go `getSymbolTable(&cell)` for an overlay cell. Shared graph: a frozen table is copied to the checker's
/// own arena before it is written (the copy replaces it in the overlay).
fn ov_symbol_table<'db>(
    db: crate::CheckerDb<'db>,
    cell: &OvExact<Option<P<'db, SymbolTable<'db>>>>,
) -> P<'db, SymbolTable<'db>> {
    if let Some(table) = cell.get() {
        if !tsrs_core::sharedgraph::frozen(table.get()) {
            return table;
        }
        let copy = table.clone_table(db);
        cell.set(Some(copy));
        return copy;
    }
    let table = tsrs_ast::store(db, SymbolTable::default());
    cell.set(Some(table));
    table
}

tsrs_core::shared_flags!(ObjectFlags, SignatureFlags);
tsrs_core::shared_scalar!(SignatureId);
impl tsrs_core::frozen::SharedValue for TypeTail<'_> {
    tsrs_core::shared_fallback!(@body);
}

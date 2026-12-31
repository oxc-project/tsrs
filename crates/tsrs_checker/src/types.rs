use std::fmt;
use std::hash::Hash;
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::direct_bitflags as bitflags;
use tsrs_core::sharedgraph::{OvCell, OvExact};
use tsrs_core::{TextPos, ThinSlice};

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

pub struct GoMap<'cx, K: 'cx, V: 'cx>(
    OvExact<Option<P<'cx, tsrs_core::FrozenCell<FxHashMap<K, V>>>>>,
);

// A fork reads the frozen seed table until the first write.
impl<K, V> Clone for GoMap<'_, K, V> {
    fn clone(&self) -> Self {
        Self(OvExact::new(self.0.get()))
    }
}

impl<'cx, K: 'cx, V: 'cx> Default for GoMap<'cx, K, V> {
    #[inline]
    fn default() -> Self {
        GoMap(OvExact::new(None))
    }
}

impl<'db: 'cx, 'cx, K: Eq + Hash + Clone + Send + Sync + 'cx, V: Clone + Send + Sync + 'cx>
    GoMap<'cx, K, V>
where
    tsrs_core::FrozenCell<FxHashMap<K, V>>: crate::storage::CheckerRecord<'db, 'cx>,
{
    /// Go `m = make(map[K]V)`.
    #[inline]
    pub(crate) fn make(&self, db: crate::CheckerDb<'db, 'cx>) {
        self.0.set(Some(db.record(tsrs_core::FrozenCell::new(FxHashMap::default()))));
    }
    /// Shared graph: the table, copied into this checker's arena first if it is frozen.
    #[inline]
    fn for_write(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
    ) -> Option<P<'cx, tsrs_core::FrozenCell<FxHashMap<K, V>>>> {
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
    pub(crate) fn set(&self, db: crate::CheckerDb<'db, 'cx>, key: K, value: V) {
        let m = if let Some(m) = self.for_write(db) {
            m
        } else {
            self.make(db);
            self.0.get().unwrap()
        };
        m.borrow_mut().insert(key, value);
    }

    #[inline]
    pub(crate) fn set_ref(&self, m: Option<P<'cx, tsrs_core::FrozenCell<FxHashMap<K, V>>>>) {
        self.0.set(m);
    }
    /// Go `a.m = someFreshlyBuiltMap`.
    #[inline]
    pub(crate) fn assign(&self, db: crate::CheckerDb<'db, 'cx>, m: FxHashMap<K, V>) {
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

// Resolved types are hot and need a single load. The second word holds
// the other frequent association or a typed borrow of a larger record.
// A freshly instantiated symbol already points to the symbol that owns its
// declarations. Reuse that link only when it names the exact target.
#[derive(Default)]
pub struct ValueSymbolLinks<'db, 'cx> {
    pub(crate) resolved_type: Cell<Option<P<'cx, Type<'db, 'cx>>>>,
    fields: Cell<PackedFields<'db, 'cx>>,
}

type ValueSymbolFields<'db, 'cx> = tsrs_core::ptr::LinkChoice<
    'db,
    'cx,
    Symbol<'db>,
    TypeMapper<'db, 'cx>,
    Type<'db, 'cx>,
    PropertyTypes<'db, 'cx>,
    ValueSymbolLinksTail<'db, 'cx>,
>;
type PackedFields<'db, 'cx> = tsrs_core::ptr::PackedLink<
    'db,
    'cx,
    Symbol<'db>,
    TypeMapper<'db, 'cx>,
    Type<'db, 'cx>,
    PropertyTypes<'db, 'cx>,
    ValueSymbolLinksTail<'db, 'cx>,
>;

#[repr(align(8))]
struct PropertyTypes<'db, 'cx> {
    origin: Option<P<'db, Symbol<'db>>>,
    containing: P<'cx, Type<'db, 'cx>>,
    name: P<'cx, Type<'db, 'cx>>,
}

// A promoted instance can still inherit its target. First holds an
// explicit target (including None); Second denotes the declaration owner.
type LinkTarget<'db> = tsrs_core::ptr::PointerChoice<'db, Symbol<'db>, Symbol<'db>>;

#[derive(Default)]
#[repr(align(8))]
struct ValueSymbolLinksTail<'db, 'cx> {
    origin: tsrs_core::SharedCell<Option<P<'db, Symbol<'db>>>>,
    key: tsrs_core::SharedCell<Option<P<'cx, Type<'db, 'cx>>>>,
    db: Option<crate::CheckerDb<'db, 'cx>>,
    target: tsrs_core::SharedCell<LinkTarget<'db>>,
    mapper: MapperCell<'db, 'cx>,
    write_type: tsrs_core::SharedCell<Option<P<'cx, Type<'db, 'cx>>>>,
    name_type: tsrs_core::SharedCell<Option<P<'cx, Type<'db, 'cx>>>>,
    containing_type: tsrs_core::SharedCell<Option<P<'cx, Type<'db, 'cx>>>>,
}

const _: () = assert!(size_of::<ValueSymbolLinks>() == 2 * size_of::<usize>());
const _: () = assert!(size_of::<ValueSymbolLinksTail>() == size_of::<[usize; 8]>());

impl<'db: 'cx, 'cx> ValueSymbolLinks<'db, 'cx> {
    #[inline]
    pub fn mapped(
        db: crate::CheckerDb<'db, 'cx>,
        containing: P<'cx, Type<'db, 'cx>>,
        name: P<'cx, Type<'db, 'cx>>,
        key: P<'cx, Type<'db, 'cx>>,
        origin: Option<P<'db, Symbol<'db>>>,
    ) -> Self {
        // Most mapped members keep the original key as their name. Keep a
        // single immutable copy until remapping or a later write separates them.
        let fields = if name == key {
            ValueSymbolFields::Mapped(P::new(&db.data, PropertyTypes { origin, containing, name }))
        } else {
            ValueSymbolFields::Extra(P::new(
                &db.data,
                ValueSymbolLinksTail {
                    db: Some(db),
                    containing_type: tsrs_core::SharedCell::new(Some(containing)),
                    name_type: tsrs_core::SharedCell::new(Some(name)),
                    key: tsrs_core::SharedCell::new(Some(key)),
                    origin: tsrs_core::SharedCell::new(origin),
                    ..Default::default()
                },
            ))
        };
        Self { resolved_type: Cell::new(None), fields: Cell::new(PackedFields::pack(fields)) }
    }

    #[inline]
    pub fn mapped_key(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        match self.fields.get().unpack() {
            ValueSymbolFields::Mapped(p) => Some(p.name),
            ValueSymbolFields::Extra(tail) => tail.key.get(),
            _ => None,
        }
    }

    pub fn set_mapped_key(&self, db: crate::CheckerDb<'db, 'cx>, key: P<'cx, Type<'db, 'cx>>) {
        self.tail_for_write(db).key.set(Some(key));
    }

    #[inline]
    pub fn synthetic_origin(&self) -> Option<P<'db, Symbol<'db>>> {
        match self.fields.get().unpack() {
            ValueSymbolFields::Origin(origin) => Some(origin),
            ValueSymbolFields::Mapped(p) => p.origin,
            ValueSymbolFields::Extra(tail) => tail.origin.get(),
            _ => None,
        }
    }

    pub fn set_origin(&self, db: crate::CheckerDb<'db, 'cx>, origin: P<'db, Symbol<'db>>) {
        match self.fields.get().unpack() {
            ValueSymbolFields::Target(None) | ValueSymbolFields::Origin(_) => {
                self.replace_fields(ValueSymbolFields::Origin(origin));
            }
            _ => self.tail_for_write(db).origin.set(Some(origin)),
        }
    }

    #[inline]
    pub(crate) fn resolved(t: P<'cx, Type<'db, 'cx>>) -> Self {
        Self { resolved_type: Cell::new(Some(t)), ..Self::default() }
    }

    #[inline]
    pub fn instantiated(
        db: crate::CheckerDb<'db, 'cx>,
        instance: P<'db, Symbol<'db>>,
        target: P<'db, Symbol<'db>>,
        mapper: P<'cx, TypeMapper<'db, 'cx>>,
        name_type: Option<P<'cx, Type<'db, 'cx>>>,
    ) -> Self {
        let fields = if name_type.is_some() || instance.shared_data_owner() != Some(target) {
            ValueSymbolFields::Extra(P::new(
                &db.data,
                ValueSymbolLinksTail {
                    db: Some(db),
                    target: tsrs_core::SharedCell::new(LinkTarget::First(Some(target))),
                    mapper: MapperCell::new(Some(mapper)),
                    name_type: tsrs_core::SharedCell::new(name_type),
                    ..Default::default()
                },
            ))
        } else {
            escape_mapper(mapper);
            ValueSymbolFields::Mapper(Some(mapper))
        };
        Self { resolved_type: Cell::new(None), fields: Cell::new(PackedFields::pack(fields)) }
    }

    #[inline(never)]
    fn new_tail(
        db: crate::CheckerDb<'db, 'cx>,
        value: ValueSymbolFields<'db, 'cx>,
    ) -> P<'cx, ValueSymbolLinksTail<'db, 'cx>> {
        let mut tail = ValueSymbolLinksTail { db: Some(db), ..Default::default() };
        match value {
            ValueSymbolFields::Target(target) => {
                tail.target = tsrs_core::SharedCell::new(LinkTarget::First(target));
            }
            ValueSymbolFields::Mapper(mapper) => {
                tail.target = tsrs_core::SharedCell::new(LinkTarget::Second(None));
                tail.mapper = MapperCell::new(mapper);
            }
            ValueSymbolFields::Containing(t) => tail.containing_type.set(Some(t)),
            ValueSymbolFields::Name(t) => tail.name_type.set(Some(t)),
            ValueSymbolFields::Origin(origin) => tail.origin.set(Some(origin)),
            ValueSymbolFields::Mapped(types) => {
                tail.containing_type.set(Some(types.containing));
                tail.name_type.set(Some(types.name));
                tail.key.set(Some(types.name));
                tail.origin.set(types.origin);
            }
            ValueSymbolFields::Both(types) => {
                tail.containing_type.set(Some(types.containing));
                tail.name_type.set(Some(types.name));
            }
            ValueSymbolFields::Extra(_) => unreachable!(),
        }
        P::new(&db.data, tail)
    }

    #[inline]
    fn tail_for_write(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
    ) -> P<'cx, ValueSymbolLinksTail<'db, 'cx>> {
        let fields = self.fields.get().unpack();
        if let ValueSymbolFields::Extra(tail) = fields {
            return tail;
        }
        let tail = Self::new_tail(db, fields);
        self.replace_fields(ValueSymbolFields::Extra(tail));
        tail
    }

    #[inline]
    fn replace_fields(&self, fields: ValueSymbolFields<'db, 'cx>) {
        self.fields.set(PackedFields::pack(fields));
    }

    #[inline]
    pub(crate) fn instantiation(
        &self,
        symbol: P<'db, Symbol<'db>>,
    ) -> (P<'db, Symbol<'db>>, Option<P<'cx, TypeMapper<'db, 'cx>>>) {
        match self.fields.get().unpack() {
            ValueSymbolFields::Mapper(mapper) => (symbol.shared_data_owner().unwrap(), mapper),
            ValueSymbolFields::Target(Some(target)) => (target, None),
            ValueSymbolFields::Extra(tail) => {
                (Self::explicit_target(tail, symbol).unwrap(), tail.mapper.get())
            }
            _ => unreachable!("instantiated symbol without a target"),
        }
    }

    #[inline]
    fn explicit_target(
        tail: P<'cx, ValueSymbolLinksTail<'db, 'cx>>,
        symbol: P<'db, Symbol<'db>>,
    ) -> Option<P<'db, Symbol<'db>>> {
        match tail.target.get() {
            LinkTarget::First(target) => target,
            LinkTarget::Second(_) => symbol.shared_data_owner(),
        }
    }
    #[inline]
    pub fn target(&self, symbol: P<'db, Symbol<'db>>) -> Option<P<'db, Symbol<'db>>> {
        match self.fields.get().unpack() {
            ValueSymbolFields::Target(target) => target,
            ValueSymbolFields::Mapper(_) => symbol.shared_data_owner(),
            ValueSymbolFields::Extra(tail) => Self::explicit_target(tail, symbol),
            _ => None,
        }
    }

    #[inline]
    pub fn set_target(&self, db: crate::CheckerDb<'db, 'cx>, target: Option<P<'db, Symbol<'db>>>) {
        match self.fields.get().unpack() {
            ValueSymbolFields::Target(_) => self.replace_fields(ValueSymbolFields::Target(target)),
            ValueSymbolFields::Containing(_)
            | ValueSymbolFields::Name(_)
            | ValueSymbolFields::Both(_)
                if target.is_none() => {}
            _ => self.tail_for_write(db).target.set(LinkTarget::First(target)),
        }
    }

    #[inline]
    pub fn mapper(&self) -> Option<P<'cx, TypeMapper<'db, 'cx>>> {
        match self.fields.get().unpack() {
            ValueSymbolFields::Mapper(mapper) => mapper,
            ValueSymbolFields::Extra(tail) => tail.mapper.get(),
            _ => None,
        }
    }

    #[inline]
    pub fn set_mapper(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        mapper: Option<P<'cx, TypeMapper<'db, 'cx>>>,
    ) {
        match self.fields.get().unpack() {
            ValueSymbolFields::Mapper(_) => {
                if let Some(m) = mapper {
                    escape_mapper(m);
                }
                self.replace_fields(ValueSymbolFields::Mapper(mapper));
            }
            ValueSymbolFields::Extra(tail) => tail.mapper.set(mapper),
            _ if mapper.is_none() => {}
            _ => self.tail_for_write(db).mapper.set(mapper),
        }
    }

    #[inline]
    pub fn containing_type(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        match self.fields.get().unpack() {
            ValueSymbolFields::Containing(t) => Some(t),
            ValueSymbolFields::Both(pair) | ValueSymbolFields::Mapped(pair) => {
                Some(pair.containing)
            }
            ValueSymbolFields::Extra(tail) => tail.containing_type.get(),
            _ => None,
        }
    }

    #[inline]
    fn property(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        containing: Option<P<'cx, Type<'db, 'cx>>>,
        name: Option<P<'cx, Type<'db, 'cx>>>,
    ) {
        self.replace_fields(match (containing, name) {
            (None, None) => ValueSymbolFields::Target(None),
            (Some(t), None) => ValueSymbolFields::Containing(t),
            (None, Some(t)) => ValueSymbolFields::Name(t),
            (Some(containing), Some(name)) => ValueSymbolFields::Both(P::new(
                &db.data,
                PropertyTypes { origin: None, containing, name },
            )),
        });
    }

    #[inline]
    pub fn set_containing_type(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        containing: Option<P<'cx, Type<'db, 'cx>>>,
    ) {
        match self.fields.get().unpack() {
            ValueSymbolFields::Target(None) | ValueSymbolFields::Containing(_) => {
                self.property(db, containing, None);
            }
            ValueSymbolFields::Name(name) => self.property(db, containing, Some(name)),
            ValueSymbolFields::Both(pair) => self.property(db, containing, Some(pair.name)),
            ValueSymbolFields::Extra(tail) => tail.containing_type.set(containing),
            _ if containing.is_none() => {}
            _ => self.tail_for_write(db).containing_type.set(containing),
        }
    }

    #[inline]
    pub fn name_type(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        match self.fields.get().unpack() {
            ValueSymbolFields::Name(t) => Some(t),
            ValueSymbolFields::Both(pair) | ValueSymbolFields::Mapped(pair) => Some(pair.name),
            ValueSymbolFields::Extra(tail) => tail.name_type.get(),
            _ => None,
        }
    }

    #[inline]
    pub fn set_name_type(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        name: Option<P<'cx, Type<'db, 'cx>>>,
    ) {
        match self.fields.get().unpack() {
            ValueSymbolFields::Target(None) | ValueSymbolFields::Name(_) => {
                self.property(db, None, name);
            }
            ValueSymbolFields::Containing(containing) => self.property(db, Some(containing), name),
            ValueSymbolFields::Both(pair) => self.property(db, Some(pair.containing), name),
            ValueSymbolFields::Extra(tail) => tail.name_type.set(name),
            _ if name.is_none() => {}
            _ => self.tail_for_write(db).name_type.set(name),
        }
    }

    #[inline]
    pub fn write_type(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        match self.fields.get().unpack() {
            ValueSymbolFields::Extra(tail) => tail.write_type.get(),
            _ => None,
        }
    }

    #[inline]
    pub fn set_write_type(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        t: Option<P<'cx, Type<'db, 'cx>>>,
    ) {
        if t.is_some() || matches!(self.fields.get().unpack(), ValueSymbolFields::Extra(_)) {
            self.tail_for_write(db).write_type.set(t);
        }
    }
}

// Additional links for deferred type symbols

#[derive(Clone, Default)]
pub struct DeferredSymbolLinks<'db, 'cx> {
    pub(crate) parent: Cell<Option<P<'cx, Type<'db, 'cx>>>>, // Source union/intersection of a deferred type
    pub(crate) constituents: Cell<&'cx [P<'cx, Type<'db, 'cx>>]>, // Calculated list of constituents for a deferred type
    pub(crate) write_constituents: Cell<&'cx [P<'cx, Type<'db, 'cx>>]>, // Constituents of a deferred `writeType`
}

// Links for alias symbols

#[derive(Clone, Default)]
pub struct AliasSymbolLinks<'db> {
    pub(crate) immediate_target: Cell<Option<P<'db, Symbol<'db>>>>, // Immediate target of an alias. May be another alias. Do not access directly, use `checker.getImmediateAliasedSymbol` instead.
    pub(crate) alias_target: Cell<Option<P<'db, Symbol<'db>>>>, // Resolved (non-alias) target of an alias
    pub(crate) referenced: Cell<bool>, // True if alias symbol has been referenced as a value that can be emitted
    pub(crate) type_only_declaration: Cell<Option<P<'db, Node<'db>>>>, // First resolved alias declaration that makes the symbol only usable in type constructs
}

// Links for module symbols

#[derive(Clone, Default)]
pub struct ModuleSymbolLinks<'db, 'cx> {
    pub(crate) resolved_exports: Cell<Option<P<'db, SymbolTable<'db>>>>, // Resolved exports of module or combined early- and late-bound static members of a class.
    pub(crate) type_only_export_star_map: GoMap<'cx, &'db str, P<'db, Node<'db>>>, // Set on a module symbol when some of its exports were resolved through a 'export type * from "mod"' declaration
    pub(crate) exports_checked: Cell<bool>,
}

#[derive(Clone, Default)]
pub struct ReverseMappedSymbolLinks<'db, 'cx> {
    pub(crate) property_type: Cell<Option<P<'cx, Type<'db, 'cx>>>>,
    pub(crate) mapped_type: Cell<Option<P<'cx, Type<'db, 'cx>>>>, // References a mapped type
    pub(crate) constraint_type: Cell<Option<P<'cx, Type<'db, 'cx>>>>, // References an index type
}

// Links for late-bound symbols

#[derive(Clone, Default)]
pub struct LateBoundLinks<'db> {
    pub(crate) late_symbol: Cell<Option<P<'db, Symbol<'db>>>>,
}

// Links for export type symbols

#[derive(Clone, Default)]
pub struct ExportTypeLinks<'db> {
    pub(crate) target: Cell<Option<P<'db, Symbol<'db>>>>, // Target symbol
    pub(crate) originating_import: Cell<Option<P<'db, Node<'db>>>>, // Import declaration which produced the symbol, present if the symbol is marked as uncallable but had call signatures in `resolveESModuleSymbol`
}

// Links for type aliases

#[derive(Clone, Default)]
pub struct TypeAliasLinks<'db, 'cx> {
    pub(crate) declared_type: Cell<Option<P<'cx, Type<'db, 'cx>>>>,
    pub(crate) type_parameters: Cell<&'cx [P<'cx, Type<'db, 'cx>>]>, // Type parameters of type alias (undefined if non-generic)
    pub(crate) instantiations: GoPackedMap<'db, 'cx>, // Instantiations of generic type alias (undefined if non-generic)
}

// Links for declared types (type parameters, class types, interface types, enums)

#[derive(Clone, Default)]
pub struct DeclaredTypeLinks<'db, 'cx> {
    pub(crate) declared_type: Cell<Option<P<'cx, Type<'db, 'cx>>>>,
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
pub struct SwitchStatementLinks<'db, 'cx> {
    pub(crate) exhaustive_state: Cell<ExhaustiveState>, // Switch statement exhaustiveness
    pub(crate) switch_types_computed: Cell<bool>,
    pub(crate) witnesses_computed: Cell<bool>,
    pub(crate) switch_types: Cell<&'cx [P<'cx, Type<'db, 'cx>>]>,
    pub(crate) witnesses: Cell<Option<&'cx [&'db str]>>, // Go nil (non-literal case) vs empty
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
    pub(crate) left_spread: Cell<Option<P<'db, Symbol<'db>>>>, // Left source for synthetic spread property
    pub(crate) right_spread: Cell<Option<P<'db, Symbol<'db>>>>, // Right source for synthetic spread property
}

// Links for variances of type aliases and interface types

#[derive(Clone, Default)]
pub struct VarianceLinks<'cx> {
    pub(crate) variances: Cell<Option<&'cx [VarianceFlags]>>, // nil = not computed (Go distinguishes nil from empty)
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
pub struct ContainingSymbolLinks<'db, 'cx> {
    pub(crate) extended_containers_by_file: FxHashMap<NodeId, &'cx [P<'db, Symbol<'db>>]>, // Symbols of nodes which which logically contain this one, cached by file the request is made within
    pub(crate) extended_containers: Cell<Option<&'cx [P<'db, Symbol<'db>>]>>, // Containers (other than the parent) which this symbol is aliased in
    pub(crate) accessible_chain_cache:
        FxHashMap<AccessibleChainCacheKey<'db>, &'cx [P<'db, Symbol<'db>>]>,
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
    pub(crate) resolved_symbol: Cell<Option<P<'db, Symbol<'db>>>>, // Resolved symbol associated with node
}

pub struct OuterTypeParameters<'db, 'cx> {
    db: crate::CheckerDb<'db, 'cx>,
    list: crate::storage::ListCell<'cx, P<'cx, Type<'db, 'cx>>>,
    resolved: tsrs_core::SharedCell<Option<P<'cx, Type<'db, 'cx>>>>,
}

// Only anonymous object types need outer parameters. The common case
// stores just the resolved type. When a list is present, its existing
// descriptor carries the type as well, including for a computed empty list.
type TypeResolution<'db, 'cx> =
    tsrs_core::ptr::PointerPair<'cx, Type<'db, 'cx>, OuterTypeParameters<'db, 'cx>>;

#[derive(Default)]
pub struct ResolvedNodeType<'db, 'cx>(tsrs_core::SharedCell<TypeResolution<'db, 'cx>>);

impl<'db: 'cx, 'cx> ResolvedNodeType<'db, 'cx> {
    #[inline]
    pub fn get(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        match self.0.get() {
            TypeResolution::Direct(t) => t,
            TypeResolution::Indirect(stored) => stored.resolved.get(),
        }
    }

    #[inline]
    pub fn set(&self, value: Option<P<'cx, Type<'db, 'cx>>>) {
        match self.0.get() {
            TypeResolution::Direct(_) => self.0.set(TypeResolution::Direct(value)),
            TypeResolution::Indirect(stored) => stored.resolved.set(value),
        }
    }

    #[inline]
    pub fn replace(&self, value: Option<P<'cx, Type<'db, 'cx>>>) -> Option<P<'cx, Type<'db, 'cx>>> {
        let old = self.get();
        self.set(value);
        old
    }
}

#[derive(Default)]
pub struct TypeNodeLinks<'db, 'cx> {
    pub resolved_type: ResolvedNodeType<'db, 'cx>,
}

impl<'db: 'cx, 'cx> TypeNodeLinks<'db, 'cx> {
    #[inline]
    pub fn outer_type_parameter_record(&self) -> Option<P<'cx, OuterTypeParameters<'db, 'cx>>> {
        match self.resolved_type.0.get() {
            TypeResolution::Direct(_) => None,
            TypeResolution::Indirect(stored) => Some(stored),
        }
    }

    #[inline]
    pub fn outer_type_parameters(&self) -> Option<&'cx [P<'cx, Type<'db, 'cx>>]> {
        self.outer_type_parameter_record().map(|types| types.list.get())
    }

    #[inline]
    pub fn set_outer_type_parameters(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        types: Option<&'cx [P<'cx, Type<'db, 'cx>>]>,
    ) {
        let cell = &self.resolved_type.0;
        match (cell.get(), types) {
            (TypeResolution::Direct(_), None) => {}
            (TypeResolution::Indirect(stored), Some(types)) => stored.list.set(&db.data, types),
            (TypeResolution::Indirect(stored), None) => {
                cell.set(TypeResolution::Direct(stored.resolved.get()));
            }
            (TypeResolution::Direct(t), Some(types)) => {
                let stored = P::new(
                    &db.data,
                    OuterTypeParameters {
                        db,
                        list: crate::storage::ListCell::new(&db.data, types),
                        resolved: tsrs_core::SharedCell::new(t),
                    },
                );
                cell.set(TypeResolution::Indirect(stored));
            }
        }
    }
}

const _: () = assert!(size_of::<TypeNodeLinks>() == size_of::<usize>());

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
pub struct AssertionLinks<'db, 'cx> {
    pub(crate) expr_type: Cell<Option<P<'cx, Type<'db, 'cx>>>>, // Assertion expression type
}

// SourceFile links

#[derive(Clone, Default)]
pub struct SourceFileLinks<'db, 'cx> {
    pub(crate) type_checked: Cell<bool>,
    pub(crate) unused_checked: Cell<bool>,
    pub(crate) external_helpers_module: Cell<Option<P<'db, Symbol<'db>>>>,
    pub(crate) requested_external_emit_helpers: Cell<ExternalEmitHelpers>,
    pub(crate) deferred_nodes: OrderedSet<P<'db, Node<'db>>>,
    pub(crate) identifier_check_nodes: Vec<P<'db, Node<'db>>>,
    pub(crate) local_jsx_namespace: Cell<&'db str>,
    pub(crate) local_jsx_fragment_namespace: Cell<&'db str>,
    pub(crate) local_jsx_factory: Cell<Option<P<'db, Node<'db>>>>,
    pub(crate) local_jsx_fragment_factory: Cell<Option<P<'db, Node<'db>>>>,
    pub(crate) jsx_fragment_type: Cell<Option<P<'cx, Type<'db, 'cx>>>>,
}

// Signature specific links

// Call and binary expressions usually have no type predicate or never
// return type. A flag remembers that the check has already run. Only an
// actual effect or a decorator needs a second signature. These node kinds
// never overlap.
type CachedSignature<'db, 'cx> =
    tsrs_core::ptr::FlaggedPointer<'cx, Signature<'db, 'cx>, SignaturePair<'db, 'cx>>;

struct SignaturePair<'db, 'cx> {
    db: crate::CheckerDb<'db, 'cx>,
    resolved: tsrs_core::SharedCell<Option<P<'cx, Signature<'db, 'cx>>>>,
    extra: tsrs_core::SharedCell<P<'cx, Signature<'db, 'cx>>>,
}

#[derive(Default)]
pub struct ResolvedSignature<'db, 'cx>(Cell<CachedSignature<'db, 'cx>>);

impl<'db: 'cx, 'cx> ResolvedSignature<'db, 'cx> {
    #[inline]
    pub fn get(&self) -> Option<P<'cx, Signature<'db, 'cx>>> {
        match self.0.get().unpack() {
            Ok((resolved, _)) => resolved,
            Err(pair) => pair.resolved.get(),
        }
    }

    #[inline]
    pub fn set(&self, value: Option<P<'cx, Signature<'db, 'cx>>>) {
        match self.0.get().unpack() {
            Ok((_, checked)) => self.0.set(CachedSignature::direct(value, checked)),
            Err(pair) => pair.resolved.set(value),
        }
    }

    #[inline(never)]
    fn pair(
        db: crate::CheckerDb<'db, 'cx>,
        resolved: Option<P<'cx, Signature<'db, 'cx>>>,
        extra: P<'cx, Signature<'db, 'cx>>,
    ) -> CachedSignature<'db, 'cx> {
        CachedSignature::indirect(P::new(
            &db.data,
            SignaturePair {
                db,
                resolved: tsrs_core::SharedCell::new(resolved),
                extra: tsrs_core::SharedCell::new(extra),
            },
        ))
    }
}

impl Clone for ResolvedSignature<'_, '_> {
    fn clone(&self) -> Self {
        let cached = self.0.get();
        let copy = match cached.unpack() {
            Ok(_) => cached,
            Err(pair) => Self::pair(pair.db, pair.resolved.get(), pair.extra.get()),
        };
        Self(Cell::new(copy))
    }
}

#[derive(Clone, Default)]
pub struct SignatureLinks<'db, 'cx> {
    pub resolved_signature: ResolvedSignature<'db, 'cx>,
}

impl<'db: 'cx, 'cx> SignatureLinks<'db, 'cx> {
    #[inline]
    pub(crate) fn effects_signature(
        &self,
        node: P<'db, Node<'db>>,
        unknown: P<'cx, Signature<'db, 'cx>>,
    ) -> Option<P<'cx, Signature<'db, 'cx>>> {
        debug_assert!(ast::is_call_expression(node) || ast::is_binary_expression(node));
        match self.resolved_signature.0.get().unpack() {
            Ok((_, checked)) => checked.then_some(unknown),
            Err(pair) => Some(pair.extra.get()),
        }
    }

    #[inline]
    pub(crate) fn decorator_signature(
        &self,
        node: P<'db, Node<'db>>,
    ) -> Option<P<'cx, Signature<'db, 'cx>>> {
        // Invalid decorator parents still cache the any_signature sentinel.
        debug_assert!(!ast::is_call_expression(node) && !ast::is_binary_expression(node));
        match self.resolved_signature.0.get().unpack() {
            Ok(_) => None,
            Err(pair) => Some(pair.extra.get()),
        }
    }

    /// None represents a checked expression without an effect.
    #[inline]
    pub(crate) fn set_extra_signature(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        extra: Option<P<'cx, Signature<'db, 'cx>>>,
    ) {
        let slot = &self.resolved_signature.0;
        match (slot.get().unpack(), extra) {
            (Ok((resolved, _)), None) => slot.set(CachedSignature::direct(resolved, true)),
            (Err(pair), None) => slot.set(CachedSignature::direct(pair.resolved.get(), true)),
            (Ok((resolved, _)), Some(sig)) => slot.set(ResolvedSignature::pair(db, resolved, sig)),
            (Err(pair), Some(sig)) => pair.extra.set(sig),
        }
    }
}

const _: () = assert!(size_of::<SignatureLinks>() == size_of::<usize>());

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
pub struct TypeAlias<'db, 'cx> {
    pub(crate) symbol: Option<P<'db, Symbol<'db>>>,
    pub(crate) type_arguments: crate::storage::ListCell<'cx, P<'cx, Type<'db, 'cx>>>,
}

impl<'db: 'cx, 'cx> TypeAlias<'db, 'cx> {
    #[inline]
    pub fn symbol(&self) -> Option<P<'db, Symbol<'db>>> {
        self.symbol
    }
    #[inline]
    pub fn type_arguments(&self) -> &'cx [P<'cx, Type<'db, 'cx>>] {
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
pub enum AliasArg<'db, 'cx, 'a> {
    #[default]
    None,
    Some(P<'cx, TypeAlias<'db, 'cx>>),
    /// Tag a declared enum union before it enters the union cache.
    DeclaredEnum(P<'cx, TypeAlias<'db, 'cx>>),
    Pending(&'a PendingTypeAlias<'db, 'cx>),
}

pub struct PendingTypeAlias<'db, 'cx> {
    pub(crate) symbol: Option<P<'db, Symbol<'db>>>,
    pub(crate) type_arguments: Vec<P<'cx, Type<'db, 'cx>>>,
    alias: tsrs_core::SharedCell<Option<P<'cx, TypeAlias<'db, 'cx>>>>,
}

impl<'db: 'cx, 'cx> PendingTypeAlias<'db, 'cx> {
    #[inline]
    pub(crate) fn new(
        symbol: Option<P<'db, Symbol<'db>>>,
        type_arguments: Vec<P<'cx, Type<'db, 'cx>>>,
    ) -> PendingTypeAlias<'db, 'cx> {
        PendingTypeAlias { symbol, type_arguments, alias: tsrs_core::SharedCell::new(None) }
    }
}

impl<'db: 'cx, 'cx> From<Option<P<'cx, TypeAlias<'db, 'cx>>>> for AliasArg<'db, 'cx, '_> {
    #[inline]
    fn from(alias: Option<P<'cx, TypeAlias<'db, 'cx>>>) -> Self {
        alias.map_or(AliasArg::None, AliasArg::Some)
    }
}

impl<'db: 'cx, 'cx, 'a> AliasArg<'db, 'cx, 'a> {
    /// `alias` if given, else the pending one (Go: `if alias == nil { alias = c.instantiateTypeAlias(...) }`).
    #[inline]
    pub(crate) fn given_or_pending(
        alias: Option<P<'cx, TypeAlias<'db, 'cx>>>,
        pending: Option<&'a PendingTypeAlias<'db, 'cx>>,
    ) -> AliasArg<'db, 'cx, 'a> {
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
    pub(crate) fn alias(
        self,
        db: crate::CheckerDb<'db, 'cx>,
    ) -> Option<P<'cx, TypeAlias<'db, 'cx>>> {
        match self {
            AliasArg::None => None,
            AliasArg::Some(a) | AliasArg::DeclaredEnum(a) => Some(a),
            AliasArg::Pending(p) => Some(p.alias.get().unwrap_or_else(|| {
                let a = P::new(
                    &db.data,
                    TypeAlias {
                        symbol: p.symbol,
                        type_arguments: crate::storage::ListCell::new(
                            &db.data,
                            alloc_slice(&db.data, &p.type_arguments),
                        ),
                    },
                );
                p.alias.set(Some(a));
                a
            })),
        }
    }
}

/// Go's nil-receiver `(*TypeAlias).Symbol()` / `TypeArguments()`: `t.alias().symbol()` works on `Option<P<TypeAlias>>`.
pub trait TypeAliasOptExt<'db, 'cx> {
    fn symbol(self) -> Option<P<'db, Symbol<'db>>>;
    fn type_arguments(self) -> &'cx [P<'cx, Type<'db, 'cx>>];
}

impl<'db: 'cx, 'cx> TypeAliasOptExt<'db, 'cx> for Option<P<'cx, TypeAlias<'db, 'cx>>> {
    #[inline]
    fn symbol(self) -> Option<P<'db, Symbol<'db>>> {
        self?.symbol
    }
    #[inline]
    fn type_arguments(self) -> &'cx [P<'cx, Type<'db, 'cx>>] {
        self.map_or(&[], |a| a.type_arguments.get())
    }
}

// Type
//
// The optional symbol and alias share a slot until both are present.
#[repr(C, align(8))]
pub struct Type<'db, 'cx> {
    links: TypeLinks<'db, 'cx>,
    fields: TypeFields<'db, 'cx>,
}

pub struct TypeFields<'db, 'cx> {
    flags: TypeFlags,
    pub id: TypeId,
    names: tsrs_core::ptr::SparsePair<'db, 'cx, Symbol<'db>, TypeAlias<'db, 'cx>>,
}
impl<'db: 'cx, 'cx> TypeFields<'db, 'cx> {
    #[inline]
    fn new(flags: TypeFlags, id: TypeId, symbol: Option<P<'db, Symbol<'db>>>) -> Self {
        Self { flags, id, names: tsrs_core::ptr::SparsePair::with_first(symbol) }
    }
}
impl<'db: 'cx, 'cx> std::ops::Deref for Type<'db, 'cx> {
    type Target = TypeFields<'db, 'cx>;
    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.fields
    }
}
const _: () =
    assert!(std::mem::size_of::<Type>() == if cfg!(target_pointer_width = "32") { 24 } else { 32 });

const _: () = assert!(size_of::<Option<Type>>() == size_of::<Type>());

pub(crate) mod payload {
    use super::*;
    use tsrs_core::ptr::record;
    // Three frequently read decisions fit beside the discriminator without
    // changing the type header. All depend only on initial flags. In particular
    // the mapped bit, unlike the reference bit, never changes after creation.
    pub struct Properties {
        pub(super) distributed: bool,
        pub(super) apparent: bool,
        pub(super) reduced_apparent: bool,
    }
    impl Properties {
        #[inline]
        pub(super) fn new(
            flags: TypeFlags,
            object: ObjectFlags,
            distribution: &Distribution,
        ) -> Self {
            const SLOW: TypeFlags = TypeFlags::Instantiable
                .union(TypeFlags::Intersection)
                .union(TypeFlags::StringLike)
                .union(TypeFlags::NumberLike)
                .union(TypeFlags::BigIntLike)
                .union(TypeFlags::BooleanLike)
                .union(TypeFlags::ESSymbolLike)
                .union(TypeFlags::NonPrimitive)
                .union(TypeFlags::Index)
                .union(TypeFlags::Unknown);

            let plain = !object.intersects(ObjectFlags::Mapped);
            Self {
                distributed: distribution.0,
                apparent: plain && !flags.intersects(SLOW),
                reduced_apparent: plain && flags.intersects(TypeFlags::Object),
            }
        }
    }

    pub type Block<'db, 'cx, D> = record::Joined<Type<'db, 'cx>, D>;

    type Slots<'db, 'cx, D> = tsrs_core::arena::RecordBatch<'cx, Block<'db, 'cx, D>>;

    /// Each checker and fork starts with independent, empty write cursors.
    #[derive(Default)]
    pub struct Batches<'db, 'cx> {
        pub(crate) symbols: tsrs_ast::SymbolBatches<'db>,
        pub(super) objects: Slots<'db, 'cx, ObjectWithMapper<'db, 'cx>>,
        pub(super) anonymous: Slots<'db, 'cx, ObjectType<'db, 'cx>>,
        pub(super) references: Slots<'db, 'cx, TypeReference<'db, 'cx>>,
        pub(super) literals: Slots<'db, 'cx, LiteralType<'db, 'cx>>,
        pub(super) unions: Slots<'db, 'cx, UnionType<'db, 'cx>>,
        pub(super) intersections: Slots<'db, 'cx, IntersectionType<'db, 'cx>>,
        pub(crate) signatures: tsrs_core::arena::RecordBatch<'cx, Signature<'db, 'cx>>,
    }

    pub struct Distribution(pub(super) bool);
    pub trait Sealed<'db, 'cx> {
        fn into_type(
            self,
            db: crate::CheckerDb<'db, 'cx>,
            fields: TypeFields<'db, 'cx>,
            object_flags: ObjectFlags,
            distributed: Distribution,
            batches: Option<&Batches<'db, 'cx>>,
        ) -> P<'cx, Type<'db, 'cx>>;
    }
}

/// A concrete record in the semantic type graph.
pub trait TypePayload<'db, 'cx>: payload::Sealed<'db, 'cx> + Send + Sync + Sized + 'cx {
    const TAG: TypeDataTag;
}

// Keep plain and instantiated objects next to one another. Both project
// to the same public object type. Every structured variant starts with
// its member layout so the common projection can use a single range check.
macro_rules! type_payloads {
    (@view ObjectWithMapper) => { ObjectType<'db,'cx> };
    (@view $record:ident) => { $record<'db,'cx> };
    ($($( [$plain:ident] )? $tag:ident => $record:ident $($slot:ident)?,)+) => {
        #[repr(u8)]
        #[derive(Clone, Copy, PartialEq, Eq, Debug, zerocopy::IntoBytes, zerocopy::Immutable)]
        pub enum TypeDataTag {
            $($tag,)+
        }
        #[derive(Clone, Copy)]
        pub enum TypeData<'db,'cx,'a> { $($tag(&'a type_payloads!(@view $record)),)+ }
        #[doc(hidden)]
        #[repr(u8)]
        pub enum TypeLinks<'db,'cx> {
            $(
                $($plain(payload::Properties, tsrs_core::SharedCell<ObjectFlags>, &'cx ObjectType<'db,'cx>),)?
                $tag(payload::Properties, tsrs_core::SharedCell<ObjectFlags>, &'cx $record<'db,'cx>),
            )+
        }

        impl TypeLinks<'_, '_> {
            #[inline]
            fn kind(&self) -> TypeDataTag {
                match self {$(Self::$tag(..) => TypeDataTag::$tag,)+ Self::PlainObject(..)=>TypeDataTag::Object,}
            }
            #[inline]
            fn attributes(&self) -> &tsrs_core::SharedCell<ObjectFlags> {
                match self { $( Self::$tag(_, flags, _) )|+ | Self::PlainObject(_,flags,_) => flags }
            }
            #[inline]
            fn properties(&self) -> &payload::Properties {
                match self { $( Self::$tag(properties, _, _) )|+ | Self::PlainObject(properties,_,_) => properties }
            }
        }
        $(
            impl<'db:'cx,'cx> payload::Sealed<'db,'cx> for $record<'db,'cx> {
                #[inline]
                fn into_type(self,db:crate::CheckerDb<'db,'cx>,fields: TypeFields<'db,'cx>,object_flags: ObjectFlags,distributed:payload::Distribution,_batches: Option<&payload::Batches<'db,'cx>>)->P<'cx,Type<'db,'cx>> {
                    use crate::storage::CheckerRecord;
                    let properties=payload::Properties::new(fields.flags,object_flags,&distributed);
                    let make_header=|data| Type {
                        links: TypeLinks::$tag(properties,tsrs_core::SharedCell::new(object_flags),data),
                        fields,
                    };
                    $(if let Some(batches) = _batches {
                        let (header,_)=payload::Block::<Self>::allocate_batch(&batches.$slot,||payload::Block::<Self>::writer(db),self,make_header);
                        return header;
                    })?
                    let (header,_)=payload::Block::<Self>::allocate(&payload::Block::<Self>::writer(db),self,make_header);
                    header
                }
            }
            impl<'db:'cx,'cx> TypePayload<'db,'cx> for $record<'db,'cx> {
                const TAG: TypeDataTag = TypeDataTag::$tag;
            }
        )+
        impl<'db:'cx,'cx> Type<'db,'cx> {
            #[inline]
            pub fn data(&self) -> TypeData<'db,'cx,'_> {
                match self.links {
                    $(TypeLinks::$tag(_,_,data)=>TypeData::$tag(data),)+
                    TypeLinks::PlainObject(_,_,object) => TypeData::Object(object),
                }
            }
            #[inline]
            pub fn data_tag(&self)->TypeDataTag { self.links.kind() }
            #[inline]
            pub(crate) fn is_distributed(&self)->bool {self.links.properties().distributed}
            #[inline]
            pub(crate) fn already_apparent(&self)->bool {self.links.properties().apparent}
            #[inline]
            pub(crate) fn already_reduced_apparent(&self)->bool {self.links.properties().reduced_apparent}
        }
    };
}

type_payloads! {
    Intrinsic => IntrinsicType,
    Literal => LiteralType literals,
    UniqueESSymbol => UniqueESSymbolType,
    [PlainObject] Object => ObjectWithMapper objects,
    TypeReference => TypeReference references,
    Interface => InterfaceType,
    Tuple => TupleType,
    InstantiationExpression => InstantiationExpressionType,
    Mapped => MappedType,
    ReverseMapped => ReverseMappedType,
    EvolvingArray => EvolvingArrayType,
    Union => UnionType unions,
    Intersection => IntersectionType intersections,
    TypeParameter => TypeParameter,
    Index => IndexType,
    IndexedAccess => IndexedAccessType,
    TemplateLiteral => TemplateLiteralType,
    StringMapping => StringMappingType,
    Substitution => SubstitutionType,
    Conditional => ConditionalType,
}

impl<'db: 'cx, 'cx> Type<'db, 'cx> {
    /// The concrete payload determines the variant independently of the semantic flags.
    #[inline]
    pub fn alloc<T: TypePayload<'db, 'cx>>(
        db: crate::CheckerDb<'db, 'cx>,
        flags: TypeFlags,
        object_flags: ObjectFlags,
        id: TypeId,
        data: T,
    ) -> P<'cx, Type<'db, 'cx>> {
        data.into_type(
            db,
            TypeFields::new(flags, id, None),
            object_flags,
            payload::Distribution(false),
            None,
        )
    }

    #[inline]
    pub(crate) fn alloc_in<T: TypePayload<'db, 'cx>>(
        batches: &payload::Batches<'db, 'cx>,
        db: crate::CheckerDb<'db, 'cx>,
        flags: TypeFlags,
        object_flags: ObjectFlags,
        id: TypeId,
        symbol: Option<P<'db, Symbol<'db>>>,
        data: T,
    ) -> P<'cx, Type<'db, 'cx>> {
        data.into_type(
            db,
            TypeFields::new(flags, id, symbol),
            object_flags,
            payload::Distribution(false),
            Some(batches),
        )
    }

    pub(crate) fn alloc_distributed_parameter(
        db: crate::CheckerDb<'db, 'cx>,
        id: TypeId,
        source: P<'cx, Type<'db, 'cx>>,
    ) -> P<'cx, Type<'db, 'cx>> {
        let data = TypeParameter::default();
        data.constraint.set(Some(source));
        payload::Sealed::into_type(
            data,
            db,
            TypeFields::new(TypeFlags::TypeParameter, id, source.symbol()),
            ObjectFlags::None,
            payload::Distribution(true),
            None,
        )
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
        self.links.attributes().get()
    }

    /// Read this checker's lazy flags in addition to the flags present at
    /// publication. The dirty bitmap uses the address of the flag word, while
    /// the per-checker overlay is indexed by the owning type's ID.
    #[inline]
    pub(crate) fn object_flags_lazy(&self) -> ObjectFlags {
        let flags = self.object_flags();
        if !tsrs_core::sharedgraph::dirty(std::ptr::from_ref(self.links.attributes()).addr()) {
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
        debug_assert_eq!(
            self.object_flags().intersects(ObjectFlags::Mapped),
            flags.intersects(ObjectFlags::Mapped)
        );
        if tsrs_core::sharedgraph::frozen(self) {
            tsrs_core::sharedgraph::set_id_word_frozen(
                std::ptr::from_ref(self.links.attributes()).addr(),
                self.id.0,
                flags.bits() as u64,
            );
            return;
        }
        self.links.attributes().set(flags);
    }

    // Casts for concrete struct types

    #[inline]
    pub fn as_intrinsic_type(&self) -> &IntrinsicType<'db, 'cx> {
        let TypeLinks::Intrinsic(_, _, data) = self.links else { panic!("expected IntrinsicType") };
        data
    }
    // Both headers point to the same regular type, fresh type and value.
    // The checker updates only the fresh link through its overlay. Keep
    // flags, identity and symbol/alias slots independent in each header.
    pub(crate) fn alloc_fresh_literal(
        db: crate::CheckerDb<'db, 'cx>,
        regular: P<'cx, Self>,
        id: TypeId,
    ) -> P<'cx, Self> {
        let TypeLinks::Literal(_, _, data) = regular.links else { panic!("expected LiteralType") };
        debug_assert_eq!(data.regular_type(), Some(regular));
        debug_assert!(data.fresh_type().is_none());
        let flags = regular.flags();
        let object = ObjectFlags::None;
        let properties = payload::Properties::new(flags, object, &payload::Distribution(false));
        let fresh = db.record(Self {
            fields: TypeFields::new(flags, id, regular.symbol()),
            links: TypeLinks::Literal(properties, tsrs_core::SharedCell::new(object), data),
        });
        data.fresh_type.set(Some(fresh));
        fresh
    }

    #[inline]
    pub fn as_literal_type(&self) -> &LiteralType<'db, 'cx> {
        let TypeLinks::Literal(_, _, data) = self.links else { panic!("expected LiteralType") };
        data
    }
    #[inline]
    pub fn as_unique_es_symbol_type(&self) -> &UniqueESSymbolType<'db, 'cx> {
        let TypeLinks::UniqueESSymbol(_, _, data) = self.links else {
            panic!("expected UniqueESSymbolType")
        };
        data
    }
    #[inline]
    pub fn as_tuple_type(&self) -> &TupleType<'db, 'cx> {
        let TypeLinks::Tuple(_, _, data) = self.links else { panic!("expected TupleType") };
        data
    }
    #[inline]
    pub fn as_instantiation_expression_type(&self) -> &InstantiationExpressionType<'db, 'cx> {
        let TypeLinks::InstantiationExpression(_, _, data) = self.links else {
            panic!("expected InstantiationExpressionType")
        };
        data
    }
    #[inline]
    pub fn as_mapped_type(&self) -> &MappedType<'db, 'cx> {
        let TypeLinks::Mapped(_, _, data) = self.links else { panic!("expected MappedType") };
        data
    }
    #[inline]
    pub fn as_reverse_mapped_type(&self) -> &ReverseMappedType<'db, 'cx> {
        let TypeLinks::ReverseMapped(_, _, data) = self.links else {
            panic!("expected ReverseMappedType")
        };
        data
    }
    #[inline]
    pub fn as_evolving_array_type(&self) -> &EvolvingArrayType<'db, 'cx> {
        let TypeLinks::EvolvingArray(_, _, data) = self.links else {
            panic!("expected EvolvingArrayType")
        };
        data
    }
    #[inline]
    pub fn as_type_parameter(&self) -> &TypeParameter<'db, 'cx> {
        let TypeLinks::TypeParameter(_, _, data) = self.links else {
            panic!("expected TypeParameter")
        };
        data
    }
    #[inline]
    pub fn as_union_type(&self) -> &'cx UnionType<'db, 'cx> {
        let TypeLinks::Union(_, _, data) = self.links else { panic!("expected UnionType") };
        data
    }
    #[inline]
    pub fn as_intersection_type(&self) -> &'cx IntersectionType<'db, 'cx> {
        let TypeLinks::Intersection(_, _, data) = self.links else {
            panic!("expected IntersectionType")
        };
        data
    }
    #[inline]
    pub fn as_index_type(&self) -> &IndexType<'db, 'cx> {
        let TypeLinks::Index(_, _, data) = self.links else { panic!("expected IndexType") };
        data
    }
    #[inline]
    pub fn as_indexed_access_type(&self) -> &IndexedAccessType<'db, 'cx> {
        let TypeLinks::IndexedAccess(_, _, data) = self.links else {
            panic!("expected IndexedAccessType")
        };
        data
    }
    #[inline]
    pub fn as_template_literal_type(&self) -> &TemplateLiteralType<'db, 'cx> {
        let TypeLinks::TemplateLiteral(_, _, data) = self.links else {
            panic!("expected TemplateLiteralType")
        };
        data
    }
    #[inline]
    pub fn as_string_mapping_type(&self) -> &StringMappingType<'db, 'cx> {
        let TypeLinks::StringMapping(_, _, data) = self.links else {
            panic!("expected StringMappingType")
        };
        data
    }
    #[inline]
    pub fn as_substitution_type(&self) -> &SubstitutionType<'db, 'cx> {
        let TypeLinks::Substitution(_, _, data) = self.links else {
            panic!("expected SubstitutionType")
        };
        data
    }
    #[inline]
    pub fn as_conditional_type(&self) -> &ConditionalType<'db, 'cx> {
        let TypeLinks::Conditional(_, _, data) = self.links else {
            panic!("expected ConditionalType")
        };
        data
    }

    // Casts for embedded struct types. `as_*` panics where Go would return nil; `try_as_*` mirrors Go's nil result.

    #[inline]
    pub fn as_structured_type(&self) -> &StructuredType<'db, 'cx> {
        self.try_as_structured_type().expect("as_structured_type: wrong type data")
    }
    #[inline]
    pub fn as_object_type(&self) -> &ObjectType<'db, 'cx> {
        self.try_as_object_type().expect("as_object_type: wrong type data")
    }
    #[inline]
    pub fn as_type_reference(&self) -> &TypeReference<'db, 'cx> {
        self.try_as_type_reference().expect("as_type_reference: wrong type data")
    }
    #[inline]
    pub fn as_interface_type(&self) -> &InterfaceType<'db, 'cx> {
        self.try_as_interface_type().expect("as_interface_type: wrong type data")
    }
    #[inline]
    pub fn as_union_or_intersection_type(&self) -> &'cx UnionOrIntersectionType<'db, 'cx> {
        self.try_as_union_or_intersection_type()
            .expect("as_union_or_intersection_type: wrong type data")
    }
    #[inline]
    pub fn try_as_constrained_type(&self) -> Option<&ConstrainedType<'db, 'cx>> {
        Some(match self.links {
            TypeLinks::TypeParameter(_, _, data) => data,
            TypeLinks::Index(_, _, data) => data,
            TypeLinks::IndexedAccess(_, _, data) => data,
            TypeLinks::TemplateLiteral(_, _, data) => data,
            TypeLinks::StringMapping(_, _, data) => data,
            TypeLinks::Substitution(_, _, data) => data,
            TypeLinks::Conditional(_, _, data) => data,
            _ => return None,
        })
    }
    #[inline]
    pub fn try_as_structured_type(&self) -> Option<&StructuredType<'db, 'cx>> {
        Some(match self.links {
            TypeLinks::PlainObject(_, _, object) => object,
            TypeLinks::Object(_, _, data) => data,
            TypeLinks::TypeReference(_, _, data) => data,
            TypeLinks::Interface(_, _, data) => data,
            TypeLinks::Tuple(_, _, data) => data,
            TypeLinks::InstantiationExpression(_, _, data) => data,
            TypeLinks::Mapped(_, _, data) => data,
            TypeLinks::ReverseMapped(_, _, data) => data,
            TypeLinks::EvolvingArray(_, _, data) => data,
            TypeLinks::Union(_, _, data) => data,
            TypeLinks::Intersection(_, _, data) => data,
            _ => return None,
        })
    }
    #[inline]
    pub fn try_as_object_type(&self) -> Option<&ObjectType<'db, 'cx>> {
        match self.links {
            TypeLinks::PlainObject(_, _, object) => Some(object),
            _ => self.object_with_mapper().map(|o| &o.base),
        }
    }
    #[inline]
    pub(crate) fn object_with_mapper(&self) -> Option<&ObjectWithMapper<'db, 'cx>> {
        Some(match self.links {
            TypeLinks::Object(_, _, data) => data,
            TypeLinks::TypeReference(_, _, data) => data,
            TypeLinks::Interface(_, _, data) => data,
            TypeLinks::Tuple(_, _, data) => data,
            TypeLinks::InstantiationExpression(_, _, data) => data,
            TypeLinks::Mapped(_, _, data) => data,
            TypeLinks::ReverseMapped(_, _, data) => data,
            TypeLinks::EvolvingArray(_, _, data) => data,
            _ => return None,
        })
    }
    #[inline]
    pub fn try_as_type_reference(&self) -> Option<&TypeReference<'db, 'cx>> {
        Some(match self.links {
            TypeLinks::TypeReference(_, _, data) => data,
            TypeLinks::Interface(_, _, data) => data,
            TypeLinks::Tuple(_, _, data) => data,
            _ => return None,
        })
    }
    #[inline]
    pub fn try_as_interface_type(&self) -> Option<&InterfaceType<'db, 'cx>> {
        Some(match self.links {
            TypeLinks::Interface(_, _, data) => data,
            TypeLinks::Tuple(_, _, data) => data,
            _ => return None,
        })
    }
    #[inline]
    pub fn try_as_union_or_intersection_type(
        &self,
    ) -> Option<&'cx UnionOrIntersectionType<'db, 'cx>> {
        Some(match self.links {
            TypeLinks::Union(_, _, data) => data,
            TypeLinks::Intersection(_, _, data) => data,
            _ => return None,
        })
    }

    // Common accessors

    #[inline]
    pub fn target(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        let flags = self.flags;
        if flags.intersects(TypeFlags::Object) {
            return self.object_target();
        }
        if flags.intersects(TypeFlags::TypeParameter) {
            return self.as_type_parameter().target.get();
        }
        if flags.intersects(TypeFlags::Index) {
            return self.as_index_type().target();
        }
        if flags.intersects(TypeFlags::StringMapping) {
            return self.as_string_mapping_type().target;
        }
        panic!("Unhandled case in Type.Target")
    }

    /// `target()` of an object type, without the flag dispatch (`target()` is out of line at most call sites).
    #[inline]
    pub(crate) fn object_target(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.object_with_mapper()?.target.get()
    }

    #[inline]
    pub(crate) fn mapper(&self) -> Option<P<'cx, TypeMapper<'db, 'cx>>> {
        let flags = self.flags;
        if flags.intersects(TypeFlags::Object) {
            return self.object_with_mapper()?.mapper.get();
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
    pub fn types(&self) -> &'cx [P<'cx, Type<'db, 'cx>>] {
        match self.links {
            TypeLinks::Union(_, _, data) => data.types(),
            TypeLinks::Intersection(_, _, data) => data.types(),
            TypeLinks::TemplateLiteral(_, _, data) => data.types,
            _ => panic!("Unhandled case in Type.Types"),
        }
    }

    #[inline]
    pub(crate) fn target_tuple_type(&self) -> TupleTarget<'db, 'cx> {
        TupleTarget(self.as_type_reference().target.get().unwrap())
    }

    #[inline]
    pub fn symbol(&self) -> Option<P<'db, Symbol<'db>>> {
        self.names.first()
    }

    #[inline]
    pub(crate) fn set_symbol(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        symbol: Option<P<'db, Symbol<'db>>>,
    ) {
        self.names.set(&db.data, symbol, self.alias());
    }

    #[inline]
    pub fn alias(&self) -> Option<P<'cx, TypeAlias<'db, 'cx>>> {
        self.names.second()
    }

    #[inline]
    pub(crate) fn init_alias(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        alias: Option<P<'cx, TypeAlias<'db, 'cx>>>,
    ) {
        // Newly allocated types start without an alias. Most stay that way.
        debug_assert!(self.alias().is_none());
        if let Some(alias) = alias {
            self.names.set(&db.data, self.symbol(), Some(alias));
        }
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
        self.links.attributes().get().intersects(ObjectFlags::Class)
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
        self.links.attributes().get().intersects(ObjectFlags::Reference)
            && self
                .as_type_reference()
                .target
                .get()
                .is_some_and(|t| t.object_flags().intersects(ObjectFlags::Tuple))
    }
}

/// Methods Go defines on `*Type` that need the pointer itself.
pub trait TypeExt<'db, 'cx> {
    /// Go `t.Distributed()`.
    fn distributed(self) -> Vec<P<'cx, Type<'db, 'cx>>>;
    /// `distributed()` without the vector, for iterating over it.
    fn distributed_iter(self) -> DistributedIter<'db, 'cx>;
}

/// The types of `TypeExt::distributed_iter`: a union's constituents, nothing for `never`, or the type itself.
pub struct DistributedIter<'db, 'cx> {
    one: Option<P<'cx, Type<'db, 'cx>>>,
    many: std::slice::Iter<'cx, P<'cx, Type<'db, 'cx>>>,
}

impl<'db: 'cx, 'cx> Iterator for DistributedIter<'db, 'cx> {
    type Item = P<'cx, Type<'db, 'cx>>;
    #[inline]
    fn next(&mut self) -> Option<P<'cx, Type<'db, 'cx>>> {
        if let Some(t) = self.one.take() {
            return Some(t);
        }
        self.many.next().copied()
    }
}

impl<'db: 'cx, 'cx> TypeExt<'db, 'cx> for P<'cx, Type<'db, 'cx>> {
    #[inline]
    fn distributed_iter(self) -> DistributedIter<'db, 'cx> {
        if self.flags.intersects(TypeFlags::Union) {
            return DistributedIter { one: None, many: self.as_union_type().types().iter() };
        }
        let one = (!self.flags.intersects(TypeFlags::Never)).then_some(self);
        DistributedIter { one, many: [].iter() }
    }

    #[inline]
    fn distributed(self) -> Vec<P<'cx, Type<'db, 'cx>>> {
        if self.flags.intersects(TypeFlags::Union) {
            return self.as_union_type().types().to_vec();
        }
        if self.flags.intersects(TypeFlags::Never) {
            return Vec::new();
        }
        vec![self]
    }
}

/// Keep the target handle while borrowing a tuple's payload.
pub(crate) struct TupleTarget<'db, 'cx>(P<'cx, Type<'db, 'cx>>);
impl<'db: 'cx, 'cx> std::ops::Deref for TupleTarget<'db, 'cx> {
    type Target = TupleType<'db, 'cx>;
    #[inline]
    fn deref(&self) -> &TupleType<'db, 'cx> {
        self.0.as_tuple_type()
    }
}

impl<'db: 'cx, 'cx, 'a> TypeData<'db, 'cx, 'a> {
    #[inline]
    pub fn as_object_type(&self) -> Option<&'a ObjectType<'db, 'cx>> {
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
        impl<'db: 'cx, 'cx> std::ops::Deref for $t<'db, 'cx> {
            type Target = $parent<'db, 'cx>;
            #[inline]
            fn deref(&self) -> &$parent<'db, 'cx> {
                &self.$field
            }
        }
    };
}

// IntrinsicTypeData

#[derive(Default)]
#[repr(C)]
pub struct IntrinsicType<'db, 'cx> {
    // The payload path shares the lifetime of its enclosing type record.
    pub(crate) _marker: std::marker::PhantomData<&'cx ()>,
    pub(crate) intrinsic_name: &'db str,
}

impl<'db: 'cx, 'cx> IntrinsicType<'db, 'cx> {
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

// A borrowed string and a number fit in two words. The string's data
// pointer gives the number variant a niche. Neither needs another
// allocation for a slice descriptor, even when we create a fresh type.
#[derive(Clone, Copy)]
enum LiteralRecord<'db> {
    String(&'db str),
    Number(jsnum::Number),
}

type RegularLink<'db, 'cx> =
    tsrs_core::ptr::PointerPair<'cx, Type<'db, 'cx>, OtherLiteral<'db, 'cx>>;

pub(crate) struct OtherLiteral<'db, 'cx> {
    regular: tsrs_core::SharedCell<Option<P<'cx, Type<'db, 'cx>>>>,
    value: Option<LiteralValue<'db>>,
}

#[repr(C)]
pub struct LiteralType<'db, 'cx> {
    fresh_type: OvCell<Option<P<'cx, Type<'db, 'cx>>>>,
    regular: tsrs_core::SharedCell<RegularLink<'db, 'cx>>,
    record: LiteralRecord<'db>,
}

const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(size_of::<LiteralType>() == if usize::BITS == 32 { 24 } else { 32 });
};

impl Default for LiteralType<'_, '_> {
    fn default() -> Self {
        Self {
            fresh_type: OvCell::default(),
            regular: tsrs_core::SharedCell::default(),
            record: LiteralRecord::String(""),
        }
    }
}

impl<'db: 'cx, 'cx> LiteralType<'db, 'cx> {
    #[inline]
    pub(crate) fn new(db: crate::CheckerDb<'db, 'cx>, value: Option<LiteralValue<'db>>) -> Self {
        let record = match value {
            Some(LiteralValue::String(s)) => LiteralRecord::String(s),
            Some(LiteralValue::Number(n)) => LiteralRecord::Number(n),
            _ => {
                return Self {
                    regular: tsrs_core::SharedCell::new(RegularLink::Indirect(db.record(
                        OtherLiteral { regular: tsrs_core::SharedCell::default(), value },
                    ))),
                    ..Default::default()
                };
            }
        };
        Self { record, ..Default::default() }
    }

    #[inline]
    pub(crate) fn initialize(&self, own: P<'cx, Type<'db, 'cx>>) {
        match self.regular.get() {
            RegularLink::Direct(_) => self.regular.set(RegularLink::Direct(Some(own))),
            RegularLink::Indirect(data) => data.regular.set(Some(own)),
        }
    }

    #[inline]
    pub fn value(&self) -> Option<LiteralValue<'db>> {
        match self.regular.get() {
            RegularLink::Indirect(data) => data.value,
            RegularLink::Direct(None) => None,
            RegularLink::Direct(Some(_)) => Some(match self.record {
                LiteralRecord::String(s) => LiteralValue::String(s),
                LiteralRecord::Number(n) => LiteralValue::Number(n),
            }),
        }
    }

    /// Compare stored values without materializing the whole literal enum for numeric pairs.
    #[inline]
    pub(crate) fn value_equals(&self, other: &LiteralType<'db, 'cx>) -> bool {
        match self.value() {
            Some(LiteralValue::Number(left)) => {
                matches!(other.value(), Some(LiteralValue::Number(right)) if left == right)
            }
            value => value == other.value(),
        }
    }
    #[inline]
    pub fn fresh_type(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.fresh_type.get()
    }
    #[inline]
    pub fn regular_type(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        match self.regular.get() {
            RegularLink::Direct(regular) => regular,
            RegularLink::Indirect(data) => data.regular.get(),
        }
    }
}

// UniqueESSymbolTypeData

#[derive(Default)]
#[repr(C)]
pub struct UniqueESSymbolType<'db, 'cx> {
    // The payload path shares the lifetime of its enclosing type record.
    pub(crate) _marker: std::marker::PhantomData<&'cx ()>,
    pub(crate) name: &'db str,
}

impl<'db: 'cx, 'cx> UniqueESSymbolType<'db, 'cx> {
    // types.go:1119
    pub fn name(&self) -> &'db str {
        self.name
    }
}

// ConstrainedType (type with computed base constraint)

#[derive(Default)]
#[repr(C)]
pub struct ConstrainedType<'db, 'cx> {
    pub(crate) resolved_base_constraint: OvCell<Option<P<'cx, Type<'db, 'cx>>>>,
}

// StructuredType (base of all types with members)

// Go's StructuredType embeds ConstrainedType; here the base constraint of a structured type is kept in
// `Checker::structured_type_base_constraints` (`resolved_base_constraint_of`; an intersection keeps its own in
// `IntersectionRare`), and
// `try_as_constrained_type()` is None for structured types.
//
// Allocate the member table and property cache on first write. Many union or intersection
// constituents are never queried. A type only needs extra storage for signatures or index infos.
// Reads of an absent record return the zero values (nil members, empty slices, count 0).
#[derive(Default)]
#[repr(C)]
pub struct StructuredType<'db, 'cx> {
    resolved: OvExact<MemberLayoutLink<'db, 'cx>>,
    // Go's objectTypeWithoutAbstractConstructSignatures is `Checker::object_types_without_abstract_construct_signatures`.
}

#[derive(Default)]
pub(crate) struct StructuredMembers<'db, 'cx> {
    // Overlay cells: a lazily laid out type writes these after it is resolved (`get_members`, `get_properties`).
    members: OvCell<Option<P<'db, SymbolTable<'db>>>>,
    // A tagged list cell uses one pointer on both 32-bit and 64-bit targets.
    // For a lazy layout the list is absent until all slots were visited.
    // Some(&[]) means resolution finished without a single value member.
    properties: crate::storage::OvOptionListCell<'cx, P<'db, Symbol<'db>>>,
    // An optional immutable snapshot holds calls, constructors and index infos.
    extra: OvExact<MemberExtras<'db, 'cx>>,
}

const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<StructuredType>() == std::mem::size_of::<P<Type>>());
};
#[cfg(target_pointer_width = "64")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<StructuredMembers>() == 24);
};
#[cfg(target_pointer_width = "32")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<StructuredMembers>() == 12);
};

// A single call signature needs an addressable slot for the returned
// slice. Borrow that same slot after adding members to a callable type.
type CallSlot<'db, 'cx> = P<'cx, Signature<'db, 'cx>>;
type MemberLayoutLink<'db, 'cx> =
    tsrs_core::ptr::PointerPair<'cx, StructuredMembers<'db, 'cx>, CallSlot<'db, 'cx>>;
type MemberExtras<'db, 'cx> =
    tsrs_core::ptr::PointerPair<'cx, CallSlot<'db, 'cx>, SignatureLists<'db, 'cx>>;

struct SignatureLists<'db, 'cx> {
    signatures: &'cx [P<'cx, Signature<'db, 'cx>>],
    index_infos: &'cx [P<'cx, IndexInfo<'db, 'cx>>],
    call_count: usize,
}

impl<'db: 'cx, 'cx> StructuredMembers<'db, 'cx> {
    fn replace_extra(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        signatures: &'cx [P<'cx, Signature<'db, 'cx>>],
        call_count: usize,
        index_infos: &'cx [P<'cx, IndexInfo<'db, 'cx>>],
    ) {
        debug_assert!(call_count <= signatures.len());
        self.extra.set(match (signatures, index_infos, call_count) {
            ([], [], _) => MemberExtras::Direct(None),
            ([call], [], 1) => MemberExtras::Direct(Some(P::new(&db.data, *call))),
            _ => MemberExtras::Indirect(P::new(
                &db.data,
                SignatureLists { signatures, index_infos, call_count },
            )),
        });
    }

    #[inline]
    fn read_extra(
        &self,
    ) -> (&'cx [P<'cx, Signature<'db, 'cx>>], usize, &'cx [P<'cx, IndexInfo<'db, 'cx>>]) {
        match self.extra.get() {
            MemberExtras::Direct(None) => (&[], 0, &[]),
            MemberExtras::Direct(Some(call)) => (std::slice::from_ref(call.into_ref()), 1, &[]),
            MemberExtras::Indirect(all) => (all.signatures, all.call_count, all.index_infos),
        }
    }
}

impl<'db: 'cx, 'cx> StructuredType<'db, 'cx> {
    /// Publish the member table before collecting properties. Resolving an
    /// alias can re-enter the checker and request a member of this type.
    pub(crate) fn set_layout(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        members: Option<P<'db, SymbolTable<'db>>>,
        named: impl FnOnce(P<'db, SymbolTable<'db>>) -> Vec<P<'db, Symbol<'db>>>,
        calls: &[P<'cx, Signature<'db, 'cx>>],
        constructs: &[P<'cx, Signature<'db, 'cx>>],
        indices: &[P<'cx, IndexInfo<'db, 'cx>>],
    ) {
        // Function types with just a call signature need no member table.
        // Only use the short form before publishing a full record. A
        // recursive call from named() may still be updating that record.
        if members.is_none()
            && constructs.is_empty()
            && indices.is_empty()
            && matches!(self.resolved.get(), MemberLayoutLink::Direct(None))
        {
            match calls {
                [] => return,
                [call] => {
                    self.resolved.set(MemberLayoutLink::Indirect(P::new(&db.data, *call)));
                    return;
                }
                _ => {}
            }
        }
        let resolved = self.resolved_for_write(db);
        resolved.members.set(members);
        // Clear previously computed properties on a base-type cycle reset.
        resolved.properties.set(&db.data, members.map(|m| alloc_vec(&db.data, named(m))));
        if let ([call], [], []) = (calls, constructs, indices) {
            resolved.extra.set(MemberExtras::Direct(Some(P::new(&db.data, *call))));
            return;
        }
        let signatures = if calls.is_empty() {
            alloc_slice(&db.data, constructs)
        } else if constructs.is_empty() {
            alloc_slice(&db.data, calls)
        } else {
            alloc_vec(&db.data, [calls, constructs].concat())
        };
        let indices = alloc_slice(&db.data, indices);
        resolved.replace_extra(db, signatures, calls.len(), indices);
    }

    #[inline]
    fn resolved_for_write(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
    ) -> P<'cx, StructuredMembers<'db, 'cx>> {
        let old = self.resolved.get();
        if let MemberLayoutLink::Direct(Some(resolved)) = old {
            return resolved;
        }
        let resolved = db.record(StructuredMembers::default());
        if let MemberLayoutLink::Indirect(call) = old {
            resolved.extra.set(MemberExtras::Direct(Some(call)));
        }
        self.resolved.set(MemberLayoutLink::Direct(Some(resolved)));
        resolved
    }
    #[inline]
    fn member_record(&self) -> Option<P<'cx, StructuredMembers<'db, 'cx>>> {
        match self.resolved.get() {
            MemberLayoutLink::Direct(members) => members,
            MemberLayoutLink::Indirect(_) => None,
        }
    }

    #[inline]
    pub(crate) fn members(&self) -> Option<P<'db, SymbolTable<'db>>> {
        self.member_record()?.members.get()
    }
    #[inline]
    pub(crate) fn set_members(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        members: Option<P<'db, SymbolTable<'db>>>,
    ) {
        self.resolved_for_write(db).members.set(members);
    }
    /// Go's `properties` field. For a class, interface or reference with a member layout it holds the properties
    /// only once `Checker::get_properties` has instantiated them all; read them through that.
    #[inline]
    pub(crate) fn properties(&self) -> &'cx [P<'db, Symbol<'db>>] {
        self.resolved_properties().unwrap_or_default()
    }
    #[inline]
    fn resolved_properties(&self) -> Option<&'cx [P<'db, Symbol<'db>>]> {
        self.member_record()?.properties.get()
    }
    #[inline]
    pub(crate) fn set_properties(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        properties: Option<&'cx [P<'db, Symbol<'db>>]>,
    ) {
        self.resolved_for_write(db).properties.set(&db.data, properties);
    }
    #[inline]
    fn extra(
        &self,
    ) -> (&'cx [P<'cx, Signature<'db, 'cx>>], usize, &'cx [P<'cx, IndexInfo<'db, 'cx>>]) {
        match self.resolved.get() {
            MemberLayoutLink::Direct(None) => (&[], 0, &[]),
            MemberLayoutLink::Direct(Some(r)) => r.read_extra(),
            MemberLayoutLink::Indirect(call) => (std::slice::from_ref(call.into_ref()), 1, &[]),
        }
    }
    #[inline]
    pub(crate) fn signatures(&self) -> &'cx [P<'cx, Signature<'db, 'cx>>] {
        self.extra().0
    }
    #[inline]
    pub(crate) fn set_signatures(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        signatures: &'cx [P<'cx, Signature<'db, 'cx>>],
        call_count: usize,
    ) {
        let resolved = self.resolved_for_write(db);
        let indices = resolved.read_extra().2;
        resolved.replace_extra(db, signatures, call_count, indices);
    }
    #[inline]
    pub(crate) fn index_infos(&self) -> &'cx [P<'cx, IndexInfo<'db, 'cx>>] {
        self.extra().2
    }
    #[inline]
    pub(crate) fn set_index_infos(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        index_infos: &'cx [P<'cx, IndexInfo<'db, 'cx>>],
    ) {
        let resolved = self.resolved_for_write(db);
        let (signatures, count, _) = resolved.read_extra();
        resolved.replace_extra(db, signatures, count, index_infos);
    }
    #[inline]
    fn signature_lists(
        &self,
    ) -> (&'cx [P<'cx, Signature<'db, 'cx>>], &'cx [P<'cx, Signature<'db, 'cx>>]) {
        let (signatures, count, _) = self.extra();
        signatures.split_at(count)
    }
    #[inline]
    pub(crate) fn call_signatures(&self) -> &'cx [P<'cx, Signature<'db, 'cx>>] {
        self.signature_lists().0
    }
    #[inline]
    pub(crate) fn construct_signatures(&self) -> &'cx [P<'cx, Signature<'db, 'cx>>] {
        self.signature_lists().1
    }
}

// Go's `StructuredType` member accessors that read its member layout (`getMember`, `getMembers`, `getPropertyAt`,
// `getProperties`, `hasProperties`, `getLazyState`). They take the type, whose object flags say whether it has a
// layout, and the checker that instantiates members on demand (Go's `t.checker`).
impl<'db: 'cx, 'cx> Checker<'db, 'cx> {
    // types.go:1146
    pub(crate) fn get_member(
        &mut self,
        t: P<'cx, Type<'db, 'cx>>,
        name: &str,
    ) -> Option<P<'db, Symbol<'db>>> {
        self.get_member_hashed(t, ast::HashedName::new(name))
    }

    /// `get_member` of a name hashed beforehand.
    pub(crate) fn get_member_hashed(
        &mut self,
        t: P<'cx, Type<'db, 'cx>>,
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
        t: P<'cx, Type<'db, 'cx>>,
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
        t: P<'cx, Type<'db, 'cx>>,
        key: ast::HashedName<'_>,
    ) -> Option<P<'db, Symbol<'db>>> {
        let lazy = get_lazy_state(t)?;
        let (index, symbol) = lazy.layout.members.find_hashed(key)?;
        self.get_lazy_property_at(lazy, index, symbol)
    }

    // types.go:1161
    pub(crate) fn get_members(
        &mut self,
        t: P<'cx, Type<'db, 'cx>>,
    ) -> Option<P<'db, SymbolTable<'db>>> {
        let data = t.as_structured_type();
        if let Some(members) = data.members() {
            return Some(members);
        }
        let properties = self.get_properties(t);
        if !properties.is_empty() {
            let members = SymbolTable::from_entries(
                self.db.config,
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
        lazy: P<'cx, LazyState<'db, 'cx>>,
        index: usize,
        symbol: P<'db, Symbol<'db>>,
    ) -> Option<P<'db, Symbol<'db>>> {
        if let Some(hit) = lazy.cached_member(index) {
            return Some(hit);
        }
        let member = self.resolve_lazy_slot(lazy, index, symbol);
        // Resolution can recursively enumerate the same layout. Use its
        // current storage even if a sparse cache was promoted by that call.
        lazy.cache_member(self.db, index, member);
        member
    }

    fn resolve_lazy_slot(
        &mut self,
        lazy: P<'cx, LazyState<'db, 'cx>>,
        index: usize,
        symbol: P<'db, Symbol<'db>>,
    ) -> Option<P<'db, Symbol<'db>>> {
        let layout = lazy.layout;
        let declared = layout.declared as usize;
        if index < declared {
            let symbol_count = self.symbol_count;
            let member = self.instantiate_symbol(symbol, lazy.mapper);
            self.layout_member_symbols_created += u64::from(self.symbol_count - symbol_count);
            Some(member)
        } else {
            self.get_inherited_layout_member(lazy, layout.inherited[index - declared], symbol)
        }
    }

    // types.go:1194
    pub(crate) fn get_properties(
        &mut self,
        t: P<'cx, Type<'db, 'cx>>,
    ) -> &'cx [P<'db, Symbol<'db>>] {
        let data = t.as_structured_type();
        'resolve: loop {
            if let Some(properties) = data.resolved_properties() {
                return properties;
            }
            let Some(reference) = t.try_as_type_reference() else { return &[] };
            let Some(lazy) = reference.lazy() else { return &[] };
            // Empty layouts need neither slots nor a structured member record.
            if lazy.layout.members.is_empty() {
                return &[];
            }

            // Only the frame installing the array can retire it. A recursive
            // enumeration must leave every slot in place for its caller.
            let count = lazy.layout.members.len();
            let temporary = !tsrs_core::sharedgraph::COMPILED_IN
                && (8..=2048).contains(&count)
                && matches!(lazy.slots.get(), MemberCache::First(None) | MemberCache::Second(_));
            let slots = lazy.get_slots(self.db, temporary.then_some(&self.pool));
            for (index, slot) in slots.iter().enumerate() {
                if slot.get().is_some() {
                    continue;
                }
                slot.set(self.resolve_lazy_slot(lazy, index, lazy.layout.members.symbol_at(index)));
                // Resolving a base can replace this layout. Its successor
                // can have different indices and must supply the entire list.
                if reference.lazy() != Some(lazy) {
                    continue 'resolve;
                }
            }
            let properties =
                <MemberSlot<'db> as crate::storage::CheckerRecord<'db, 'cx>>::writer(self.db)
                    .collect_links(slots);

            if temporary && properties.len() == count {
                // All indices still match the final, immutable property list.
                // Any later change materializes a separate writable array.
                let MemberCache::First(Some(array)) = lazy.slots.get() else { unreachable!() };
                debug_assert!(std::ptr::eq(*array, slots));
                lazy.slots.set(MemberCache::Fourth(P::new(&self.db.data, properties)));
                let mut arrays = self.pool.member_arrays.borrow_mut();
                if arrays.len() <= count {
                    arrays.resize_with(count + 1, Vec::new);
                }
                arrays[count].push(array);
            }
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
pub(crate) fn peek_member_hashed<'db: 'cx, 'cx>(
    t: P<'cx, Type<'db, 'cx>>,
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
    lazy.cached_member(index).map(Some)
}

// types.go:1204
pub(crate) fn has_properties<'db: 'cx, 'cx>(t: P<'cx, Type<'db, 'cx>>) -> bool {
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
pub(crate) fn get_lazy_state<'db: 'cx, 'cx>(
    t: P<'cx, Type<'db, 'cx>>,
) -> Option<P<'cx, LazyState<'db, 'cx>>> {
    // Only TypeReference, Interface and Tuple carry this field. The immutable
    // payload tag selects those directly, including a non-generic interface.
    t.try_as_type_reference()?.lazy()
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

/// The member layout is common to all object variants. Only instantiated
/// objects, isolated signatures and specialized variants need the other links.
#[derive(Default)]
#[repr(C)]
pub struct ObjectType<'db, 'cx> {
    structured_type: StructuredType<'db, 'cx>,
}
embeds!(ObjectType, structured_type, StructuredType);

impl<'db: 'cx, 'cx> TypePayload<'db, 'cx> for ObjectType<'db, 'cx> {
    const TAG: TypeDataTag = TypeDataTag::Object;
}

impl<'db: 'cx, 'cx> payload::Sealed<'db, 'cx> for ObjectType<'db, 'cx> {
    #[inline]
    fn into_type(
        self,
        db: crate::CheckerDb<'db, 'cx>,
        fields: TypeFields<'db, 'cx>,
        object_flags: ObjectFlags,
        distribution: payload::Distribution,
        batches: Option<&payload::Batches<'db, 'cx>>,
    ) -> P<'cx, Type<'db, 'cx>> {
        use crate::storage::CheckerRecord;
        // Anonymous instantiations have an explicit target and mapper.
        // An isolated call signature can also receive a mapper after creation.
        if object_flags.intersects(ObjectFlags::Instantiated | ObjectFlags::SingleSignatureType) {
            return ObjectWithMapper { base: self, ..Default::default() }.into_type(
                db,
                fields,
                object_flags,
                distribution,
                batches,
            );
        }
        let properties = payload::Properties::new(fields.flags, object_flags, &distribution);
        let make_header = |object| Type {
            links: TypeLinks::PlainObject(
                properties,
                tsrs_core::SharedCell::new(object_flags),
                object,
            ),
            fields,
        };
        if let Some(batches) = batches {
            return payload::Block::<Self>::allocate_batch(
                &batches.anonymous,
                || payload::Block::<Self>::writer(db),
                self,
                make_header,
            )
            .0;
        }
        payload::Block::<Self>::allocate(&payload::Block::<Self>::writer(db), self, make_header).0
    }
}

#[derive(Default)]
#[repr(C)]
#[doc(hidden)]
pub struct ObjectWithMapper<'db, 'cx> {
    base: ObjectType<'db, 'cx>,
    pub(crate) target: tsrs_core::SharedCell<Option<P<'cx, Type<'db, 'cx>>>>, // Target of instantiated type
    // Interfaces and tuples keep their instantiation caches on InterfaceType.
    // The checker holds the other caches in object_type_instantiations.
    pub(crate) mapper: ObjectMapper<'db, 'cx>,
}
embeds!(ObjectWithMapper, base, ObjectType);

// TypeReference (instantiation of an InterfaceType)

#[derive(Default)]
#[repr(C)]
pub struct TypeReference<'db, 'cx> {
    object_type: ObjectWithMapper<'db, 'cx>,
    pub(crate) resolved_type_arguments:
        crate::storage::OvOptionListCell<'cx, P<'cx, Type<'db, 'cx>>>, // nil = not computed (Go tests against nil)
}
embeds!(TypeReference, object_type, ObjectWithMapper);

// Object instantiations use a mapper. Ordinary references need only
// their lazy layout. A deferred reference can retain both and its node.
// A fork of the frozen graph can publish its own layout in either case.
type ObjectLink<'db, 'cx> = tsrs_core::ptr::PointerTriple<
    'cx,
    LazyState<'db, 'cx>,
    TypeMapper<'db, 'cx>,
    DeferredReference<'db, 'cx>,
>;

#[derive(Default)]
pub(crate) struct ObjectMapper<'db, 'cx>(OvExact<ObjectLink<'db, 'cx>>);
pub(crate) struct DeferredReference<'db, 'cx> {
    node: Option<P<'db, Node<'db>>>,
    mapper: MapperCell<'db, 'cx>,
    lazy: OvCell<Option<P<'cx, LazyState<'db, 'cx>>>>,
}
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(size_of::<ObjectType>() == size_of::<usize>());
    assert!(size_of::<ObjectWithMapper>() == 3 * size_of::<usize>());
    assert!(size_of::<TypeReference>() == 4 * size_of::<usize>());
};

impl<'db: 'cx, 'cx> ObjectMapper<'db, 'cx> {
    #[inline]
    pub(crate) fn get(&self) -> Option<P<'cx, TypeMapper<'db, 'cx>>> {
        match self.0.get() {
            ObjectLink::First(_) => None,
            ObjectLink::Second(m) => Some(m),
            ObjectLink::Third(d) => d.mapper.get(),
        }
    }

    pub(crate) fn set(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        mapper: Option<P<'cx, TypeMapper<'db, 'cx>>>,
    ) {
        match self.0.get() {
            ObjectLink::Third(d) => d.mapper.set(mapper),
            ObjectLink::First(Some(state)) => {
                if let Some(m) = mapper {
                    self.set_pair(db, state, m);
                }
            }
            _ => {
                if let Some(m) = mapper {
                    escape_mapper(m);
                    self.0.set(ObjectLink::Second(m));
                } else {
                    self.0.set(ObjectLink::default());
                }
            }
        }
    }

    #[cold]
    fn set_pair(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        state: P<'cx, LazyState<'db, 'cx>>,
        mapper: P<'cx, TypeMapper<'db, 'cx>>,
    ) {
        self.0.set(ObjectLink::Third(db.record(DeferredReference {
            node: None,
            mapper: MapperCell::new(Some(mapper)),
            lazy: OvCell::new(Some(state)),
        })));
    }
}

impl<'db: 'cx, 'cx> TypeReference<'db, 'cx> {
    #[inline]
    pub(crate) fn node(&self) -> Option<P<'db, Node<'db>>> {
        match self.mapper.0.get() {
            ObjectLink::Third(d) => d.node,
            _ => None,
        }
    }
    #[inline]
    pub(crate) fn lazy(&self) -> Option<P<'cx, LazyState<'db, 'cx>>> {
        match self.mapper.0.get() {
            ObjectLink::First(lazy) => lazy,
            ObjectLink::Second(_) => None,
            ObjectLink::Third(d) => d.lazy.get(),
        }
    }
    #[inline]
    pub(crate) fn set_lazy(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        state: P<'cx, LazyState<'db, 'cx>>,
    ) {
        match self.mapper.0.get() {
            ObjectLink::First(_) => self.mapper.0.set(ObjectLink::First(Some(state))),
            ObjectLink::Second(m) => self.mapper.set_pair(db, state, m),
            ObjectLink::Third(d) => d.lazy.set(Some(state)),
        }
    }
    /// Non-deferred references are published with the complete cache key.
    #[inline]
    pub(crate) fn instantiated(
        db: crate::CheckerDb<'db, 'cx>,
        target: P<'cx, Type<'db, 'cx>>,
        arguments: &[P<'cx, Type<'db, 'cx>>],
    ) -> Self {
        Self {
            object_type: ObjectWithMapper {
                target: tsrs_core::SharedCell::new(Some(target)),
                ..Default::default()
            },
            resolved_type_arguments: crate::storage::OvOptionListCell::new(
                &db.data,
                Some(alloc_slice(&db.data, arguments)),
            ),
        }
    }

    pub(crate) fn deferred(db: crate::CheckerDb<'db, 'cx>, node: P<'db, Node<'db>>) -> Self {
        let deferred = db.record(DeferredReference {
            node: Some(node),
            mapper: MapperCell::default(),
            lazy: OvCell::default(),
        });
        Self {
            object_type: ObjectWithMapper {
                mapper: ObjectMapper(OvExact::new(ObjectLink::Third(deferred))),
                ..ObjectWithMapper::default()
            },
            ..Self::default()
        }
    }
}

pub(crate) type MemberSlot<'db> = OvCell<Option<P<'db, Symbol<'db>>>>;

// A lookup on a generic interface often asks for only a few members.
// Keep three indices (one-based so zero means vacant) and their results
// until a fourth lookup or full enumeration needs the dense array.
#[derive(Default)]
pub(crate) struct SparseMemberSlots<'db> {
    indices: [OvCell<u16>; 3],
    symbols: [MemberSlot<'db>; 3],
}

type MemberCache<'db, 'cx> = tsrs_core::ptr::PointerQuad<
    'cx,
    &'cx [MemberSlot<'db>],
    SparseMemberSlots<'db>,
    MemberSlot<'db>,
    &'cx [P<'db, Symbol<'db>>],
>;

impl<'db> SparseMemberSlots<'db> {
    #[inline]
    fn lookup(&self, index: usize) -> Option<P<'db, Symbol<'db>>> {
        for (i, key) in self.indices.iter().enumerate() {
            if usize::from(key.get()) == index + 1 {
                return self.symbols[i].get();
            }
        }
        None
    }
    #[inline]
    fn insert(&self, index: usize, value: Option<P<'db, Symbol<'db>>>) -> bool {
        let key = u16::try_from(index + 1).expect("sparse member index");
        for (i, entry) in self.indices.iter().enumerate() {
            let old = entry.get();
            if old == 0 || old == key {
                self.symbols[i].set(value);
                if old == 0 {
                    entry.set(key);
                }
                return true;
            }
        }
        false
    }
}

/// Go `LazyState`.
pub struct LazyState<'db, 'cx> {
    pub(crate) layout: P<'cx, MemberLayout<'db, 'cx>>,
    mapper: Option<P<'cx, TypeMapper<'db, 'cx>>>,
    pub(crate) base_types: ThinSlice<'cx, P<'cx, Type<'db, 'cx>>>,
    // A fork can promote a partially filled seed cache without changing
    // any other fork's indices, members or view of the slot array.
    slots: OvExact<MemberCache<'db, 'cx>>,
}

#[cfg(target_pointer_width = "64")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<LazyState>() == 32);
};
#[cfg(target_pointer_width = "32")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<LazyState>() == 20);
};

impl<'db: 'cx, 'cx> LazyState<'db, 'cx> {
    #[inline]
    pub(crate) fn new(
        db: crate::CheckerDb<'db, 'cx>,
        layout: P<'cx, MemberLayout<'db, 'cx>>,
        mapper: Option<P<'cx, TypeMapper<'db, 'cx>>>,
        base_types: &'cx [P<'cx, Type<'db, 'cx>>],
    ) -> Self {
        // The layout can outlive the operation that created its mapper.
        // A new layout replaces this whole state, so the mapper is immutable.
        if let Some(mapper) = mapper {
            escape_mapper(mapper);
        }
        Self {
            layout,
            mapper,
            base_types: ThinSlice::new(&db.data, base_types),
            slots: OvExact::default(),
        }
    }

    #[inline]
    fn cached_member(&self, index: usize) -> Option<P<'db, Symbol<'db>>> {
        match self.slots.get() {
            MemberCache::First(slots) => slots?.into_ref()[index].get(),
            MemberCache::Second(hits) => hits.lookup(index),
            MemberCache::Third(slot) => slot.into_ref().get(),
            MemberCache::Fourth(list) => Some(list[index]),
        }
    }

    pub(crate) fn cache_member(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        index: usize,
        member: Option<P<'db, Symbol<'db>>>,
    ) {
        match self.slots.get() {
            MemberCache::First(None)
                if (16..=usize::from(u16::MAX)).contains(&self.layout.members.len()) =>
            {
                let hits = db.record(SparseMemberSlots::default());
                assert!(hits.insert(index, member));
                self.slots.set(MemberCache::Second(hits));
            }
            MemberCache::Second(hits) if hits.insert(index, member) => {}
            MemberCache::Fourth(list) if Some(list[index]) == member => {}
            _ => self.get_slots(db, None)[index].set(member),
        }
    }

    /// Enumeration installs the permanent array before resolving any
    /// missing member. A recursive lookup can fill it in place.
    fn get_slots(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        pool: Option<&MapperPool<'db, 'cx>>,
    ) -> &'cx [MemberSlot<'db>] {
        let hits = match self.slots.get() {
            MemberCache::First(Some(slots)) => return slots.into_ref(),
            MemberCache::First(None) => None,
            MemberCache::Second(hits) => Some(hits),

            MemberCache::Third(slot) => return std::slice::from_ref(slot.into_ref()),
            MemberCache::Fourth(list) => {
                let slots =
                    <MemberSlot<'db> as crate::storage::CheckerRecord<'db, 'cx>>::writer(db)
                        .alloc_empty_slots(list.len());
                for (slot, value) in slots.iter().zip(*list) {
                    slot.set(Some(*value));
                }
                self.slots.set(MemberCache::First(Some(P::new(&db.data, slots))));
                return slots;
            }
        };
        let count = self.layout.members.len();
        if count == 1 {
            let slot = db.record(MemberSlot::default());
            self.slots.set(MemberCache::Third(slot));
            return std::slice::from_ref(slot.into_ref());
        }

        let array = if let Some(array) =
            pool.and_then(|pool| pool.member_arrays.borrow_mut().get_mut(count)?.pop())
        {
            for slot in *array {
                slot.set(None);
            }
            array
        } else {
            let slots = <MemberSlot<'db> as crate::storage::CheckerRecord<'db, 'cx>>::writer(db)
                .alloc_empty_slots(count);
            P::new(&db.data, slots)
        };
        let slots = *array;
        if let Some(hits) = hits {
            for (index, slot) in hits.indices.iter().zip(&hits.symbols) {
                if let Some(i) = usize::from(index.get()).checked_sub(1) {
                    slots[i].set(slot.get());
                }
            }
        }
        self.slots.set(MemberCache::First(Some(array)));
        slots
    }
}

/// Location of an inherited member. A layout keeps declared members
/// first, so only inherited members need an origin. The low 15 bits
/// identify a base and the next 16 bits cache its member slot. With no
/// usable slot the whole low 31 bits hold the original base index.
#[derive(Clone, Copy)]
pub(crate) struct InheritedMember(u32);

impl InheritedMember {
    const BY_NAME: u32 = 1 << 31;
    const SLOT_SHIFT: u32 = 15;
    const BASE_MASK: u32 = (1 << Self::SLOT_SHIFT) - 1;

    #[inline]
    pub(crate) fn by_name(index: usize) -> Self {
        assert!(index < Self::BY_NAME as usize);
        Self(Self::BY_NAME | index as u32)
    }

    #[inline]
    pub(crate) fn at_slot(index: usize, slot: usize) -> Self {
        if index > Self::BASE_MASK as usize || slot >= usize::from(u16::MAX) {
            return Self::by_name(index);
        }
        Self(((slot as u32) << Self::SLOT_SHIFT) | index as u32)
    }

    #[inline]
    pub(crate) fn location(self) -> (usize, Option<usize>) {
        if self.0 & Self::BY_NAME == 0 {
            ((self.0 & Self::BASE_MASK) as usize, Some((self.0 >> Self::SLOT_SHIFT) as usize))
        } else {
            ((self.0 & !Self::BY_NAME) as usize, None)
        }
    }
}

/// Go `MemberLayout`.
pub struct MemberLayout<'db, 'cx> {
    pub(crate) id: u32, // Unique identifier for the member layout
    pub(crate) members: ast::LayoutMembers<'db>, // Uninstantiated symbols keyed by property name; an entry's position is its slot
    pub(crate) declared: u32,
    pub(crate) inherited: &'cx [InheritedMember],
    #[cfg(target_pointer_width = "32")]
    pub(crate) layout_properties: crate::storage::OvOptionListCell<'cx, P<'db, Symbol<'db>>>, // Lazily created list of layout properties (the symbols in members)
}

#[derive(Copy, Clone)]
pub(crate) struct ReferenceKey<'db, 'cx>(P<'cx, Type<'db, 'cx>>);
impl<'db: 'cx, 'cx> std::borrow::Borrow<[P<'cx, Type<'db, 'cx>>]> for ReferenceKey<'db, 'cx> {
    #[inline]
    fn borrow(&self) -> &[P<'cx, Type<'db, 'cx>>] {
        ReferenceInstantiations::arguments_of(self.0)
    }
}
impl PartialEq for ReferenceKey<'_, '_> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        ReferenceInstantiations::arguments_of(self.0)
            == ReferenceInstantiations::arguments_of(other.0)
    }
}
impl Eq for ReferenceKey<'_, '_> {}
impl std::hash::Hash for ReferenceKey<'_, '_> {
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
pub struct ReferenceInstantiations<'db, 'cx>(
    OvExact<Option<P<'cx, tsrs_core::FrozenCell<rustc_hash::FxHashSet<ReferenceKey<'db, 'cx>>>>>>,
);

impl<'db: 'cx, 'cx> ReferenceInstantiations<'db, 'cx> {
    #[inline]
    fn arguments_of(reference: P<'cx, Type<'db, 'cx>>) -> &'cx [P<'cx, Type<'db, 'cx>>] {
        reference.as_type_reference().resolved_type_arguments.get().unwrap()
    }

    /// Go `m = make(map[CacheHashKey]*Type)`.
    #[inline]
    pub(crate) fn make(&self, db: crate::CheckerDb<'db, 'cx>) {
        self.0.set(Some(db.record(tsrs_core::FrozenCell::new(rustc_hash::FxHashSet::default()))));
    }

    /// The new reference holds exactly the arguments used for lookup. Keep
    /// the hash across the miss, releasing the read guard before construction.
    #[inline]
    pub(crate) fn get_or_insert_with(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        arguments: &[P<'cx, Type<'db, 'cx>>],
        create: impl FnOnce() -> P<'cx, Type<'db, 'cx>>,
    ) -> P<'cx, Type<'db, 'cx>> {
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
    pub(crate) fn add(&self, db: crate::CheckerDb<'db, 'cx>, reference: P<'cx, Type<'db, 'cx>>) {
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
pub(crate) struct InterfaceList<'db, T: 'db>(crate::storage::OvOptionListCell<'db, P<'db, T>>);

impl<T> Default for InterfaceList<'_, T> {
    fn default() -> Self {
        Self(crate::storage::OvOptionListCell::default())
    }
}

impl<'db, T: Sync> InterfaceList<'db, T> {
    #[inline]
    pub(crate) fn get(&self) -> &'db [P<'db, T>] {
        self.0.get().unwrap_or(&[])
    }

    #[inline]
    pub(crate) fn set(&self, db: crate::CheckerDb<'_, 'db>, items: &'db [P<'db, T>]) {
        self.0.set(&db.data, (!items.is_empty()).then_some(items));
    }
}

#[derive(Default)]
#[repr(C)]
pub struct InterfaceType<'db, 'cx> {
    type_reference: TypeReference<'db, 'cx>,
    pub(crate) all_type_parameters: crate::storage::ListCell<'cx, P<'cx, Type<'db, 'cx>>>, // Type parameters (outer + local + thisType)
    pub(crate) resolved_base_types: InterfaceList<'cx, Type<'db, 'cx>>,
    pub(crate) declared_call_signatures: InterfaceList<'cx, Signature<'db, 'cx>>, // Declared call signatures
    pub(crate) declared_construct_signatures: InterfaceList<'cx, Signature<'db, 'cx>>, // Declared construct signatures
    pub(crate) declared_index_infos: InterfaceList<'cx, IndexInfo<'db, 'cx>>, // Declared index signatures
    pub(crate) outer_type_parameter_count: CountCell, // Count of outer type parameters
    pub(crate) this_type: tsrs_core::SharedCell<Option<P<'cx, Type<'db, 'cx>>>>, // The "this" type (nil if none)
    pub(crate) resolved_base_constructor_type: OvCell<Option<P<'cx, Type<'db, 'cx>>>>,
    pub(crate) declared_members: OvCell<Option<P<'db, SymbolTable<'db>>>>, // Declared members
    pub(crate) instantiations: ReferenceInstantiations<'db, 'cx>, // Map of type instantiations (Go: in ObjectType)
    pub(crate) base_types_resolved: OvCell<bool>,
    pub(crate) declared_members_resolved: OvCell<bool>,
}
embeds!(InterfaceType, type_reference, TypeReference);

impl<'db: 'cx, 'cx> InterfaceType<'db, 'cx> {
    #[inline]
    pub fn outer_type_parameters(&self) -> &'cx [P<'cx, Type<'db, 'cx>>] {
        let all = self.all_type_parameters.get();
        if all.is_empty() {
            return &[];
        }
        &all[..self.outer_type_parameter_count.get()]
    }

    #[inline]
    pub fn local_type_parameters(&self) -> &'cx [P<'cx, Type<'db, 'cx>>] {
        let all = self.all_type_parameters.get();
        if all.is_empty() {
            return &[];
        }
        &all[self.outer_type_parameter_count.get()..all.len() - 1]
    }

    #[inline]
    pub fn type_parameters(&self) -> &'cx [P<'cx, Type<'db, 'cx>>] {
        let all = self.all_type_parameters.get();
        if all.is_empty() {
            return &[];
        }
        &all[..all.len() - 1]
    }

    #[inline]
    pub fn this_type(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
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
pub struct TupleType<'db, 'cx> {
    interface_type: InterfaceType<'db, 'cx>,
    pub(crate) element_infos: ThinSlice<'cx, TupleElementInfo<'db>>,
    pub(crate) min_length: u32, // Number of required or variadic elements
    pub(crate) fixed_length: u32, // Number of initial required or optional elements
    pub(crate) combined_flags: ElementFlags,
    pub(crate) readonly: bool,
}
embeds!(TupleType, interface_type, InterfaceType);

impl<'db: 'cx, 'cx> TupleType<'db, 'cx> {
    pub(crate) fn new(
        db: crate::CheckerDb<'db, 'cx>,
        elements: &[TupleElementInfo<'db>],
        min_length: usize,
        fixed_length: usize,
        combined_flags: ElementFlags,
        readonly: bool,
    ) -> Self {
        Self {
            element_infos: ThinSlice::new(&db.data, alloc_slice(&db.data, elements)),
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
    pub fn element_infos(&self) -> &'cx [TupleElementInfo<'db>] {
        self.element_infos.get()
    }
}

// InstantiationExpressionType

#[derive(Default)]
#[repr(C)]
pub struct InstantiationExpressionType<'db, 'cx> {
    object_type: ObjectWithMapper<'db, 'cx>,
    pub(crate) node: tsrs_core::SharedCell<Option<P<'db, Node<'db>>>>,
}
embeds!(InstantiationExpressionType, object_type, ObjectWithMapper);

// MappedType

#[derive(Default)]
#[repr(C)]
pub struct MappedType<'db, 'cx> {
    object_type: ObjectWithMapper<'db, 'cx>,
    pub(crate) declaration: tsrs_core::SharedCell<Option<P<'db, Node<'db>>>>, // MappedTypeNode
    pub(crate) type_parameter: tsrs_core::SharedCell<Option<P<'cx, Type<'db, 'cx>>>>,
    pub(crate) constraint_type: OvCell<Option<P<'cx, Type<'db, 'cx>>>>,
    pub(crate) name_type: OvCell<Option<P<'cx, Type<'db, 'cx>>>>,
    pub(crate) template_type: OvCell<Option<P<'cx, Type<'db, 'cx>>>>,
    pub(crate) modifiers_type: OvCell<Option<P<'cx, Type<'db, 'cx>>>>,
    pub(crate) resolved_apparent_type: OvCell<Option<P<'cx, Type<'db, 'cx>>>>,
    pub(crate) contains_error: tsrs_core::SharedCell<bool>,
}
embeds!(MappedType, object_type, ObjectWithMapper);

impl<'db: 'cx, 'cx> MappedType<'db, 'cx> {
    #[inline]
    pub fn type_parameter(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.type_parameter.get()
    }
    #[inline]
    pub fn constraint_type(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.constraint_type.get()
    }
    #[inline]
    pub fn name_type(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.name_type.get()
    }
    #[inline]
    pub fn template_type(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.template_type.get()
    }
    #[inline]
    pub fn resolve_components(c: &mut Checker<'db, 'cx>, typ: P<'cx, Type<'db, 'cx>>) {
        c.get_type_parameter_from_mapped_type(typ);
        c.get_constraint_type_from_mapped_type(typ);
        c.get_name_type_from_mapped_type(typ);
        c.get_template_type_from_mapped_type(typ);
    }
}

// ReverseMappedType

#[derive(Default)]
#[repr(C)]
pub struct ReverseMappedType<'db, 'cx> {
    object_type: ObjectWithMapper<'db, 'cx>,
    pub(crate) source: tsrs_core::SharedCell<Option<P<'cx, Type<'db, 'cx>>>>,
    pub(crate) mapped_type: tsrs_core::SharedCell<Option<P<'cx, Type<'db, 'cx>>>>,
    pub(crate) constraint_type: tsrs_core::SharedCell<Option<P<'cx, Type<'db, 'cx>>>>,
}
embeds!(ReverseMappedType, object_type, ObjectWithMapper);

// EvolvingArrayType

#[derive(Default)]
#[repr(C)]
pub struct EvolvingArrayType<'db, 'cx> {
    object_type: ObjectWithMapper<'db, 'cx>,
    pub(crate) element_type: tsrs_core::SharedCell<Option<P<'cx, Type<'db, 'cx>>>>,
    pub(crate) final_array_type: OvCell<Option<P<'cx, Type<'db, 'cx>>>>,
}
embeds!(EvolvingArrayType, object_type, ObjectWithMapper);

// UnionOrIntersectionTypeData

/// Keeps uncommon union and intersection metadata out of the common fields.
///
/// Most types never need these fields. The variant records which tail to allocate on
/// the first write. A missing tail reads as the zero value for each Go field.
#[derive(Default)]
#[repr(C)]
pub struct UnionOrIntersectionType<'db, 'cx> {
    structured_type: StructuredType<'db, 'cx>,
    constituents: Constituents<'db, 'cx>,
    rare: OvExact<TypeTail<'db, 'cx>>,
}
embeds!(UnionOrIntersectionType, structured_type, StructuredType);

#[derive(Default)]
#[repr(C)]
struct UnionOrIntersectionRare<'db, 'cx> {
    resolved_properties: crate::storage::OvOptionListCell<'cx, P<'db, Symbol<'db>>>, // nil = not computed (Go tests against nil)
    property_cache: OvExact<Option<P<'db, SymbolTable<'db>>>>,
    property_cache_without_function_property_augment: OvExact<Option<P<'db, SymbolTable<'db>>>>,
}

#[derive(Default)]
#[repr(C)]
pub(crate) struct UnionRare<'db, 'cx> {
    shared: UnionOrIntersectionRare<'db, 'cx>,
    resolved_reduced_type: OvCell<Option<P<'cx, Type<'db, 'cx>>>>,
    regular_type: OvCell<Option<P<'cx, Type<'db, 'cx>>>>,
    origin: tsrs_core::SharedCell<Option<P<'cx, Type<'db, 'cx>>>>, // Denormalized union, intersection, or index type in which union originates
    key: OvExact<UnionKeyCache<'db, 'cx>>,
}

// A union usually has no usable discriminant. Keep the initial state
// (First) distinct from a completed search with no key (Second(None)).
// A positive result publishes the name and its immutable index together.
type UnionKeyCache<'db, 'cx> =
    tsrs_core::ptr::PointerChoice<'cx, UnionKey<'db, 'cx>, UnionKey<'db, 'cx>>;

pub(crate) struct UnionKey<'db, 'cx> {
    name: &'db str,
    by_value: FxHashMap<P<'cx, Type<'db, 'cx>>, P<'cx, Type<'db, 'cx>>>,
}
#[cfg(target_pointer_width = "64")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(size_of::<UnionRare>() == 56);
};

#[derive(Default)]
#[repr(C)]
pub(crate) struct IntersectionRare<'db, 'cx> {
    shared: UnionOrIntersectionRare<'db, 'cx>,
    resolved_apparent_type: OvCell<Option<P<'cx, Type<'db, 'cx>>>>,
    unique_literal_filled_instantiation: OvCell<Option<P<'cx, Type<'db, 'cx>>>>, // Instantiation with type parameters mapped to never type
    // Go `resolvedBaseConstraint`. Other structured types keep it in `Checker::structured_type_base_constraints`; an
    // intersection keeps it here because `getTypeFacts` reads it for every intersection it meets.
    resolved_base_constraint: OvCell<Option<P<'cx, Type<'db, 'cx>>>>,
}

// A union uses the first alternative and an intersection the second.
// Keep the discriminator in a pointer alignment bit even for a missing
// tail. The first write then knows which record to allocate.
type TypeTail<'db, 'cx> =
    tsrs_core::ptr::PointerChoice<'cx, UnionRare<'db, 'cx>, IntersectionRare<'db, 'cx>>;
const _: () = assert!(size_of::<tsrs_core::SharedCell<TypeTail>>() == size_of::<usize>());

enum PresentTail<'db, 'cx> {
    Union(P<'cx, UnionRare<'db, 'cx>>),
    Intersection(P<'cx, IntersectionRare<'db, 'cx>>),
}

impl<'db: 'cx, 'cx> std::ops::Deref for PresentTail<'db, 'cx> {
    type Target = UnionOrIntersectionRare<'db, 'cx>;
    #[inline]
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Union(tail) => &tail.shared,
            Self::Intersection(tail) => &tail.shared,
        }
    }
}

// The invalid null address of the first element leaves the second
// word available for the longer list's descriptor.
enum Constituents<'db, 'cx> {
    Pair([P<'cx, Type<'db, 'cx>>; 2]),
    List(tsrs_core::ptr::LongerList<'cx, Type<'db, 'cx>>),
}
impl Default for Constituents<'_, '_> {
    fn default() -> Self {
        Self::List(tsrs_core::ptr::LongerList::default())
    }
}

impl<'db: 'cx, 'cx> UnionOrIntersectionType<'db, 'cx> {
    fn new(db: crate::CheckerDb<'db, 'cx>, types: &[P<'cx, Type<'db, 'cx>>]) -> Self {
        let constituents = match types {
            [a, b] => Constituents::Pair([*a, *b]),
            [] => Constituents::default(),
            _ => Constituents::List(tsrs_core::ptr::LongerList::new(
                &db.data,
                alloc_slice(&db.data, types),
            )),
        };
        Self { constituents, ..Self::default() }
    }

    #[inline]
    pub fn types(&self) -> &[P<'cx, Type<'db, 'cx>>] {
        match &self.constituents {
            Constituents::Pair(pair) => pair,
            Constituents::List(list) => list.get(),
        }
    }
    #[inline]
    fn rare(&self) -> Option<PresentTail<'db, 'cx>> {
        match self.rare.get() {
            TypeTail::First(tail) => tail.map(PresentTail::Union),
            TypeTail::Second(tail) => tail.map(PresentTail::Intersection),
        }
    }

    fn rare_for_write(&self, db: crate::CheckerDb<'db, 'cx>) -> PresentTail<'db, 'cx> {
        match self.rare.get() {
            TypeTail::First(tail) => {
                PresentTail::Union(tail.unwrap_or_else(|| self.new_union_tail(db)))
            }
            TypeTail::Second(tail) => {
                PresentTail::Intersection(tail.unwrap_or_else(|| self.new_intersection_tail(db)))
            }
        }
    }

    fn new_union_tail(&self, db: crate::CheckerDb<'db, 'cx>) -> P<'cx, UnionRare<'db, 'cx>> {
        let tail = db.record(UnionRare::default());
        self.rare.set(TypeTail::First(Some(tail)));
        tail
    }

    fn new_intersection_tail(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
    ) -> P<'cx, IntersectionRare<'db, 'cx>> {
        let tail = db.record(IntersectionRare::default());
        self.rare.set(TypeTail::Second(Some(tail)));
        tail
    }

    #[inline]
    pub(crate) fn resolved_properties(&self) -> Option<&'cx [P<'db, Symbol<'db>>]> {
        self.rare()?.resolved_properties.get()
    }
    #[inline]
    pub(crate) fn set_resolved_properties(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        properties: Option<&'cx [P<'db, Symbol<'db>>]>,
    ) {
        if properties.is_some() || self.rare().is_some() {
            self.rare_for_write(db).resolved_properties.set(&db.data, properties);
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
        db: crate::CheckerDb<'db, 'cx>,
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
pub struct UnionType<'db, 'cx> {
    union_or_intersection_type: UnionOrIntersectionType<'db, 'cx>,
}
embeds!(UnionType, union_or_intersection_type, UnionOrIntersectionType);

#[cfg(target_pointer_width = "64")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(size_of::<UnionType>() == 32);
};
#[cfg(target_pointer_width = "32")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(size_of::<UnionType>() == 16);
};

impl<'db: 'cx, 'cx> UnionType<'db, 'cx> {
    pub fn new(db: crate::CheckerDb<'db, 'cx>, types: &[P<'cx, Type<'db, 'cx>>]) -> Self {
        Self { union_or_intersection_type: UnionOrIntersectionType::new(db, types) }
    }

    #[inline]
    fn union_rare(&self) -> Option<P<'cx, UnionRare<'db, 'cx>>> {
        let TypeTail::First(tail) = self.union_or_intersection_type.rare.get() else {
            unreachable!("incorrect union tail");
        };
        tail
    }
    #[inline]
    fn union_rare_for_write(&self, db: crate::CheckerDb<'db, 'cx>) -> P<'cx, UnionRare<'db, 'cx>> {
        self.union_rare().unwrap_or_else(|| self.union_or_intersection_type.new_union_tail(db))
    }
    #[inline]
    pub(crate) fn resolved_reduced_type(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.union_rare()?.resolved_reduced_type.get()
    }
    #[inline]
    pub(crate) fn set_resolved_reduced_type(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        t: Option<P<'cx, Type<'db, 'cx>>>,
    ) {
        if t.is_some() || self.union_rare().is_some() {
            self.union_rare_for_write(db).resolved_reduced_type.set(t);
        }
    }
    #[inline]
    pub(crate) fn regular_type(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.union_rare()?.regular_type.get()
    }
    #[inline]
    pub(crate) fn set_regular_type(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        t: Option<P<'cx, Type<'db, 'cx>>>,
    ) {
        if t.is_some() || self.union_rare().is_some() {
            self.union_rare_for_write(db).regular_type.set(t);
        }
    }
    // types.go:1496
    #[inline]
    pub fn origin(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.union_rare()?.origin.get()
    }
    #[inline]
    pub(crate) fn set_origin(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        t: Option<P<'cx, Type<'db, 'cx>>>,
    ) {
        if t.is_some() || self.union_rare().is_some() {
            self.union_rare_for_write(db).origin.set(t);
        }
    }
    #[inline]
    pub(crate) fn key_property_name(&self) -> &'db str {
        match self.union_rare().map(|r| r.key.get()) {
            Some(UnionKeyCache::Second(Some(key))) => key.name,
            Some(UnionKeyCache::Second(None)) => tsrs_ast::INTERNAL_SYMBOL_NAME_MISSING,
            _ => "",
        }
    }

    pub(crate) fn set_key_property(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        name: &'db str,
        by_value: FxHashMap<P<'cx, Type<'db, 'cx>>, P<'cx, Type<'db, 'cx>>>,
    ) {
        let key = if by_value.is_empty() {
            debug_assert_eq!(name, tsrs_ast::INTERNAL_SYMBOL_NAME_MISSING);
            None
        } else {
            Some(db.record(UnionKey { name, by_value }))
        };
        self.union_rare_for_write(db).key.set(UnionKeyCache::Second(key));
    }

    #[inline]
    pub(crate) fn constituent(
        &self,
        key: P<'cx, Type<'db, 'cx>>,
    ) -> Option<P<'cx, Type<'db, 'cx>>> {
        let UnionKeyCache::Second(Some(record)) = self.union_rare()?.key.get() else { return None };
        record.by_value.get(&key).copied()
    }
}

// IntersectionType

#[repr(C)]
pub struct IntersectionType<'db, 'cx> {
    union_or_intersection_type: UnionOrIntersectionType<'db, 'cx>,
}
embeds!(IntersectionType, union_or_intersection_type, UnionOrIntersectionType);

#[cfg(target_pointer_width = "64")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(size_of::<IntersectionType>() == 32);
};
#[cfg(target_pointer_width = "32")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(size_of::<IntersectionType>() == 16);
};

impl Default for IntersectionType<'_, '_> {
    #[inline]
    fn default() -> Self {
        let data = UnionOrIntersectionType::default();
        data.rare.set(TypeTail::Second(None));
        Self { union_or_intersection_type: data }
    }
}

impl<'db: 'cx, 'cx> IntersectionType<'db, 'cx> {
    pub(crate) fn new(db: crate::CheckerDb<'db, 'cx>, types: &[P<'cx, Type<'db, 'cx>>]) -> Self {
        let data = UnionOrIntersectionType::new(db, types);
        data.rare.set(TypeTail::Second(None));
        Self { union_or_intersection_type: data }
    }

    #[inline]
    fn intersection_rare(&self) -> Option<P<'cx, IntersectionRare<'db, 'cx>>> {
        let TypeTail::Second(tail) = self.union_or_intersection_type.rare.get() else {
            unreachable!("incorrect intersection tail");
        };
        tail
    }
    #[inline]
    fn intersection_rare_for_write(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
    ) -> P<'cx, IntersectionRare<'db, 'cx>> {
        self.intersection_rare()
            .unwrap_or_else(|| self.union_or_intersection_type.new_intersection_tail(db))
    }
    #[inline]
    pub(crate) fn resolved_apparent_type(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.intersection_rare()?.resolved_apparent_type.get()
    }
    #[inline]
    pub(crate) fn set_resolved_apparent_type(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        t: Option<P<'cx, Type<'db, 'cx>>>,
    ) {
        if t.is_some() || self.intersection_rare().is_some() {
            self.intersection_rare_for_write(db).resolved_apparent_type.set(t);
        }
    }
    #[inline]
    pub(crate) fn resolved_base_constraint(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.intersection_rare()?.resolved_base_constraint.get()
    }
    #[inline]
    pub(crate) fn set_resolved_base_constraint(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        t: Option<P<'cx, Type<'db, 'cx>>>,
    ) {
        if t.is_some() || self.intersection_rare().is_some() {
            self.intersection_rare_for_write(db).resolved_base_constraint.set(t);
        }
    }
    #[inline]
    pub(crate) fn unique_literal_filled_instantiation(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.intersection_rare()?.unique_literal_filled_instantiation.get()
    }
    #[inline]
    pub(crate) fn set_unique_literal_filled_instantiation(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        t: Option<P<'cx, Type<'db, 'cx>>>,
    ) {
        if t.is_some() || self.intersection_rare().is_some() {
            self.intersection_rare_for_write(db).unique_literal_filled_instantiation.set(t);
        }
    }
}

// TypeParameter

// The implicit 'this' parameter and an instantiated parameter both
// carry a possible target. Preserve that tag when replacing a target.
type ParameterLink<'db, 'cx> = tsrs_core::ptr::PointerChoice<'cx, Type<'db, 'cx>, Type<'db, 'cx>>;
#[derive(Default)]
pub(crate) struct ParameterTarget<'db, 'cx>(tsrs_core::SharedCell<ParameterLink<'db, 'cx>>);
impl<'db: 'cx, 'cx> ParameterTarget<'db, 'cx> {
    #[inline]
    pub(crate) fn get(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        match self.0.get() {
            ParameterLink::First(t) | ParameterLink::Second(t) => t,
        }
    }
    #[inline]
    pub(crate) fn set(&self, value: Option<P<'cx, Type<'db, 'cx>>>) {
        self.0.set(match self.0.get() {
            ParameterLink::First(_) => ParameterLink::First(value),
            ParameterLink::Second(_) => ParameterLink::Second(value),
        });
    }
}

// Distributing a parameter is uncommon. Until then only its default
// (including the resolving sentinel) needs a slot.
type ParameterCache<'db, 'cx> =
    tsrs_core::ptr::PointerPair<'cx, Type<'db, 'cx>, DistributedParameter<'db, 'cx>>;
pub(crate) struct DistributedParameter<'db, 'cx> {
    distributed: P<'cx, Type<'db, 'cx>>,
    resolved_default: OvCell<Option<P<'cx, Type<'db, 'cx>>>>,
}
#[derive(Default)]
#[repr(C)]
pub struct TypeParameter<'db, 'cx> {
    constrained_type: ConstrainedType<'db, 'cx>,
    pub(crate) constraint: OvCell<Option<P<'cx, Type<'db, 'cx>>>>,
    pub(crate) target: ParameterTarget<'db, 'cx>,
    pub(crate) mapper: MapperCell<'db, 'cx>,
    cache: OvExact<ParameterCache<'db, 'cx>>,
}
embeds!(TypeParameter, constrained_type, ConstrainedType);

const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(size_of::<TypeParameter>() == 5 * size_of::<usize>());
};
impl<'db: 'cx, 'cx> TypeParameter<'db, 'cx> {
    #[inline]
    pub fn is_this_type(&self) -> bool {
        matches!(self.target.0.get(), ParameterLink::Second(_))
    }
    pub fn set_is_this_type(&self, value: bool) {
        let target = self.target.get();
        self.target.0.set(if value {
            ParameterLink::Second(target)
        } else {
            ParameterLink::First(target)
        });
    }
    #[inline]
    pub(crate) fn resolved_default_type(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        match self.cache.get() {
            ParameterCache::Direct(v) => v,
            ParameterCache::Indirect(p) => p.resolved_default.get(),
        }
    }
    #[inline]
    pub(crate) fn set_resolved_default_type(&self, value: P<'cx, Type<'db, 'cx>>) {
        match self.cache.get() {
            ParameterCache::Direct(_) => self.cache.set(ParameterCache::Direct(Some(value))),
            ParameterCache::Indirect(p) => p.resolved_default.set(Some(value)),
        }
    }
    #[inline]
    pub(crate) fn distributed_type(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        match self.cache.get() {
            ParameterCache::Direct(_) => None,
            ParameterCache::Indirect(p) => Some(p.distributed),
        }
    }
    pub(crate) fn set_distributed_type(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        distributed: P<'cx, Type<'db, 'cx>>,
    ) {
        let data = DistributedParameter {
            distributed,
            resolved_default: OvCell::new(self.resolved_default_type()),
        };
        self.cache.set(ParameterCache::Indirect(db.record(data)));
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
pub struct IndexType<'db, 'cx> {
    constrained_type: ConstrainedType<'db, 'cx>,
    // Only StringsOnly persists on the result of keyof.
    target: tsrs_core::ptr::MarkedPointer<'cx, Type<'db, 'cx>>,
}
embeds!(IndexType, constrained_type, ConstrainedType);

impl<'db: 'cx, 'cx> IndexType<'db, 'cx> {
    pub(crate) fn new(target: P<'cx, Type<'db, 'cx>>, index_flags: IndexFlags) -> Self {
        assert!((index_flags & !IndexFlags::StringsOnly).is_empty());
        Self {
            target: tsrs_core::ptr::MarkedPointer::new(Some(target), !index_flags.is_empty()),
            ..Default::default()
        }
    }

    #[inline]
    pub fn target(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.target.get()
    }
    #[inline]
    pub(crate) fn index_flags(&self) -> IndexFlags {
        if self.target.marked() { IndexFlags::StringsOnly } else { IndexFlags::None }
    }
}

// IndexedAccessType

#[derive(Default)]
#[repr(C)]
pub struct IndexedAccessType<'db, 'cx> {
    constrained_type: ConstrainedType<'db, 'cx>,
    pub(crate) object_type: Option<P<'cx, Type<'db, 'cx>>>,
    // IncludeUndefined is independent of which type is used as the key.
    index: tsrs_core::ptr::MarkedPointer<'cx, Type<'db, 'cx>>,
    pub(crate) resolved_constraint: OvCell<Option<P<'cx, Type<'db, 'cx>>>>,
}
embeds!(IndexedAccessType, constrained_type, ConstrainedType);

impl<'db: 'cx, 'cx> IndexedAccessType<'db, 'cx> {
    pub(crate) fn new(
        object: P<'cx, Type<'db, 'cx>>,
        index: P<'cx, Type<'db, 'cx>>,
        access_flags: AccessFlags,
    ) -> Self {
        const _: () =
            assert!(AccessFlags::Persistent.bits() == AccessFlags::IncludeUndefined.bits());
        assert!((access_flags & !AccessFlags::Persistent).is_empty());
        Self {
            object_type: Some(object),
            index: tsrs_core::ptr::MarkedPointer::new(Some(index), !access_flags.is_empty()),
            ..Default::default()
        }
    }

    #[inline]
    pub fn object_type(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.object_type
    }
    #[inline]
    pub fn index_type(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.index.get()
    }
    #[inline]
    pub(crate) fn access_flags(&self) -> AccessFlags {
        if self.index.marked() { AccessFlags::IncludeUndefined } else { AccessFlags::None }
    }
}

const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(size_of::<IndexType>() == 2 * size_of::<usize>());
    assert!(size_of::<IndexedAccessType>() == 4 * size_of::<usize>());
};

#[derive(Default)]
#[repr(C)]
pub struct TemplateLiteralType<'db, 'cx> {
    constrained_type: ConstrainedType<'db, 'cx>,
    pub(crate) types: &'cx [P<'cx, Type<'db, 'cx>>], // Same offset as UnionOrIntersectionType.types
    pub(crate) texts: &'cx [&'db str],               // Always one element longer than types
}
embeds!(TemplateLiteralType, constrained_type, ConstrainedType);

impl<'db: 'cx, 'cx> TemplateLiteralType<'db, 'cx> {
    pub(crate) fn new(texts: &'cx [&'db str], types: &'cx [P<'cx, Type<'db, 'cx>>]) -> Self {
        Self { types, texts, ..Default::default() }
    }

    #[inline]
    pub fn texts(&self) -> &'cx [&'db str] {
        self.texts
    }
    #[inline]
    pub(crate) fn types(&self) -> &'cx [P<'cx, Type<'db, 'cx>>] {
        self.types
    }
}

#[derive(Default)]
#[repr(C)]
pub struct StringMappingType<'db, 'cx> {
    constrained_type: ConstrainedType<'db, 'cx>,
    pub(crate) target: Option<P<'cx, Type<'db, 'cx>>>,
}
embeds!(StringMappingType, constrained_type, ConstrainedType);

impl<'db: 'cx, 'cx> StringMappingType<'db, 'cx> {
    pub(crate) fn new(target: P<'cx, Type<'db, 'cx>>) -> Self {
        Self { target: Some(target), ..Default::default() }
    }

    #[inline]
    pub fn target(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.target
    }
}

#[derive(Default)]
#[repr(C)]
pub struct SubstitutionType<'db, 'cx> {
    constrained_type: ConstrainedType<'db, 'cx>,
    pub(crate) base_type: Option<P<'cx, Type<'db, 'cx>>>, // Target type
    pub(crate) constraint: Option<P<'cx, Type<'db, 'cx>>>, // Constraint that target type is known to satisfy
}
embeds!(SubstitutionType, constrained_type, ConstrainedType);

impl<'db: 'cx, 'cx> SubstitutionType<'db, 'cx> {
    pub(crate) fn new(
        base_type: P<'cx, Type<'db, 'cx>>,
        constraint: P<'cx, Type<'db, 'cx>>,
    ) -> Self {
        Self { base_type: Some(base_type), constraint: Some(constraint), ..Default::default() }
    }

    #[inline]
    pub fn base_type(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.base_type
    }
    #[inline]
    pub fn subst_constraint(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.constraint
    }
}

#[derive(Default)]
pub struct ConditionalRoot<'db, 'cx> {
    pub(crate) node: Option<P<'db, Node<'db>>>, // ConditionalTypeNode
    pub(crate) check_type: Option<P<'cx, Type<'db, 'cx>>>,
    pub(crate) extends_type: Option<P<'cx, Type<'db, 'cx>>>,
    pub(crate) is_distributive: bool,
    pub(crate) infer_type_parameters: ThinSlice<'cx, P<'cx, Type<'db, 'cx>>>,
    pub(crate) outer_type_parameters: ThinSlice<'cx, P<'cx, Type<'db, 'cx>>>,
    pub(crate) instantiations: GoPackedMap<'db, 'cx>,
    pub(crate) alias: Option<P<'cx, TypeAlias<'db, 'cx>>>,
}

// types.go:1591
impl<'db: 'cx, 'cx> ConditionalRoot<'db, 'cx> {
    #[inline]
    pub fn node(&self) -> Option<P<'db, Node<'db>>> {
        self.node
    }
    #[inline]
    pub fn check_type(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.check_type
    }
    #[inline]
    pub fn extends_type(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.extends_type
    }
    #[inline]
    pub fn is_distributive(&self) -> bool {
        self.is_distributive
    }
    #[inline]
    pub fn infer_type_parameters(&self) -> &'cx [P<'cx, Type<'db, 'cx>>] {
        self.infer_type_parameters.get()
    }
    #[inline]
    pub fn outer_type_parameters(&self) -> &'cx [P<'cx, Type<'db, 'cx>>] {
        self.outer_type_parameters.get()
    }
    #[inline]
    pub fn alias(&self) -> Option<P<'cx, TypeAlias<'db, 'cx>>> {
        self.alias
    }
}

// Instantiating a conditional type often needs only the test and its bound.
// Allocate the result slots together when the first branch or constraint
// is requested. A frozen seed and its forks can fill different slots.
#[derive(Default)]
pub(crate) struct ConditionalResults<'db, 'cx> {
    pub(crate) combined_mapper: Option<P<'cx, TypeMapper<'db, 'cx>>>,
    pub(crate) resolved_true_type: OvCell<Option<P<'cx, Type<'db, 'cx>>>>,
    pub(crate) resolved_false_type: OvCell<Option<P<'cx, Type<'db, 'cx>>>>,
    pub(crate) resolved_inferred_true_type: OvCell<Option<P<'cx, Type<'db, 'cx>>>>, // The `trueType` instantiated with the `combinedMapper`, if present
    pub(crate) resolved_default_constraint: OvCell<Option<P<'cx, Type<'db, 'cx>>>>,
    pub(crate) resolved_constraint_of_distributive: OvCell<Option<P<'cx, Type<'db, 'cx>>>>,
}

// Until a branch or constraint is requested, this word holds the
// combined mapper directly. A fork may create its own result record
// even when the seed already has a mapper.
type BranchCache<'db, 'cx> =
    tsrs_core::ptr::PointerPair<'cx, TypeMapper<'db, 'cx>, ConditionalResults<'db, 'cx>>;

#[derive(Default)]
#[repr(C)]
pub struct ConditionalType<'db, 'cx> {
    constrained_type: ConstrainedType<'db, 'cx>,
    pub(crate) root: Option<P<'cx, ConditionalRoot<'db, 'cx>>>,
    pub(crate) check_type: Option<P<'cx, Type<'db, 'cx>>>,
    pub(crate) extends_type: Option<P<'cx, Type<'db, 'cx>>>,
    results: OvExact<BranchCache<'db, 'cx>>,
    pub(crate) mapper: MapperCell<'db, 'cx>,
}
embeds!(ConditionalType, constrained_type, ConstrainedType);

impl<'db: 'cx, 'cx> ConditionalType<'db, 'cx> {
    #[inline]
    pub(crate) fn cached_results(&self) -> Option<P<'cx, ConditionalResults<'db, 'cx>>> {
        match self.results.get() {
            BranchCache::Direct(_) => None,
            BranchCache::Indirect(results) => Some(results),
        }
    }

    #[inline]
    pub(crate) fn results(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
    ) -> P<'cx, ConditionalResults<'db, 'cx>> {
        let combined_mapper = match self.results.get() {
            BranchCache::Direct(mapper) => mapper,
            BranchCache::Indirect(results) => return results,
        };
        // Publish the empty record before any recursive query.
        let results = db.record(ConditionalResults { combined_mapper, ..Default::default() });
        self.results.set(BranchCache::Indirect(results));
        results
    }

    pub(crate) fn new(
        root: P<'cx, ConditionalRoot<'db, 'cx>>,
        check_type: P<'cx, Type<'db, 'cx>>,
        extends_type: P<'cx, Type<'db, 'cx>>,
        mapper: Option<P<'cx, TypeMapper<'db, 'cx>>>,
        combined_mapper: Option<P<'cx, TypeMapper<'db, 'cx>>>,
    ) -> Self {
        if let Some(m) = combined_mapper {
            escape_mapper(m);
        }
        Self {
            mapper: MapperCell::new(mapper),
            results: OvExact::new(BranchCache::Direct(combined_mapper)),
            root: Some(root),
            check_type: Some(check_type),
            extends_type: Some(extends_type),
            ..Default::default()
        }
    }

    #[inline]
    pub fn root(&self) -> Option<P<'cx, ConditionalRoot<'db, 'cx>>> {
        self.root
    }
    #[inline]
    pub fn check_type(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.check_type
    }
    #[inline]
    pub fn extends_type(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.extends_type
    }
}

// SignatureFlags

bitflags! {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Default)]
    pub struct SignatureFlags: u16 {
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
pub struct Signature<'db, 'cx> {
    pub id: tsrs_core::SharedCell<SignatureId>,
    pub flags: tsrs_core::SharedCell<SignatureFlags>,
    // Keep ordinary arities inline. A very large parameter list stores
    // its full counts in the tail instead of truncating either result.
    min_argument_count: u8,
    // Each checker owns its resolution state. The low seven bits hold
    // the resolved arity plus one, with zero for unknown and 127 for the
    // full-width tail. The high bit caches the no-predicate sentinel.
    resolution: OvExact<u8>,
    origin: tsrs_core::ptr::SparsePair<'db, 'cx, Node<'db>, Signature<'db, 'cx>>,
    pub(crate) parameters: crate::storage::ListCell<'cx, P<'db, Symbol<'db>>>,
    pub resolved_return_type: OvCell<Option<P<'cx, Type<'db, 'cx>>>>,
    pub(crate) mapper: MapperCell<'db, 'cx>,
    // Type parameters, `thisParameter`, `isolatedSignatureType`, `composite` and a resolved type predicate other
    // than the checker's `noTypePredicate` live in a tail allocated on the first non-nil write.
    // `this_parameter()` / `set_this_parameter()` & co. read nil when it is absent. `resolvedTypePredicate ==
    // c.noTypePredicate` does not need a tail.
    pub rare: SignatureRareWord<'db, 'cx>,
}

#[cfg(target_pointer_width = "64")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<Signature>() == 48);
};
#[cfg(target_pointer_width = "32")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<Signature>() == 28);
};

#[derive(Default)]
pub struct SignatureRare<'db, 'cx> {
    type_parameters: crate::storage::OptionListCell<'cx, P<'cx, Type<'db, 'cx>>>,
    this_parameter: tsrs_core::SharedCell<Option<P<'db, Symbol<'db>>>>,
    isolated_signature_type: OvCell<Option<P<'cx, Type<'db, 'cx>>>>,
    composite: tsrs_core::SharedCell<Option<P<'cx, CompositeSignature<'db, 'cx>>>>,
    large_min: CountCell,
    large_resolved_min: OptionalCountCell,
    resolved_type_predicate: OvCell<Option<P<'cx, TypePredicate<'db, 'cx>>>>, // never the checker's `noTypePredicate`
}

#[cfg(target_pointer_width = "64")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<SignatureRare>() == 48);
};
#[cfg(target_pointer_width = "32")]
const _: () = if !tsrs_core::sharedgraph::COMPILED_IN {
    assert!(std::mem::size_of::<SignatureRare>() == 28);
};

/// Less common signature fields are allocated only on demand.
#[derive(Default)]
pub struct SignatureRareWord<'db, 'cx> {
    tail: OvExact<Option<P<'cx, SignatureRare<'db, 'cx>>>>,
}

impl<'db: 'cx, 'cx> SignatureRareWord<'db, 'cx> {
    #[inline]
    pub fn tail(&self) -> Option<P<'cx, SignatureRare<'db, 'cx>>> {
        self.tail.get()
    }
}

impl<'db: 'cx, 'cx> Signature<'db, 'cx> {
    #[inline]
    pub fn id(&self) -> SignatureId {
        self.id.get()
    }
    #[inline]
    pub fn flags(&self) -> SignatureFlags {
        self.flags.get()
    }
    #[inline]
    pub fn type_parameters(&self) -> &'cx [P<'cx, Type<'db, 'cx>>] {
        self.type_parameters_option().unwrap_or(&[])
    }
    #[inline]
    pub fn type_parameters_option(&self) -> Option<&'cx [P<'cx, Type<'db, 'cx>>]> {
        self.rare.tail()?.type_parameters.get()
    }
    #[inline]
    pub fn set_type_parameters(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        types: Option<&'cx [P<'cx, Type<'db, 'cx>>]>,
    ) {
        if types.is_some() || self.rare.tail().is_some() {
            self.rare_for_write(db).type_parameters.set(&db.data, types);
        }
    }
    #[inline]
    pub fn declaration(&self) -> Option<P<'db, Node<'db>>> {
        self.origin.first().or_else(|| self.origin.second()?.origin.first())
    }
    #[inline]
    pub fn target(&self) -> Option<P<'cx, Signature<'db, 'cx>>> {
        self.origin.second()
    }

    // A signature inherits its target's declaration when instantiated.
    // Keep the immediate target but copy the declaration on another
    // instantiation so the lookup always follows at most one link.
    #[inline]
    pub(crate) fn inherit_target(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        target: P<'cx, Signature<'db, 'cx>>,
    ) {
        debug_assert_eq!(self.declaration(), target.declaration());
        let declaration = target.target().and_then(|_| target.declaration());
        self.origin.set(&db.data, declaration, Some(target));
    }
    #[inline]
    pub(crate) fn set_declaration(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        declaration: Option<P<'db, Node<'db>>>,
    ) {
        self.origin.set(&db.data, declaration, None);
    }
    #[inline]
    fn rare_for_write(&self, db: crate::CheckerDb<'db, 'cx>) -> P<'cx, SignatureRare<'db, 'cx>> {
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
        no_type_predicate: P<'cx, TypePredicate<'db, 'cx>>,
    ) -> Option<P<'cx, TypePredicate<'db, 'cx>>> {
        if self.resolution.get() & Self::NO_PREDICATE != 0 {
            return Some(no_type_predicate);
        }
        self.rare.tail()?.resolved_type_predicate.get()
    }
    /// Go `sig.resolvedTypePredicate = predicate`; `no_type_predicate` is the checker's `noTypePredicate`.
    #[inline]
    pub fn set_resolved_type_predicate(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        predicate: Option<P<'cx, TypePredicate<'db, 'cx>>>,
        no_type_predicate: P<'cx, TypePredicate<'db, 'cx>>,
    ) {
        let none = predicate == Some(no_type_predicate);
        let arity = self.resolution.get() & Self::LARGE_ARITY;
        self.resolution.set(arity | if none { Self::NO_PREDICATE } else { 0 });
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
        db: crate::CheckerDb<'db, 'cx>,
        this_parameter: Option<P<'db, Symbol<'db>>>,
    ) {
        if this_parameter.is_some() || self.rare.tail().is_some() {
            self.rare_for_write(db).this_parameter.set(this_parameter);
        }
    }
    #[inline]
    pub fn isolated_signature_type(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
        self.rare.tail()?.isolated_signature_type.get()
    }
    #[inline]
    pub fn set_isolated_signature_type(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        t: Option<P<'cx, Type<'db, 'cx>>>,
    ) {
        if t.is_some() || self.rare.tail().is_some() {
            self.rare_for_write(db).isolated_signature_type.set(t);
        }
    }
    #[inline]
    pub fn composite(&self) -> Option<P<'cx, CompositeSignature<'db, 'cx>>> {
        self.rare.tail()?.composite.get()
    }
    #[inline]
    pub fn set_composite(
        &self,
        db: crate::CheckerDb<'db, 'cx>,
        composite: Option<P<'cx, CompositeSignature<'db, 'cx>>>,
    ) {
        if composite.is_some() || self.rare.tail().is_some() {
            self.rare_for_write(db).composite.set(composite);
        }
    }
    #[inline]
    pub fn parameters(&self) -> &'cx [P<'db, Symbol<'db>>] {
        self.parameters.get()
    }
    #[inline]
    pub fn has_rest_parameter(&self) -> bool {
        self.flags.get().intersects(SignatureFlags::HasRestParameter)
    }
    const NO_PREDICATE: u8 = 1 << 7;
    const LARGE_ARITY: u8 = Self::NO_PREDICATE - 1;
    #[inline]
    pub fn min_argument_count(&self) -> usize {
        match self.min_argument_count {
            u8::MAX => self.rare.tail().unwrap().large_min.get(),
            n => n as usize,
        }
    }

    pub fn new_with_arity(db: crate::CheckerDb<'db, 'cx>, min: usize) -> Self {
        let signature =
            Self { min_argument_count: u8::try_from(min).unwrap_or(u8::MAX), ..Self::default() };
        if signature.min_argument_count == u8::MAX {
            signature.rare_for_write(db).large_min.set(min);
        }
        signature
    }

    #[inline]
    pub fn resolved_min_argument_count(&self) -> Option<usize> {
        match self.resolution.get() & Self::LARGE_ARITY {
            0 => None,
            Self::LARGE_ARITY => self.rare.tail().unwrap().large_resolved_min.get(),
            n => Some(usize::from(n - 1)),
        }
    }

    #[inline]
    pub fn set_resolved_min_argument_count(&self, db: crate::CheckerDb<'db, 'cx>, min: usize) {
        let code = if min < usize::from(Self::LARGE_ARITY - 1) {
            (min + 1) as u8
        } else {
            self.rare_for_write(db).large_resolved_min.set(Some(min));
            Self::LARGE_ARITY
        };
        self.resolution.set((self.resolution.get() & Self::NO_PREDICATE) | code);
    }
}

#[derive(Default)]
pub struct CompositeSignature<'db, 'cx> {
    pub(crate) is_union: tsrs_core::SharedCell<bool>, // True for union, false for intersection
    pub(crate) signatures: crate::storage::ListCell<'cx, P<'cx, Signature<'db, 'cx>>>, // Individual signatures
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
pub struct TypePredicate<'db, 'cx> {
    pub(crate) kind: TypePredicateKind,
    pub(crate) parameter_index: Option<usize>,
    pub(crate) parameter_name: &'db str,
    pub(crate) t: Option<P<'cx, Type<'db, 'cx>>>,
}

// types.go:1774
pub fn new_type_predicate<'db: 'cx, 'cx>(
    db: crate::CheckerDb<'db, 'cx>,
    kind: TypePredicateKind,
    parameter_name: &str,
    parameter_index: Option<usize>,
    t: Option<P<'cx, Type<'db, 'cx>>>,
) -> P<'cx, TypePredicate<'db, 'cx>> {
    new_borrowed_type_predicate(db, kind, alloc_str(db.config, parameter_name), parameter_index, t)
}

pub(crate) fn new_borrowed_type_predicate<'db: 'cx, 'cx>(
    db: crate::CheckerDb<'db, 'cx>,
    kind: TypePredicateKind,
    parameter_name: &'db str,
    parameter_index: Option<usize>,
    t: Option<P<'cx, Type<'db, 'cx>>>,
) -> P<'cx, TypePredicate<'db, 'cx>> {
    P::new(&db.data, TypePredicate { kind, parameter_index, parameter_name, t })
}

impl<'db: 'cx, 'cx> TypePredicate<'db, 'cx> {
    #[inline]
    pub fn type_(&self) -> Option<P<'cx, Type<'db, 'cx>>> {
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
pub struct IndexInfo<'db, 'cx> {
    pub(crate) key_type: Option<P<'cx, Type<'db, 'cx>>>,
    pub value_type: Option<P<'cx, Type<'db, 'cx>>>,
    pub(crate) is_readonly: bool,
    pub(crate) declaration: Option<P<'db, Node<'db>>>, // IndexSignatureDeclaration
    pub(crate) index_symbol: tsrs_core::SharedCell<Option<P<'db, Symbol<'db>>>>, // Synthetic property symbol for this index signature
    pub(crate) components: ThinSlice<'cx, P<'db, Node<'db>>>, // ElementWithComputedPropertyName
}

// types.go:1805
pub fn new_index_info<'db: 'cx, 'cx>(
    db: crate::CheckerDb<'db, 'cx>,
    key_type: P<'cx, Type<'db, 'cx>>,
    value_type: P<'cx, Type<'db, 'cx>>,
    is_readonly: bool,
    declaration: Option<P<'db, Node<'db>>>,
) -> P<'cx, IndexInfo<'db, 'cx>> {
    P::new(
        &db.data,
        IndexInfo {
            key_type: Some(key_type),
            value_type: Some(value_type),
            is_readonly,
            declaration,
            ..Default::default()
        },
    )
}

impl<'db: 'cx, 'cx> IndexInfo<'db, 'cx> {
    #[inline]
    pub fn key_type(&self) -> P<'cx, Type<'db, 'cx>> {
        self.key_type.unwrap()
    }
    #[inline]
    pub fn value_type(&self) -> P<'cx, Type<'db, 'cx>> {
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
pub type TypeComparer<'db, 'cx> = &'cx (
         dyn Fn(
    &mut Checker<'db, 'cx>,
    P<'cx, Type<'db, 'cx>>,
    P<'cx, Type<'db, 'cx>>,
    bool,
) -> Ternary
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
impl Clone for TypeNodeLinks<'_, '_> {
    fn clone(&self) -> Self {
        let copy = Self::default();
        copy.resolved_type.set(self.resolved_type.get());
        if let Some(stored) = self.outer_type_parameter_record() {
            copy.set_outer_type_parameters(stored.db, Some(stored.list.get()));
        }
        copy
    }
}

impl Clone for ValueSymbolLinks<'_, '_> {
    fn clone(&self) -> Self {
        let fields = match self.fields.get().unpack() {
            ValueSymbolFields::Extra(src) => {
                let db = src.db.unwrap();
                let tail =
                    P::new(&db.data, ValueSymbolLinksTail { db: Some(db), ..Default::default() });
                tail.target.set(src.target.get());
                tail.mapper.set(src.mapper.get());
                tail.write_type.set(src.write_type.get());
                tail.key.set(src.key.get());
                tail.origin.set(src.origin.get());
                tail.name_type.set(src.name_type.get());
                tail.containing_type.set(src.containing_type.get());
                PackedFields::pack(ValueSymbolFields::Extra(tail))
            }
            _ => self.fields.get(),
        };
        Self { resolved_type: self.resolved_type.clone(), fields: Cell::new(fields) }
    }
}

/// Go `getSymbolTable(&cell)` for an overlay cell. Shared graph: a frozen table is copied to the checker's
/// own arena before it is written (the copy replaces it in the overlay).
fn ov_symbol_table<'db: 'cx, 'cx>(
    db: crate::CheckerDb<'db, 'cx>,
    cell: &OvExact<Option<P<'db, SymbolTable<'db>>>>,
) -> P<'db, SymbolTable<'db>> {
    if let Some(table) = cell.get() {
        if !tsrs_core::sharedgraph::frozen(table.get()) {
            return table;
        }
        let copy = table.clone_table(db.config);
        cell.set(Some(copy));
        return copy;
    }
    let table = tsrs_ast::store(db.config, SymbolTable::default());
    cell.set(Some(table));
    table
}

tsrs_core::shared_flags!(ObjectFlags);
tsrs_core::shared_scalar!(SignatureFlags);
tsrs_core::shared_scalar!(SignatureId);

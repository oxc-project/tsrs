//! The program owns files, declarations, symbols and diagnostics for 'db.
//! A checker borrows them while it owns types, signatures and caches for 'cx.
//! Retained checkers use the program lifetime for both. A diagnostic batch can
//! drop its checker storage as soon as its results have been collected.

use crate::*;
use rustc_hash::FxHashMap;
use tsrs_core::{FrozenCell, P};

/// Both the checker and every semantic handle borrow this storage.
pub type CheckerDb<'db, 'cx> = &'cx CheckerStorage<'db, 'cx>;

/// Typed storage for one group of checkers that can share semantic records.
pub struct CheckerStorage<'db, 'cx> {
    pub(crate) primitive_aliases:
        std::sync::OnceLock<[(&'static str, P<'db, tsrs_ast::Symbol<'db>>); 6]>,
    /// Select this graph explicitly for records that must outlive the checker.
    pub config: tsrs_tsoptions::ConfigDb<'db>,
    pub(crate) data: tsrs_core::arena::Graph<Records<'db, 'cx>>,
}
impl<'db: 'cx, 'cx> CheckerStorage<'db, 'cx> {
    pub fn count_chunks(&mut self, capacity: &tsrs_core::arena::GraphCapacity) {
        self.data.count_chunks(capacity);
    }

    /// The CLI owns these two graphs for its only invocation.
    pub fn process_lifetime(&'static self) {
        self.config.files.process_lifetime();
        self.data.process_lifetime();
    }
    /// Borrow this worker's allocation records for memory accounting.
    pub fn local_records(&self) -> &tsrs_core::arena::RecordArena {
        self.data.local()
    }
    pub fn new(config: tsrs_tsoptions::ConfigDb<'db>) -> Self {
        Self {
            config,
            primitive_aliases: std::sync::OnceLock::new(),
            // The long-lived file and checker graphs can otherwise
            // pin each other's slabs across editor and watch cycles.
            data: config.files.peer(65536, "checker"),
        }
    }
    #[inline]
    pub fn record<T: CheckerRecord<'db, 'cx>>(&'cx self, v: T) -> tsrs_core::P<'cx, T> {
        T::writer(self).alloc(v)
    }
}
pub trait CheckerRecord<'db, 'cx>: Send + Sized + 'cx {
    fn writer(db: CheckerDb<'db, 'cx>) -> tsrs_core::arena::RecordWriter<'cx, Self>;
}

// Each group and each member is a field of the arena's record type.
// Generate both the owner and its projections from the same list. The
// groups keep tuple nesting and the corresponding paths short.
macro_rules! checker_records {
    (@types) => { () };
    (@types $head:ty, $($tail:ty,)*) => {
        ($head, checker_records!(@types $($tail,)*))
    };
    (@impl [$($path:tt)*]) => {};
    (@impl [$($path:tt)*] [$($member:ty,)+], $($tail:tt)*) => {
        checker_records!(@impl [$($path)* .split().0] $($member,)+);
        checker_records!(@impl [$($path)* .split().1] $($tail)*);
    };
    (@impl [$($path:tt)*] $member:ty, $($tail:tt)*) => {
        impl<'db:'cx,'cx> CheckerRecord<'db,'cx> for $member {
            #[inline]
            fn writer(db: CheckerDb<'db,'cx>) -> tsrs_core::arena::RecordWriter<'cx, Self> {
                db.data.writer()$($path)*.split().0
            }
        }
        checker_records!(@impl [$($path)* .split().1] $($tail)*);
    };
    ($([$($member:ty,)+],)+) => {
        pub type Records<'db,'cx> = checker_records!(@types $(checker_records!(@types $(tsrs_core::arena::Records<$member>,)+),)+);
        checker_records!(@impl [] $([$($member,)+],)+);
    };
}

checker_records! {
    [
        InferenceContextRare<'db,'cx>,
        SymbolAccessibilityResult<'db>,
        ErrorChain<'cx>,
        Relater<'db,'cx>,
        MemberLayout<'db,'cx>,
    ],
    [
        FrozenCell<rustc_hash::FxHashSet<types::ReferenceKey<'db,'cx>>>,
        FrozenCell<packedmap::CacheTable<'db,'cx>>,
        FrozenCell<FxHashMap<&'db str, P<'db, tsrs_ast::Node<'db>>>>,
        FrozenCell<FxHashMap<&'db str, P<'cx, WideningContext<'db,'cx>>>>,
        FrozenCell<FxHashMap<P<'cx, Type<'db,'cx>>, P<'cx, Type<'db,'cx>>>>,
        FrozenCell<Vec<P<'cx, Type<'db,'cx>>>>,
    ],
    [
        types::Signature<'db,'cx>,
        types::OtherLiteral<'db,'cx>,
        types::UnionKey<'db,'cx>,
        Type<'db,'cx>,
        types::SignatureRare<'db,'cx>,
        types::ConditionalResults<'db,'cx>,
        types::UnionRare<'db,'cx>,
        types::IntersectionRare<'db,'cx>,
        InferenceInfo<'db,'cx>,
        types::StructuredMembers<'db,'cx>,
        types::payload::Block<'db,'cx, types::ObjectType<'db,'cx>>,
        WideningContext<'db,'cx>,
        types::LazyState<'db,'cx>,
        types::DistributedParameter<'db,'cx>,
        types::DeferredReference<'db,'cx>,
        types::ConditionalRoot<'db,'cx>,
        types::MemberSlot<'db>,
        types::SparseMemberSlots<'db>,
        TypeMapper<'db,'cx>,
    ],
    [
        types::payload::Block<'db,'cx, types::IntrinsicType<'db,'cx>>,
        types::payload::Block<'db,'cx, types::LiteralType<'db,'cx>>,
        types::payload::Block<'db,'cx, types::UniqueESSymbolType<'db,'cx>>,
        types::payload::Block<'db,'cx, types::ObjectWithMapper<'db,'cx>>,
        types::payload::Block<'db,'cx, types::TypeReference<'db,'cx>>,
        types::payload::Block<'db,'cx, types::InterfaceType<'db,'cx>>,
        types::payload::Block<'db,'cx, types::TupleType<'db,'cx>>,
        types::payload::Block<'db,'cx, types::InstantiationExpressionType<'db,'cx>>,
        types::payload::Block<'db,'cx, types::MappedType<'db,'cx>>,
        types::payload::Block<'db,'cx, types::ReverseMappedType<'db,'cx>>,
    ],
    [
        types::payload::Block<'db,'cx, types::EvolvingArrayType<'db,'cx>>,
        types::payload::Block<'db,'cx, types::UnionType<'db,'cx>>,
        types::payload::Block<'db,'cx, types::IntersectionType<'db,'cx>>,
        types::payload::Block<'db,'cx, types::TypeParameter<'db,'cx>>,
        types::payload::Block<'db,'cx, types::IndexType<'db,'cx>>,
        types::payload::Block<'db,'cx, types::IndexedAccessType<'db,'cx>>,
        types::payload::Block<'db,'cx, types::TemplateLiteralType<'db,'cx>>,
        types::payload::Block<'db,'cx, types::StringMappingType<'db,'cx>>,
        types::payload::Block<'db,'cx, types::SubstitutionType<'db,'cx>>,
        types::payload::Block<'db,'cx, types::ConditionalType<'db,'cx>>,
    ],
}

/// Reusable temporary records of a single checker. A fork starts empty.
pub struct MapperPool<'db, 'cx> {
    pub(crate) db: CheckerDb<'db, 'cx>,
    pub(crate) batch: tsrs_core::arena::RecordBatch<'cx, TypeMapper<'db, 'cx>>,
    pub(crate) mappers: [RefCell<Vec<P<'cx, TypeMapper<'db, 'cx>>>>; 4],
    pub(crate) member_arrays: RefCell<Vec<Vec<P<'cx, &'cx [types::MemberSlot<'db>]>>>>,
    pub(crate) inference: RefCell<Vec<Vec<P<'cx, InferenceContext<'db, 'cx>>>>>,
}
impl<'db: 'cx, 'cx> MapperPool<'db, 'cx> {
    pub fn new(db: CheckerDb<'db, 'cx>) -> Self {
        Self {
            db,
            batch: tsrs_core::arena::RecordBatch::default(),
            member_arrays: RefCell::default(),
            mappers: Default::default(),
            inference: RefCell::default(),
        }
    }
}

/// A checker list usually has zero or one element. Its elements are handles
/// or aligned slots. Up to three elements borrow their original slots directly.
pub struct ListCell<'a, T: 'a>(tsrs_core::SharedCell<tsrs_core::ptr::ArraySlice<'a, T>>);
impl<'a, T> ListCell<'a, T> {
    #[inline]
    pub fn new(db: &'a tsrs_core::arena::Graph<impl Sized>, items: &'a [T]) -> Self {
        Self(tsrs_core::SharedCell::new(tsrs_core::ptr::ArraySlice::new(db, items)))
    }
    #[inline]
    pub fn get(&self) -> &'a [T] {
        self.0.get().get()
    }
    #[inline]
    pub fn set(&self, db: &'a tsrs_core::arena::Graph<impl Sized>, items: &'a [T]) {
        self.0.set(tsrs_core::ptr::ArraySlice::new(db, items));
    }
}
impl<T> Default for ListCell<'_, T> {
    fn default() -> Self {
        Self(tsrs_core::SharedCell::default())
    }
}
pub struct OptionListCell<'a, T: 'a>(tsrs_core::SharedCell<tsrs_core::ptr::ArraySlice<'a, T>>);
impl<'a, T> OptionListCell<'a, T> {
    #[inline]
    pub(crate) fn get(&self) -> Option<&'a [T]> {
        self.0.get().as_option()
    }
    #[inline]
    pub(crate) fn set(&self, db: &'a tsrs_core::arena::Graph<impl Sized>, items: Option<&'a [T]>) {
        self.0.set(tsrs_core::ptr::ArraySlice::optional(db, items));
    }
}
impl<T> Default for OptionListCell<'_, T> {
    fn default() -> Self {
        Self(tsrs_core::SharedCell::default())
    }
}
/// A list whose writes to a frozen address go to the overlay.
pub struct OvOptionListCell<'db, T: 'db>(
    tsrs_core::sharedgraph::OvCell<tsrs_core::ptr::ArraySlice<'db, T>>,
);

impl<'db, T> OvOptionListCell<'db, T> {
    #[inline]
    pub(crate) fn new(db: &'db tsrs_core::arena::Graph<impl Sized>, s: Option<&'db [T]>) -> Self {
        OvOptionListCell(tsrs_core::sharedgraph::OvCell::new(tsrs_core::ptr::ArraySlice::optional(
            db, s,
        )))
    }
    #[inline]
    pub(crate) fn get(&self) -> Option<&'db [T]> {
        self.0.get().as_option()
    }
    #[inline]
    pub(crate) fn set(&self, db: &'db tsrs_core::arena::Graph<impl Sized>, s: Option<&'db [T]>)
    where
        T: Sync,
    {
        self.0.set(tsrs_core::ptr::ArraySlice::optional(db, s));
    }
}

impl<T> Default for OvOptionListCell<'_, T> {
    fn default() -> Self {
        OvOptionListCell(tsrs_core::sharedgraph::OvCell::new(tsrs_core::ptr::ArraySlice::default()))
    }
}

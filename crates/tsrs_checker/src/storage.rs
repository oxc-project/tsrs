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
    idle: Box<[Bin<'db, 'cx>]>,
    pub(crate) primitive_aliases:
        std::sync::OnceLock<[(&'static str, P<'db, tsrs_ast::Symbol<'db>>); 6]>,
    pub config: tsrs_tsoptions::ConfigDb<'db>,
    pub(crate) data: tsrs_core::arena::GraphArena<Records<'db, 'cx>>,
}
impl<'db: 'cx, 'cx> std::ops::Deref for CheckerStorage<'db, 'cx> {
    type Target = tsrs_tsoptions::ConfigStorage<'db>;
    fn deref(&self) -> &Self::Target {
        self.config
    }
}
impl<'db: 'cx, 'cx> CheckerStorage<'db, 'cx> {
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
            idle: std::iter::repeat_with(Bin::default).take(64).collect(),
            primitive_aliases: std::sync::OnceLock::new(),
            data: tsrs_core::arena::GraphArena::new(65536),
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
        pub type Records<'db,'cx> = checker_records!(@types $(checker_records!(@types $($member,)+),)+);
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
        FrozenCell<FxHashMap<String, P<'cx, WideningContext<'db,'cx>>>>,
        FrozenCell<FxHashMap<P<'cx, Type<'db,'cx>>, P<'cx, Type<'db,'cx>>>>,
        FrozenCell<Vec<P<'cx, Type<'db,'cx>>>>,
    ],
    [
        types::Signature<'db,'cx>,
        types::SignatureRare<'db,'cx>,
        types::UnionRare<'db,'cx>,
        types::IntersectionRare<'db,'cx>,
        InferenceInfo<'db,'cx>,
        types::StructuredMembers<'db,'cx>,
        WideningContext<'db,'cx>,
        types::LazyState<'db,'cx>,
        types::ConditionalRoot<'db,'cx>,
        types::MemberSlot<'db>,
    ],
    [
        types::payload::Block<'db,'cx, types::IntrinsicType<'db,'cx>>,
        types::payload::Block<'db,'cx, types::LiteralType<'db,'cx>>,
        types::payload::Block<'db,'cx, types::UniqueESSymbolType<'db,'cx>>,
        types::payload::Block<'db,'cx, types::ObjectType<'db,'cx>>,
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

#[derive(Default)]
pub struct Idle<'db, 'cx> {
    id: usize,
    pub(crate) mappers: [Vec<P<'cx, TypeMapper<'db, 'cx>>>; 4],
    pub(crate) inference: Vec<Vec<P<'cx, InferenceContext<'db, 'cx>>>>,
}
#[derive(Default)]
#[repr(align(128))]
struct Bin<'db, 'cx>(std::sync::Mutex<Idle<'db, 'cx>>);
thread_local! {
 static LOCAL_ID: usize = {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
        // Relaxed: the id only selects a reuse bin. Its mutex protects the cached data.
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
 };
}
impl<'db: 'cx, 'cx> CheckerStorage<'db, 'cx> {
    #[inline]
    pub(crate) fn idle(&self) -> std::sync::MutexGuard<'_, Idle<'db, 'cx>> {
        let id = LOCAL_ID.with(|&id| id);
        let mut g = self.idle[id % self.idle.len()].0.lock().unwrap();
        if g.id != id {
            *g = Idle { id, ..Default::default() };
        }
        g
    }
}

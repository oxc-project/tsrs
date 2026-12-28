use crate::*;
use rustc_hash::FxHashMap;
use tsrs_core::{FrozenCell, P};
pub type CheckerDb<'db> = &'db CheckerStorage<'db>;
pub struct CheckerStorage<'db> {
    idle: Box<[Bin<'db>]>,
    pub(crate) primitive_aliases:
        std::sync::OnceLock<[(&'static str, P<'db, tsrs_ast::Symbol<'db>>); 6]>,
    pub config: tsrs_tsoptions::ConfigDb<'db>,
    data: tsrs_core::arena::GraphArena<Records<'db>>,
}
impl<'db> std::ops::Deref for CheckerStorage<'db> {
    type Target = tsrs_tsoptions::ConfigStorage<'db>;
    fn deref(&self) -> &Self::Target {
        self.config
    }
}
impl<'db> CheckerStorage<'db> {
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
    pub fn record<T: CheckerRecord<'db>>(&'db self, v: T) -> tsrs_core::P<'db, T> {
        T::writer(self).alloc(v)
    }
}
pub trait CheckerRecord<'db>: Send + Sized + 'db {
    fn writer(db: CheckerDb<'db>) -> tsrs_core::arena::RecordWriter<'db, Self>;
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
        impl<'db> CheckerRecord<'db> for $member {
            #[inline]
            fn writer(db: CheckerDb<'db>) -> tsrs_core::arena::RecordWriter<'db, Self> {
                db.data.writer()$($path)*.split().0
            }
        }
        checker_records!(@impl [$($path)* .split().1] $($tail)*);
    };
    ($([$($member:ty,)+],)+) => {
        type Records<'db> = checker_records!(@types $(checker_records!(@types $($member,)+),)+);
        checker_records!(@impl [] $([$($member,)+],)+);
    };
}

checker_records! {
    [
        InferenceContextRare<'db>,
        SymbolAccessibilityResult<'db>,
        ErrorChain<'db>,
        Relater<'db>,
        MemberLayout<'db>,
    ],
    [
        FrozenCell<rustc_hash::FxHashSet<types::ReferenceKey<'db>>>,
        FrozenCell<packedmap::CacheTable<'db>>,
        FrozenCell<FxHashMap<&'db str, P<'db, tsrs_ast::Node<'db>>>>,
        FrozenCell<FxHashMap<String, P<'db, WideningContext<'db>>>>,
        FrozenCell<FxHashMap<P<'db, Type<'db>>, P<'db, Type<'db>>>>,
        FrozenCell<Vec<P<'db, Type<'db>>>>,
    ],
    [
        types::Signature<'db>,
        types::SignatureRare<'db>,
        types::UnionRare<'db>,
        types::IntersectionRare<'db>,
        InferenceInfo<'db>,
        types::StructuredMembers<'db>,
        WideningContext<'db>,
        types::LazyState<'db>,
        types::ConditionalRoot<'db>,
        types::MemberSlot<'db>,
    ],
    [
        types::payload::Block<'db, types::IntrinsicType<'db>>,
        types::payload::Block<'db, types::LiteralType<'db>>,
        types::payload::Block<'db, types::UniqueESSymbolType<'db>>,
        types::payload::Block<'db, types::ObjectType<'db>>,
        types::payload::Block<'db, types::TypeReference<'db>>,
        types::payload::Block<'db, types::InterfaceType<'db>>,
        types::payload::Block<'db, types::TupleType<'db>>,
        types::payload::Block<'db, types::InstantiationExpressionType<'db>>,
        types::payload::Block<'db, types::MappedType<'db>>,
        types::payload::Block<'db, types::ReverseMappedType<'db>>,
    ],
    [
        types::payload::Block<'db, types::EvolvingArrayType<'db>>,
        types::payload::Block<'db, types::UnionType<'db>>,
        types::payload::Block<'db, types::IntersectionType<'db>>,
        types::payload::Block<'db, types::TypeParameter<'db>>,
        types::payload::Block<'db, types::IndexType<'db>>,
        types::payload::Block<'db, types::IndexedAccessType<'db>>,
        types::payload::Block<'db, types::TemplateLiteralType<'db>>,
        types::payload::Block<'db, types::StringMappingType<'db>>,
        types::payload::Block<'db, types::SubstitutionType<'db>>,
        types::payload::Block<'db, types::ConditionalType<'db>>,
    ],
}

#[derive(Default)]
pub struct Idle<'db> {
    id: usize,
    pub(crate) mappers: [Vec<P<'db, TypeMapper<'db>>>; 4],
    pub(crate) inference: Vec<Vec<P<'db, InferenceContext<'db>>>>,
}
#[derive(Default)]
#[repr(align(128))]
struct Bin<'db>(std::sync::Mutex<Idle<'db>>);
thread_local! {
 static LOCAL_ID: usize = {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
        // Relaxed: the id only selects a reuse bin. Its mutex protects the cached data.
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
 };
}
impl<'db> CheckerStorage<'db> {
    #[inline]
    pub(crate) fn idle(&self) -> std::sync::MutexGuard<'_, Idle<'db>> {
        let id = LOCAL_ID.with(|&id| id);
        let mut g = self.idle[id % self.idle.len()].0.lock().unwrap();
        if g.id != id {
            *g = Idle { id, ..Default::default() };
        }
        g
    }
}

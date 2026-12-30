use crate::fileloader::JsxRuntimeImportSpecifier;
pub type ProgramDb<'db> = &'db ProgramStorage<'db>;
pub struct ProgramStorage<'db> {
    pub workers: tsrs_core::scoped::Workers<'db>,
    pub watch_libraries: crate::WatchLibraries,
    /// Retained checkers share this storage. Private checkers only borrow its configuration.
    pub checker: tsrs_checker::CheckerStorage<'db, 'db>,
    pub(crate) library: tsrs_checker::LibraryBindings<'db>,
    data: tsrs_core::arena::GraphArena<JsxRuntimeImportSpecifier<'db>>,
}
impl<'db> std::ops::Deref for ProgramStorage<'db> {
    type Target = tsrs_tsoptions::ConfigStorage<'db>;
    fn deref(&self) -> &Self::Target {
        self.checker.config
    }
}
impl<'db> ProgramStorage<'db> {
    /// Reuse a successful merge only within one live watch graph. The
    /// library cache verifies every contributing bound file in order.
    /// Only probe results can outlive the graph.
    pub(crate) fn watch_bindings(&self) -> Option<&tsrs_checker::LibraryBindings<'db>> {
        (!tsrs_core::sharedgraph::COMPILED_IN && self.watch_libraries.active())
            .then_some(&self.library)
    }

    pub fn count_chunks(&mut self, capacity: &tsrs_core::arena::GraphCapacity) {
        self.checker.count_chunks(capacity);
        self.data.count_chunks(capacity);
    }

    pub fn new(config: tsrs_tsoptions::ConfigDb<'db>) -> Self {
        Self {
            workers: tsrs_core::scoped::Workers::default(),
            watch_libraries: crate::WatchLibraries::default(),
            checker: tsrs_checker::CheckerStorage::new(config),
            library: tsrs_checker::LibraryBindings::default(),
            data: tsrs_core::arena::GraphArena::named(65536, "program"),
        }
    }
    #[inline]
    pub(crate) fn record<T: ProgramRecord<'db>>(&'db self, v: T) -> tsrs_core::P<'db, T> {
        T::writer(self).alloc(v)
    }
}
pub trait ProgramRecord<'db>: Send + Sized + 'db {
    fn writer(db: ProgramDb<'db>) -> tsrs_core::arena::RecordWriter<'db, Self>;
}
impl<'db> ProgramRecord<'db> for JsxRuntimeImportSpecifier<'db> {
    #[inline]
    fn writer(db: ProgramDb<'db>) -> tsrs_core::arena::RecordWriter<'db, Self> {
        db.data.writer()
    }
}

/// Run one server with workers that can borrow its compiler data.
pub fn with_session<R>(f: impl for<'db> FnOnce(ProgramDb<'db>) -> R) -> R {
    let config = tsrs_tsoptions::ConfigStorage::new();
    let mut db = ProgramStorage::new(&config);
    tsrs_core::scoped::Workers::run(6, 512 << 20, |workers| {
        db.workers = workers;
        f(&db)
    })
}

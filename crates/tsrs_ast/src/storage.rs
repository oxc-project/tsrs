//! File records borrow their graph. Ordinary node payloads and list headers
//! need no destructor. In shared graphs their overlay state can own buffers,
//! so the feature also adds those types to the graph's destructor list.

use crate::{ast, diagnostic, flow, generated, lazylist, symbol};
use tsrs_core::P;
use tsrs_core::arena::{Graph, RecordArena, RecordWriter, Records, Writer};

pub type Db<'db> = &'db FileStorage<'db>;

type Source<'db> = ast::NodeAlloc<'db, ast::SourceFile<'db>>;
type Owned<'db> = (
    (Records<Source<'db>>, Records<symbol::SymbolTable<'db>>),
    (
        Records<diagnostic::Diagnostic<'db>>,
        (Records<lazylist::LazyNodeList<'db>>, Records<ast::PatternAmbientModule<'db>>),
    ),
);
type Symbols<'db> = (Records<symbol::SymbolWithData<'db>>, Records<symbol::Symbol<'db>>);
type Shared<'db> = tsrs_core::shared_graph!(
    storage(
        (
            (Records<ast::NodeList<'db>>, Records<ast::LongRange<'db>>),
            (Records<symbol::SymbolTables<'db>>, Records<ast::DeclarationExtras<'db>>)
        ),
        (
            Records<flow::FlowNode<'db>>,
            (Records<flow::FlowList<'db>>, Records<flow::OptionalAccess<'db>>)
        ),
    )
);
pub type FileStorage<'db> =
    Graph<(Owned<'db>, (generated::NodeBlocks<'db>, (Symbols<'db>, Shared<'db>)))>;

#[inline]
pub fn source(db: Db<'_>) -> RecordWriter<'_, Source<'_>> {
    db.writer().split().0.split().0.split().0
}

tsrs_core::shared_graph!(items
    #[inline]
    pub fn nodes(db:Db<'_>)->Writer<'_,generated::NodeBlocks<'_>>{
        db.writer().split().1.split().0
    }
);
#[inline]
pub fn symbols(db: Db<'_>) -> Writer<'_, Symbols<'_>> {
    db.writer().split().1.split().1.split().0
}

/// A file graph and the current worker's allocator.
///
/// Each binder borrows its own worker, including when binding deferred members.
/// Records with destructors still use the graph's typed writer.
#[derive(Clone, Copy)]
pub struct FileWriter<'db> {
    pub(crate) db: Db<'db>,
    pub(crate) local: &'db RecordArena,
}

impl<'db> From<Db<'db>> for FileWriter<'db> {
    #[inline]
    fn from(db: Db<'db>) -> Self {
        Self { db, local: db.local() }
    }
}

impl<'db> FileWriter<'db> {
    #[inline]
    pub fn store<T: FileRecord<'db>>(self, record: T) -> P<'db, T> {
        store_local(self.db, self.local, record)
    }

    #[inline]
    pub fn alloc_ref_dropless<T>(self, value: T) -> &'db T {
        self.local.alloc_ref_dropless(value)
    }
}

pub trait FileRecord<'db>: Send + Sized + 'db {
    fn store(self, db: Db<'db>, local: Option<&'db RecordArena>) -> P<'db, Self>;
}
#[inline]
pub fn store<'db, T: FileRecord<'db>>(db: Db<'db>, value: T) -> P<'db, T> {
    value.store(db, None)
}
#[inline]
pub fn store_local<'db, T: FileRecord<'db>>(
    db: Db<'db>,
    local: &'db RecordArena,
    value: T,
) -> P<'db, T> {
    value.store(db, Some(local))
}

macro_rules! owned {
    ($ty:ty, $($step:tt)+) => {
        impl<'db> FileRecord<'db> for $ty {
            #[inline]
            fn store(self, db: Db<'db>, _: Option<&'db RecordArena>)->P<'db,Self> {
                db.writer().split().0$(.split().$step)+.alloc(self)
            }
        }
    };
}
owned!(symbol::SymbolTable<'db>,0 1);
owned!(diagnostic::Diagnostic<'db>,1 0);
owned!(lazylist::LazyNodeList<'db>,1 1 0);
owned!(ast::PatternAmbientModule<'db>,1 1 1);

macro_rules! shared {
    ($ty:ty, $($step:tt)+) => {
        impl<'db> FileRecord<'db> for $ty {
            #[inline]
            fn store(self, db: Db<'db>, local: Option<&'db RecordArena>)->P<'db,Self> {
                tsrs_core::shared_graph!({
                    let _=local;
                    db.writer().split().1.split().1.split().1$(.split().$step)+.alloc(self)
                },local.unwrap_or_else(||db.local()).alloc_dropless(self))
            }
        }
    };
}
shared!(ast::NodeList<'db>,0 0 0);
shared!(ast::LongRange<'db>,0 0 1);
shared!(symbol::SymbolTables<'db>,0 1 0);
shared!(ast::DeclarationExtras<'db>,0 1 1);
shared!(flow::FlowNode<'db>,1 0);
shared!(flow::FlowList<'db>,1 1 0);
shared!(flow::OptionalAccess<'db>, 1 1 1);

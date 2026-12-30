//! The checker can borrow the program through a longer lifetime than
//! the private storage of its types. The owner travels with an idle slot.

#![forbid(unsafe_code)]
#![expect(
    clippy::future_not_send,
    clippy::mem_forget,
    reason = "ouroboros generates unused async builders and moves its pinned owner during teardown"
)]

use crate::{PooledChecker, Program};

#[ouroboros::self_referencing]
struct Session<'db> {
    config: tsrs_tsoptions::ConfigDb<'db>,
    #[borrows(config)]
    #[not_covariant]
    records: tsrs_checker::CheckerStorage<'db, 'this>,
    #[borrows(records)]
    #[not_covariant]
    checker: PooledChecker<'db, 'this>,
}

pub struct LocalChecker<'db>(Session<'db>);

impl<'db> LocalChecker<'db> {
    pub fn new(program: &Program<'db>) -> Self {
        Self::create(program, program.db.watch_bindings())
    }

    /// Project callbacks can reuse the bound symbols of an unedited library.
    /// Shared graph forks get their bindings from the seed instead.
    pub fn new_for_project(program: &Program<'db>) -> Self {
        let library = (!tsrs_core::sharedgraph::COMPILED_IN).then_some(&program.db.library);
        Self::create(program, library)
    }

    fn create(
        program: &Program<'db>,
        library: Option<&tsrs_checker::LibraryBindings<'db>>,
    ) -> Self {
        let host = program.checker_host();
        Self(
            SessionBuilder {
                config: program.db.checker.config,
                records_builder: |config| tsrs_checker::CheckerStorage::new(config),
                checker_builder: |db| {
                    PooledChecker::new(tsrs_checker::new_checker_with_library(db, host, library))
                },
            }
            .build(),
        )
    }
    pub fn with<R>(&mut self, f: impl for<'cx> FnOnce(&mut PooledChecker<'db, 'cx>) -> R) -> R {
        self.0.with_checker_mut(f)
    }
    pub fn owner_id(&self) -> u32 {
        self.0.with_checker(|c| c.owner_id())
    }
}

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
        let host = program.checker_host();
        Self(
            SessionBuilder {
                config: program.db.checker.config,
                records_builder: |config| tsrs_checker::CheckerStorage::new(config),
                checker_builder: |db| PooledChecker::new(tsrs_checker::new_checker(db, host)),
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

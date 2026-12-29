//! The checker can borrow the program through a longer lifetime than
//! the private storage of its types. The owner travels with an idle slot.

#![forbid(unsafe_code)]
#![expect(
    clippy::future_not_send,
    clippy::mem_forget,
    reason = "ouroboros generates unused async builders and moves its pinned owner during teardown"
)]

use tsrs_compiler::{CheckerHandle, PooledChecker, Program};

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

pub(super) struct LocalChecker<'db>(Session<'db>);

impl<'db> LocalChecker<'db> {
    pub(super) fn new(program: &Program<'db>) -> Self {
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
    pub(super) fn with<R>(
        &mut self,
        f: impl for<'cx> FnOnce(&mut PooledChecker<'db, 'cx>) -> R,
    ) -> R {
        self.0.with_checker_mut(f)
    }
    pub(super) fn owner_id(&self) -> u32 {
        self.0.with_checker(|c| c.owner_id())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    Scoped,
    Retained,
}

pub(super) enum Live<'db> {
    Scoped(LocalChecker<'db>),
    Retained(PooledChecker<'db, 'db>),
}

impl<'db> Live<'db> {
    pub(super) fn owner_id(&self) -> u32 {
        match self {
            Self::Scoped(c) => c.owner_id(),
            Self::Retained(c) => c.owner_id(),
        }
    }
    pub(super) fn run<R>(
        &mut self,
        f: impl for<'cx> FnOnce(&mut tsrs_checker::Checker<'db, 'cx>) -> R,
    ) -> R {
        match self {
            Self::Scoped(c) => c.with(|pooled| f(pooled)),
            Self::Retained(c) => f(c),
        }
    }
}

type Return<'db> = Box<dyn FnOnce(Live<'db>) + 'db>;

pub(super) struct Checkout<'db>(Option<(Live<'db>, Return<'db>)>);

impl<'db> Checkout<'db> {
    pub(super) fn new(live: Live<'db>, release: impl FnOnce(Live<'db>) + 'db) -> Self {
        Self(Some((live, Box::new(release))))
    }
    pub(super) fn retained(mut self) -> CheckerHandle<'db, 'db> {
        let (Live::Retained(checker), release) = self.0.take().unwrap() else {
            unreachable!("retained access creates a program checker")
        };
        CheckerHandle::external(checker, move |c| release(Live::Retained(c)))
    }
    pub(super) fn run<R>(
        &mut self,
        f: impl for<'cx> FnOnce(&mut tsrs_checker::Checker<'db, 'cx>) -> R,
    ) -> R {
        self.0.as_mut().unwrap().0.run(f)
    }
}

impl Drop for Checkout<'_> {
    fn drop(&mut self) {
        if let Some((live, release)) = self.0.take() {
            release(live);
        }
    }
}

//! Exclusive transfer of a pooled checker to an emit resolver.

use crate::Checker;
use std::cell::Cell;
use std::ops::{Deref, DerefMut};

/// The pool owns the box except while its resolver is running. During
/// that interval the pool cannot observe the empty slot through the
/// exclusive borrow held by `Transfer`.
pub struct PooledChecker<'db>(Option<Box<Checker<'db>>>);

impl<'db> PooledChecker<'db> {
    pub fn new(checker: Box<Checker<'db>>) -> Self {
        Self(Some(checker))
    }
}

impl<'db> Deref for PooledChecker<'db> {
    type Target = Checker<'db>;

    fn deref(&self) -> &Checker<'db> {
        self.0.as_deref().expect("checker is on loan")
    }
}

impl<'db> DerefMut for PooledChecker<'db> {
    fn deref_mut(&mut self) -> &mut Checker<'db> {
        self.0.as_deref_mut().expect("checker is on loan")
    }
}

thread_local! {
    // Only the innermost resolver may use the thread's allocation scopes.
    // This is an identity comparison. No checker or borrow is stored here.
    static ACTIVE_RESOLVER: Cell<usize> = const {Cell::new(0)};
}

/// The resolver holds the checker between callbacks. Taking the box
/// prevents recursive access unless the callback explicitly lends it again.
#[derive(Default)]
pub struct CheckerSlot<'db> {
    held: Cell<Option<Box<Checker<'db>>>>,
}

struct Transfer<'db, 'a> {
    slot: &'a CheckerSlot<'db>,
    owner: &'a mut PooledChecker<'db>,
    previous: usize,
}

impl Drop for Transfer<'_, '_> {
    fn drop(&mut self) {
        self.slot.exchange(self.owner);
        ACTIVE_RESOLVER.set(self.previous);
    }
}

impl<'db> CheckerSlot<'db> {
    fn id(&self) -> usize {
        std::ptr::from_ref(self).addr()
    }

    fn exchange(&self, owner: &mut PooledChecker<'db>) {
        owner.0 = self.held.replace(owner.0.take());
    }

    fn transfer<'a>(&'a self, owner: &'a mut PooledChecker<'db>) -> Transfer<'db, 'a> {
        let previous = ACTIVE_RESOLVER.replace(self.id());
        self.exchange(owner);
        Transfer { slot: self, owner, previous }
    }

    /// Make the checker available during the transform. Nesting temporarily
    /// displaces the outer box, which the guard restores even on unwind.
    pub fn lend<R>(&self, checker: &mut PooledChecker<'db>, f: impl FnOnce() -> R) -> R {
        let _transfer = self.transfer(checker);
        f()
    }

    /// Check out the active resolver's box for one callback.
    pub fn with<R>(&self, f: impl FnOnce(&mut PooledChecker<'db>) -> R) -> R {
        assert_eq!(ACTIVE_RESOLVER.get(), self.id(), "inactive emit resolver");
        let mut owner = PooledChecker(None);
        let transfer = self.transfer(&mut owner);
        assert!(transfer.owner.0.is_some(), "checker already borrowed");
        let _outer = tsrs_core::arena::escape_scratch_one_level();
        f(transfer.owner)
    }
}

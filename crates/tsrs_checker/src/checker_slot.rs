//! Exclusive transfer of a pooled checker to an emit resolver.

use crate::Checker;
use std::cell::Cell;
use std::ops::{Deref, DerefMut};

/// The pool owns the box except while its resolver is running. During
/// that interval the pool cannot observe the empty slot through the
/// exclusive borrow held by `Transfer`.
pub struct PooledChecker(Option<Box<Checker>>);

impl PooledChecker {
    pub fn new(checker: Box<Checker>) -> Self {
        Self(Some(checker))
    }
}

impl Deref for PooledChecker {
    type Target = Checker;

    fn deref(&self) -> &Checker {
        self.0.as_deref().expect("checker is on loan")
    }
}

impl DerefMut for PooledChecker {
    fn deref_mut(&mut self) -> &mut Checker {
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
pub struct CheckerSlot {
    held: Cell<Option<Box<Checker>>>,
}

struct Transfer<'a> {
    slot: &'a CheckerSlot,
    owner: &'a mut PooledChecker,
    previous: usize,
}

impl Drop for Transfer<'_> {
    fn drop(&mut self) {
        self.slot.exchange(self.owner);
        ACTIVE_RESOLVER.set(self.previous);
    }
}

impl CheckerSlot {
    fn id(&self) -> usize {
        std::ptr::from_ref(self).addr()
    }

    fn exchange(&self, owner: &mut PooledChecker) {
        owner.0 = self.held.replace(owner.0.take());
    }

    fn transfer<'a>(&'a self, owner: &'a mut PooledChecker) -> Transfer<'a> {
        let previous = ACTIVE_RESOLVER.replace(self.id());
        self.exchange(owner);
        Transfer { slot: self, owner, previous }
    }

    /// Make the checker available during the transform. Nesting temporarily
    /// displaces the outer box, which the guard restores even on unwind.
    pub fn lend<R>(&self, checker: &mut PooledChecker, f: impl FnOnce() -> R) -> R {
        let _transfer = self.transfer(checker);
        f()
    }

    /// Check out the active resolver's box for one callback.
    pub fn with<R>(&self, f: impl FnOnce(&mut PooledChecker) -> R) -> R {
        assert_eq!(ACTIVE_RESOLVER.get(), self.id(), "inactive emit resolver");
        let mut owner = PooledChecker(None);
        let transfer = self.transfer(&mut owner);
        assert!(transfer.owner.0.is_some(), "checker already borrowed");
        let _outer = tsrs_core::arena::escape_scratch_one_level();
        f(transfer.owner)
    }
}

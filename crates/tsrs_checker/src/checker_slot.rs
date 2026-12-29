//! Exclusive transfer of a pooled checker to an emit resolver.

use crate::Checker;
use std::cell::Cell;
use std::ops::{Deref, DerefMut};

/// The pool owns the box except while its resolver is running. During
/// that interval the pool cannot observe the empty slot through the
/// exclusive borrow held by `Transfer`.
pub struct PooledChecker<'db, 'cx>(Option<Box<Checker<'db, 'cx>>>);

impl<'db: 'cx, 'cx> PooledChecker<'db, 'cx> {
    pub fn new(checker: Box<Checker<'db, 'cx>>) -> Self {
        Self(Some(checker))
    }
}

impl<'db: 'cx, 'cx> Deref for PooledChecker<'db, 'cx> {
    type Target = Checker<'db, 'cx>;

    fn deref(&self) -> &Checker<'db, 'cx> {
        self.0.as_deref().expect("checker is on loan")
    }
}

impl<'db: 'cx, 'cx> DerefMut for PooledChecker<'db, 'cx> {
    fn deref_mut(&mut self) -> &mut Checker<'db, 'cx> {
        self.0.as_deref_mut().expect("checker is on loan")
    }
}

thread_local! {
    // Only the innermost resolver may check out the active checker.
    // This is an identity comparison. No checker or borrow is stored here.
    static ACTIVE_RESOLVER: Cell<usize> = const {Cell::new(0)};
}

/// The resolver holds the checker between callbacks. Taking the box
/// prevents recursive access unless the callback explicitly lends it again.
#[derive(Default)]
pub struct CheckerSlot<'db, 'cx> {
    held: Cell<Option<Box<Checker<'db, 'cx>>>>,
}

// The enclosing transform must recover its links on both return and unwind.
struct Transform<'db, 'cx, 'a> {
    checker: &'a mut PooledChecker<'db, 'cx>,
    previous: crate::TransformLinks<'db>,
}

impl Drop for Transform<'_, '_, '_> {
    fn drop(&mut self) {
        self.checker.emit_resolver_links.transform = std::mem::take(&mut self.previous);
    }
}

struct Transfer<'db, 'cx, 'a> {
    slot: &'a CheckerSlot<'db, 'cx>,
    owner: &'a mut PooledChecker<'db, 'cx>,
    previous: usize,
}

impl Drop for Transfer<'_, '_, '_> {
    fn drop(&mut self) {
        self.slot.exchange(self.owner);
        ACTIVE_RESOLVER.set(self.previous);
    }
}

impl<'db: 'cx, 'cx> CheckerSlot<'db, 'cx> {
    fn id(&self) -> usize {
        std::ptr::from_ref(self).addr()
    }

    fn exchange(&self, owner: &mut PooledChecker<'db, 'cx>) {
        owner.0 = self.held.replace(owner.0.take());
    }

    fn transfer<'a>(&'a self, owner: &'a mut PooledChecker<'db, 'cx>) -> Transfer<'db, 'cx, 'a> {
        let previous = ACTIVE_RESOLVER.replace(self.id());
        self.exchange(owner);
        Transfer { slot: self, owner, previous }
    }

    /// Make the checker available during the transform. Nesting temporarily
    /// displaces the outer box, which the guard restores even on unwind.
    pub fn lend<R>(&self, checker: &mut PooledChecker<'db, 'cx>, f: impl FnOnce() -> R) -> R {
        let _transfer = self.transfer(checker);
        f()
    }

    /// Lend the checker to all resolvers and visitors of one file. A nested
    /// file starts with empty transform caches and leaves its caller's intact.
    pub fn lend_for_emit<R>(
        &self,
        checker: &mut PooledChecker<'db, 'cx>,
        f: impl FnOnce() -> R,
    ) -> R {
        let previous = std::mem::take(&mut checker.emit_resolver_links.transform);
        let transform = Transform { checker, previous };
        self.lend(transform.checker, f)
    }

    /// Check out the active resolver's box for one callback.
    pub fn with<R>(&self, f: impl FnOnce(&mut PooledChecker<'db, 'cx>) -> R) -> R {
        assert_eq!(ACTIVE_RESOLVER.get(), self.id(), "inactive emit resolver");
        let mut owner = PooledChecker(None);
        let transfer = self.transfer(&mut owner);
        assert!(transfer.owner.0.is_some(), "checker already borrowed");
        f(transfer.owner)
    }
}

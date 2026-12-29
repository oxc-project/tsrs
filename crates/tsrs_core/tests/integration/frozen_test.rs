use tsrs_core::frozen::*;

#[test]
fn shared_word_keeps_atomic_alignment_after_a_four_byte_record() {
    use std::sync::atomic::AtomicU64;
    use tsrs_core::arena::RecordArena;

    let arena = RecordArena::<()>::new(4096);
    let _prefix = arena.alloc_copy(7_u32);
    let initial = 0x1234_5678_abcd_ef01_u64;
    let word = arena.alloc_dropless(SharedCell::new(initial));
    assert!(word.addr().is_multiple_of(align_of::<AtomicU64>()));
    let word = word.into_ref();
    std::thread::scope(|scope| {
        let old = scope.spawn(|| word.replace(!initial)).join().unwrap();
        assert_eq!(old, initial);
    });
    assert_eq!(word.get(), !initial);
    word.set(initial);
    assert_eq!(word.take(), initial);
    assert_eq!(word.get(), 0);
}

#[test]
fn borrow_and_mutate() {
    let c = FrozenCell::new(vec![1]);
    c.borrow_mut().push(2);
    assert_eq!(&*c.borrow(), &[1, 2]);
    let a = c.borrow();
    let b = c.borrow();
    assert_eq!(a.len() + b.len(), 4);
}

#[test]
#[should_panic(expected = "FrozenCell already borrowed")]
fn aliasing_is_detected() {
    let c = FrozenCell::new(vec![1]);
    let _r = c.borrow();
    c.borrow_mut().push(2);
}

#[test]
fn exclusive_borrow_blocks_other_threads_until_drop() {
    let c = FrozenCell::new(vec![1]);
    std::thread::scope(|scope| {
        let mut write = c.borrow_mut();
        let attempt = scope.spawn(|| c.borrow().len());
        assert!(attempt.join().is_err());
        write.push(2);
        drop(write);
        assert_eq!(scope.spawn(|| c.borrow().len()).join().unwrap(), 2);
    });
}

#[cfg(feature = "shared-graph")]
#[test]
fn seed_requires_exclusive_scratch_ownership() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use tsrs_core::arena::Region;
    use tsrs_core::sharedgraph::{any_frozen, freeze};

    if !crate::isolated::in_child("frozen_test::seed_requires_exclusive_scratch_ownership") {
        return;
    }
    let reject = |region: Region| {
        assert!(catch_unwind(AssertUnwindSafe(|| freeze(region))).is_err());
        assert!(!any_frozen());
    };
    reject(Region::new(4096));
    let region = Region::new_scratch(4096);
    reject(region.clone());
    let entered = region.enter();
    reject(region);
    drop(entered);
    let region = Region::new_scratch(4096);
    let weak = region.weak();
    reject(region);
    assert!(weak.upgrade().is_none());
    freeze(Region::new_scratch(4096));
    assert!(any_frozen());
}

#[cfg(feature = "shared-graph")]
#[test]
fn seed_excludes_adjacent_allocations() {
    use tsrs_core::arena::Region;
    use tsrs_core::sharedgraph::{
        OvExact, Overlay, enter_overlay, frozen, publish_seed, set_seed_thread,
    };

    if !crate::isolated::in_child("frozen_test::seed_excludes_adjacent_allocations") {
        return;
    }
    let seed = Region::new_scratch(4096);
    set_seed_thread(true);
    let first = seed.allocator().alloc(OvExact::new(1u32));
    set_seed_thread(false);
    publish_seed();
    seed.trim();
    // The next region can begin in the same 4 KiB page as the trimmed chunk.
    let other = Region::new_scratch(4096);
    let adjacent = other.allocator().alloc(OvExact::new(2u32));
    set_seed_thread(true);
    let last = seed.allocator().alloc(OvExact::new(3u32));
    publish_seed();
    assert!(frozen(first.get()));
    assert!(!frozen(adjacent.get()));
    assert!(frozen(last.get()));
    adjacent.set(4);
    let overlay = Overlay::default();
    let guard = enter_overlay(&overlay);
    first.set(5);
    last.set(6);
    assert_eq!((first.get().get(), adjacent.get().get(), last.get().get()), (5, 4, 6));
    drop(guard);
    assert_eq!((first.get().get(), adjacent.get().get(), last.get().get()), (1, 4, 3));
}

#[cfg(feature = "shared-graph")]
#[test]
fn one_seed_wins_and_the_other_runs_destructors() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::{Barrier, mpsc};

    use tsrs_core::arena::Region;
    use tsrs_core::sharedgraph::{OvExact, freeze};

    struct ReportOnDrop(u32, mpsc::Sender<u32>);
    impl Drop for ReportOnDrop {
        fn drop(&mut self) {
            self.1.send(std::mem::take(&mut self.0)).unwrap();
        }
    }

    if !crate::isolated::in_child("frozen_test::one_seed_wins_and_the_other_runs_destructors") {
        return;
    }
    let barrier = Barrier::new(2);
    let (sent, received) = mpsc::channel();
    let compete = |id| {
        let seed = Region::new_scratch(1 << 20);
        let field = {
            let _scope = seed.enter();
            // A rejected candidate must release its values normally. The
            // winner must keep them alive after its publishing thread exits.
            let _ = seed.allocator().alloc(ReportOnDrop(id, sent.clone()));
            let cell = seed.allocator().alloc(OvExact::new(id));
            (cell.addr(), cell.get().get())
        };
        barrier.wait();
        catch_unwind(AssertUnwindSafe(|| freeze(seed))).ok().map(|()| field)
    };
    let winners = std::thread::scope(|scope| {
        let first = scope.spawn(|| compete(1));
        let second = scope.spawn(|| compete(2));
        [first.join().unwrap(), second.join().unwrap()]
    });
    let mut winners = winners.into_iter().flatten();
    let winner = winners.next().unwrap();
    let (address, winner) = winner;
    assert!(winners.next().is_none());
    assert!(tsrs_core::sharedgraph::is_frozen_addr(address));
    assert_ne!(received.try_recv().unwrap(), winner);
    assert!(received.try_recv().is_err());
}

#[cfg(feature = "shared-graph")]
#[test]
fn typed_overlays_follow_checker_scopes() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use tsrs_core::sharedgraph::{
        OvCell, OvExact, Overlay, current_id_word, enter_overlay, leave_overlay, publish_seed,
        set_id_word_frozen, set_seed_thread,
    };

    // The payload includes padding and a reference, and is larger than two words.
    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Value(u8, &'static str, u64);
    tsrs_core::shared_fallback!(Value);

    if !crate::isolated::in_child("frozen_test::typed_overlays_follow_checker_scopes") {
        return;
    }
    let seed = Value(1, "seed", 10);
    let changed = Value(2, "owned by the first checker", 11);
    // The region owns the cells across all the overlay scopes.
    set_seed_thread(true);
    let region = tsrs_core::arena::Region::new_scratch(1 << 20);
    let direct = {
        let _scope = region.enter();
        region.allocator().alloc((SharedCell::new(3u32), FrozenCell::new(vec![4u32])))
    };
    let cells = {
        let _scope = region.enter();
        region.allocator().alloc((
            OvExact::new(seed),
            OvCell::<u32>::default(),
            OwnedCell::new(7u32),
        ))
    };
    let cells = cells.get();
    let addr = std::ptr::from_ref(cells).addr();
    publish_seed();
    // Acquiring a read guard must stay legal after publication. No direct
    // write (including a swap) may change the value seen by another fork.
    let direct = direct.get();
    assert!(catch_unwind(AssertUnwindSafe(|| direct.0.set(9))).is_err());
    assert!(catch_unwind(AssertUnwindSafe(|| direct.0.replace(9))).is_err());
    assert!(catch_unwind(AssertUnwindSafe(|| direct.1.borrow_mut().clear())).is_err());
    assert_eq!(direct.0.get(), 3);
    assert_eq!(*direct.1.borrow(), [4]);
    let a = Overlay::default();
    let b = Overlay::default();
    let first = enter_overlay(&a);
    cells.0.set(changed);
    cells.1.set(23);
    cells.2.set(55);
    assert_eq!(cells.2.get(), 55);
    set_id_word_frozen(addr, 256, 0);
    assert_eq!(a.id_word(256), Some(0));
    assert_eq!(current_id_word(255), None);
    {
        let _second = enter_overlay(&b);
        assert_eq!(cells.0.get(), seed);
        assert_eq!(cells.1.get(), 0);
        assert_eq!(cells.2.get(), 7);
        assert_eq!(current_id_word(256), None);
        set_id_word_frozen(addr, 256, 12);
    }
    assert_eq!(cells.0.get(), changed);
    assert!(std::ptr::eq(cells.0.get().1, changed.1));
    assert_eq!(cells.1.get(), 23);
    assert_eq!(cells.2.get(), 55);
    assert_eq!(current_id_word(256), Some(0));

    let second = enter_overlay(&b);
    drop(first);
    assert_eq!(current_id_word(256), Some(12));
    drop(second);
    assert_eq!(current_id_word(256), None);
    assert_eq!(cells.0.get(), seed);

    let closed = enter_overlay(&a);
    leave_overlay();
    let live = enter_overlay(&b);
    drop(closed);
    assert_eq!(current_id_word(256), Some(12));
    drop(b);
    assert_eq!(current_id_word(256), None);
    let replacement = enter_overlay(&a);
    drop(live);
    assert_eq!(current_id_word(256), Some(0));
    // A forgotten guard leaves only a weak reference in TLS.
    let _forgotten = std::mem::ManuallyDrop::new(replacement);
    drop(a);
    assert_eq!(current_id_word(256), None);
    assert_eq!(cells.0.get(), seed);
}

use tsrs_core::ptr::{allocated_here, keep_for_reuse, take_for_reuse};
use tsrs_core::{P, arena_checkpoint, arena_pin, arena_rewind};

fn poison_mode() -> bool {
    std::env::var_os("TSRS_ARENA_POISON").is_some_and(|v| v == "1")
}

fn reuse_disabled() -> bool {
    poison_mode() || tsrs_core::ptr::shared_check::enabled()
}

#[test]
#[cfg_attr(miri, ignore = "Miri cannot launch a child process")]
fn binding_audit_keeps_idle_objects_out_of_reuse() {
    if !cfg!(any(debug_assertions, feature = "checked-cells"))
        || !crate::isolated::in_child_with_env(
            "arena_test::binding_audit_keeps_idle_objects_out_of_reuse",
            &[("TSRS_CHECK_SHARED", "1")],
        )
    {
        return;
    }
    let value = P::new(tsrs_core::FrozenCell::new(vec![1u32]));
    keep_for_reuse(0, value);
    let cache = tsrs_core::arena::ReuseCache::new();
    cache.keep_local(1, value, value);
    tsrs_core::ptr::shared_check::freeze_shared_objects();
    assert!(take_for_reuse::<P<tsrs_core::FrozenCell<Vec<u32>>>>(0).is_none());
    assert!(cache.take(1).is_none());
    assert_eq!(&*value.borrow(), &[1]);
}

#[test]
fn cached_reuse_tracks_arena_switches_and_checkpoints() {
    use tsrs_core::arena::{Region, ReuseCache, escape_scratch};
    use tsrs_core::arena_rewindable;

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    struct Idle(P<u64>);
    let cache = ReuseCache::new();
    let permanent = Idle(P::new(11));
    let mark = arena_checkpoint();
    cache.keep_local(1, permanent.0, permanent);
    assert_eq!(arena_rewindable(&mark), reuse_disabled());
    drop(mark);
    let region = Region::new_scratch(4096);
    {
        let _scope = region.enter_scratch();
        cache.keep_local(1, permanent.0, permanent);
        assert!(cache.take(1).is_none());
        let local = Idle(P::new(12));
        cache.keep_local(1, local.0, local);
        {
            let _escape = escape_scratch().unwrap();
            assert!(cache.take(2).is_none());
            let mark = arena_checkpoint();
            assert_eq!(cache.take(1), (!reuse_disabled()).then_some(permanent));
            assert_eq!(arena_rewindable(&mark), reuse_disabled());
        }
        assert_eq!(take_for_reuse::<Idle>(1), (!reuse_disabled()).then_some(local));
        keep_for_reuse(1, local);
        assert_eq!(cache.take(1), (!reuse_disabled()).then_some(local));
    }
    drop(region);
    assert!(cache.take(1).is_none());
}

#[test]
#[cfg_attr(miri, ignore = "Miri cannot launch a child process")]
fn cached_reuse_follows_spare_arena_handoff() {
    if !crate::isolated::in_child("arena_test::cached_reuse_follows_spare_arena_handoff") {
        return;
    }
    let cache = tsrs_core::arena::ReuseCache::new();
    let token = P::new(17u64);
    cache.keep_local(1, token, token);
    tsrs_core::ptr::release_own_arena();
    let (ready, started) = std::sync::mpsc::channel();
    let (resume, wait) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        assert!(allocated_here(token));
        ready.send(()).unwrap();
        wait.recv().unwrap();
        assert_eq!(take_for_reuse::<P<u64>>(1), (!reuse_disabled()).then_some(token));
    });
    started.recv().unwrap();
    assert!(!allocated_here(token));
    assert!(cache.take(1).is_none());
    resume.send(()).unwrap();
    worker.join().unwrap();
}

fn assert_rewind_address(next: usize, discarded: usize) {
    if poison_mode() {
        assert_ne!(next, discarded);
    } else {
        assert_eq!(next, discarded);
    }
}

#[test]
fn typed_reuse_follows_the_active_allocator_type_and_class() {
    use tsrs_core::arena::{Region, escape_scratch};

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    struct Idle(P<u64>);

    let thread = Idle(P::new(1));
    keep_for_reuse(1, thread);
    let outer = Region::new(4096);
    let scope = outer.enter();
    assert!(!allocated_here(thread.0));
    assert!(take_for_reuse::<Idle>(1).is_none());
    let first = Idle(P::new(2));
    let _growth = tsrs_core::alloc_slice(&[0u8; 8192]);
    assert!(allocated_here(first.0));
    keep_for_reuse(1, first);
    assert!(take_for_reuse::<P<u64>>(1).is_none());
    assert!(take_for_reuse::<Idle>(2).is_none());

    let file = Region::new_scratch(4096);
    let scratch = file.enter_scratch();
    drop(scope);
    assert!(!allocated_here(first.0));
    assert!(take_for_reuse::<Idle>(1).is_none());
    let second = Idle(P::new(3));
    keep_for_reuse(1, second);
    {
        let _escape = escape_scratch().unwrap();
        assert!(allocated_here(first.0));
        assert!(!allocated_here(second.0));
        assert_eq!(take_for_reuse::<Idle>(1), (!reuse_disabled()).then_some(first));
        assert!(take_for_reuse::<Idle>(1).is_none());
    }
    assert!(allocated_here(second.0));
    assert_eq!(take_for_reuse::<Idle>(1), (!reuse_disabled()).then_some(second));
    drop(scratch);
    assert!(allocated_here(thread.0));
    assert_eq!(take_for_reuse::<Idle>(1), (!reuse_disabled()).then_some(thread));
}

#[test]
fn typed_reuse_preserves_stack_order_across_overflow_and_refill() {
    let region = tsrs_core::arena::Region::new(4096);
    let _scope = region.enter();
    for class in [0, 1, 2, 3, 4, u8::MAX] {
        for item in 0..3u8 {
            keep_for_reuse(class, (class, item));
        }
        keep_for_reuse(class, [class, 7u8]);
    }
    for class in [3, 4, 1, 0, u8::MAX, 2] {
        let expected = |item| (!reuse_disabled()).then_some((class, item));
        assert_eq!(take_for_reuse::<(u8, u8)>(class), expected(2));
        keep_for_reuse(class, (class, 9u8));
        for item in [9, 1, 0] {
            assert_eq!(take_for_reuse::<(u8, u8)>(class), expected(item));
        }
        assert!(take_for_reuse::<(u8, u8)>(class).is_none());
        assert_eq!(take_for_reuse::<[u8; 2]>(class), (!reuse_disabled()).then_some([class, 7]));
    }
}

#[test]
fn typed_reuse_preserves_region_destructors_across_thread_handoff() {
    use std::sync::Arc;
    use tsrs_core::arena::Region;

    let owner = Arc::new(());
    let region = Region::new(4096);
    {
        let _scope = region.enter();
        let value = P::new(Arc::clone(&owner));
        let slice = tsrs_core::alloc_vec(vec![Arc::clone(&owner), Arc::clone(&owner)]);
        keep_for_reuse(1, value);
        keep_for_reuse(1, slice);
        assert_eq!(Arc::strong_count(&owner), 4);
    }
    std::thread::spawn(move || {
        let _scope = region.enter();
        let value = take_for_reuse::<P<Arc<()>>>(1);
        let slice = take_for_reuse::<&'static [Arc<()>]>(1);
        if reuse_disabled() {
            assert!(value.is_none() && slice.is_none());
        } else {
            let value = value.unwrap();
            let slice = slice.unwrap();
            assert!(allocated_here(value));
            assert!(Arc::ptr_eq(value.get(), &slice[0]));
            assert_eq!(Arc::strong_count(value.get()), 4);
            keep_for_reuse(1, value);
        }
    })
    .join()
    .unwrap();
    assert_eq!(Arc::strong_count(&owner), 1);
}

#[test]
fn only_successful_reuse_transfers_block_rollback() {
    use tsrs_core::arena::Region;
    use tsrs_core::arena_rewindable;

    let region = Region::new(4096);
    let _scope = region.enter();
    let before_keep = arena_checkpoint();
    let value = P::new(13u64);
    assert!(take_for_reuse::<P<u64>>(1).is_none());
    assert!(arena_rewindable(&before_keep));
    keep_for_reuse(1, value);
    if reuse_disabled() {
        assert!(arena_rewindable(&before_keep));
        assert!(take_for_reuse::<P<u64>>(1).is_none());
        return;
    }
    assert!(!arena_rewindable(&before_keep));
    // SAFETY: Saving the token invalidated the mark protecting its allocation.
    unsafe { arena_rewind(before_keep) };
    let before_take = arena_checkpoint();
    assert!(take_for_reuse::<P<u64>>(2).is_none());
    assert!(arena_rewindable(&before_take));
    let taken = take_for_reuse::<P<u64>>(1).unwrap();
    assert_eq!(*taken, 13);
    assert!(!arena_rewindable(&before_take));
    // SAFETY: Taking the token invalidated the mark, and value predates it.
    unsafe { arena_rewind(before_take) };
    let fresh = arena_checkpoint();
    assert!(take_for_reuse::<P<u64>>(1).is_none());
    assert!(arena_rewindable(&fresh));
}

#[test]
#[cfg_attr(miri, ignore = "Miri cannot launch a child process")]
fn poison_mode_disables_typed_reuse_and_quarantines_rewinds() {
    use tsrs_core::arena::Region;
    if !crate::isolated::in_child_with_env(
        "arena_test::poison_mode_disables_typed_reuse_and_quarantines_rewinds",
        &[("TSRS_ARENA_POISON", "1")],
    ) {
        return;
    }
    let region = Region::new(4096);
    let _scope = region.enter();
    let value = P::new(9u64);
    keep_for_reuse(1, value);
    assert!(take_for_reuse::<P<u64>>(1).is_none());
    assert_eq!(*value, 9);
    let cp = arena_checkpoint();
    let discarded = P::new(3u64).addr();
    assert!(tsrs_core::arena_rewindable(&cp));
    // SAFETY: Only an integer address survives the rollback.
    unsafe { arena_rewind(cp) };
    assert_ne!(P::new(4u64).addr(), discarded);
}

#[test]
#[ignore = "negative control for Miri, which must reject a write through a protected borrow"]
fn miri_rejects_rewinding_borrowed_storage() {
    fn rewind_with_live_borrow(cp: tsrs_core::arena::Checkpoint, borrowed: &[u64]) {
        // SAFETY: Deliberately violated for Miri. The slice remains protected throughout this call.
        unsafe { arena_rewind(cp) }; // source.mjs: deliberate
        let replacement = tsrs_core::alloc_slice(&[3u64, 4]);
        std::hint::black_box((borrowed[0], replacement[0]));
    }
    let region = tsrs_core::arena::Region::new(4096);
    let _scope = region.enter();
    let cp = arena_checkpoint();
    let slice = tsrs_core::alloc_slice(&[1u64, 2]);
    assert!(tsrs_core::arena_rewindable(&cp));
    rewind_with_live_borrow(cp, slice);
}

#[test]
fn rewind_discards_speculative_allocations_unless_pinned() {
    let before = P::new(1u64);
    let cp = arena_checkpoint();
    let spec = P::new(2u64).addr();
    // SAFETY: The discarded value left only an integer address.
    unsafe { arena_rewind(cp) };
    let after = P::new(3u64);
    assert_rewind_address(after.addr(), spec);
    assert_eq!((*before, *after), (1, 3));

    let cp = arena_checkpoint();
    let kept = P::new(4u64);
    arena_pin();
    // SAFETY: The pin prevents reclamation of kept.
    unsafe { arena_rewind(cp) };
    let next = P::new(5u64);
    assert_ne!(next.addr(), kept.addr());
    assert_eq!(*kept, 4);
}

#[test]
fn marks_are_exclusive_to_their_scope_and_rewind_in_reverse_order() {
    use tsrs_core::arena::Region;
    use tsrs_core::arena_rewindable;

    let region = Region::new(4096);
    let stale = {
        let _scope = region.enter();
        arena_checkpoint()
    };
    let _scope = region.enter();
    assert!(!arena_rewindable(&stale));
    let kept = P::new(5u64);
    // SAFETY: The original scope is closed. Its mark cannot reclaim kept.
    unsafe { arena_rewind(stale) };
    let outer = arena_checkpoint();
    let inner = arena_checkpoint();
    assert!(!arena_rewindable(&outer));
    assert!(arena_rewindable(&inner));
    // SAFETY: The inner mark is open and no allocations followed outer.
    unsafe { arena_rewind(outer) };
    assert!(arena_rewindable(&inner));
    drop(inner);

    let outer = arena_checkpoint();
    let inner = arena_checkpoint();
    let discarded = P::new(6u64).addr();
    // SAFETY: Only the integer address of the speculative value survives.
    unsafe { arena_rewind(inner) };
    assert!(arena_rewindable(&outer));
    // SAFETY: The inner rewind has already discarded the only temporary value.
    unsafe { arena_rewind(outer) };
    assert_rewind_address(P::new(7u64).addr(), discarded);
    assert_eq!(*kept, 5);
}

#[test]
fn abandoned_marks_leave_enclosing_rollbacks_intact() {
    use tsrs_core::arena_rewindable;
    let outer = arena_checkpoint();
    let a = arena_checkpoint();
    let b = arena_checkpoint();
    let inner = arena_checkpoint();
    drop(b);
    // SAFETY: No allocation followed this abandoned mark.
    unsafe { arena_rewind(a) };
    assert!(!arena_rewindable(&outer));
    let addr = P::new(8u64).addr();
    assert!(arena_rewindable(&inner));
    // SAFETY: Only an integer address survives the rollback.
    unsafe { arena_rewind(inner) };
    assert!(arena_rewindable(&outer));
    // SAFETY: No temporary handles or references survive the inner rewind.
    unsafe { arena_rewind(outer) };
    assert_rewind_address(P::new(9u64).addr(), addr);
}

#[test]
fn pin_covers_enclosing_marks_across_scopes_and_new_marks_can_rewind() {
    use tsrs_core::arena::{Region, escape_scratch};
    use tsrs_core::arena_rewindable;
    let outer = arena_checkpoint();
    let global = P::new(5u64);
    tsrs_core::ptr::release_own_arena();
    assert!(arena_rewindable(&outer));
    {
        let region = Region::new(4096);
        let _scope = region.enter_scratch();
        assert!(!arena_rewindable(&outer));
        let inner = arena_checkpoint();
        let local = P::new(6u64);
        {
            let _escape = escape_scratch().unwrap();
            arena_pin();
        }
        assert!(!arena_rewindable(&inner));
        // SAFETY: Pinning across the escape prevents reclamation of local.
        unsafe { arena_rewind(inner) };
        let fresh = arena_checkpoint();
        let spec = P::new(7u64).addr();
        assert!(arena_rewindable(&fresh));
        // SAFETY: Only an integer address survives this fresh mark.
        unsafe { arena_rewind(fresh) };
        assert_rewind_address(P::new(8u64).addr(), spec);
        assert_eq!(*local, 6);
    }
    assert!(!arena_rewindable(&outer));
    // SAFETY: The escape pinned the enclosing mark protecting global.
    unsafe { arena_rewind(outer) };
    assert_eq!(*global, 5);
}

#[test]
fn publishing_a_speculative_object_pins_its_mark() {
    use tsrs_core::arena::{Region, enter_thread_arena, note_escape};
    let region = Region::new(4096);
    let _scope = region.enter();
    let mark = arena_checkpoint();
    let published = P::new(11u64);
    {
        let _global = enter_thread_arena();
        note_escape(published.addr());
    }
    assert!(region.escaped());
    assert!(!tsrs_core::arena_rewindable(&mark));
    // SAFETY: Publishing the value pinned its mark.
    unsafe { arena_rewind(mark) };
    assert_ne!(P::new(12u64).addr(), published.addr());
    assert_eq!(*published, 11);
}

#[test]
fn marks_stop_at_chunk_boundaries_and_preserve_destructor_lists() {
    use std::sync::Arc;
    use tsrs_core::arena::Region;
    use tsrs_core::arena_rewindable;
    let region = Region::new(4096);
    let counter = Arc::new(());
    {
        let _scope = region.enter();
        let before_growth = arena_checkpoint();
        let large = tsrs_core::alloc_slice(&[42u8; 8192]);
        assert!(!arena_rewindable(&before_growth));
        // SAFETY: Chunk growth invalidated the mark, so large cannot be reclaimed.
        unsafe { arena_rewind(before_growth) };
        let before_drops = arena_checkpoint();
        let values = tsrs_core::alloc_vec(vec![Arc::clone(&counter), Arc::clone(&counter)]);
        assert!(!arena_rewindable(&before_drops));
        // SAFETY: Registering the slice destructor invalidated the mark protecting values.
        unsafe { arena_rewind(before_drops) };
        assert!(Arc::ptr_eq(&values[0], &counter));
        assert_eq!(large[0], 42);
        assert_eq!(Arc::strong_count(&counter), 3);
    }
    drop(region);
    assert_eq!(Arc::strong_count(&counter), 1);
}

#[test]
fn region_scopes_route_allocations_and_free_drops_values() {
    use std::sync::Arc;
    use tsrs_core::arena::{Region, enter_owner, enter_thread_arena};
    let outside = P::new(1u64);
    let counter = Arc::new(());
    let region = Region::new(4096);
    let (inside, nested_outside, inner) = {
        let _scope = region.enter();
        let inside = P::new(Arc::clone(&counter));
        let v = tsrs_core::alloc_vec(vec![Arc::clone(&counter), Arc::clone(&counter)]);
        assert_eq!(v.len(), 2);
        let nested_outside = {
            let _global = enter_thread_arena();
            P::new(2u64)
        };
        let inner = Region::new(4096);
        {
            let _s = inner.enter();
            let x = P::new(3u64);
            assert!(Region::containing(x.addr()).unwrap().ptr_eq(&inner));
            // Owner routing back into the outer region from inside another one.
            let _o = enter_owner(inside.addr());
            let y = P::new(4u64);
            assert!(Region::containing(y.addr()).unwrap().ptr_eq(&region));
        }
        (inside.addr(), nested_outside, P::new(5u64))
    };
    assert!(Region::containing(outside.addr()).is_none());
    assert!(Region::containing(nested_outside.addr()).is_none());
    assert!(Region::containing(inner.addr()).unwrap().ptr_eq(&region));
    assert!(Region::containing(inside).unwrap().ptr_eq(&region));
    assert_eq!(Arc::strong_count(&counter), 4);
    drop(region);
    assert!(Region::containing(inside).is_none());
    assert_eq!(Arc::strong_count(&counter), 1);
    // Back on the thread arena.
    assert!(Region::containing(P::new(6u64).addr()).is_none());
    assert_eq!((*outside, *nested_outside), (1, 2));
}

#[test]
fn nested_scratch_regions_escape_past_all_of_them() {
    use tsrs_core::arena::{Region, escape_scratch, escape_scratch_one_level};
    // A checker in a scratch region of its own emits a file in a nested scratch region: the checker's data
    // escapes the file's region into the checker's, diagnostics escape both.
    let outer = Region::new(4096);
    let checker = Region::new(4096);
    let file = Region::new(4096);
    let _o = outer.enter();
    let _c = checker.enter_scratch();
    {
        let _f = file.enter_scratch();
        assert!(Region::containing(P::new(1u64).addr()).unwrap().ptr_eq(&file));
        {
            let _e = escape_scratch_one_level().unwrap();
            assert!(Region::containing(P::new(2u64).addr()).unwrap().ptr_eq(&checker));
            let _d = escape_scratch().unwrap();
            assert!(Region::containing(P::new(3u64).addr()).unwrap().ptr_eq(&outer));
        }
        let _d = escape_scratch().unwrap();
        assert!(Region::containing(P::new(4u64).addr()).unwrap().ptr_eq(&outer));
    }
    // Back in the checker's region alone: both escapes lead to the same target.
    let _e = escape_scratch().unwrap();
    assert!(escape_scratch_one_level().is_none());
    assert!(Region::containing(P::new(5u64).addr()).unwrap().ptr_eq(&outer));
}

#[test]
fn allocation_regions_keep_one_level_escapes_and_their_diagnostics_alive() {
    use tsrs_core::arena::{
        Region, allocation_regions, current_region, escape_for_diagnostic, escape_scratch_one_level,
    };
    let root = Region::new(4096);
    let checker = Region::new_scratch(4096);
    let file = Region::new_scratch(4096);
    let diagnostics = Region::new_scratch(4096);
    let owners = [root.weak(), checker.weak(), file.weak(), diagnostics.weak()];
    let base = root.enter();
    let outer = checker.enter_scratch();
    let route = diagnostics.route_diagnostics();
    let inner = file.enter_scratch();
    let retained = allocation_regions();
    {
        let _escape = escape_scratch_one_level().unwrap();
        assert!(current_region().unwrap().ptr_eq(&checker));
        let _diagnostic = escape_for_diagnostic().unwrap();
        assert!(current_region().unwrap().ptr_eq(&diagnostics));
    }
    drop(outer);
    drop(base);
    drop(inner);
    drop(route);
    drop((root, checker, file, diagnostics));

    assert!(owners.iter().all(|owner| owner.upgrade().is_some()));
    assert_eq!(retained.len(), owners.len());
    drop(retained);
    assert!(owners.iter().all(|owner| owner.upgrade().is_none()));
}

#[test]
fn allocation_regions_retain_only_reachable_diagnostic_routes() {
    use tsrs_core::arena::{Region, allocation_regions, escape_for_diagnostic, escape_scratch};
    let diagnostics = Region::new_scratch(4096);
    let saved = diagnostics.weak();
    let route = diagnostics.route_diagnostics();
    let unrelated = Region::new(4096);
    let scope = unrelated.enter();
    let regions = allocation_regions();
    assert_eq!(regions.len(), 1);
    assert!(regions[0].ptr_eq(&unrelated));
    drop(scope);

    let scratch = Region::new_scratch(4096).enter_scratch();
    let retained = allocation_regions();
    assert_eq!(retained.len(), 2);
    {
        let _thread = escape_scratch().unwrap();
        let _diagnostic = escape_for_diagnostic().unwrap();
        assert_eq!(allocation_regions().len(), 2);
    }
    drop(scratch);
    drop(route);
    drop(diagnostics);
    assert!(saved.upgrade().is_some());
    drop(retained);
    assert!(saved.upgrade().is_none());
}

#[test]
fn scratch_escape_keeps_its_destination_after_out_of_order_drop() {
    use tsrs_core::arena::{Region, current_region, escape_scratch};
    let outer = Region::new(4096);
    let saved = outer.weak();
    let scope = outer.enter();
    let file = Region::new(4096);
    let scratch = file.enter_scratch();
    drop(scope);
    drop(outer);
    let escape = escape_scratch().unwrap();
    drop(scratch);
    drop(file);
    let value = P::new(42u64);
    assert!(Region::containing(value.addr()).unwrap().ptr_eq(&saved.upgrade().unwrap()));
    drop(escape);
    assert!(saved.upgrade().is_none());
    assert!(current_region().is_none());
}

#[test]
fn diagnostics_keep_their_owner_across_nested_routes_and_unwinding() {
    use tsrs_core::arena::{Region, current_region, escape_for_diagnostic};
    let source = Region::new(4096);
    let _scope = source.enter();
    let first = Region::new(4096);
    let second = Region::new(4096);
    let saved = second.weak();
    let route = first.route_diagnostics();
    let nested = second.route_diagnostics();
    drop(route);
    drop(second);
    let destination = escape_for_diagnostic().unwrap();
    drop(nested);
    assert!(current_region().unwrap().ptr_eq(&saved.upgrade().unwrap()));
    let result = std::panic::catch_unwind(|| {
        let _transient = Region::new(4096).enter_scratch();
        panic!("unwind the innermost scope");
    });
    assert!(result.is_err());
    assert!(current_region().unwrap().ptr_eq(&saved.upgrade().unwrap()));
    drop(destination);
    assert!(saved.upgrade().is_none());
    assert!(current_region().unwrap().ptr_eq(&source));
    assert!(escape_for_diagnostic().is_none());
}

#[test]
fn nested_scratch_scopes_remove_only_the_matching_frame() {
    use tsrs_core::arena::{
        Region, current_region, escape_scratch, escape_scratch_one_level, scratch_active,
    };
    let root = Region::new(4096);
    let outer = Region::new(4096);
    let inner = Region::new(4096);
    let saved_outer = outer.weak();
    let base = root.enter();
    let a = outer.enter_scratch();
    let b = inner.enter_scratch();
    drop(a);
    drop(outer);
    drop(base);
    assert!(scratch_active());
    let one = escape_scratch_one_level().unwrap();
    assert!(current_region().unwrap().ptr_eq(&saved_outer.upgrade().unwrap()));
    assert!(Region::containing(P::new_scratch(1u64).addr()).unwrap().ptr_eq(&inner));
    let all = escape_scratch().unwrap();
    drop(b);
    assert!(!scratch_active());
    assert!(current_region().unwrap().ptr_eq(&root));
    drop(all);
    assert!(
        Region::containing(P::new(2u64).addr()).unwrap().ptr_eq(&saved_outer.upgrade().unwrap())
    );
    drop(one);
    assert!(saved_outer.upgrade().is_none());
    assert!(current_region().is_none());
}

#[test]
fn forgotten_scopes_release_their_owners_at_thread_exit() {
    use std::mem::ManuallyDrop;
    use tsrs_core::arena::{Region, escape_for_diagnostic};
    let owners = std::thread::spawn(|| {
        let outer = Region::new(4096);
        let scratch = Region::new(4096);
        let diagnostics = Region::new(4096);
        let _outer = ManuallyDrop::new(outer.enter());
        let _scratch = ManuallyDrop::new(scratch.enter_scratch());
        let _route = ManuallyDrop::new(diagnostics.route_diagnostics());
        let _escape = ManuallyDrop::new(escape_for_diagnostic().unwrap());
        assert!(Region::containing(P::new(1u64).addr()).unwrap().ptr_eq(&diagnostics));
        [outer.weak(), scratch.weak(), diagnostics.weak()]
    })
    .join()
    .unwrap();
    assert!(owners.iter().all(|owner| owner.upgrade().is_none()));
}

#[test]
fn releasing_a_target_allows_cleanup_to_enter_a_new_scope() {
    use tsrs_core::arena::{Region, current_region};
    let outer = Region::new(4096);
    let _scope = outer.enter();
    let region = Region::new(4096);
    let callback = Region::new(4096);
    let saved = callback.weak();
    region.on_free(Box::new(move || {
        let _nested = callback.enter();
        assert!(Region::containing(P::new(1u64).addr()).unwrap().ptr_eq(&callback));
    }));
    let inner = region.enter_scratch();
    drop(region);
    drop(inner);
    assert!(saved.upgrade().is_none());
    assert!(current_region().unwrap().ptr_eq(&outer));
}

#[test]
fn scratch_regions_route_escapes_to_the_outer_target() {
    use tsrs_core::arena::{Region, enter_thread_arena, escape_scratch, scratch_active};
    let outer = Region::new(4096);
    let scratch = Region::new(4096);
    let _o = outer.enter();
    assert!(!scratch_active() && escape_scratch().is_none());
    {
        let _s = scratch.enter_scratch();
        assert!(scratch_active());
        assert!(Region::containing(P::new(1u64).addr()).unwrap().ptr_eq(&scratch));
        {
            let _e = escape_scratch().unwrap();
            // Already escaped: no second scope.
            assert!(escape_scratch().is_none());
            assert!(Region::containing(P::new(2u64).addr()).unwrap().ptr_eq(&outer));
            // Scratch allocations while escaped.
            assert!(Region::containing(P::new_scratch(3u64).addr()).unwrap().ptr_eq(&scratch));
            assert!(
                Region::containing(tsrs_core::alloc_str_scratch("abc").as_ptr() as usize)
                    .unwrap()
                    .ptr_eq(&scratch)
            );
            // A scope pushed and popped inside the escape restores the escape's target, not the scratch region.
            drop(enter_thread_arena());
            assert!(Region::containing(P::new(4u64).addr()).unwrap().ptr_eq(&outer));
        }
        assert!(Region::containing(P::new(5u64).addr()).unwrap().ptr_eq(&scratch));
    }
    assert!(!scratch_active());
    assert!(Region::containing(P::new(6u64).addr()).unwrap().ptr_eq(&outer));
    // Without a scratch region, `new_scratch` is `new`.
    assert!(Region::containing(P::new_scratch(7u64).addr()).unwrap().ptr_eq(&outer));
}

/// A retired region's range is never handed out again (fileregions.rs in `tsrs_compiler` frees a checked
/// file's tree while caches keyed by the address of a node in it may keep stale entries): no later chunk,
/// of any arena or region on any thread, overlaps it.
#[cfg(compressed_ptrs)]
#[test]
fn retired_regions_are_never_reused() {
    use tsrs_core::arena::Region;
    // More than a quarter of a slab: the region's chunk is a slab of its own, which a plain free would give back
    // to the reservation (or the slab cache) for reuse.
    const SIZE: usize = 1 << 20;
    let retired = Region::new(SIZE);
    let first = {
        let _s = retired.enter();
        P::new([1u64; 8]).addr()
    };
    let range = first..first + retired.allocated_bytes();
    retired.retire_on_free();
    drop(retired);
    let mut later = Vec::new();
    for i in 0..32u64 {
        let r = Region::new(SIZE);
        {
            let _s = r.enter();
            let p = P::new([i; 8]);
            assert!(!range.contains(&p.addr()), "a retired region's range was reused");
        }
        later.push(r);
    }
    let big = tsrs_core::alloc_slice(&vec![0u8; 4 * SIZE]);
    assert!(
        !range.contains(&(big.as_ptr() as usize))
            && !range.contains(&(big.as_ptr() as usize + big.len() - 1))
    );
    drop(later);
}

#[test]
#[should_panic(expected = "arena chunk size overflow")]
fn region_rejects_overflow_before_carving_a_chunk() {
    tsrs_core::arena::Region::new(usize::MAX);
}

#[test]
#[should_panic(expected = "arena slab size overflow")]
fn region_rejects_overflow_before_allocating_a_slab() {
    // The largest 16-byte multiple fits a chunk boundary but cannot round up to a page.
    tsrs_core::arena::Region::new_scratch(usize::MAX - 15);
}

#[test]
fn owner_lookups_exclude_the_trimmed_tail_and_invalid_addresses() {
    use tsrs_core::arena::{Region, current_region, enter_owner, enter_table_owner};
    let region = Region::new(4096);
    let _scope = region.enter();
    let start = P::new(23u64).addr();
    let original = region.allocated_bytes();
    region.trim();
    let len = region.allocated_bytes();
    assert!(len < original);
    let end = start + len;
    let addresses = [0, start, end - 1, end, usize::MAX];
    let owners = Region::containing_all(addresses.into_iter());
    assert_eq!(owners.len(), addresses.len());
    for (addr, owner) in addresses.into_iter().zip(owners) {
        let inside = (start..end).contains(&addr);
        for result in [owner, Region::containing(addr)] {
            if inside {
                assert!(result.unwrap().ptr_eq(&region));
            } else {
                assert!(result.is_none());
            }
        }
    }
    for addr in [0, end, usize::MAX] {
        {
            let _owner = enter_owner(addr);
            assert!(current_region().is_none());
        }
        let _table = enter_table_owner(addr);
        assert!(current_region().is_none());
    }
    assert!(current_region().unwrap().ptr_eq(&region));
}

#[test]
fn small_regions_share_slabs_and_trim() {
    use tsrs_core::arena::Region;
    let a = Region::new(64 << 10);
    let x = {
        let _s = a.enter();
        P::new([7u64; 4])
    };
    a.trim();
    assert!(a.allocated_bytes() < 1024);
    let b = Region::new(64 << 10);
    let y = {
        let _s = b.enter();
        P::new([8u64; 4])
    };
    // Carved right after `a`'s trimmed chunk.
    assert!(y.addr() > x.addr() && y.addr() - x.addr() < 1024);
    assert_eq!((*x, *y), ([7; 4], [8; 4]));
    drop(a);
    assert!(Region::containing(y.addr()).unwrap().ptr_eq(&b));
    assert_eq!(*y, [8; 4]);
}

/// A registered region in the large slabs (`Region::new_in_large_slabs`, which a build uses for the files it shares)
/// is found by address beside standard-slab regions on the same thread, keeps its values across their frees and its
/// own trim, and leaves the registry when dropped.
#[test]
fn large_slab_regions_stay_registered_beside_standard_slab_regions() {
    use tsrs_core::arena::Region;
    let short = Region::new(64 << 10);
    let long = Region::new_in_large_slabs(4 << 10);
    let (x, y) = {
        let _s = short.enter();
        let x = P::new([1u64; 4]);
        let _l = long.enter();
        (x, P::new([2u64; 4]))
    };
    assert!(Region::containing(x.addr()).unwrap().ptr_eq(&short));
    assert!(Region::containing(y.addr()).unwrap().ptr_eq(&long));
    drop(short);
    long.trim();
    assert!(Region::containing(y.addr()).unwrap().ptr_eq(&long));
    assert_eq!(*y, [2; 4]);
    let addr = y.addr();
    drop(long);
    assert!(Region::containing(addr).is_none());
}

/// What one thread's resident memory grows by over `cycles` short-lived regions, each of which leaves one small
/// region made by `long_lived` behind (as a `tsc -b` builder leaves a shared declaration file behind each program).
fn growth(long_lived: fn(usize) -> tsrs_core::arena::Region, cycles: usize) -> usize {
    use tsrs_core::arena::Region;
    std::thread::spawn(move || {
        let resident = || {
            std::thread::sleep(std::time::Duration::from_millis(10));
            tsrs_core::memsplit::process_memory()
        };
        let before = resident();
        let mut kept = Vec::with_capacity(cycles);
        for i in 0..cycles {
            let short = Region::new_scratch(48 << 10);
            {
                let _s = short.enter();
                let data = tsrs_core::alloc_slice(&vec![i as u8; 40 << 10]);
                assert_eq!(data[0], i as u8);
            }
            let long = long_lived(4 << 10);
            {
                let _s = long.enter();
                P::new([i as u64; 8]);
            }
            long.trim();
            kept.push(long);
            drop(short);
        }
        let after = resident();
        drop(kept);
        after.saturating_sub(before)
    })
    .join()
    .unwrap()
}

/// A region that outlives the regions made around it on the same thread must not keep their standard slabs
/// resident once they are freed: `Region::new_in_large_slabs` carves it from the thread's large slabs. Made with
/// `Region::new`, each such region sits in a standard slab beside the freed regions and keeps it.
#[test]
#[cfg_attr(
    miri,
    ignore = "re-runs itself in a child process and measures resident memory, which Miri's isolation forbids"
)]
fn long_lived_regions_in_large_slabs_do_not_keep_freed_slabs() {
    const CYCLES: usize = 4096;
    // The measure needs freed slabs to be reused, which `TSRS_ARENA_POISON=1` turns off.
    if poison_mode()
        || !crate::isolated::in_child(
            "arena_test::long_lived_regions_in_large_slabs_do_not_keep_freed_slabs",
        )
    {
        return;
    }
    let separate = growth(tsrs_core::arena::Region::new_in_large_slabs, CYCLES);
    let shared = growth(tsrs_core::arena::Region::new, CYCLES);
    // 4,096 cycles of 40 KiB: about 160 MiB if every freed slab stays; the long-lived regions themselves are 16 MiB.
    assert!(
        shared > 100 << 20,
        "regions in standard slabs should keep the freed slabs (grew {} MiB)",
        shared >> 20
    );
    assert!(
        separate < shared / 3,
        "large slabs grew {} MiB, standard slabs {} MiB",
        separate >> 20,
        shared >> 20
    );
}

#[test]
fn sibling_chunks_keep_their_slab_after_the_allocating_thread_exits() {
    use tsrs_core::arena::{Region, flush_retired};
    const SIZE: usize = 64 << 10;
    let (first, second, value) = std::thread::spawn(|| {
        let first = Region::new(SIZE);
        let second = Region::new(SIZE);
        let _scope = second.enter();
        (first, second, P::new(29u64))
    })
    .join()
    .unwrap();
    let start = first.chunks()[0].0;
    assert_eq!(value.addr(), start + SIZE);
    first.retire_on_free();
    drop(first);
    flush_retired();
    // This thread has no cursor for the worker's slab.
    second.trim();
    assert_eq!(second.allocated_bytes(), SIZE);
    assert!(Region::containing(value.addr()).unwrap().ptr_eq(&second));
    assert_eq!(*value, 29);
    drop(second);
    // The last chunk was ordinary, but its sibling retired the whole slab.
    let replacement = Region::new(1 << 20);
    assert_ne!(replacement.chunks()[0].0, start);
}

#[test]
fn a_thread_local_destructor_can_allocate_a_region_during_teardown() {
    use std::cell::Cell;
    use std::sync::mpsc;
    use tsrs_core::arena::Region;

    struct Late(mpsc::Sender<Region>);
    impl Drop for Late {
        fn drop(&mut self) {
            drop(self.0.send(Region::new(4096)));
        }
    }
    thread_local! {
        static LATE: Cell<Option<Late>> = const { Cell::new(None) };
    }
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        // With reverse TLS destruction order, the slab slot has already
        // been destroyed when Late::drop runs.
        LATE.set(Some(Late(tx)));
        drop(Region::new(4096));
    })
    .join()
    .unwrap();
    let region = rx.try_recv().unwrap();
    let _scope = region.enter();
    let value = P::new(31u64);
    assert!(Region::containing(value.addr()).unwrap().ptr_eq(&region));
    assert_eq!(*value, 31);
}

#[test]
fn region_releases_values_and_slices_on_another_thread() {
    use std::sync::Arc;
    use tsrs_core::arena::Region;
    let owner = Arc::new(());
    let region = Region::new(4096);
    {
        let _scope = region.enter();
        let _value = P::new(Arc::clone(&owner));
        let _slice = tsrs_core::alloc_vec(vec![Arc::clone(&owner), Arc::clone(&owner)]);
        assert_eq!(Arc::strong_count(&owner), 4);
    }
    std::thread::spawn(move || drop(region)).join().unwrap();
    assert_eq!(Arc::strong_count(&owner), 1);
}

#[test]
fn zero_sized_destructors_have_distinct_drop_entries() {
    use std::cell::Cell;
    use std::sync::Arc;
    use tsrs_core::arena::Region;

    thread_local! {
        static DROPS: Cell<usize> = const { Cell::new(0) };
    }
    struct Marker;
    impl Drop for Marker {
        fn drop(&mut self) {
            DROPS.set(DROPS.get() + 1);
        }
    }

    DROPS.set(0);
    let owner = Arc::new(());
    let region = Region::new_scratch(4096);
    {
        let _scope = region.enter();
        let marker = P::new(Marker);
        let markers = tsrs_core::alloc_vec(vec![Marker, Marker]);
        let values = tsrs_core::alloc_vec(vec![Arc::clone(&owner), Arc::clone(&owner)]);
        assert_ne!(marker.addr(), markers.as_ptr().addr());
        assert_ne!(marker.addr(), values.as_ptr().addr());
        assert_ne!(markers.as_ptr().addr(), values.as_ptr().addr());
        keep_for_reuse(2, values);
        assert_eq!(Arc::strong_count(&owner), 3);
        assert_eq!(DROPS.get(), 0);
    }
    drop(region);
    assert_eq!(DROPS.get(), 3);
    assert_eq!(Arc::strong_count(&owner), 1);
}

#[test]
fn region_drops_the_last_value_after_interior_writes() {
    use std::cell::Cell;
    use std::sync::Arc;
    use tsrs_core::arena::Region;

    let old = Arc::new(());
    let new = Arc::new(());
    let region = Region::new_scratch(4096);
    {
        let _scope = region.enter();
        let value = P::new(Cell::new(Arc::clone(&old)));
        let slice =
            tsrs_core::alloc_vec(vec![Cell::new(Arc::clone(&old)), Cell::new(Arc::clone(&old))]);
        // Each write must leave the pointer used for destruction valid.
        value.set(Arc::clone(&new));
        for slot in slice {
            slot.set(Arc::clone(&new));
        }
        assert_eq!(Arc::strong_count(&old), 1);
        assert_eq!(Arc::strong_count(&new), 4);
    }
    drop(region);
    assert_eq!(Arc::strong_count(&new), 1);
}

#[test]
fn scratch_destructor_survives_a_denied_rollback_and_a_later_valid_one() {
    use std::sync::Arc;
    use tsrs_core::arena::{Region, escape_scratch};
    use tsrs_core::arena_rewindable;

    let owner = Arc::new(());
    let region = Region::new_scratch(4096);
    {
        let _scope = region.enter_scratch();
        let before = arena_checkpoint();
        let retained = {
            let _global = escape_scratch().unwrap();
            P::new_scratch(Arc::clone(&owner))
        };
        let inner = arena_checkpoint();
        let speculative = P::new(1u64).addr();
        assert!(arena_rewindable(&inner));
        // SAFETY: Only an integer address survives, and retained predates this mark.
        unsafe { arena_rewind(inner) };
        assert_rewind_address(P::new(2u64).addr(), speculative);
        assert!(!arena_rewindable(&before));
        // SAFETY: Registering the scratch destructor invalidated the earlier mark.
        unsafe { arena_rewind(before) };
        assert!(Arc::ptr_eq(&retained, &owner));
        assert_eq!(Arc::strong_count(&owner), 2);
    }
    drop(region);
    assert_eq!(Arc::strong_count(&owner), 1);
}

#[test]
fn cleared_drop_list_invalidates_older_marks_even_if_the_count_matches_again() {
    use std::sync::{Arc, Mutex};
    use tsrs_core::arena::Region;
    use tsrs_core::arena_rewindable;

    struct Entry(u8, Option<Arc<Mutex<Vec<u8>>>>);
    impl Drop for Entry {
        fn drop(&mut self) {
            self.1.as_ref().expect("forgotten entry").lock().unwrap().push(self.0);
        }
    }

    let log = Arc::new(Mutex::new(Vec::new()));
    let entry = |id| Entry(id, Some(Arc::clone(&log)));
    let region = Region::new(4096);
    {
        let _scope = region.enter();
        let _forgotten = P::new(Entry(0, None));
        let old = arena_checkpoint();
        region.forget_drops();
        let first = P::new(entry(1));
        assert!(!arena_rewindable(&old));
        // SAFETY: Resetting the destructor list invalidated this mark before first was allocated.
        unsafe { arena_rewind(old) };
        let fresh = arena_checkpoint();
        let addr = P::new(0u64).addr();
        // SAFETY: Only the integer address survives, and first predates this mark.
        unsafe { arena_rewind(fresh) };
        assert_rewind_address(P::new(entry(2)).addr(), addr);
        let _slice = tsrs_core::alloc_vec(vec![entry(3), entry(4)]);
        assert_eq!(first.0, 1);
        assert!(log.lock().unwrap().is_empty());
    }
    drop(region);
    assert_eq!(*log.lock().unwrap(), [1, 2, 3, 4]);
}

#[test]
fn unregistered_loader_tables_stay_in_their_region_after_chunk_growth() {
    use tsrs_core::arena::{Region, enter_table_owner};
    let region = Region::new_scratch(4096);
    let _scope = region.enter();
    let table = P::new(17u64);
    let _next_chunk = tsrs_core::alloc_vec(vec![0u8; 64 << 10]);
    assert!(Region::containing(table.addr()).is_none());
    assert!(enter_table_owner(table.addr()).is_none());
    assert_eq!(*table, 17);
}

#[test]
fn lazy_cache_uses_its_scratch_owner_under_a_transient_target() {
    use tsrs_core::arena::{Region, current_region, enter_owner};
    let owner = Region::new_scratch(4096);
    let _scratch = owner.enter_scratch();
    let table = P::new(17u64);
    let transient = Region::new(4096);
    let value = {
        let _temporary = transient.enter();
        let cache = {
            let _owner = enter_owner(table.addr());
            assert!(current_region().unwrap().ptr_eq(&owner));
            P::new(21u64)
        };
        assert!(current_region().unwrap().ptr_eq(&transient));
        cache
    };
    drop(transient);
    assert_eq!(*value, 21);
}

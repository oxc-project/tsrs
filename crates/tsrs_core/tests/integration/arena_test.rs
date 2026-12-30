use tsrs_core::P;
use tsrs_core::ptr::{allocated_here, keep_for_reuse, take_for_reuse};

#[test]
fn borrowed_records_own_buffers_and_form_cycles() {
    use std::sync::Arc;
    use tsrs_core::arena::{RecordArena, Region};
    use tsrs_core::{ArenaPtr, SharedCell};

    struct Link<'a> {
        name: &'a str,
        next: SharedCell<Option<ArenaPtr<'a, Link<'a>>>>,
        children: Vec<ArenaPtr<'a, Link<'a>>>,
        witness: Arc<()>,
    }

    let witness = Arc::new(());
    {
        let records = RecordArena::new(4096);
        let first = records.alloc(Link {
            name: records.alloc_str("first"),
            next: SharedCell::new(None),
            children: Vec::new(),
            witness: Arc::clone(&witness),
        });
        let second = records.alloc(Link {
            name: records.alloc_str("second"),
            next: SharedCell::new(Some(first)),
            children: vec![first],
            witness: Arc::clone(&witness),
        });
        first.next.set(Some(second));
        assert!(Region::containing(first.addr()).is_none());
        let edges = records.alloc_slice(&[first, second]);
        let root = records.alloc_copy(edges);
        let before = records.used_bytes();
        assert!(before >= 2 * std::mem::size_of::<Link>());
        let growth = records.alloc_slice(&[0u8; 8192]);
        assert!(records.used_bytes() >= before + growth.len());
        assert!(records.contains(first.addr()));
        assert!(records.contains(second.addr()));
        assert!(records.contains(growth.as_ptr().addr() + growth.len() - 1));
        assert!(!records.contains(std::ptr::from_ref(&witness).addr()));
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let edge = root[0].next.get().unwrap();
                assert_eq!(edge.name, "second");
                assert_eq!(edge.children[0], first);
                assert_eq!(edge.next.get().unwrap(), first);
                assert!(Arc::ptr_eq(&edge.witness, &first.witness));
            });
        });
        assert_eq!(Arc::strong_count(&witness), 3);
    }
    assert_eq!(Arc::strong_count(&witness), 1);
}

#[test]
fn graph_adopts_owned_values_and_source_buffers() {
    use std::sync::Arc;
    use tsrs_core::arena::GraphArena;

    let witness = Arc::new(());
    {
        let graph = GraphArena::<u32>::new(4096);
        let source = String::from("let π = 3.14;");
        let original = source.as_ptr();
        let (text, retained) = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let storage = graph.local();
                    (storage.alloc_string(source), storage.alloc_owned(Arc::clone(&witness)))
                })
                .join()
                .unwrap()
        });
        assert_eq!(text.as_ptr(), original);
        assert_eq!(text, "let π = 3.14;");
        assert!(Arc::ptr_eq(&retained, &witness));
        assert_eq!(Arc::strong_count(&witness), 2);
        assert_eq!(graph.local().alloc_string(String::with_capacity(64)), "");
    }
    assert_eq!(Arc::strong_count(&witness), 1);
}

#[test]
fn graph_buffer_reuses_chunks_but_drops_borrowed_records_per_graph() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tsrs_core::arena::GraphBuffer;

    struct CountDrop<'a>(&'a AtomicUsize);
    impl Drop for CountDrop<'_> {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    let witness = Arc::new(());
    let buffer = GraphBuffer::new(4096);
    let worker;
    {
        let drops = AtomicUsize::new(0);
        {
            let graph = buffer.graph::<CountDrop<'_>>();
            worker = std::ptr::from_ref(graph.local());
            let local = String::from("first");
            assert_eq!(*graph.local().alloc_copy(local.as_str()), "first");
            let _owned = graph.local().alloc_owned(Arc::clone(&witness));
            let _record = graph.writer().alloc(CountDrop(&drops));
            assert_eq!(drops.load(Ordering::Relaxed), 0);
        }
        assert_eq!(drops.load(Ordering::Relaxed), 1);
    }
    {
        let next = buffer.graph::<u32>();
        drop(buffer);
        assert!(std::ptr::eq(worker, next.local()));
        assert_eq!(*next.writer().alloc(42), 42);
        assert_eq!(Arc::strong_count(&witness), 2);
    }
    assert_eq!(Arc::strong_count(&witness), 1);
}

#[test]
fn parallel_graph_retains_records_after_workers_exit() {
    use std::sync::{Arc, Barrier};
    use tsrs_core::{ArenaPtr, SharedCell};

    struct File<'a> {
        name: &'a str,
        symbols: Vec<ArenaPtr<'a, Symbol<'a>>>,
        owner: Arc<()>,
    }
    struct Symbol<'a> {
        name: String,
        file: SharedCell<Option<ArenaPtr<'a, File<'a>>>>,
        owner: Arc<()>,
    }

    const COUNT: usize = 4;
    let owner = Arc::new(());
    {
        let graph = tsrs_core::arena::Graph::<(
            tsrs_core::arena::Records<File<'_>>,
            tsrs_core::arena::Records<Symbol<'_>>,
        )>::new(4096);
        let gate = Barrier::new(COUNT);
        let symbols = std::thread::scope(|scope| {
            let jobs = (0..COUNT)
                .map(|i| {
                    let graph = &graph;
                    let owner = Arc::clone(&owner);
                    let gate = &gate;
                    scope.spawn(move || {
                        let (_, symbols) = graph.writer().split();
                        gate.wait();
                        symbols.alloc(Symbol {
                            name: format!("member{i}"),
                            file: SharedCell::new(None),
                            owner,
                        })
                    })
                })
                .collect::<Vec<_>>();
            jobs.into_iter().map(|job| job.join().unwrap()).collect()
        });
        let (files, _) = graph.writer().split();
        let file = files.alloc(File {
            name: graph.local().alloc_str("source"),
            symbols,
            owner: Arc::clone(&owner),
        });
        std::thread::scope(|scope| {
            for (index, &symbol) in file.symbols.iter().enumerate() {
                scope.spawn(move || {
                    assert_eq!(symbol.name, format!("member{index}"));
                    assert!(Arc::ptr_eq(&symbol.owner, &file.owner));
                    symbol.file.set(Some(file));
                });
            }
        });
        for symbol in &file.symbols {
            assert_eq!(symbol.file.get().unwrap().name, "source");
            assert_eq!(symbol.file.get().unwrap(), file);
        }
        assert_eq!(Arc::strong_count(&owner), COUNT + 2);
    }
    assert_eq!(Arc::strong_count(&owner), 1);
}

#[test]
fn typed_writers_share_storage_for_a_cycle_of_different_records() {
    use std::sync::Arc;
    use tsrs_core::{ArenaPtr, SharedCell};

    struct File<'a> {
        declarations: SharedCell<Option<ArenaPtr<'a, Declaration<'a>>>>,
        names: Vec<&'a str>,
        owner: Arc<()>,
    }
    struct Declaration<'a> {
        source: ArenaPtr<'a, File<'a>>,
        owner: Arc<()>,
    }

    let witness = Arc::new(());
    {
        let records = tsrs_core::arena::RecordOwner::<(
            tsrs_core::arena::Records<File<'_>>,
            (tsrs_core::arena::Records<Declaration<'_>>, tsrs_core::arena::Records<String>),
        )>::new(4096);
        let file = {
            let (files, remaining) = records.writer().split();
            let (declarations, names) = remaining.split();
            let names = names.alloc_vec(vec![String::from("entry")]);
            let file = files.alloc(File {
                declarations: SharedCell::new(None),
                names: vec![&names[0]],
                owner: Arc::clone(&witness),
            });
            let declaration =
                declarations.alloc(Declaration { source: file, owner: Arc::clone(&witness) });
            file.declarations.set(Some(declaration));
            file
        };
        let latest = records.alloc_dropless(SharedCell::new(Some(file)));
        let _growth = records.alloc_slice(&[0u8; 8192]);
        let source = latest.take().unwrap();
        let declaration = source.declarations.get().unwrap();
        assert_eq!(declaration.source, file);
        assert_eq!(declaration.source.names, ["entry"]);
        assert!(Arc::ptr_eq(&source.owner, &declaration.owner));
        assert_eq!(Arc::strong_count(&witness), 3);
    }
    assert_eq!(Arc::strong_count(&witness), 1);
}

#[test]
fn borrowed_records_drop_singles_and_batches_with_live_dependencies() {
    use std::sync::Mutex;
    use tsrs_core::arena::RecordArena;

    struct Entry<'a>(&'a Mutex<Vec<String>>, &'a str);
    impl Drop for Entry<'_> {
        fn drop(&mut self) {
            self.0.lock().unwrap().push(self.1.to_owned());
        }
    }
    let log = Mutex::new(Vec::new());
    let text = String::from("external");
    {
        let records = RecordArena::new(4096);
        let _first = records.alloc(Entry(&log, &text));
        assert!(records.alloc_vec(Vec::new()).is_empty());
        let batch = records.alloc_vec(vec![Entry(&log, "left"), Entry(&log, "right")]);
        assert_eq!(batch[1].1, "right");
        assert!(log.lock().unwrap().is_empty());
    }
    assert_eq!(*log.lock().unwrap(), ["external", "left", "right"]);
}

#[test]
fn a_panicking_destructor_does_not_skip_remaining_records() {
    use std::sync::Mutex;
    use tsrs_core::arena::RecordArena;

    struct Entry<'a> {
        log: &'a Mutex<Vec<(usize, bool)>>,
        index: usize,
        panic_at: usize,
    }

    impl Drop for Entry<'_> {
        fn drop(&mut self) {
            self.log.lock().unwrap().push((self.index, std::thread::panicking()));
            if self.index == self.panic_at {
                std::panic::panic_any(self.index);
            }
        }
    }

    // An unwinding scalar must leave all batches intact. If an element
    // unwinds, Rust drops the rest of that slice and the arena must
    // continue with the next batch without revisiting the current one.
    for panic_at in [0, 2, 5] {
        let log = Mutex::new(Vec::new());
        let error = std::panic::catch_unwind(|| {
            let records = RecordArena::new(4096);
            let entry = |index| Entry { log: &log, index, panic_at };
            let _first = records.alloc(entry(0));
            let _second = records.alloc(entry(1));
            let _left = records.alloc_vec(vec![entry(2), entry(3)]);
            let _right = records.alloc_vec(vec![entry(4), entry(5)]);
        })
        .unwrap_err();
        assert_eq!(error.downcast_ref::<usize>(), Some(&panic_at));
        let expected: Vec<_> = (0..6).map(|index| (index, index > panic_at)).collect();
        assert_eq!(*log.lock().unwrap(), expected);
    }
}

#[test]
fn empty_region_waits_for_storage_and_can_be_filled_on_another_thread() {
    use tsrs_core::arena::Region;

    #[derive(Clone, Copy)]
    #[repr(align(64))]
    struct Marker;
    for registered in [false, true] {
        let region = if registered { Region::new(0) } else { Region::new_scratch(0) };
        {
            let _scope = region.enter();
            assert!(tsrs_core::arena::current_region().unwrap().ptr_eq(&region));
            region.trim();
            assert_eq!(region.allocator().alloc_str(""), "");
            assert_eq!(region.split_stats().chunks, 0);
            assert_eq!(region.used_bytes(), 0);
            assert_eq!(region.allocated_bytes(), 0);
        }
        std::thread::scope(|scope| {
            let values = scope
                .spawn(|| {
                    let allocator = region.allocator();
                    // Even a non-empty slice of zero-sized values needs a non-null, aligned pointer.
                    let markers = allocator.alloc_slice(&[Marker; 3]);
                    let record = allocator.alloc(123_u32);
                    (markers, record)
                })
                .join()
                .unwrap();
            assert_eq!(values.0.len(), 3);
            assert!(values.0.as_ptr().is_aligned());
            assert_eq!(*values.1, 123);
            assert!(region.allocated_bytes() > 0);
            let owner = Region::containing(values.1.addr());
            assert_eq!(owner.is_some_and(|r| r.ptr_eq(&region)), registered);
        });
    }
}

#[test]
fn borrowed_region_allocations_survive_the_guard_and_ignore_other_targets() {
    use std::sync::Arc;
    use tsrs_core::{ArenaPtr, SharedCell, arena::Region};

    let backing = String::from("borrowed");
    let count = Arc::new(());
    let owner = Region::new(4096);
    let other = Region::new_scratch(4096);
    let _scratch = other.enter_scratch();
    let (record, values, moved) = {
        let allocator = owner.allocator();
        let text = allocator.alloc_str(&format!("{backing} text"));
        let node = allocator.alloc_copy((text, backing.as_str()));
        let record = allocator.alloc_copy(node);
        let values = allocator.alloc_slice(&[node, node]);
        let moved = allocator.alloc_vec(vec![Arc::clone(&count), Arc::clone(&count)]);
        let _owned = allocator.alloc(Arc::clone(&count));
        (record, values, moved)
    };
    assert_eq!(size_of::<ArenaPtr<'_, u32>>(), size_of::<P<u32>>());
    assert_eq!(size_of::<Option<ArenaPtr<'_, u32>>>(), size_of::<P<u32>>());
    assert_eq!(Arc::strong_count(&count), 4);
    assert!(Region::containing(record.addr()).unwrap().ptr_eq(&owner));
    assert!(!allocated_here(record));
    assert_eq!(**record, ("borrowed text", "borrowed"));
    assert_eq!(values, [*record, *record]);
    assert!(Arc::ptr_eq(&moved[0], &count));
    let slot = SharedCell::new(Some(*record));
    assert_eq!(slot.replace(None), Some(values[0]));
    assert_eq!(slot.get(), None);
    drop(owner);
    assert_eq!(Arc::strong_count(&count), 1);
}

#[test]
fn borrowed_region_handles_can_cross_scoped_worker_threads() {
    use tsrs_core::arena::Region;

    let owner = Region::new_scratch(4096);
    let initial = owner.allocator().alloc(42u32);
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            let allocator = owner.allocator();
            let _growth = allocator.alloc_slice(&[0u8; 8192]);
            allocator.alloc_copy((initial, *initial + 1))
        });
        let result = worker.join().unwrap();
        assert_eq!(result.0, initial);
        assert_eq!(result.1, 43);
    });
}

#[test]
fn shared_region_keeps_published_records_across_nested_allocations_and_handoffs() {
    use std::sync::Arc;
    use tsrs_core::arena::Region;

    let witness = Arc::new(());
    let owner = Region::new_scratch(4096);
    let records = std::thread::scope(|workers| {
        let jobs = [1u8, 2, 3].map(|byte| {
            let owner = &owner;
            let witness = Arc::clone(&witness);
            workers.spawn(move || {
                let writer = owner.allocator();
                let first = writer.alloc((byte, witness));
                let second = owner.allocator().alloc_slice(&[byte; 8192]);
                let third = writer.alloc_vec(vec![byte, byte]);
                (first, second, third)
            })
        });
        jobs.map(|job| job.join().unwrap())
    });
    for ((first, second, third), expected) in records.into_iter().zip(1u8..) {
        assert_eq!(first.get().0, expected);
        assert_eq!(second, &[expected; 8192]);
        assert_eq!(third, &[expected, expected]);
    }
    assert_eq!(Arc::strong_count(&witness), 4);
    drop(owner);
    assert_eq!(Arc::strong_count(&witness), 1);
}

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
    let value = P::new_permanent(tsrs_core::FrozenCell::new(vec![1u32]));
    keep_for_reuse(0, value);
    let cache = tsrs_core::arena::ReuseCache::new();
    cache.keep_local(1, value, value);
    tsrs_core::ptr::shared_check::freeze_shared_objects();
    assert!(take_for_reuse::<P<tsrs_core::FrozenCell<Vec<u32>>>>(0).is_none());
    assert!(cache.take(1).is_none());
    assert_eq!(&*value.borrow(), &[1]);
}

#[test]
#[cfg_attr(miri, ignore = "Miri cannot launch a child process")]
fn binding_audit_only_freezes_the_bound_files_records() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use tsrs_core::arena::{FileRecords, GraphArena};
    use tsrs_core::{FrozenCell, OwnedCell};
    if !cfg!(any(debug_assertions, feature = "checked-cells"))
        || !crate::isolated::in_child_with_env(
            "arena_test::binding_audit_only_freezes_the_bound_files_records",
            &[("TSRS_CHECK_SHARED", "1")],
        )
    {
        return;
    }
    let graph = GraphArena::<FrozenCell<Vec<u32>>>::new(4096);
    let cell = || P::new_owned(&graph, OwnedCell::new(1u32));
    let other = FileRecords::parse(|| (FileRecords::default(), cell()), |file| &file.0);
    let private = cell();
    let (records, first, last) = FileRecords::parse(
        || {
            let first = cell();
            let failed = catch_unwind(AssertUnwindSafe(|| {
                FileRecords::parse(|| -> FileRecords { panic!("interrupted parse") }, |r| r)
            }));
            assert!(failed.is_err());
            graph.local().alloc_slice(&[0u8; 8192]);
            (FileRecords::default(), first, cell())
        },
        |file| &file.0,
    );
    let worker = std::thread::scope(|s| {
        s.spawn(|| {
            let mut worker = None;
            records.bind(|| {
                first.set(2);
                worker = Some(graph.writer().alloc(FrozenCell::new(vec![1u32])));
            });
            worker.unwrap()
        })
        .join()
        .unwrap()
    });
    other.1.set(3);
    private.set(4);
    cell().set(5);
    for record in [first, last] {
        assert!(catch_unwind(AssertUnwindSafe(|| record.set(0))).is_err());
    }
    assert!(catch_unwind(AssertUnwindSafe(|| worker.borrow_mut().clear())).is_err());
    other.0.bind(|| other.1.set(6));
    assert!(catch_unwind(AssertUnwindSafe(|| other.1.set(0))).is_err());
    assert!(catch_unwind(AssertUnwindSafe(|| first.set(0))).is_err());
    private.set(7);
    assert_eq!(private.get().get(), 7);
}

#[test]
fn cached_reuse_tracks_arena_switches() {
    use tsrs_core::arena::{Region, ReuseCache, escape_scratch};

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    struct Idle(usize);
    let cache = ReuseCache::new();
    let permanent = P::new_permanent(11);
    cache.keep_local(1, permanent, Idle(permanent.addr()));
    let region = Region::new_scratch(4096);
    {
        let _scope = region.enter_scratch();
        cache.keep_local(1, permanent, Idle(permanent.addr()));
        assert!(cache.take(1).is_none());
        let local = region.allocator().alloc(12);
        cache.keep_local(1, local, Idle(local.addr()));
        {
            let _escape = escape_scratch().unwrap();
            assert!(cache.take(2).is_none());
            assert_eq!(cache.take(1), (!reuse_disabled()).then_some(Idle(permanent.addr())));
        }
        assert_eq!(take_for_reuse::<Idle>(1), (!reuse_disabled()).then_some(Idle(local.addr())));
        keep_for_reuse(1, Idle(local.addr()));
        assert_eq!(cache.take(1), (!reuse_disabled()).then_some(Idle(local.addr())));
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
    let token = P::new_permanent(17u64);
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

#[test]
fn typed_reuse_follows_the_active_allocator_type_and_class() {
    use tsrs_core::arena::{Region, escape_scratch};

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    struct Idle(usize);

    let thread = P::new_permanent(1);
    keep_for_reuse(1, Idle(thread.addr()));
    let outer = Region::new(4096);
    let scope = outer.enter();
    assert!(!allocated_here(thread));
    assert!(take_for_reuse::<Idle>(1).is_none());
    let first = outer.allocator().alloc(2);
    let _growth = outer.allocator().alloc_slice(&[0u8; 8192]);
    assert!(allocated_here(first));
    keep_for_reuse(1, Idle(first.addr()));
    assert!(take_for_reuse::<P<u64>>(1).is_none());
    assert!(take_for_reuse::<Idle>(2).is_none());

    let file = Region::new_scratch(4096);
    let scratch = file.enter_scratch();
    drop(scope);
    assert!(!allocated_here(first));
    assert!(take_for_reuse::<Idle>(1).is_none());
    let second = file.allocator().alloc(3);
    keep_for_reuse(1, Idle(second.addr()));
    {
        let _escape = escape_scratch().unwrap();
        assert!(allocated_here(first));
        assert!(!allocated_here(second));
        assert_eq!(take_for_reuse::<Idle>(1), (!reuse_disabled()).then_some(Idle(first.addr())));
        assert!(take_for_reuse::<Idle>(1).is_none());
    }
    assert!(allocated_here(second));
    assert_eq!(take_for_reuse::<Idle>(1), (!reuse_disabled()).then_some(Idle(second.addr())));
    drop(scratch);
    assert!(allocated_here(thread));
    assert_eq!(take_for_reuse::<Idle>(1), (!reuse_disabled()).then_some(Idle(thread.addr())));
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
    let (value, slice) = {
        let _scope = region.enter();
        let a = region.allocator();
        let value = a.alloc(Arc::clone(&owner));
        let slice = a.alloc_vec(vec![Arc::clone(&owner), Arc::clone(&owner)]);
        keep_for_reuse(1, value.addr());
        keep_for_reuse(1, (slice.as_ptr().addr(), slice.len()));
        assert_eq!(Arc::strong_count(&owner), 4);
        (value, slice)
    };
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let _scope = region.enter();
                assert_eq!(take_for_reuse::<usize>(1), (!reuse_disabled()).then_some(value.addr()));
                assert_eq!(
                    take_for_reuse::<(usize, usize)>(1),
                    (!reuse_disabled()).then_some((slice.as_ptr().addr(), slice.len()))
                );
                assert!(allocated_here(value));
                assert!(Arc::ptr_eq(value.get(), &slice[0]));
                assert_eq!(Arc::strong_count(value.get()), 4);
                keep_for_reuse(1, value.addr());
            })
            .join()
            .unwrap();
    });
    drop(region);
    assert_eq!(Arc::strong_count(&owner), 1);
}

#[test]
fn a_reuse_token_can_be_taken_once_after_the_region_is_reentered() {
    use tsrs_core::arena::Region;

    let region = Region::new(4096);
    let value = {
        let _scope = region.enter();
        let value = region.allocator().alloc(13u64);
        assert!(take_for_reuse::<usize>(1).is_none());
        keep_for_reuse(1, value.addr());
        value
    };
    let _scope = region.enter();
    assert!(take_for_reuse::<usize>(2).is_none());
    assert_eq!(take_for_reuse::<usize>(1), (!reuse_disabled()).then_some(value.addr()));
    assert!(take_for_reuse::<usize>(1).is_none());
    assert_eq!(*value, 13);
}

#[test]
#[cfg_attr(miri, ignore = "Miri cannot launch a child process")]
fn poison_mode_disables_reuse_but_still_drops_values() {
    use std::sync::Arc;
    use tsrs_core::arena::{Region, ReuseCache};

    if !crate::isolated::in_child_with_env(
        "arena_test::poison_mode_disables_reuse_but_still_drops_values",
        &[("TSRS_ARENA_POISON", "1")],
    ) {
        return;
    }
    let region = Region::new(4096);
    let owner = Arc::new(9u64);
    let old = {
        let _scope = region.enter();
        let value = region.allocator().alloc(Arc::clone(&owner));
        let cache = ReuseCache::new();
        cache.keep_local(0, value, value.addr());
        keep_for_reuse(1, value.addr());
        assert!(cache.take(0).is_none());
        assert!(take_for_reuse::<usize>(1).is_none());
        assert_eq!(**value, 9);
        value.addr()
    };
    drop(region);
    assert!(Region::containing(old).is_none());
    assert_eq!(Arc::strong_count(&owner), 1);
    let _scope = Region::new(4096).enter();
    assert_ne!(P::new_permanent(4u64).addr(), old);
}

#[test]
fn a_live_slice_survives_later_allocations_and_region_reentry() {
    use tsrs_core::arena::Region;

    let region = Region::new(4096);
    let saved = {
        let _scope = region.enter();
        region.allocator().alloc_slice(&[1u64, 2])
    };
    let _scope = region.enter();
    let next = region.allocator().alloc_slice(&[3u64, 4]);
    assert_ne!(saved.as_ptr(), next.as_ptr());
    assert_eq!(saved, [1, 2]);
    assert_eq!(next, [3, 4]);
}

#[test]
fn a_scratch_root_keeps_escapes_local_and_restores_the_caller() {
    use tsrs_core::arena::{Region, current_region, escape_scratch, escape_scratch_one_level};

    let caller = Region::new_scratch(4096);
    let _scope = caller.enter_scratch();
    let root = Region::new(4096);
    {
        let _root = root.enter_scratch_root();
        assert!(escape_scratch().is_none());
        assert!(escape_scratch_one_level().is_none());
        let _nested = Region::new_scratch(4096).enter_scratch();
        {
            let _one = escape_scratch_one_level().unwrap();
            assert!(current_region().unwrap().ptr_eq(&root));
        }
        let _all = escape_scratch().unwrap();
        assert!(current_region().unwrap().ptr_eq(&root));
    }
    assert!(current_region().unwrap().ptr_eq(&caller));
    let _outside = escape_scratch().unwrap();
    assert!(current_region().is_none());
}

#[test]
fn publishing_an_object_marks_only_its_owning_region() {
    use tsrs_core::arena::{Region, note_escape};

    let owner = Region::new(4096);
    let published = {
        let _scope = owner.enter();
        owner.allocator().alloc(11u64)
    };
    assert!(!owner.escaped());
    let other = Region::new(4096);
    let _other = other.enter();
    note_escape(published.addr());
    assert!(owner.escaped());
    assert!(!other.escaped());
    assert_eq!(*published, 11);
}

#[test]
fn chunk_growth_preserves_destructors_for_scalar_and_batch_allocations() {
    use std::sync::Arc;
    use tsrs_core::arena::Region;

    let region = Region::new(4096);
    let counter = Arc::new(());
    {
        let _scope = region.enter();
        let first = region.allocator().alloc(Arc::clone(&counter));
        let large = region.allocator().alloc_slice(&[42u8; 8192]);
        let values = region.allocator().alloc_vec(vec![Arc::clone(&counter), Arc::clone(&counter)]);
        assert!(region.chunks().len() > 1);
        assert!(Arc::ptr_eq(first.get(), &values[0]));
        assert_eq!(large[0], 42);
        assert_eq!(Arc::strong_count(&counter), 4);
    }
    drop(region);
    assert_eq!(Arc::strong_count(&counter), 1);
}

#[test]
fn region_scopes_route_allocations_and_free_drops_values() {
    use std::sync::Arc;
    use tsrs_core::arena::{Region, enter_owner, enter_thread_arena};
    let outside = P::new_permanent(1u64);
    let counter = Arc::new(());
    let region = Region::new(4096);
    let (inside, nested_outside, inner) = {
        let _scope = region.enter();
        let inside = region.allocator().alloc(Arc::clone(&counter));
        let v = region.allocator().alloc_vec(vec![Arc::clone(&counter), Arc::clone(&counter)]);
        assert_eq!(v.len(), 2);
        let nested_outside = {
            let _global = enter_thread_arena();
            P::new_permanent(2u64)
        };
        let inner = Region::new(4096);
        {
            let _s = inner.enter();
            let x = inner.allocator().alloc(3u64);
            assert!(Region::containing(x.addr()).unwrap().ptr_eq(&inner));
            // Owner routing back into the outer region from inside another one.
            let _o = enter_owner(inside.addr());
            let y = region.allocator().alloc(4u64);
            assert!(Region::containing(y.addr()).unwrap().ptr_eq(&region));
        }
        (inside.addr(), nested_outside, region.allocator().alloc(5u64))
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
    assert!(Region::containing(P::new_permanent(6u64).addr()).is_none());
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
        assert!(
            Region::containing(
                tsrs_core::arena::current_region().unwrap().allocator().alloc(1u64).addr()
            )
            .unwrap()
            .ptr_eq(&file)
        );
        {
            let _e = escape_scratch_one_level().unwrap();
            assert!(
                Region::containing(
                    tsrs_core::arena::current_region().unwrap().allocator().alloc(2u64).addr()
                )
                .unwrap()
                .ptr_eq(&checker)
            );
            let _d = escape_scratch().unwrap();
            assert!(
                Region::containing(
                    tsrs_core::arena::current_region().unwrap().allocator().alloc(3u64).addr()
                )
                .unwrap()
                .ptr_eq(&outer)
            );
        }
        let _d = escape_scratch().unwrap();
        assert!(
            Region::containing(
                tsrs_core::arena::current_region().unwrap().allocator().alloc(4u64).addr()
            )
            .unwrap()
            .ptr_eq(&outer)
        );
    }
    // Back in the checker's region alone: both escapes lead to the same target.
    let _e = escape_scratch().unwrap();
    assert!(escape_scratch_one_level().is_none());
    assert!(
        Region::containing(
            tsrs_core::arena::current_region().unwrap().allocator().alloc(5u64).addr()
        )
        .unwrap()
        .ptr_eq(&outer)
    );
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
fn routing_scratch_and_diagnostics_does_not_acquire_a_thread_arena() {
    use tsrs_core::arena::{
        Region, allocation_regions, current_region, enter_thread_arena, escape_for_diagnostic,
        escape_scratch,
    };
    use tsrs_core::ptr::{
        arena_used_bytes, enter_cache_owner, has_thread_arena, release_own_arena,
    };

    std::thread::spawn(|| {
        assert!(!has_thread_arena());
        let scratch = Region::new_scratch(0);
        let diagnostics = Region::new(0);
        let guard = scratch.enter_scratch();
        assert!(!has_thread_arena());
        scratch.allocator().alloc_copy(17u32);
        assert!(arena_used_bytes() >= 4);
        assert_eq!(arena_used_bytes(), scratch.used_bytes());
        drop(guard);
        let route = diagnostics.route_diagnostics();
        assert!(!has_thread_arena());
        let guard = scratch.enter_scratch();
        let owners = allocation_regions();
        assert_eq!(owners.len(), 2);
        assert!(owners.iter().any(|owner| owner.ptr_eq(&scratch)));
        assert!(owners.iter().any(|owner| owner.ptr_eq(&diagnostics)));
        let outside = escape_scratch().unwrap();
        assert!(current_region().is_none());
        assert!(escape_scratch().is_none());
        let redirected = escape_for_diagnostic().unwrap();
        assert!(current_region().unwrap().ptr_eq(&diagnostics));
        drop(guard);
        drop(outside);
        drop(route);
        assert!(current_region().unwrap().ptr_eq(&diagnostics));
        drop(redirected);
        let explicit = enter_thread_arena();
        assert!(enter_cache_owner(&42).is_none());
        assert_eq!(arena_used_bytes(), 0);
        drop(explicit);
        assert!(!has_thread_arena());

        let value = P::new_permanent(42u32);
        assert!(has_thread_arena());
        assert!(arena_used_bytes() >= 4);
        release_own_arena();
        assert_eq!(arena_used_bytes(), 0);
        assert!(!has_thread_arena());
        assert_eq!(*value, 42);
    })
    .join()
    .unwrap();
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
    let guard = tsrs_core::arena::current_region().unwrap();
    let value = guard.allocator().alloc(42u64);
    assert!(Region::containing(value.addr()).unwrap().ptr_eq(&saved.upgrade().unwrap()));
    drop(guard);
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
    assert!(Region::containing(inner.allocator().alloc(1u64).addr()).unwrap().ptr_eq(&inner));
    let all = escape_scratch().unwrap();
    drop(b);
    assert!(!scratch_active());
    assert!(current_region().unwrap().ptr_eq(&root));
    drop(all);
    assert!(
        Region::containing(
            tsrs_core::arena::current_region().unwrap().allocator().alloc(2u64).addr()
        )
        .unwrap()
        .ptr_eq(&saved_outer.upgrade().unwrap())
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
        assert!(
            Region::containing(
                tsrs_core::arena::current_region().unwrap().allocator().alloc(1u64).addr()
            )
            .unwrap()
            .ptr_eq(&diagnostics)
        );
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
        assert!(
            Region::containing(callback.allocator().alloc(1u64).addr()).unwrap().ptr_eq(&callback)
        );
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
        assert!(
            Region::containing(
                tsrs_core::arena::current_region().unwrap().allocator().alloc(1u64).addr()
            )
            .unwrap()
            .ptr_eq(&scratch)
        );
        {
            let _e = escape_scratch().unwrap();
            // Already escaped: no second scope.
            assert!(escape_scratch().is_none());
            assert!(
                Region::containing(
                    tsrs_core::arena::current_region().unwrap().allocator().alloc(2u64).addr()
                )
                .unwrap()
                .ptr_eq(&outer)
            );
            // Scratch allocations while escaped.
            assert!(
                Region::containing(scratch.allocator().alloc(3u64).addr())
                    .unwrap()
                    .ptr_eq(&scratch)
            );
            assert!(
                Region::containing(scratch.allocator().alloc_str("abc").as_ptr() as usize)
                    .unwrap()
                    .ptr_eq(&scratch)
            );
            // A scope pushed and popped inside the escape restores the escape's target, not the scratch region.
            drop(enter_thread_arena());
            assert!(
                Region::containing(
                    tsrs_core::arena::current_region().unwrap().allocator().alloc(4u64).addr()
                )
                .unwrap()
                .ptr_eq(&outer)
            );
        }
        assert!(
            Region::containing(
                tsrs_core::arena::current_region().unwrap().allocator().alloc(5u64).addr()
            )
            .unwrap()
            .ptr_eq(&scratch)
        );
    }
    assert!(!scratch_active());
    assert!(
        Region::containing(
            tsrs_core::arena::current_region().unwrap().allocator().alloc(6u64).addr()
        )
        .unwrap()
        .ptr_eq(&outer)
    );
    // Without a scratch region, `new_scratch` is `new`.
    assert!(
        Region::containing(
            tsrs_core::arena::current_region().unwrap().allocator().alloc(7u64).addr()
        )
        .unwrap()
        .ptr_eq(&outer)
    );
}

/// A retired region's range is never handed out again (fileregions.rs in `tsrs_compiler` frees a checked
/// file's tree while caches keyed by the address of a node in it may keep stale entries): no later chunk,
/// of any arena or region on any thread, overlaps it.
#[test]
fn retired_regions_are_never_reused() {
    use tsrs_core::arena::Region;
    // More than a quarter of a slab: the region's chunk is a slab of its own, which a plain free would give back
    // to the reservation (or the slab cache) for reuse.
    const SIZE: usize = 1 << 20;
    let retired = Region::new(SIZE);
    let first = {
        let _s = retired.enter();
        retired.allocator().alloc([1u64; 8]).addr()
    };
    let range = first..first + retired.allocated_bytes();
    retired.retire_on_free();
    drop(retired);
    let mut later = Vec::new();
    for i in 0..32u64 {
        let r = Region::new(SIZE);
        {
            let _s = r.enter();
            let p = r.allocator().alloc([i; 8]);
            assert!(!range.contains(&p.addr()), "a retired region's range was reused");
        }
        later.push(r);
    }
    let storage = Region::new(SIZE);
    let big = storage.allocator().alloc_slice(&vec![0u8; 4 * SIZE]);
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
    let start = region.allocator().alloc(23u64).addr();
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
        a.allocator().alloc([7u64; 4])
    };
    a.trim();
    assert!(a.allocated_bytes() < 1024);
    let b = Region::new(64 << 10);
    let y = {
        let _s = b.enter();
        b.allocator().alloc([8u64; 4])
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
        let x = short.allocator().alloc([1u64; 4]);
        let _l = long.enter();
        (x, long.allocator().alloc([2u64; 4]))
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
                let data = short.allocator().alloc_slice(&vec![i as u8; 40 << 10]);
                assert_eq!(data[0], i as u8);
            }
            let long = long_lived(4 << 10);
            {
                let _s = long.enter();
                long.allocator().alloc([i as u64; 8]);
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
    let storage = std::sync::OnceLock::new();
    let (first, value) = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let first = Region::new(SIZE);
                let second = storage.get_or_init(|| Region::new(SIZE));
                (first, second.allocator().alloc(29u64))
            })
            .join()
            .unwrap()
    });
    let second = storage.get().unwrap();
    let start = first.chunks()[0].0;
    assert_eq!(value.addr(), start + SIZE);
    first.retire_on_free();
    drop(first);
    flush_retired();
    // This thread has no cursor for the worker's slab.
    second.trim();
    assert_eq!(second.allocated_bytes(), SIZE);
    assert!(Region::containing(value.addr()).unwrap().ptr_eq(second));
    assert_eq!(*value, 29);
    drop(storage);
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
    let value = region.allocator().alloc(31u64);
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
        let _value = region.allocator().alloc(Arc::clone(&owner));
        let _slice = region.allocator().alloc_vec(vec![Arc::clone(&owner), Arc::clone(&owner)]);
        assert_eq!(Arc::strong_count(&owner), 4);
    }
    std::thread::spawn(move || drop(region)).join().unwrap();
    assert_eq!(Arc::strong_count(&owner), 1);
}

#[test]
fn only_process_lifetime_storage_can_skip_destructor_lists() {
    use std::sync::Arc;
    use tsrs_core::arena::GraphArena;

    static PROCESS: GraphArena<String> = GraphArena::new(4096);
    PROCESS.process_lifetime();
    let first = PROCESS.writer().alloc(String::from("first"));
    let second = std::thread::spawn(|| {
        let worker = PROCESS.writer().alloc_vec(vec![String::from("second"), String::new()]);
        assert_eq!(PROCESS.local().destructor_bytes(), 0);
        &worker[0]
    })
    .join()
    .unwrap();
    assert_eq!(first.as_str(), "first");
    assert_eq!(second, "second");
    assert_eq!(PROCESS.local().destructor_bytes(), 0);

    let marker = Arc::new(());
    {
        let storage = GraphArena::new(4096);
        let _ = storage.writer().alloc(Arc::clone(&marker));
        assert!(storage.local().destructor_bytes() > 0);
        assert_eq!(Arc::strong_count(&marker), 2);
    }
    assert_eq!(Arc::strong_count(&marker), 1);
}

#[test]
fn mixed_alignment_across_chunks_keeps_live_records_and_accounts_for_padding() {
    use tsrs_core::arena::RecordArena;

    #[repr(align(256))]
    struct Aligned(u32);

    let records = RecordArena::<()>::new(4096);
    let mut pairs = Vec::new();
    let initial = records.allocated_bytes();
    for index in 0..80 {
        let small = records.alloc_copy(index);
        let aligned = records.alloc_dropless(Aligned(index));
        assert!(aligned.addr().is_multiple_of(align_of::<Aligned>()));
        pairs.push((small, aligned));
    }
    assert!(records.allocated_bytes() > initial);
    assert!(records.used_bytes() >= pairs.len() * (size_of::<u32>() + size_of::<Aligned>()));
    assert!(records.used_bytes() <= records.allocated_bytes());
    for (index, (small, aligned)) in pairs.into_iter().enumerate() {
        assert_eq!(*small, index as u32);
        assert_eq!(aligned.0, *small);
        assert!(records.contains(small.addr()));
        assert!(records.contains(aligned.addr()));
    }
}

#[test]
fn aligned_zero_sized_slices_leave_the_record_cursor_alone() {
    use tsrs_core::arena::RecordArena;
    #[derive(Clone, Copy)]
    #[repr(align(64))]
    struct Marker;
    let arena = RecordArena::<()>::new(4096);
    let before = arena.alloc_copy(9u8);
    let used = arena.used_bytes();
    let markers = arena.alloc_slice(&[Marker; 3]);
    assert_eq!(markers.len(), 3);
    assert!(markers.as_ptr().addr().is_multiple_of(64));
    assert_eq!(arena.used_bytes(), used);
    let after = arena.alloc_copy(10u8);
    assert_eq!((*before, *after), (9, 10));
    assert!(arena.contains(before.addr()) && arena.contains(after.addr()));
    assert!(arena.used_bytes() > used);
}

#[test]
fn zero_sized_handles_have_distinct_in_bounds_addresses() {
    use tsrs_core::arena::Region;

    #[repr(align(64))]
    struct Aligned;

    let region = Region::new(4096);
    let _scope = region.enter_scratch();
    let first = region.allocator().alloc(());
    let second = region.allocator().alloc(());
    let aligned = region.allocator().alloc(Aligned);
    let following = region.allocator().alloc(1_u64);
    assert_ne!(first.addr(), second.addr());
    assert_ne!(second.addr(), aligned.addr());
    assert_ne!(aligned.addr(), following.addr());
    assert!(aligned.addr().is_multiple_of(64));
    for addr in [first.addr(), second.addr(), aligned.addr()] {
        assert!(Region::containing(addr).unwrap().ptr_eq(&region));
    }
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
        let marker = region.allocator().alloc(Marker);
        let markers = region.allocator().alloc_vec(vec![Marker, Marker]);
        let values = region.allocator().alloc_vec(vec![Arc::clone(&owner), Arc::clone(&owner)]);
        assert_ne!(marker.addr(), markers.as_ptr().addr());
        assert_ne!(marker.addr(), values.as_ptr().addr());
        assert_ne!(markers.as_ptr().addr(), values.as_ptr().addr());
        keep_for_reuse(2, values.as_ptr().addr());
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
        let value = region.allocator().alloc(Cell::new(Arc::clone(&old)));
        let slice = region
            .allocator()
            .alloc_vec(vec![Cell::new(Arc::clone(&old)), Cell::new(Arc::clone(&old))]);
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
fn scratch_destructors_follow_the_scratch_owner_while_escaped() {
    use std::sync::Arc;
    use tsrs_core::arena::{Region, escape_scratch};

    let owner = Arc::new(());
    let region = Region::new_scratch(4096);
    {
        let _scope = region.enter_scratch();
        let (retained, batch) = {
            let _global = escape_scratch().unwrap();
            let retained = region.allocator().alloc(Arc::clone(&owner));
            let batch = region.allocator().alloc_vec(vec![Arc::clone(&owner), Arc::clone(&owner)]);
            assert!(!allocated_here(retained));
            (retained, batch)
        };
        assert!(allocated_here(retained));
        assert!(Arc::ptr_eq(retained.get(), &batch[0]));
        assert_eq!(Arc::strong_count(&owner), 4);
    }
    drop(region);
    assert_eq!(Arc::strong_count(&owner), 1);
}

#[test]
fn clearing_the_drop_list_preserves_later_destructors() {
    use std::sync::{Arc, Mutex};
    use tsrs_core::arena::Region;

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
        let _forgotten = region.allocator().alloc(Entry(0, None));
        let _forgotten_slice = region.allocator().alloc_vec(vec![Entry(0, None), Entry(0, None)]);
        region.forget_drops();
        let first = region.allocator().alloc(entry(1));
        let second = region.allocator().alloc(entry(2));
        let _slice = region.allocator().alloc_vec(vec![entry(3), entry(4)]);
        assert_eq!((first.0, second.0), (1, 2));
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
    let table = region.allocator().alloc(17u64);
    let _next_chunk = region.allocator().alloc_vec(vec![0u8; 64 << 10]);
    assert!(Region::containing(table.addr()).is_none());
    assert!(enter_table_owner(table.addr()).is_none());
    assert_eq!(*table, 17);
}

#[test]
fn lazy_cache_uses_its_scratch_owner_under_a_transient_target() {
    use tsrs_core::arena::{Region, current_region, enter_owner};
    let owner = Region::new_scratch(4096);
    let _scratch = owner.enter_scratch();
    let table = owner.allocator().alloc(17u64);
    let transient = Region::new(4096);
    let value = {
        let _temporary = transient.enter();
        let cache = {
            let _owner = enter_owner(table.addr());
            assert!(current_region().unwrap().ptr_eq(&owner));
            owner.allocator().alloc(21u64)
        };
        assert!(current_region().unwrap().ptr_eq(&transient));
        cache
    };
    drop(transient);
    assert_eq!(*value, 21);
}

#[test]
#[cfg_attr(miri, ignore = "Miri cannot launch a child process or measure resident memory")]
fn graph_memory_reports_follow_worker_ownership() {
    use tsrs_core::arena::GraphArena;
    use tsrs_core::memsplit::graph_stats;

    if !super::isolated::in_child_with_env(
        "arena_test::graph_memory_reports_follow_worker_ownership",
        &[("TSRS_MEM_SPLIT", "1")],
    ) {
        return;
    }
    let graph = GraphArena::<()>::named(4096, "test");
    let first = graph.local();
    first.alloc_slice(&[1u8; 8192]);
    let second_capacity =
        std::thread::scope(|scope| scope.spawn(|| graph.local().allocated_bytes()).join().unwrap());
    let live = graph_stats();
    let report = &live["test"];
    assert_eq!(report.workers, 2);
    assert_eq!(report.chunks, 3);
    assert_eq!(report.capacity, first.allocated_bytes() + second_capacity);
    assert!(report.resident <= report.capacity);
    drop(graph);
    assert!(!graph_stats().contains_key("test"));
}

#[test]
fn the_thread_reuses_a_slab_only_after_its_last_live_chunk() {
    use tsrs_core::arena::Region;

    std::thread::spawn(|| {
        let first = Region::new(4096);
        let start = first.chunks()[0].0;
        let sibling = Region::new(4096);
        let value = sibling.allocator().alloc(23_u64);
        drop(first);
        let another = Region::new(4096);
        assert_ne!(another.chunks()[0].0, start);
        assert_eq!(*value, 23);
        drop(another);
        std::thread::spawn(move || drop(sibling)).join().unwrap();

        let next = Region::new(4096);
        let current = next.chunks()[0].0;
        if poison_mode() {
            assert_ne!(current, start);
        } else {
            assert_eq!(current, start);
        }
        next.retire_on_free();
        drop(next);
        let last = Region::new(4096);
        assert_ne!(last.chunks()[0].0, current);
    })
    .join()
    .unwrap();
}

#[test]
fn owning_batches_preserves_the_backing_allocation_and_drop_order() {
    use std::sync::Mutex;
    use tsrs_core::arena::RecordArena;

    struct Item<'a>(&'a Mutex<Vec<usize>>, usize);
    impl Drop for Item<'_> {
        fn drop(&mut self) {
            self.0.lock().unwrap().push(self.1);
        }
    }
    let log = Mutex::new(Vec::new());
    let batch = vec![Item(&log, 2), Item(&log, 3)];
    let buffer = batch.as_ptr();
    {
        let records = RecordArena::new(4096);
        let saved = records.alloc_vec(batch);
        let _one = records.alloc_vec(vec![Item(&log, 0)]);
        let _second = records.alloc(Item(&log, 1));
        assert_eq!(saved.as_ptr(), buffer);
        assert_eq!(saved[1].1, 3);
        assert!(log.lock().unwrap().is_empty());
    }
    assert_eq!(*log.lock().unwrap(), [0, 1, 2, 3]);
}

#[test]
fn cloned_slots_are_in_the_graph_and_independent_of_the_input() {
    use std::cell::Cell;
    use tsrs_core::arena::RecordArena;

    let records = RecordArena::<Cell<u32>>::new(4096);
    let writer = records.writer();
    assert_eq!(writer.alloc_slice_clone(&[]), []);
    let input = [Cell::new(11), Cell::new(17)];
    let slots = writer.alloc_slice_clone(&input);
    assert!(records.contains(slots.as_ptr().addr()));
    assert!(records.contains(std::ptr::from_ref(&slots[1]).addr()));
    slots[0].set(19);
    input[1].set(23);
    let _growth = records.alloc_slice(&[0u8; 8192]);
    assert_eq!((slots[0].get(), slots[1].get()), (19, 17));
    assert_eq!((input[0].get(), input[1].get()), (11, 23));
}

#[test]
fn cloned_slots_release_the_last_values_in_the_graph() {
    use std::cell::RefCell;
    use std::sync::Arc;
    use tsrs_core::arena::RecordArena;

    let first = Arc::new(());
    let replacement = Arc::new(());
    {
        let records = RecordArena::new(4096);
        let input = [RefCell::new(Some(Arc::clone(&first))), RefCell::default()];
        let slots = records.writer().alloc_slice_clone(&input);
        drop(input);
        assert_eq!(Arc::strong_count(&first), 2);
        for slot in slots {
            *slot.borrow_mut() = Some(Arc::clone(&replacement));
        }
        assert_eq!(Arc::strong_count(&first), 1);
        assert_eq!(Arc::strong_count(&replacement), 3);
    }
    assert_eq!(Arc::strong_count(&replacement), 1);
}

#[test]
fn cloned_slots_register_only_after_all_clones_succeed() {
    use std::sync::Mutex;
    use tsrs_core::arena::RecordArena;

    struct Slot<'a> {
        log: &'a Mutex<Vec<usize>>,
        id: usize,
        copied: bool,
    }

    impl Clone for Slot<'_> {
        fn clone(&self) -> Self {
            assert_ne!(self.id, 2, "incomplete batch");
            Self { log: self.log, id: self.id, copied: true }
        }
    }

    impl Drop for Slot<'_> {
        fn drop(&mut self) {
            if self.copied {
                self.log.lock().unwrap().push(self.id);
            }
        }
    }

    let log = Mutex::new(Vec::new());
    {
        let records = RecordArena::new(4096);
        let writer = records.writer();
        let slot = |id| Slot { log: &log, id, copied: false };
        let _before = writer.alloc_slice_clone(&[slot(3), slot(4)]);
        let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            writer.alloc_slice_clone(&[slot(0), slot(1), slot(2)]);
        }));
        assert!(error.is_err());
        assert_eq!(*log.lock().unwrap(), [0, 1]);
        let _after = writer.alloc_slice_clone(&[slot(5)]);
    }
    assert_eq!(*log.lock().unwrap(), [0, 1, 5, 3, 4]);
}

#[test]
fn typed_batches_transfer_only_unwritten_slots_between_workers() {
    use std::sync::atomic::{AtomicU32, Ordering};
    use tsrs_core::arena::{GraphArena, RecordBatch};

    let graph = GraphArena::<AtomicU32>::new(4096);
    let batch = RecordBatch::default();
    let first = batch.alloc(AtomicU32::new(0), || graph.writer());
    let last = std::thread::scope(|scope| {
        let owner = &graph;
        let worker = scope.spawn(move || {
            // The first worker already reserved a tail. Refill only after
            // publishing more entries, without invalidating earlier ones.
            let next = batch.alloc(AtomicU32::new(1), || panic!("unexpected refill"));
            let mut last = next;
            for n in 2..=128 {
                last = batch.alloc(AtomicU32::new(n), || owner.writer());
            }
            assert_eq!(next.load(Ordering::Relaxed), 1);
            last
        });
        first.store(42, Ordering::Relaxed);
        worker.join().unwrap()
    });
    assert_ne!(first.key(), last.key());
    assert_eq!(first.load(Ordering::Relaxed), 42);
    assert_eq!(last.load(Ordering::Relaxed), 128);
}

#[test]
fn typed_batches_keep_destructors_with_the_graph() {
    use std::sync::Arc;
    use tsrs_core::arena::{GraphArena, RecordBatch};

    let marker = Arc::new(());
    {
        let graph = GraphArena::new(4096);
        let saved = {
            let batch = RecordBatch::default();
            let _first = batch.alloc(Arc::clone(&marker), || graph.writer());
            batch.alloc(Arc::clone(&marker), || graph.writer())
        };
        assert!(Arc::ptr_eq(&marker, &saved));
        assert_eq!(Arc::strong_count(&marker), 3);
    }
    assert_eq!(Arc::strong_count(&marker), 1);
}

#[test]
fn packed_slices_do_not_overlap_records_across_chunk_boundaries() {
    use tsrs_core::arena::RecordArena;

    #[repr(align(64))]
    struct Aligned(u32);

    let records = RecordArena::<()>::new(4096);
    let initial = records.allocated_bytes();
    let mut stored = Vec::new();
    let mut total = 0;
    for n in 0..64_u8 {
        let len = usize::from(n % 7) * 23 + 1;
        let bytes = records.alloc_slice(&[n; 139][..len]);
        let halves = records.alloc_slice(&[u16::from(n); 3]);
        let words = records.alloc_slice(&[u32::from(n); 5]);
        let single = records.alloc_slice(&[u32::from(n)]);
        let aligned = records.alloc_dropless(Aligned(u32::from(n)));
        assert!(aligned.addr().is_multiple_of(align_of::<Aligned>()));
        total += len
            + size_of_val(halves)
            + size_of_val(words)
            + size_of::<Aligned>()
            + size_of_val(single);
        stored.push((n, bytes, halves, words, single, aligned));
    }
    let text = records.alloc_str(&"z".repeat(8193));
    assert!(records.allocated_bytes() > initial);
    assert!(records.used_bytes() >= total + text.len());
    assert!(records.used_bytes() <= records.allocated_bytes());
    for (n, bytes, halves, words, single, aligned) in stored {
        assert!(records.contains(bytes.as_ptr().addr()));
        assert!(records.contains(words.as_ptr().addr() + size_of_val(words) - 1));
        assert!(records.contains(aligned.addr()));
        assert!(bytes.iter().all(|&byte| byte == n));
        assert_eq!(halves, &[u16::from(n); 3]);
        assert_eq!(words, &[u32::from(n); 5]);
        assert!(records.contains(single.as_ptr().addr()));
        assert_eq!(single, &[u32::from(n)]);
        assert_eq!(aligned.0, u32::from(n));
    }
    assert!(text.bytes().all(|b| b == b'z'));
}

#[test]
fn packed_slices_keep_their_storage_after_trim_and_growth() {
    let region = tsrs_core::arena::Region::new(4096);
    let first = region.allocator().alloc_slice(&[1_u32, 2, 3]);
    region.trim();
    let record = region.allocator().alloc(7_u64);
    let growth = region.allocator().alloc_slice(&[8_u8; 8192]);
    assert!(region.chunks().len() > 1);
    let used = region.used_bytes();
    let single = region.allocator().alloc_slice(&[4_u32]);
    assert!(region.used_bytes() >= used + size_of_val(single));
    let next = region.allocator().alloc_slice(&[5_u32]);
    assert_eq!(first, &[1, 2, 3]);
    assert_eq!(single, &[4]);
    assert_eq!(next, &[5]);
    assert_eq!(*record, 7);
    assert!(growth.iter().all(|&b| b == 8));
}

// One watch generation includes configuration, file and checker storage.
// Worker arenas can grow independently while the driver is between edits.
#[test]
fn graph_capacity_counts_every_worker_and_growth_once() {
    use tsrs_core::arena::{GraphArena, GraphBuffer, GraphCapacity};

    let capacity = GraphCapacity::default();
    let mut files = GraphArena::<u32>::new(4096);
    let mut checker = GraphArena::<u32>::new(4096);
    files.count_chunks(&capacity);
    checker.count_chunks(&capacity);
    assert_eq!(capacity.bytes(), 0);

    let _first = files.writer().alloc(1);
    let initial = files.local().allocated_bytes();
    assert_eq!(capacity.bytes(), initial);
    let _second = files.writer().alloc(2);
    assert_eq!(capacity.bytes(), initial);

    let worker = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let _symbol = files.writer().alloc(3);
                let arena = checker.local();
                let bytes = arena.allocated_bytes();
                let data = arena.alloc_slice(&vec![42_u8; bytes + 1]);
                assert_eq!(data[bytes], 42);
                assert!(arena.allocated_bytes() > bytes);
                files.local().allocated_bytes() + arena.allocated_bytes()
            })
            .join()
            .unwrap()
    });
    assert_eq!(capacity.bytes(), initial + worker);

    // A shared buffer can outlive several measured graphs. Only the
    // graph's private records belong to this generation.
    let buffer = GraphBuffer::new(4096);
    let mut buffered = buffer.graph::<String>();
    buffered.count_chunks(&capacity);
    let _shared = buffered.local().alloc_copy(123);
    assert_eq!(capacity.bytes(), initial + worker);
    let _private = buffered.writer().alloc(String::from("private"));
    assert!(capacity.bytes() > initial + worker);
}

#[test]
fn graph_links_start_empty_and_copy_only_present_entries() {
    use tsrs_core::P;
    use tsrs_core::arena::RecordArena;
    use tsrs_core::sharedgraph::OvCell;
    let owners = RecordArena::<u32>::new(4096);
    let a = owners.writer().alloc(1);
    let b = owners.writer().alloc(2);
    let storage = RecordArena::<OvCell<Option<P<'_, u32>>>>::new(4096);
    let writer = storage.writer();
    assert!(writer.alloc_empty_slots(0).is_empty());
    let slots = writer.alloc_empty_slots(5);
    assert!(storage.contains(slots.as_ptr().addr()));
    assert!(slots.iter().all(|slot| slot.get().is_none()));
    assert_eq!(writer.collect_links(slots), []);
    slots[1].set(Some(b));
    slots[3].set(Some(a));
    let compact = writer.collect_links(slots);
    let _growth = writer.alloc_empty_slots(8192);
    slots[0].set(Some(a));
    slots[2].set(Some(b));
    slots[4].set(Some(a));
    assert_eq!(compact, &[b, a]);
    assert_eq!(writer.collect_links(slots), &[a, b, b, a, a]);
    assert!(storage.contains(compact.as_ptr().addr()));
}

#[test]
fn short_pointer_lists_can_change_length_without_moving_the_elements() {
    use tsrs_core::arena::RecordArena;
    use tsrs_core::ptr::ShortPointerList;
    let db = RecordArena::<usize>::new(4096);
    let writer = db.writer();
    let pointers = [writer.alloc(1), writer.alloc(2), writer.alloc(3), writer.alloc(4)];
    let initial = &pointers[..2];
    let list = ShortPointerList::new(initial);
    let pair = list.get();
    for v in [&pointers[1..], &pointers[3..], &pointers[..], &pointers[..2]] {
        list.set(v);
        assert!(std::ptr::eq(list.get(), v));
        assert!(std::ptr::eq(pair, initial));
    }
    assert_eq!(std::mem::size_of_val(&list), std::mem::size_of::<usize>());
}

#[test]
fn sparse_link_pairs_preserve_both_graphs_and_clear_independently() {
    use tsrs_core::{P, arena::GraphArena, ptr::SparsePair};
    let files = GraphArena::<()>::new(4096);
    let symbol = P::new(&files, 17_u32);
    let checker = GraphArena::<()>::new(4096);
    let alias = P::new(&checker, 23_u64);
    let pair = SparsePair::default();
    assert!(pair.first().is_none());
    assert!(pair.second().is_none());
    for (first, second) in [
        (Some(symbol), None),
        (Some(symbol), Some(alias)),
        (None, Some(alias)),
        (Some(symbol), Some(alias)),
        (Some(symbol), None),
        (None, None),
    ] {
        pair.set(&checker, first, second);
        assert_eq!(pair.first(), first);
        assert_eq!(pair.second(), second);
    }
}

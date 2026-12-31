use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tsrs_checker::Checker;
use tsrs_compiler::{Context, Program, ProgramOptions, new_compiler_host, new_program};
use tsrs_core::sharedgraph::{enter_overlay, frozen, set_seed_thread};
use tsrs_core::{CompilerOptions, P, Tristate, tspath};
use tsrs_tsoptions::new_parsed_command_line;
use tsrs_vfs::vfstest;

fn in_child(test: &str) -> bool {
    tsrs_core::sharedgraph::COMPILED_IN
        && !tsrs_core::NO_THREADS
        && super::isolated::in_child(
            test,
            &[("TSRS_SHARED_GRAPH", "1"), ("TSRS_SHARED_GRAPH_SEED_PERCENT", "100")],
        )
}

fn bind_program<'db, const N: usize>(
    db: tsrs_compiler::ProgramDb<'db>,
    ctx: &Context,
    files: [(&str, &str); N],
) -> Arc<Program<'db>> {
    let config = new_parsed_command_line(
        P::new_owned(
            db,
            CompilerOptions {
                no_lib: Tristate::True,
                checkers: Some(2),
                types: Some(Vec::new()),
                ..Default::default()
            },
        ),
        files.iter().map(|(path, _)| (*path).to_string()).collect(),
        Vec::new(),
        tspath::ComparePathsOptions::default(),
    );
    let host =
        new_compiler_host(db, "/", Arc::new(vfstest::from_map(files, true)), "", None, None, None);
    let mut options = ProgramOptions::new(db.store_config(config), host);
    options.single_threaded = Tristate::False;
    let program = new_program(db, ctx, options).unwrap();
    program.bind_source_files();
    program
}

#[test]
fn checker_forks_share_a_frozen_seed() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    if !in_child("sharedgraph_test::checker_forks_share_a_frozen_seed") {
        return;
    }
    let files = [
        ("/seed.ts", "const seed = 'seed';"),
        ("/defs.ts", "type Wrap<T> = { [K in keyof T]: { value: T[K] } };"),
        ("/data.ts", "interface Row { name: 'x' | 'y'; id: number }"),
        ("/a.ts", "const a: Wrap<Row> = { name: { value: 'x' }, id: { value: 1 } };"),
        ("/b.ts", "const b: Wrap<Row> = { name: { value: 'y' }, id: { value: 2 } };"),
    ];
    let ctx = Context::default();
    let program = bind_program(db, &ctx, files);
    for _ in 0..2 {
        let diagnostics = program.get_semantic_diagnostics(&ctx, None);
        assert_eq!(diagnostics, []);
        assert!(tsrs_core::sharedgraph::any_frozen());
        let forks = AtomicUsize::new(0);
        program.for_each_checker_parallel(|index, checker| {
            assert!(checker.is_fork);
            let shared = checker.get_string_literal_type_exported("seed");
            assert!(frozen(shared.get()));
            let local = checker.get_string_literal_type_exported(&format!("fork-{index}"));
            assert!(!frozen(local.get()));
            forks.fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!(forks.load(Ordering::Relaxed), 2);
    }
}

#[test]
fn lazy_member_slots_are_local_to_each_fork() {
    fn run<'db>(db: tsrs_compiler::ProgramDb<'db>) {
        if !in_child("sharedgraph_test::lazy_member_slots_are_local_to_each_fork") {
            return;
        }
        let files = [(
            "/pair.ts",
            "interface Pair<T> { (arg: T): void; ready: T; pending: T }
         declare const pair: Pair<string>;
         interface Empty<T> {}
         declare const empty: Empty<string>;
         interface Many<T> {
             a: T; b: T; c: T; d: T; e: T; f: T; g: T; h: T;
             i: T; j: T; k: T; l: T; m: T; n: T; o: T; p: T;
             q: T; r: T; s: T; t: T; u: T; v: T; w: T; x: T;
         }
         declare const many: Many<number>;",
        )];
        let program = bind_program(db, &Context::default(), files);
        let file = program.get_source_file("/pair.ts").unwrap();
        let annotation = |i: usize| {
            file.statements().nodes()[i]
                .as_variable_statement()
                .declaration_list
                .as_variable_declaration_list()
                .declarations
                .nodes()[0]
                .type_node()
                .unwrap()
        };

        // Resolve just one member so the seed owns a partially filled slot array.
        let region = tsrs_core::arena::Region::new_scratch(1 << 20);
        let (seed, pair, ready, empty, many, last, literal) = {
            let _scope = region.enter();
            set_seed_thread(true);
            let mut seed = tsrs_checker::new_checker(&db.checker, program.checker_host());
            seed.seed_mode = true;
            let _overlay = enter_overlay(&seed.overlay);
            let pair = seed.get_type_from_type_node(annotation(1));
            let ready = seed.get_property_of_type(pair, "ready").unwrap();
            let empty = seed.get_type_from_type_node(annotation(3));
            let many = seed.get_type_from_type_node(annotation(5));
            let last = seed.get_property_of_type(many, "x").unwrap();
            assert_eq!(seed.get_properties_of_type(empty), []);
            let literal = seed.get_string_literal_type_exported("fork-local freshness");
            assert_eq!(literal.as_literal_type().fresh_type(), None);
            seed.seed_mode = false;
            set_seed_thread(false);
            (seed, pair, ready, empty, many, last, literal)
        };
        drop(region);
        let mut seed = seed.freeze_seed();
        assert!(frozen(pair.get()));
        assert!(frozen(ready.get()));

        let lookup = |fork: &mut Checker<'db, 'db>| {
            let _overlay = enter_overlay(&fork.overlay);
            assert_eq!(fork.get_property_of_type(pair, "ready"), Some(ready));
            let pending = fork.get_property_of_type(pair, "pending").unwrap();
            assert!(!frozen(pending.get()));
            // The call signature already needed a record in the seed, but the
            // completed property list belongs to this fork.
            let properties = fork.get_properties_of_type(pair);
            assert_eq!(properties.len(), 2);
            assert!(properties.contains(&ready));
            assert!(properties.contains(&pending));
            assert!(std::ptr::eq(properties, fork.get_properties_of_type(pair)));
            assert_eq!(fork.get_properties_of_type(empty), []);

            // The seed owns a sparse cache. Resolve two more entries, then
            // promote it on the fourth lookup, independently in each fork.
            assert_eq!(fork.get_property_of_type(many, "x"), Some(last));
            let middle = fork.get_property_of_type(many, "j").unwrap();
            let first = fork.get_property_of_type(many, "a").unwrap();
            assert_eq!(fork.get_property_of_type(many, "j"), Some(middle));
            let fourth = fork.get_property_of_type(many, "p").unwrap();
            let all = fork.get_properties_of_type(many);
            assert_eq!(all.len(), 24);
            assert_eq!([all[0], all[9], all[15], all[23]], [first, middle, fourth, last]);
            (pending, middle, first, fourth)
        };
        let mut first = Checker::fork(&mut seed);
        let mut second = Checker::fork(&mut seed);
        let a = lookup(&mut first);
        let b = lookup(&mut second);
        assert_ne!(a.0, b.0);
        assert_ne!(a.1, b.1);
        assert_ne!(a.2, b.2);
        assert_ne!(a.3, b.3);
        assert_eq!(lookup(&mut first), a);
        assert_eq!(lookup(&mut second), b);

        // Both forks borrow the same literal value. Each overlay must keep
        // its own cached fresh type, even when accessed from the fresh header.
        assert!(frozen(literal.get()));
        let get_fresh = |fork: &mut Checker<'db, 'db>| {
            let _overlay = enter_overlay(&fork.overlay);
            let fresh = fork.get_fresh_type_of_literal_type(literal);
            assert!(!frozen(fresh.get()));
            assert_eq!(fresh.as_literal_type().regular_type(), Some(literal));
            assert_eq!(fresh.as_literal_type().fresh_type(), Some(fresh));
            assert_eq!(literal.as_literal_type().fresh_type(), Some(fresh));
            fresh
        };
        let left = get_fresh(&mut first);
        let right = get_fresh(&mut second);
        assert_ne!(left, right);
        assert_eq!(get_fresh(&mut first), left);
        assert_eq!(get_fresh(&mut second), right);
    }
    let config_storage = tsrs_compiler::ConfigStorage::new();
    run(&tsrs_compiler::ProgramStorage::new(&config_storage));
}

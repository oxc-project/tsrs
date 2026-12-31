// checker_test.go (the getTypeAtLocation tests; the checker crate cannot build a program in its own tests).

use std::sync::Arc;

use tsrs_ast as ast;
use tsrs_core::P;
use tsrs_tsoptions::{self as tsoptions, ParseConfigHost};
use tsrs_vfs::{FS, bundled, vfstest};

use tsrs_compiler::{Context, ProgramOptions, new_compiler_host, new_program};

struct ParseConfigHostImpl {
    fs: Arc<dyn FS>,
}

impl ParseConfigHost for ParseConfigHostImpl {
    fn fs(&self) -> &dyn FS {
        &*self.fs
    }
    fn get_current_directory(&self) -> &'static str {
        "/"
    }
}

fn checker_program<'db>(
    db: tsrs_compiler::ProgramDb<'db>,
    source: &str,
) -> Arc<tsrs_compiler::Program<'db>> {
    use crate::program_test::{config_for, host_for};

    let files = [
        ("/src/tsconfig.json", r#"{"compilerOptions":{"noLib":true},"files":["a.ts"]}"#),
        ("/src/a.ts", source),
    ];
    let mut options = ProgramOptions::new(config_for(db, &files), host_for(db, &files));
    options.checker_regions = true;
    options.single_threaded = tsrs_core::Tristate::True;
    new_program(db, &Context::default(), options).unwrap()
}

// A watch can replace a module and drop its checker while the unedited
// library files still belong to this graph. Exercise both checker lifetimes.
#[test]
fn watch_edits_share_bound_libraries_between_distinct_checkers() {
    use crate::program_test::{config_for, host_for};
    use tsrs_compiler::checkerpool::LocalChecker;

    if !bundled::EMBEDDED
        || tsrs_core::sharedgraph::COMPILED_IN
        || tsrs_core::ptr::shared_check::enabled()
        || !super::isolated::in_child(
            "checker_test::watch_edits_share_bound_libraries_between_distinct_checkers",
            &[("TSRS_LAZY_DTS", "1")],
        )
    {
        return;
    }

    let config = tsrs_compiler::ConfigStorage::new();
    let mut graph = tsrs_compiler::ProgramStorage::new(&config);
    graph.watch_libraries = tsrs_compiler::WatchLibraries::enabled();
    let db = &graph;
    let ctx = Context::default();
    let files = [
        (
            "/src/tsconfig.json",
            r#"{"compilerOptions":{"noEmit":true,"strict":true,"types":[]},"files":["a.ts"]}"#,
        ),
        ("/src/a.ts", "export const n: number = [42][0];"),
    ];
    let fs = Arc::new(bundled::wrap_fs(Arc::new(vfstest::from_map(files, true))));
    let host = new_compiler_host(db, "/", fs, &bundled::lib_path(), None, None, None);
    let mut options = ProgramOptions::new(config_for(db, &files), host);
    options.single_threaded = tsrs_core::Tristate::True;
    let first = new_program(db, &ctx, options).unwrap();
    let file = first.get_source_file("/src/a.ts").unwrap();
    assert_eq!(first.get_semantic_diagnostics(&ctx, Some(file)), []);
    let (owner, global) = first.with_type_checker(&ctx, Some(file), |c| {
        let symbol =
            c.get_global_symbol_exported("globalThis", ast::SymbolFlags::Value, None).unwrap();
        (c.owner_id(), symbol)
    });

    let edited = [files[0], ("/src/a.ts", "export const n: number = ['text'][0];")];
    let (next, changed, reused) =
        first.reuse_program(file.path(), host_for(db, &edited), None, None);
    assert!(reused);
    let next = next.unwrap();
    let diagnostics = next.get_semantic_diagnostics(&ctx, Some(changed.unwrap()));
    assert_eq!(diagnostics.iter().map(|d| d.code()).collect::<Vec<_>>(), [2322]);
    LocalChecker::new(&next).with(|c| {
        assert_ne!(owner, c.owner_id());
        let symbol =
            c.get_global_symbol_exported("globalThis", ast::SymbolFlags::Value, None).unwrap();
        assert_eq!(symbol, global);
    });
}

#[test]
fn shared_results_follow_the_last_checker_of_each_program_version() {
    use tsrs_checker::{Checker, new_checker};
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    if !super::isolated::in_child(
        "checker_test::shared_results_follow_the_last_checker_of_each_program_version",
        &[("TSRS_SHARED_RESULTS", "1")],
    ) {
        return;
    }
    tsrs_core::compat::set_go_compatible_history(false);

    let first = checker_program(db, "export const a = 1");
    let second = checker_program(db, "export const a = 'two'");
    let a = first.checker_host();
    let b = second.checker_host();
    let count = |host: &dyn tsrs_checker::Program| host.shared_results().unwrap().active_checkers();
    Checker::note_shared_results_checker_count(a.as_ref(), 2);
    Checker::note_shared_results_checker_count(b.as_ref(), 2);
    let left = new_checker(&db.checker, Arc::clone(&a));
    let right = new_checker(&db.checker, first.checker_host());
    let other = new_checker(&db.checker, Arc::clone(&b));
    assert_eq!((count(a.as_ref()), count(b.as_ref())), (2, 1));
    drop(left);
    assert_eq!(count(a.as_ref()), 1);
    drop(right);
    assert_eq!((count(a.as_ref()), count(b.as_ref())), (0, 1));
    Checker::note_shared_results_checker_count(a.as_ref(), 1);
    let _single = new_checker(&db.checker, Arc::clone(&a));
    assert_eq!(count(a.as_ref()), 0);
    drop(other);
    assert_eq!(count(b.as_ref()), 0);
}

#[test]
fn checker_records_drop_between_batches_while_diagnostics_retain_their_file() {
    let config = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config);
    let source = "interface Array<T> {}
interface Boolean {}
interface CallableFunction {}
interface Function {}
interface IArguments {}
interface NewableFunction {}
interface Number {}
interface Object {}
interface RegExp {}
interface String { readonly length: number }
const value: number = 'bad';";
    let program = checker_program(db, source);
    let file = program.get_source_file("/src/a.ts").unwrap();
    let ctx = Context::default();
    let check = || {
        let storage = tsrs_checker::CheckerStorage::new(&config);
        let mut checker = tsrs_checker::new_checker(&storage, program.checker_host());
        let result = program.get_semantic_diagnostics_with_checker(&ctx, &mut checker, file);
        let records = checker.db.local_records();
        let string = checker.get_string_type();
        let properties = checker.get_properties_of_type(string);
        assert!(records.contains(string.addr()));
        assert_eq!(properties[0].name(), "length");
        assert!(records.contains(properties.as_ptr().addr()));
        assert!(!records.contains(file.addr()));
        assert!(records.allocated_bytes() >= records.used_bytes());
        let marker = Arc::new(());
        let released = Arc::downgrade(&marker);
        let _ = records.alloc_owned(marker);
        (result, released)
    };
    let (first, released) = check();
    assert!(released.upgrade().is_none());
    let (next, released) = check();
    assert!(released.upgrade().is_none());
    for diagnostics in [first, next] {
        assert_eq!(diagnostics.len(), 1);
        let report = diagnostics[0];
        assert_eq!(report.file(), Some(file));
        assert_eq!(report.code(), 2322);
        assert_eq!(report.pos(), file.text().find("value").map(|pos| pos as u32));
    }
}

#[test]
fn checker_moved_out_of_a_pool_retains_its_region_until_drop() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let program = checker_program(db, "export const a = 1");
    let owner = Arc::downgrade(&program);
    let mut moved = tsrs_checker::new_checker(&db.checker, program.checker_host());
    let mut lease = program.get_type_checker(&Context::default());
    let region = tsrs_core::arena::current_region().unwrap().weak();
    let id = lease.owner_id();
    std::mem::swap(&mut *lease, &mut *moved);
    drop(lease);
    drop(program);

    assert!(owner.upgrade().is_none(), "the moved checker retained its pool");
    assert!(region.upgrade().is_some(), "the pool freed the moved checker's records");
    assert_eq!(moved.owner_id(), id);
    let string = moved.get_string_type();
    assert_eq!(moved.type_to_string_exported(string), "string");
    drop(moved);
    assert!(region.upgrade().is_none(), "the checker leaked its region");
}

#[test]
fn forks_keep_the_seed_and_diagnostics_alive_without_keeping_sibling_regions() {
    fn run<'db>(db: tsrs_compiler::ProgramDb<'db>) {
        use tsrs_core::arena::Region;

        let program = checker_program(db, "export const a = 1");
        let (mut seed, records, diagnostics) = {
            let records = Region::new_scratch(1 << 20);
            let diagnostics = Region::new_scratch(64 << 10);
            let _scope = records.enter_scratch();
            let _route = diagnostics.route_diagnostics();
            let seed = tsrs_checker::new_checker(&db.checker, program.checker_host());
            (seed, records.weak(), diagnostics.weak())
        };
        assert!(records.upgrade().is_some());
        assert!(diagnostics.upgrade().is_some());
        let fork = |seed: &mut tsrs_checker::Checker<'db, 'db>| {
            let local = Region::new_scratch(64 << 10);
            let _scope = local.enter_scratch();
            (tsrs_checker::Checker::fork(seed), local.weak())
        };
        let (first, first_local) = fork(&mut seed);
        let (mut second, second_local) = fork(&mut seed);
        drop(seed);
        assert!(first_local.upgrade().is_some());
        drop(first);
        assert!(first_local.upgrade().is_none());
        assert!(second_local.upgrade().is_some());
        assert!(records.upgrade().is_some());
        assert!(diagnostics.upgrade().is_some());
        let number = second.get_number_type();
        assert_eq!(second.type_to_string_exported(number), "number");
        drop(second);
        assert!(second_local.upgrade().is_none());
        assert!(records.upgrade().is_none());
        assert!(diagnostics.upgrade().is_none());
    }
    let config_storage = tsrs_compiler::ConfigStorage::new();
    run(&tsrs_compiler::ProgramStorage::new(&config_storage));
}

#[test]
fn checker_slot_restores_the_outer_checker_after_nested_visits() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let first = checker_program(db, "export const a = 1");
    let second = checker_program(db, "export const b = 2");
    let ctx = Context::default();
    let mut outer = first.get_type_checker(&ctx);
    let mut inner = second.get_type_checker(&ctx);
    let (outer_id, inner_id) = (outer.owner_id(), inner.owner_id());
    assert_ne!(outer_id, inner_id);
    let slot = tsrs_checker::CheckerSlot::default();
    let other = tsrs_checker::CheckerSlot::default();
    slot.lend(outer.pooled(), || {
        slot.with(|c| {
            let id = slot.lend(c, || slot.with(|nested| nested.owner_id()));
            assert_eq!(id, outer_id);
            assert_eq!(c.owner_id(), outer_id);
        });
        assert_eq!(slot.lend(inner.pooled(), || slot.with(|c| c.owner_id())), inner_id);
        assert_eq!(slot.with(|c| c.owner_id()), outer_id);
        assert_eq!(other.lend(inner.pooled(), || other.with(|c| c.owner_id())), inner_id);
        assert_eq!(slot.with(|c| c.owner_id()), outer_id);
    });
}

#[cfg(panic = "unwind")]
#[test]
fn checker_slot_recovers_from_reentry_and_unwinds_a_failed_lend() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let program = checker_program(db, "export const a = 1");
    let mut checker = program.get_type_checker(&Context::default());
    let id = checker.owner_id();
    let slot = tsrs_checker::CheckerSlot::default();
    let other = tsrs_checker::CheckerSlot::default();
    slot.lend(checker.pooled(), || {
        assert!(catch_unwind(AssertUnwindSafe(|| other.with(|_| ()))).is_err());
        assert!(catch_unwind(AssertUnwindSafe(|| slot.with(|_| slot.with(|_| ())))).is_err());
        assert!(
            catch_unwind(AssertUnwindSafe(|| slot.with(|_| panic!("callback aborted")))).is_err()
        );
        assert_eq!(slot.with(|c| c.owner_id()), id);
    });

    let second = checker_program(db, "export const b = 2");
    let mut inner = second.get_type_checker(&Context::default());
    slot.lend(checker.pooled(), || {
        other.lend(inner.pooled(), || {
            assert!(catch_unwind(AssertUnwindSafe(|| slot.with(|_| ()))).is_err());
        });
        assert_eq!(slot.with(|c| c.owner_id()), id);
    });
    let failed = catch_unwind(AssertUnwindSafe(|| {
        slot.lend(checker.pooled(), || panic!("visit aborted"));
    }));
    assert!(failed.is_err());
    assert!(catch_unwind(AssertUnwindSafe(|| slot.with(|_| ()))).is_err());
    assert_eq!(slot.lend(checker.pooled(), || slot.with(|c| c.owner_id())), id);
}

#[test]
fn synthesized_imports_are_shared_only_during_one_transform() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);
    let program = checker_program(db, "export const a = 1");
    let mut checker = program.get_type_checker(&Context::default());
    let context = tsrs_printer::new_emit_context(db);
    let name = context.factory.new_identifier("jsx");
    let outer = context.factory.new_identifier("outer");
    let inner = context.factory.new_identifier("inner");
    let first = checker.new_emit_resolver(std::rc::Rc::clone(&context));
    let second = checker.new_emit_resolver(context);
    assert!(!ast::is_parse_tree_node(name));
    let slot = first.checker_slot();
    slot.lend_for_emit(checker.pooled(), || {
        slot.with(|c| first.set_referenced_import_declaration(c, name, outer));
        slot.with(|c| {
            assert_eq!(second.get_referenced_import_declaration(c, name), Some(outer));
            let nested = second.checker_slot();
            let failed = catch_unwind(AssertUnwindSafe(|| {
                nested.lend_for_emit(c, || {
                    nested.with(|c| {
                        assert_eq!(second.get_referenced_import_declaration(c, name), None);
                        second.set_referenced_import_declaration(c, name, inner);
                        assert_eq!(first.get_referenced_import_declaration(c, name), Some(inner));
                    });
                    panic!("interrupted transform");
                });
            }));
            let panic = failed.unwrap_err();
            assert_eq!(panic.downcast_ref::<&str>(), Some(&"interrupted transform"));
            assert_eq!(first.get_referenced_import_declaration(c, name), Some(outer));
        });
    });
    assert_eq!(first.get_referenced_import_declaration(&mut checker, name), None);
}

#[test]
fn deferred_conditional_keeps_its_mapper_across_shorter_instantiations() {
    fn run<'db>(db: tsrs_compiler::ProgramDb<'db>) {
        let program = checker_program(
            db,
            "type Pair<T, A> = T extends string ? A : number;
         type Triple<T, A, B> = T extends number ? A : B;
         type Quad<T, U, A, B> = T extends U ? A : B;
         type Deferred<T> = Quad<T, boolean, string, number>;
         type First = Pair<string, number>;
         type Second = Triple<string, number, string>;
         type Third = Quad<string, string, number, string>;",
        );
        let mut checker = program.get_type_checker(&Context::default());
        let locals = program.get_source_file("/src/a.ts").unwrap().locals().unwrap();
        let resolve = |checker: &mut tsrs_checker::Checker<'db, 'db>, name| {
            checker.get_declared_type_of_symbol_exported(locals.lookup(name).unwrap())
        };
        let deferred = resolve(&mut checker, "Deferred");
        assert_eq!(resolve(&mut checker, "First"), checker.get_number_type());
        assert_eq!(resolve(&mut checker, "Second"), checker.get_string_type());
        assert_eq!(resolve(&mut checker, "Third"), checker.get_number_type());
        assert_eq!(checker.get_true_type_of_conditional_type(deferred), checker.get_string_type());
        assert_eq!(checker.get_false_type_of_conditional_type(deferred), checker.get_number_type());
    }
    let config_storage = tsrs_compiler::ConfigStorage::new();
    run(&tsrs_compiler::ProgramStorage::new(&config_storage));
}

#[test]
fn signature_predicates_do_not_alias_across_checker_local_ids() {
    fn run<'db>(db: tsrs_compiler::ProgramDb<'db>) {
        let plain = checker_program(db, "declare function guard(x: unknown): boolean");
        let narrowing = checker_program(db, "declare function guard(x: unknown): x is string");
        let first = |program: &tsrs_compiler::Program<'db>| {
            program.get_source_file("/src/a.ts").unwrap().statements().nodes()[0]
        };
        let ctx = Context::default();
        let mut plain_checker = plain.get_type_checker(&ctx);
        let plain_sig = plain_checker.get_signature_from_declaration_exported(first(&plain));
        let mut checker = narrowing.get_type_checker(&ctx);
        let guard_sig = checker.get_signature_from_declaration_exported(first(&narrowing));
        assert_eq!(plain_sig.id(), guard_sig.id());
        assert_ne!(plain_sig, guard_sig);
        assert!(checker.get_type_predicate_of_signature_exported(plain_sig).is_none());
        assert!(checker.get_type_predicate_of_signature_exported(guard_sig).is_some());
        assert!(checker.get_type_predicate_of_signature_exported(plain_sig).is_none());
    }
    let config_storage = tsrs_compiler::ConfigStorage::new();
    run(&tsrs_compiler::ProgramStorage::new(&config_storage));
}

#[test]
fn builder_does_not_retain_the_program() {
    use tsrs_checker::{Flags, InternalFlags, new_node_builder};
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let program = checker_program(db, "export declare const item: string");
    let mut checker = program.get_type_checker(&Context::default());
    let context = tsrs_printer::new_emit_context(db);
    let weak = Arc::downgrade(&program);
    let resolver = checker.new_emit_resolver(context);
    let builder = new_node_builder(&checker, resolver.emit_context());

    let ty = checker.get_string_type();
    let node = builder
        .type_to_type_node(&mut checker, ty, None, Flags::None, InternalFlags::None, None)
        .unwrap();
    assert_eq!(node.kind(), ast::Kind::StringKeyword);
    drop(checker);
    drop(program);
    assert!(weak.upgrade().is_none(), "builder retained the program");
}

#[test]
fn identifier_symbols_are_shared_for_one_builder_request() {
    use std::rc::Rc;
    use tsrs_checker::{Flags, IdentifierSymbols, InternalFlags, new_node_builder_ex};
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let program = checker_program(db, "interface Entry { value: number }");
    let mut checker = program.get_type_checker(&Context::default());
    let file = program.get_source_file("/src/a.ts").unwrap();
    let entry = file.locals().unwrap().lookup("Entry").unwrap();
    let ty = checker.get_declared_type_of_symbol_exported(entry);
    let symbols = IdentifierSymbols::default();
    let weak = Rc::downgrade(&symbols);
    let builder = new_node_builder_ex(&checker, tsrs_printer::new_emit_context(db), Some(&symbols));
    drop(symbols);
    for _ in 0..2 {
        let reference = builder
            .type_to_type_node(
                &mut checker,
                ty,
                Some(file.as_node()),
                Flags::None,
                InternalFlags::None,
                None,
            )
            .unwrap();
        let identifier = reference.as_type_reference_node().type_name();
        let symbols = weak.upgrade().expect("builder lost the request map");
        assert_eq!(symbols.borrow().get(&identifier), Some(&entry));
    }
    drop(builder);
    assert!(weak.upgrade().is_none(), "builder kept the request map alive");
}

#[test]
fn print_cache_follows_the_checkout_thread_and_checker() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let first = checker_program(db, "export declare const item: string");
    let second = checker_program(db, "export declare const item: string");
    let print = |program: &tsrs_compiler::Program| {
        let ctx = Context::default();
        let mut checker = program.get_type_checker(&ctx);
        let t = checker.get_string_type();
        assert_eq!(checker.type_to_string_exported(t), "string");
        assert_eq!(checker.type_to_string_exported(t), "string");
        checker.owner_id()
    };
    let id = print(&first);
    let other = print(&second);
    assert_ne!(id, other);
    assert_eq!(print(&first), id);
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                assert_eq!(print(&first), id);
                assert_eq!(print(&second), other);
            })
            .join()
            .unwrap();
    });
    drop(first);
    assert_eq!(print(&second), other);
}

// checker_test.go:123 TestGetTypeAtLocationOfTypeReferenceName
#[test]
fn get_type_at_location_of_type_reference_name() {
    let config_storage = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config_storage);

    let files = [
        (
            "/foo.ts",
            "interface Foo { a: number }
declare namespace NS { interface Bar { b: string } }
export declare let x: Foo;
export declare let y: NS.Bar;
export declare class C implements NS.Bar { b: string }",
        ),
        (
            "/tsconfig.json",
            r#"
				{
					"compilerOptions": { "strict": true, "noEmit": true },
					"files": ["foo.ts"]
				}
			"#,
        ),
    ];
    let fs: Arc<dyn FS> = Arc::new(bundled::wrap_fs(Arc::new(vfstest::from_map(
        files.iter().map(|&(k, v)| (k, v)),
        false,
    ))));

    let host = new_compiler_host(db, "/", Arc::clone(&fs), &bundled::lib_path(), None, None, None);
    let config_host = &ParseConfigHostImpl { fs };
    let (parsed, errors) = tsoptions::get_parsed_command_line_of_config_file(
        db,
        "/tsconfig.json",
        None,
        None,
        config_host,
        None,
    );
    assert_eq!(errors.len(), 0, "Expected no errors in parsed command line");

    let program = new_program(
        db,
        &Context::default(),
        ProgramOptions::new(db.store_config(parsed.unwrap()), host),
    )
    .unwrap();
    program.bind_source_files();
    let ctx = Context::default();
    let mut c = program.get_type_checker(&ctx);
    let file = program.get_source_file("/foo.ts").unwrap();
    let variable_type_at = |index: usize| -> P<ast::Node> {
        file.statements().nodes()[index]
            .as_variable_statement()
            .declaration_list
            .as_variable_declaration_list()
            .declarations
            .nodes()[0]
            .type_node()
            .unwrap()
    };

    let foo_reference = variable_type_at(2);
    let foo_type = c.get_type_at_location(foo_reference);
    assert_eq!(c.type_to_string_exported(foo_type), "Foo");

    let bar_reference = variable_type_at(3);
    let bar_type = c.get_type_at_location(bar_reference);
    assert!(!tsrs_checker::utilities::is_type_any(Some(bar_type)));

    let implements_name = ast::get_heritage_clause_element_name(
        ast::get_implements_heritage_clause_elements(file.statements().nodes()[4])[0],
    );

    // Names within a type reference should get the declared type of the referenced symbol.
    let cases = [
        (foo_reference.as_type_reference_node().type_name(), foo_type),
        (bar_reference.as_type_reference_node().type_name(), bar_type),
        (bar_reference.as_type_reference_node().type_name().as_qualified_name().right, bar_type),
        (implements_name, bar_type),
        (implements_name.as_qualified_name().right, bar_type),
    ];
    for (node, expected) in cases {
        assert!(
            c.get_type_at_location(node) == expected,
            "Unexpected type for {:?}",
            tsrs_scanner::get_text_of_node(node)
        );
    }
}

#[test]
fn checker_storage_and_retirement_across_diagnostic_passes() {
    use crate::program_test::{config_for, host_for};

    let source = "interface Array<T> {}
interface Boolean {}
interface CallableFunction {}
interface Function {}
interface IArguments {}
interface NewableFunction {}
interface Number {}
interface Object {}
interface RegExp {}
interface String {}
interface Box<T> { value: T }
const bad: Box<number> = { value: 'not a number' };";
    for (extra, incremental, recycling, retire) in [
        (r#""noEmit":true"#, false, false, true),
        (r#""noEmit":true"#, false, true, true),
        (r#""noEmit":true,"incremental":true"#, true, false, true),
        (r#""declaration":true"#, false, false, false),
        (r#""noEmit":true,"declaration":true"#, false, false, false),
    ] {
        let config = tsrs_compiler::ConfigStorage::new();
        let db = &tsrs_compiler::ProgramStorage::new(&config);
        let json = format!(r#"{{"compilerOptions":{{"noLib":true,{extra}}},"files":["a.ts"]}}"#);
        let files = [("/src/tsconfig.json", json.as_str()), ("/src/a.ts", source)];
        let ctx = Context::default();
        let mut options = ProgramOptions::new(config_for(db, &files), host_for(db, &files));
        options.checker_regions = !recycling;
        options.checker_recycling = recycling;
        options.single_threaded = tsrs_core::Tristate::True;
        let program = new_program(db, &ctx, options).unwrap();
        let file = program.get_source_file("/src/a.ts").unwrap();
        let storage = db.checker.local_records();
        let before = storage.used_bytes();
        assert_eq!(program.get_global_diagnostics(&ctx), []);
        let types = program.type_count();
        // A private checker can survive until emit. Direct handles and
        // shared graph forks may return program-lifetime types.
        let private = retire || !tsrs_core::sharedgraph::COMPILED_IN;
        assert_eq!(storage.used_bytes() == before, private, "globals {extra}");
        let reports = if incremental {
            program.get_semantic_diagnostics_for_incremental(&ctx, &[file]).remove(&file).unwrap()
        } else {
            program.get_semantic_diagnostics(&ctx, None)
        };
        assert_eq!(reports.len(), 1, "{extra}");
        assert_eq!(reports[0].code(), 2322);
        assert_eq!(reports[0].file(), Some(file));
        assert!(program.type_count() > types, "{extra}");
        assert_eq!(storage.used_bytes() == before, private, "{extra}");
        if retire {
            let counts =
                || (program.type_count(), program.symbol_count(), program.instantiation_count());
            let checked = counts();
            assert_eq!(program.get_global_diagnostics(&ctx), []);
            assert_eq!(program.with_type_checker(&ctx, Some(file), |c| c.type_count), types as u32);
            assert_eq!(counts(), checked);
            let repeated = program.get_semantic_diagnostics(&ctx, Some(file));
            assert_eq!(repeated.len(), 1);
            assert_eq!(repeated[0].code(), reports[0].code());
            assert_eq!(repeated[0].file(), Some(file));
            assert_eq!(storage.used_bytes(), before);
            let checked = counts();
            // A later direct handle must borrow the program's storage.
            let checker = program.get_type_checker(&ctx);
            assert!(std::ptr::eq(checker.db, &raw const db.checker));
            assert!(storage.used_bytes() > before);
            drop(checker);
            assert_eq!(counts(), checked, "reopened checker {extra}");
        } else {
            let checked = program.type_count();
            assert_eq!(
                program.with_type_checker(&ctx, Some(file), |c| c.type_count as usize),
                checked,
                "preserved for emit {extra}"
            );
            assert_eq!(storage.used_bytes() == before, private, "preserved for emit {extra}");
        }
    }
}

#[test]
fn literal_values_keep_short_and_long_text_after_interning() {
    use tsrs_checker::LiteralValue;
    use tsrs_core::jsnum::PseudoBigInt;
    let config = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config);
    let program = checker_program(db, "export {};");
    program.bind_source_files();
    let mut checker = tsrs_checker::new_checker(&db.checker, program.checker_host());
    for len in [0, 1, 65_534, 65_535, 65_536] {
        let text = "6".repeat(len);
        let string = checker.get_string_literal_type_exported(&text);
        assert_eq!(string.as_literal_type().value(), Some(LiteralValue::String(&text)));
        assert_eq!(string.as_literal_type().regular_type(), Some(string));
        assert_eq!(checker.get_string_literal_type_exported(&text), string);
        let fresh = checker.get_fresh_type_of_literal_type(string);
        assert_ne!(string, fresh);
        assert_ne!(string.id, fresh.id);
        assert!(std::ptr::eq(string.as_literal_type(), fresh.as_literal_type()));
        assert_eq!(fresh.as_literal_type().regular_type(), Some(string));
        assert_eq!(fresh.as_literal_type().fresh_type(), Some(fresh));
        assert_eq!(checker.get_fresh_type_of_literal_type(fresh), fresh);
        assert_eq!(checker.get_fresh_type_of_literal_type(string), fresh);
        for negative in [false, true] {
            if negative && text.is_empty() {
                continue;
            }
            let bigint = checker.get_big_int_literal_type_exported(negative, &text);
            let value = PseudoBigInt { negative, base10_value: &text };
            assert_eq!(bigint.as_literal_type().value(), Some(LiteralValue::BigInt(value)));
            assert_eq!(checker.get_big_int_literal_type_exported(negative, &text), bigint);
        }
    }
}

#[test]
fn enumerated_member_slots_keep_each_instantiation_independent() {
    if !super::isolated::in_child(
        "checker_test::enumerated_member_slots_keep_each_instantiation_independent",
        &[("TSRS_LAZY_MEMBERS", "1")],
    ) {
        return;
    }
    let config = tsrs_compiler::ConfigStorage::new();
    let db = &tsrs_compiler::ProgramStorage::new(&config);
    let program = checker_program(
        db,
        "interface Many<T> {
            a: T; b: T; c: T; d: T; e: T; f: T; g: T; h: T;
            i: T; j: T; k: T; l: T; m: T; n: T; o: T; p: T;
         }
         declare const left: Many<string>;
         declare const right: Many<number>;
         interface Inherits<T> extends Many<T> {}
         declare const viaBase: Inherits<boolean>;",
    );
    program.bind_source_files();
    let file = program.get_source_file("/src/a.ts").unwrap();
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
    let mut checker = tsrs_checker::new_checker(&db.checker, program.checker_host());
    let left = checker.get_type_from_type_node(annotation(1));
    let right = checker.get_type_from_type_node(annotation(2));
    let inherited = checker.get_type_from_type_node(annotation(4));
    let last = checker.get_property_of_type(left, "p").unwrap();
    let first = checker.get_properties_of_type(left);
    assert_eq!(first.len(), 16);
    assert_eq!(first[15], last);
    let second = checker.get_properties_of_type(right);
    let third = checker.get_properties_of_type(inherited);
    assert_eq!(second.len(), 16);
    assert_eq!(third.len(), 16);
    for (index, &symbol) in first.iter().enumerate() {
        let name = symbol.name();
        assert_eq!(second[index].name(), name);
        assert_eq!(third[index].name(), name);
        assert_ne!(symbol, second[index]);
        assert_ne!(symbol, third[index]);
        assert_eq!(checker.get_property_of_type(left, name), Some(symbol));
        assert_eq!(checker.get_property_of_type(right, name), Some(second[index]));
        assert_eq!(checker.get_property_of_type(inherited, name), Some(third[index]));
    }
}

#[test]
fn conditional_inference_uses_the_current_outer_constraint() {
    fn run<'db>(db: tsrs_compiler::ProgramDb<'db>) {
        let program = checker_program(
            db,
            "type Select<T, Limit, Fallback> =
            T extends { value: infer V extends Limit } ? V : Fallback;
        type PickValue<T, U> = Select<{ value: T }, U, U>;
        type AsText = PickValue<string, string>;
        type AsNumber = PickValue<number, number>;
        type ToText = PickValue<number, string>;
        type ToNumber = PickValue<string, number>;
        type Inner<T> = Select<{value: PickValue<T, string>}, string, number>;
        type Nested = Inner<number>;",
        );
        let mut checker = program.get_type_checker(&Context::default());
        let locals = program.get_source_file("/src/a.ts").unwrap().locals().unwrap();
        let resolve = |checker: &mut tsrs_checker::Checker<'db, 'db>, name| {
            checker.get_declared_type_of_symbol_exported(locals.lookup(name).unwrap())
        };
        for name in ["AsText", "ToNumber", "ToText", "AsNumber", "Nested"] {
            let expected = match name {
                "ToNumber" | "AsNumber" => checker.get_number_type(),
                _ => checker.get_string_type(),
            };
            assert_eq!(resolve(&mut checker, name), expected, "{name}");
        }
    }
    let config_storage = tsrs_compiler::ConfigStorage::new();
    run(&tsrs_compiler::ProgramStorage::new(&config_storage));
}

#[test]
fn indexed_access_cache_keeps_order_flags_and_aliases() {
    use tsrs_checker::{AccessFlags as Flags, AliasArg};
    fn run(db: tsrs_compiler::ProgramDb<'_>) {
        let program = checker_program(
            db,
            "interface Pair<T, K> { left: T; right: K } type Named = { member: string };",
        );
        let mut checker = program.get_type_checker(&Context::default());
        let locals = program.get_source_file("/src/a.ts").unwrap().locals().unwrap();
        let pair = checker.get_declared_type_of_symbol_exported(locals.lookup("Pair").unwrap());
        let named = checker.get_declared_type_of_symbol_exported(locals.lookup("Named").unwrap());
        let [t, k] = *pair.as_interface_type().local_type_parameters() else {
            panic!("expected two type parameters")
        };
        let alias = AliasArg::Some(named.alias().unwrap());
        let mut access = |obj, idx, flags, alias| {
            checker.get_indexed_access_type_or_undefined(obj, idx, flags, None, alias).unwrap()
        };
        let plain = access(t, k, Flags::empty(), AliasArg::None);
        let reversed = access(k, t, Flags::empty(), AliasArg::None);
        let optional = access(t, k, Flags::IncludeUndefined, AliasArg::None);
        let aliased = access(t, k, Flags::empty(), alias);
        assert_ne!(plain, reversed);
        assert_ne!(plain, optional);
        assert_ne!(plain, aliased);
        assert_eq!(plain.alias(), None);
        assert_eq!(aliased.alias(), named.alias());
        assert_eq!(access(t, k, Flags::ReportDeprecated, AliasArg::None), plain);
        assert_eq!(
            access(t, k, Flags::IncludeUndefined | Flags::ReportDeprecated, AliasArg::None),
            optional
        );
        assert_eq!(access(k, t, Flags::empty(), AliasArg::None), reversed);
        assert_eq!(access(t, k, Flags::empty(), alias), aliased);
    }
    let config_storage = tsrs_compiler::ConfigStorage::new();
    run(&tsrs_compiler::ProgramStorage::new(&config_storage));
}

#[test]
fn repeated_unions_and_intersections_reuse_constructed_types() {
    fn run(db: tsrs_compiler::ProgramDb<'_>) {
        let program = checker_program(
            db,
            "interface A { a: string }
             interface B { b: number }
             interface C { c: boolean }
             declare const ab: A | B, ba: B | A;
             declare const abc: A | B | C, cba: C | B | A;
             declare const both: A & B, same: A & B;
             declare const all: A & B & C, again: A & B & C;
             declare const split: (A | B) & C, repeated: (A | B) & C;
             declare const ac: A & C, bc: B & C;",
        );
        let mut checker = program.get_type_checker(&Context::default());
        let locals = program.get_source_file("/src/a.ts").unwrap().locals().unwrap();
        let mut resolve = |name: &str| checker.get_type_of_symbol(locals.lookup(name).unwrap());
        // The last intersection recurses to build both components of a union.
        let split = resolve("split");
        assert!(split.is_union());
        assert_eq!(split.types().len(), 2);
        for name in ["ac", "bc"] {
            assert!(split.types().contains(&resolve(name)));
        }
        for (first, second) in [
            ("ab", "ba"),
            ("abc", "cba"),
            ("both", "same"),
            ("all", "again"),
            ("split", "repeated"),
        ] {
            assert_eq!(resolve(first), resolve(second), "{first}");
        }
    }
    let config = tsrs_compiler::ConfigStorage::new();
    run(&tsrs_compiler::ProgramStorage::new(&config));
}

// Not in Go: `Program::deferred_globals`. A checker of a program that defers its declaration files answers as one of the
// whole program does, in whatever order it is asked, and no file is given that declares nothing it looked up.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use rustc_hash::FxHashMap;
use tsrs_ast::{self as ast, Node, SourceFile};
use tsrs_checker::{self as checker, DeferredGlobals};
use tsrs_core::tspath::Path;
use tsrs_core::{CompilerOptions, ModuleKind, P, ResolutionMode};
use tsrs_module::{ModeAwareCache, ResolvedModule};
use tsrs_modulespecifiers::ModuleSpecifierGenerationHost;
use tsrs_tsoptions::{
    self as tsoptions, ParseConfigHost, ParsedCommandLine, SourceOutputAndProjectReference,
};
use tsrs_vfs::{FS, bundled, vfstest};

use tsrs_compiler::{Context, Program, ProgramOptions, new_compiler_host, new_program};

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

/// `base` with every declaration file deferred that may be.
struct Deferring {
    base: &'static Program,
    read: &'static [P<SourceFile>],
    deferred: Vec<P<SourceFile>>,
    by_name: FxHashMap<String, Vec<P<SourceFile>>>,
    indexes: FxHashMap<P<SourceFile>, usize>,
    /// The files given, and `*` for all of them.
    given: Mutex<Vec<String>>,
}

fn global_names(file: P<SourceFile>) -> BTreeSet<String> {
    let blocks = file.module_augmentations().iter().filter_map(|name| {
        let module = name.parent().unwrap();
        ast::is_global_scope_augmentation(module).then(|| module.symbol()?.exports()).flatten()
    });
    file.locals()
        .filter(|_| !ast::is_external_or_common_js_module(file))
        .into_iter()
        .chain(file.global_exports())
        .chain(blocks)
        .flat_map(|table| table.keys())
        .map(ToString::to_string)
        .collect()
}

/// Whether a file can't be left out (`DeferredGlobals`). `extended`: more than one file declares the name.
fn stays(file: P<SourceFile>, extended: impl Fn(&str) -> bool) -> bool {
    let umd_names = file.global_exports().map_or_else(Vec::new, |table| table.keys());
    !file.is_declaration_file()
        || umd_names.into_iter().any(extended)
        || !ast::is_external_or_common_js_module(file)
            && file.locals().is_some_and(|table| table.has("globalThis"))
        || !file.pattern_ambient_modules().is_empty()
        || file
            .module_augmentations()
            .iter()
            .any(|name| !ast::is_global_scope_augmentation(name.parent().unwrap()))
}

impl Deferring {
    fn new(base: &'static Program) -> &'static Deferring {
        let files = checker::Program::source_files(base);
        let indexes = files.iter().enumerate().map(|(index, &file)| (file, index)).collect();
        let mut declared: FxHashMap<String, u32> = FxHashMap::default();
        for name in files.iter().flat_map(|&file| global_names(file)) {
            *declared.entry(name).or_default() += 1;
        }
        let extended = |name: &str| declared[name] > 1;
        let (read, deferred): (Vec<_>, Vec<_>) =
            files.iter().partition(|&&file| stays(file, extended));
        let mut by_name: FxHashMap<String, Vec<_>> = FxHashMap::default();
        for &file in &deferred {
            for name in global_names(file) {
                by_name.entry(name).or_default().push(file);
            }
        }
        let read = Vec::leak(read);
        let given = Mutex::default();
        Box::leak(Box::new(Deferring { base, read, deferred, by_name, indexes, given }))
    }

    fn given(&self) -> Vec<String> {
        self.given.lock().unwrap().clone()
    }
}

impl DeferredGlobals for Deferring {
    fn declaring(&self, name: &str) -> Vec<P<SourceFile>> {
        let mut found = self.by_name.get(name).cloned().unwrap_or_default();
        self.given.lock().unwrap().extend(found.iter().map(|f| f.file_name().to_string()));
        // The checker sorts them.
        found.reverse();
        found
    }

    fn all(&self) -> Vec<P<SourceFile>> {
        self.given.lock().unwrap().push("*".to_string());
        self.deferred.clone()
    }

    fn index_of(&self, file: P<SourceFile>) -> Option<usize> {
        self.indexes.get(&file).copied()
    }
}

impl checker::Program for Deferring {
    fn source_files(&self) -> &'static [P<SourceFile>] {
        self.read
    }

    fn deferred_globals(&self) -> Option<&dyn DeferredGlobals> {
        Some(self)
    }

    fn options(&self) -> P<CompilerOptions> {
        checker::Program::options(self.base)
    }

    fn bind_source_files(&self) {
        checker::Program::bind_source_files(self.base);
    }

    fn file_exists(&self, file_name: &str) -> bool {
        checker::Program::file_exists(self.base, file_name)
    }

    fn get_source_file(&self, file_name: &str) -> Option<P<SourceFile>> {
        checker::Program::get_source_file(self.base, file_name)
    }

    fn get_source_file_for_resolved_module(&self, file_name: &str) -> Option<P<SourceFile>> {
        checker::Program::get_source_file_for_resolved_module(self.base, file_name)
    }

    fn get_emit_module_format_of_file(&self, source_file: P<SourceFile>) -> ModuleKind {
        checker::Program::get_emit_module_format_of_file(self.base, source_file)
    }

    fn get_emit_syntax_for_usage_location(
        &self,
        source_file: P<SourceFile>,
        usage_location: P<Node>,
    ) -> ResolutionMode {
        checker::Program::get_emit_syntax_for_usage_location(self.base, source_file, usage_location)
    }

    fn get_implied_node_format_for_emit(&self, source_file: P<SourceFile>) -> ModuleKind {
        checker::Program::get_implied_node_format_for_emit(self.base, source_file)
    }

    fn get_resolved_module(
        &self,
        current_source_file: P<SourceFile>,
        module_reference: &str,
        mode: ResolutionMode,
    ) -> Option<P<ResolvedModule>> {
        checker::Program::get_resolved_module(
            self.base,
            current_source_file,
            module_reference,
            mode,
        )
    }

    fn get_resolved_modules(&self) -> &FxHashMap<Path, ModeAwareCache<P<ResolvedModule>>> {
        checker::Program::get_resolved_modules(self.base)
    }

    fn get_packages_map(&self) -> &FxHashMap<String, bool> {
        checker::Program::get_packages_map(self.base)
    }

    fn get_source_file_meta_data(&self, path: &Path) -> ast::SourceFileMetaData {
        checker::Program::get_source_file_meta_data(self.base, path)
    }

    fn get_jsx_runtime_import_specifier(&self, path: &Path) -> (String, Option<P<Node>>) {
        checker::Program::get_jsx_runtime_import_specifier(self.base, path)
    }

    fn get_import_helpers_import_specifier(&self, path: &Path) -> Option<P<Node>> {
        checker::Program::get_import_helpers_import_specifier(self.base, path)
    }

    fn source_file_may_be_emitted(&self, source_file: P<SourceFile>, force_dts_emit: bool) -> bool {
        checker::Program::source_file_may_be_emitted(self.base, source_file, force_dts_emit)
    }

    fn is_source_file_default_library(&self, path: &Path) -> bool {
        checker::Program::is_source_file_default_library(self.base, path)
    }

    fn get_project_reference_from_output_dts(
        &self,
        path: &Path,
    ) -> Option<P<SourceOutputAndProjectReference>> {
        checker::Program::get_project_reference_from_output_dts(self.base, path)
    }

    fn get_project_reference_from_source(
        &self,
        path: &Path,
    ) -> Option<P<SourceOutputAndProjectReference>> {
        checker::Program::get_project_reference_from_source(self.base, path)
    }

    fn get_redirect_for_resolution(&self, file: P<SourceFile>) -> Option<P<ParsedCommandLine>> {
        checker::Program::get_redirect_for_resolution(self.base, file)
    }

    fn common_source_directory(&self) -> String {
        checker::Program::common_source_directory(self.base)
    }

    fn use_case_sensitive_file_names(&self) -> bool {
        checker::Program::use_case_sensitive_file_names(self.base)
    }

    fn get_current_directory(&self) -> String {
        checker::Program::get_current_directory(self.base)
    }

    fn get_default_resolution_mode_for_file(&self, file: P<SourceFile>) -> ResolutionMode {
        checker::Program::get_default_resolution_mode_for_file(self.base, file)
    }

    fn get_mode_for_usage_location(
        &self,
        file: P<SourceFile>,
        module_specifier: P<Node>,
    ) -> ResolutionMode {
        checker::Program::get_mode_for_usage_location(self.base, file, module_specifier)
    }

    fn as_module_specifier_generation_host(&self) -> &dyn ModuleSpecifierGenerationHost {
        checker::Program::as_module_specifier_generation_host(self.base)
    }
}

const UNUSED: &str = "/node_modules/@types/unused/index.d.ts";

const PACKAGES: &[(&str, &str)] = &[
    // Augments an interface of the library, in a script and in a `declare global`.
    (
        "/node_modules/@types/a/index.d.ts",
        "interface Array<T> { fromA(): T; }\ndeclare function over(x: string): 'a';\ndeclare namespace Space { const a: 1; }\ninterface Ordered { which(): 'a'; }\ninterface Both { a: 7; }",
    ),
    (
        "/node_modules/@types/b/index.d.ts",
        "export {};\ndeclare global { interface Array<T> { fromB(): Set<T>; } function over(x: number): 'b'; namespace Space { const b: 2; } interface OnlyB { b: Inner; both: Both; } interface Both { b: 8; } interface Inner { deep: 3; } var fromBlock: OnlyB; }",
    ),
    (
        "/node_modules/@types/umd/index.d.ts",
        "export as namespace Umd;\nexport declare const version: 'umd';",
    ),
    (
        "/node_modules/@types/scoped/index.d.ts",
        "declare const scoped: 4;\ndeclare var reachable: 5;\ninterface Ordered { which(): 'scoped'; }",
    ),
    (
        "/node_modules/@types/ambient/index.d.ts",
        "declare module 'ambient' { export const it: OnlyB; }",
    ),
    (
        "/node_modules/@types/pattern/index.d.ts",
        "declare module '*.css' { const css: 6; export default css; }",
    ),
    // A block in an ambient module sees what another file adds to that module.
    (
        "/node_modules/@types/nested/index.d.ts",
        "/// <reference path=\"more.d.ts\" />\ndeclare module 'nested' { global { interface Nested { sibling: Sibling; } var nested: Nested; } }",
    ),
    (
        "/node_modules/@types/nested/more.d.ts",
        "declare module 'nested' { export type Sibling = { deep: 10 }; }",
    ),
    (UNUSED, "interface NobodyAsks { x: 1; }"),
];

/// The type of each variable of `main`, asked from the first variable or from the last, then the project's errors.
/// `in_place` prints a type with the names that its variable can use, for which the printer searches more files.
fn answers(program: &'static dyn checker::Program, backwards: bool, in_place: bool) -> Answers {
    let mut c = checker::new_checker(program);
    let file = program.get_source_file("/main.ts").unwrap();
    let mut variables: Vec<P<Node>> = file
        .statements()
        .nodes()
        .iter()
        .filter(|s| ast::is_variable_statement(**s))
        .flat_map(|s| {
            let list = s.as_variable_statement().declaration_list;
            list.as_variable_declaration_list().declarations.nodes().iter().copied()
        })
        .collect();
    if backwards {
        variables.reverse();
    }
    let types = variables
        .into_iter()
        .map(|v| {
            let name = v.name().unwrap();
            let t = c.get_type_at_location(name);
            let location = in_place.then_some(v);
            let flags = checker::TypeFormatFlags::None;
            (name.text().to_string(), c.type_to_string_ex_exported(t, location, flags, None))
        })
        .collect();
    let project = program.source_files().iter().filter(|file| !file.is_declaration_file());
    let errors = project
        .flat_map(|&file| c.get_diagnostics_exported(&Context::default(), file))
        .map(|error| error.localize())
        .collect();
    (types, errors)
}

type Answers = (BTreeMap<String, String>, Vec<String>);

/// Checks `main` among `PACKAGES` as `check_files` does.
fn check(main: &'static str) -> (Answers, Vec<String>) {
    let mut files = vec![
        ("/main.ts", main),
        // Scripts of the project that share a namespace.
        ("/space1.ts", "namespace Shared { export const one = two; }"),
        ("/space2.ts", "namespace Shared { export const two = 2; }"),
    ];
    files.extend_from_slice(PACKAGES);
    check_files(&files, "", false)
}

/// Checks a project in the whole program and in one that defers, in both orders: the answers, and the files given.
fn check_files(
    files: &[(&'static str, &'static str)],
    options: &str,
    in_place: bool,
) -> (Answers, Vec<String>) {
    let project = files.iter().map(|(name, _)| *name).filter(|name| !name.ends_with(".d.ts"));
    let config = format!(
        r#"{{"compilerOptions": {{"strict": true, "noEmit": true, "target": "es2022", "lib": ["es2022", "dom"], "types": ["*"]{options}}}, "files": {:?}}}"#,
        project.collect::<Vec<_>>()
    );
    let mut files = files.to_vec();
    files.push(("/tsconfig.json", config.leak()));
    let fs: Arc<dyn FS> = Arc::new(bundled::wrap_fs(Arc::new(vfstest::from_map(files, true))));
    let host = new_compiler_host("/", Arc::clone(&fs), &bundled::lib_path(), None, None, None);
    let config_host: &'static ParseConfigHostImpl = Box::leak(Box::new(ParseConfigHostImpl { fs }));
    let (parsed, errors) = tsoptions::get_parsed_command_line_of_config_file(
        "/tsconfig.json",
        None,
        None,
        config_host,
        None,
    );
    assert_eq!(errors.len(), 0);
    let options = ProgramOptions::new(P::new(parsed.unwrap()), host);
    let program: &'static Program =
        Box::leak(Box::new(new_program(&Context::default(), options).unwrap()));
    program.bind_source_files();
    let whole = answers(program, false, in_place);
    let mut given = Vec::new();
    for backwards in [false, true] {
        assert_eq!(answers(program, backwards, in_place), whole);
        let deferring = Deferring::new(program);
        assert_eq!(answers(deferring, backwards, in_place), whole, "backwards: {backwards}");
        given.extend(deferring.given());
    }
    (whole, given)
}

fn type_of<'a>(found: &'a Answers, name: &str) -> &'a str {
    &found.0[name]
}

#[test]
fn globals_are_merged_from_all_files_that_declare_them_and_no_other_is_read() {
    let (found, given) = check(
        "const fromA = [1].fromA(); const fromB = ['x'].fromB(); const mapped = [1].map(String);
const first = over('x'); const second = over(1);
const a = Space.a; const b = Space.b;
const block = fromBlock.b.deep;
const nothing = undefined; const which = (null! as Ordered).which();
const both = fromBlock.both.a; const nestedIn = nested.sibling.deep;",
    );
    assert_eq!(type_of(&found, "fromA"), "number");
    assert_eq!(type_of(&found, "fromB"), "Set<string>");
    assert_eq!(type_of(&found, "mapped"), "string[]");
    assert_eq!((type_of(&found, "first"), type_of(&found, "second")), ("\"a\"", "\"b\""));
    assert_eq!((type_of(&found, "a"), type_of(&found, "b")), ("1", "2"));
    assert_eq!(type_of(&found, "block"), "3");
    // Looked up from inside the block that declares the other part.
    assert_eq!(type_of(&found, "both"), "7");
    assert_eq!(type_of(&found, "nestedIn"), "10");
    // The overload of the later file comes first.
    assert_eq!(type_of(&found, "which"), "\"scoped\"");
    for unread in ["*", UNUSED, "bundled:///libs/lib.dom.d.ts"] {
        assert!(!given.iter().any(|f| f == unread), "{unread} was read");
    }
}

#[test]
fn modules_and_umd_names_are_found_by_name() {
    let (found, given) = check(
        "import { it } from 'ambient'; import css from './x.css';
const ambient = it.b; const style = css; const umd: typeof Umd.version = null!;",
    );
    assert_eq!(type_of(&found, "ambient"), "Inner");
    assert_eq!(type_of(&found, "style"), "6");
    assert_eq!(type_of(&found, "umd"), "\"umd\"");
    assert!(!given.iter().any(|f| f == "*" || f == UNUSED), "{given:?}");
}

#[test]
fn a_member_of_global_this_is_looked_up_without_the_list_of_all() {
    let (found, given) = check(
        "const reached = globalThis.reachable;
type Callable = typeof globalThis extends () => void ? 1 : 2; const called: Callable = null!;",
    );
    assert_eq!((type_of(&found, "reached"), type_of(&found, "called")), ("5", "2"));
    assert!(!given.iter().any(|f| f == "*" || f == UNUSED), "{given:?}");
}

#[test]
fn a_list_of_the_globals_merges_all() {
    let (found, given) = check(
        "type Has<K> = K extends keyof typeof globalThis ? 1 : 2;
const has: Has<'reachable'> = null!; const block: Has<'scoped'> = null!; const none: Has<'nowhere'> = null!;
const own = window.document; const either = (null! as typeof globalThis | undefined)?.reachable;",
    );
    assert_eq!(type_of(&found, "has"), "1");
    // A block-scoped global is no property of globalThis.
    assert_eq!((type_of(&found, "block"), type_of(&found, "none")), ("2", "2"));
    assert_eq!((type_of(&found, "own"), type_of(&found, "either")), ("Document", "5 | undefined"));
    assert!(given.iter().any(|f| f == "*"));
}

#[test]
fn a_misspelled_global_gets_the_suggestion_it_always_gets() {
    let ((_, errors), _) = check("const wrong = reachabel;");
    assert_eq!(errors, ["Cannot find name 'reachabel'. Did you mean 'reachable'?"]);
}

#[test]
fn the_files_of_the_project_share_namespaces_from_the_start() {
    // Nothing here looks up `Shared` before space1.ts is checked.
    let ((_, errors), given) = check("const unrelated = 1;");
    assert_eq!(errors, [""; 0]);
    assert!(!given.iter().any(|f| f == "*" || f == UNUSED), "{given:?}");
}

#[test]
fn a_global_named_through_global_this_is_merged_and_the_list_made_after_it_is_whole() {
    let (found, given) = check(
        "const status = (null! as globalThis.ResponseInit).status; const which = (null! as globalThis.Ordered).which();
const space: typeof globalThis.Space.b = null!;",
    );
    assert_eq!(type_of(&found, "status"), "number | undefined");
    assert_eq!((type_of(&found, "which"), type_of(&found, "space")), ("\"scoped\"", "2"));
    assert!(!given.iter().any(|f| f == "*" || f == UNUSED), "{given:?}");

    let (found, given) = check(
        "type Has<K> = K extends keyof typeof globalThis ? 1 : 2;
const named = (null! as globalThis.Both).a; const has: Has<'reachable'> = null!;
const own = window.document; const reached = globalThis.reachable; const last: globalThis.Inner = null!;",
    );
    assert_eq!((type_of(&found, "named"), type_of(&found, "has")), ("7", "1"));
    assert_eq!((type_of(&found, "own"), type_of(&found, "reached")), ("Document", "5"));
    assert_eq!(type_of(&found, "last"), "Inner");
    assert!(given.iter().any(|f| f == "*"));
}

/// Each program gets the same answers and errors whether its declaration files are deferred or not (`check_files`).
#[test]
fn unusual_programs_get_the_same_answers() {
    let package = "/node_modules/@types/p/index.d.ts";
    let other = "/node_modules/@types/q/index.d.ts";
    let third = "/node_modules/@types/r/index.d.ts";
    let cases: &[(&str, &str, &[(&str, &str)])] = &[
        (
            "an error in the global types, before ambient modules are merged",
            r#", "noLib": true"#,
            &[
                ("/main.ts", "import { x } from 'foo'; const y = x;"),
                ("/ambient.ts", "declare module 'foo' { export const x: 1; }"),
            ],
        ),
        (
            "an error while a global is merged",
            "",
            &[
                ("/a.ts", "import A = Missing;"),
                ("/b.ts", "namespace A {}"),
                ("/c.ts", "declare var afterA: 1; declare module 'foo' { export const x: 2; }"),
                ("/main.ts", "import { x } from 'foo'; const y = x; const v = afterA;"),
            ],
        ),
        (
            "an alias in an ambient module, resolved while all globals are merged",
            "",
            &[
                ("/main.ts", "import { X } from 'm'; type K = keyof typeof globalThis; const k: K = 'G'; const a = X.a;"),
                (package, "declare module 'm' { export import X = G; }"),
                (other, "declare module 'm' { export namespace X { export const b: 2; } }"),
                (third, "declare namespace G { export const a: 1; }"),
            ],
        ),
        (
            "an imported UMD module that a global namespace extends",
            "",
            &[
                ("/main.ts", "import * as umd from 'p'; const b = umd.b;"),
                (package, "export as namespace MyUmd; export declare const a: 1;"),
                (other, "declare namespace MyUmd { const b: 2; }"),
            ],
        ),
        (
            "an extended UMD module that is searched before it is imported",
            "",
            &[
                ("/main.ts", "import { make } from 'r/consumer'; const first = make(); import * as p from 'p'; const b = p.b;"),
                (package, "declare namespace Inner { export const a: 1; } export = Inner; export as namespace Foo;"),
                (other, "declare namespace Foo { export const b: 2; }"),
                ("/node_modules/@types/r/internal.d.ts", "export interface Secret { x: number; }"),
                ("/node_modules/@types/r/consumer.d.ts", "import { Secret } from './internal'; export declare function make(): Secret;"),
            ],
        ),
        (
            "an extended UMD module whose namespace is imported from another file",
            "",
            &[
                ("/main.ts", "import { Inner } from 'p/inner'; const b = Inner.b;"),
                ("/node_modules/@types/p/inner.d.ts", "export declare namespace Inner { export const a: 1; }"),
                (package, "import { Inner } from './inner'; export = Inner; export as namespace Foo;"),
                (other, "declare namespace Foo { export const b: 2; }"),
            ],
        ),
        (
            "an interface and a function named globalThis",
            "",
            &[(
                "/main.ts",
                "export {}; declare global { interface globalThis { foo: number; (): string; } function globalThis(): number; }
declare const x: globalThis; const a = x.foo; const b = x(); const c = globalThis();",
            )],
        ),
        (
            "a namespace named globalThis",
            "",
            &[
                ("/main.ts", "const extra = this.extra;"),
                (package, "declare namespace globalThis { const extra: 1; }"),
            ],
        ),
        (
            "a second global block",
            "",
            &[
                ("/main.ts", "declare const s: Sub; const x = s.fromA;"),
                (package, "interface Base { fromA: number; }"),
                (other, "export {}; declare global { interface First {} } declare global { class Base { fromB: string; } class Sub extends Base {} }"),
            ],
        ),
        ("a misspelled type of globalThis", "", &[("/main.ts", "type A = globalThis.ResponsInit;")]),
        ("a misspelled variable of globalThis", "", &[("/main.ts", "const a = globalThis.documen;")]),
        ("a misspelled primitive type", "", &[("/main.ts", "type A = bigin;")]),
        (
            "a type-only UMD name of globalThis",
            "",
            &[
                ("/main.ts", "const t: typeof globalThis.Umd = null!;"),
                (package, "import type { X } from './x'; export = X; export as namespace Umd;"),
                ("/node_modules/@types/p/x.d.ts", "export declare class X { a: number; }"),
            ],
        ),
        (
            "a type that only another module exports",
            r#", "declaration": true"#,
            &[
                ("/main.ts", "import { make } from 'p/consumer'; export const x = make();"),
                (package, "export { Secret } from './internal';"),
                ("/node_modules/@types/p/internal.d.ts", "export interface Secret { x: number; }"),
                ("/node_modules/@types/p/consumer.d.ts", "import { Secret } from './internal'; export declare function make(): Secret;"),
            ],
        ),
    ];
    let mut wrong = Vec::new();
    for (name, options, files) in cases {
        if std::panic::catch_unwind(|| check_files(files, options, true)).is_err() {
            wrong.push(*name);
        }
    }
    assert_eq!(wrong, [""; 0]);
}

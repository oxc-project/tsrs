// internal/testutil/harnessutil/checkorderfuzz.go

use std::cell::RefCell;
use std::fmt::Write as _;
use std::sync::{Arc, LazyLock, Mutex};

use regex::Regex;
use rustc_hash::FxHashMap;
use tsrs_ast::{self as ast, Diagnostic, Kind, Node, NodeFlags, SourceFile, SymbolFlags};
use tsrs_checker::{Checker, ContextFlags, SignatureKind, TypeFormatFlags};
use tsrs_compiler::{self as compiler, AssignCheckers, CompilerHost, ProgramLike};
use tsrs_core::tspath::ComparePathsOptions;
use tsrs_core::{P, Tristate};
use tsrs_scanner as scanner;
use tsrs_tsoptions::{self as tsoptions, ParsedCommandLine};

use crate::checkorderfuzz_ls::{
    FUZZ_LS, fuzz_is_ls_query, fuzz_language_service, fuzz_ls_node_query_kinds, fuzz_ls_result,
};
use crate::compile::create_program_with_checkers;
use crate::harnessutil::HarnessOptions;

// Setting TS_CHECK_ORDER_FUZZ=n checks each test that has no checkOrder
// option n more times, each time in a fresh program that first answers a
// random selection of queries in a random order: the type, symbol,
// contextual type or resolved signature of a node, or the diagnostics of a
// file. A test fails if its diagnostics, or any of those results for any
// node, then differ from checking in program order, and reports the smallest list of queries that still makes them
// differ. TS_CHECK_ORDER_FUZZ_SEED=s runs only seed s.

#[derive(Clone, Copy)]
pub(crate) struct FuzzQuery {
    file: P<SourceFile>,
    node: Option<P<Node>>, // None to get the diagnostics of file
    index: usize,          // of node in fuzz_nodes(file)
    kind: FuzzQueryKind,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum FuzzQueryKind {
    Type,
    Symbol,
    ContextualType,
    Signature,
    TypeOfSymbol,
    Members,
    DerivedTypes,
    Diagnostics,
    Emit,
    Hover,
    Definition,
    SignatureHelp,
    Completion,
    InlayHints,
    References,
    Highlights,
    TypeDefinition,
    Implementation,
}

impl FuzzQueryKind {
    // fuzzQueryKindNames
    fn name(self) -> &'static str {
        match self {
            FuzzQueryKind::Type => "type",
            FuzzQueryKind::Symbol => "symbol",
            FuzzQueryKind::ContextualType => "contextual type",
            FuzzQueryKind::Signature => "signature",
            FuzzQueryKind::TypeOfSymbol => "type of symbol",
            FuzzQueryKind::Members => "members",
            FuzzQueryKind::DerivedTypes => "derived types",
            FuzzQueryKind::Hover => "hover",
            FuzzQueryKind::Definition => "definition",
            FuzzQueryKind::SignatureHelp => "signature help",
            FuzzQueryKind::Completion => "completions",
            FuzzQueryKind::References => "references",
            FuzzQueryKind::Highlights => "highlights",
            FuzzQueryKind::TypeDefinition => "type definition",
            FuzzQueryKind::Implementation => "implementation",
            FuzzQueryKind::Diagnostics | FuzzQueryKind::Emit | FuzzQueryKind::InlayHints => "",
        }
    }
}

impl std::fmt::Display for FuzzQuery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.kind {
            FuzzQueryKind::Diagnostics => {
                return write!(f, "diagnostics of {}", self.file.file_name());
            }
            FuzzQueryKind::Emit => return write!(f, "emit of {}", self.file.file_name()),
            FuzzQueryKind::InlayHints => {
                return write!(f, "inlay hints of {}", self.file.file_name());
            }
            _ => {}
        }
        let kind = self.kind.name();
        let node = self.node.unwrap();
        if ast::position_is_synthesized(node.pos()) {
            // Go prints the kind with its stringer name (`KindIdentifier`).
            return write!(
                f,
                "{kind} of synthesized Kind{:?} {} in {}",
                node.kind(),
                self.index,
                self.file.file_name()
            );
        }
        let pos = scanner::get_token_pos_of_node(node, self.file, false);
        let (line, character) =
            scanner::get_ecma_line_and_utf16_character_of_position(&*self.file, pos);
        write!(
            f,
            "{kind} of {} at {}({},{})",
            scanner::get_text_of_node(node),
            self.file.file_name(),
            line + 1,
            character as usize + 1
        )
    }
}

// fuzzResult is what a check order must not change: diagnostics, emitted
// files, and the result of every query of every queryable node.
type FuzzResult = Vec<String>;

thread_local! {
    // Go's `*testing.T` in CompileFilesEx: the name of the compiler test being run (`t.Name()`) and the errors the
    // check order fuzzing reports for it (`t.Error`). None outside a compiler test (Go's `t == nil`).
    static TEST: RefCell<Option<(String, Vec<String>)>> = const { RefCell::new(None) };
}

// Starts the compiler test `name` on this thread (Go's `t` of runSingleConfigTest).
pub(crate) fn begin_test(name: String) {
    TEST.with(|t| *t.borrow_mut() = Some((name, Vec::new())));
}

// Ends the compiler test on this thread and returns the errors reported for it.
pub(crate) fn end_test() -> Vec<String> {
    TEST.with(|t| t.borrow_mut().take()).map_or_default(|(_, errors)| errors)
}

fn test_name() -> Option<String> {
    TEST.with(|t| t.borrow().as_ref().map(|(name, _)| name.clone()))
}

fn test_error(message: String) {
    TEST.with(|t| {
        if let Some((_, errors)) = t.borrow_mut().as_mut() {
            errors.push(message);
        }
    });
}

// Go's `t.Name()` of a compiler test: the runner's test, then the subtest name runTest gives it, with spaces
// replaced as `testing` does.
fn go_test_name(test_name: &str) -> String {
    format!("TestLocal/{}", test_name.replace(char::is_whitespace, "_"))
}

// checkorderfuzz.go:101 fuzzCheckOrder
pub(crate) fn fuzz_check_order(
    host: &Arc<dyn CompilerHost>,
    config: P<ParsedCommandLine>,
    harness_options: &HarnessOptions,
) {
    // Go `strconv.Atoi`, whose error leaves n at 0.
    let n: i64 =
        std::env::var("TS_CHECK_ORDER_FUZZ").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let Some(name) = test_name() else {
        return;
    };
    if n <= 0 || !harness_options.check_order.is_empty() && harness_options.check_order != "default"
    {
        return;
    }
    let mut options = (*config.compiler_options().unwrap()).clone();
    options.trace_resolution = Tristate::False;
    let mut fuzz_config = tsoptions::new_parsed_command_line(
        P::new(options),
        config.file_names().to_vec(),
        Vec::new(),
        ComparePathsOptions {
            current_directory: config.get_current_directory().to_string(),
            use_case_sensitive_file_names: config.use_case_sensitive_file_names(),
        },
    );
    // Content mappers are not configured in this runner (options.rs parse_test_ts_config).
    fuzz_config.config_file = config.config_file;
    fuzz_config.errors.clone_from(&config.errors);
    let fuzz_config = P::new(fuzz_config);

    let ctx = &compiler::Context::default();
    let expected = fuzz_run(ctx, host, fuzz_config, None, &[]);
    let mut seeds: Vec<u64> = (0..n as u64).collect();
    if let Ok(s) = std::env::var("TS_CHECK_ORDER_FUZZ_SEED")
        && !s.is_empty()
    {
        match s.parse::<u64>() {
            Ok(seed) => seeds = vec![seed],
            Err(err) => {
                // t.Fatalf
                test_error(format!("invalid TS_CHECK_ORDER_FUZZ_SEED: {err}"));
                return;
            }
        }
    }
    let stream = fnv64a(go_test_name(&name).as_bytes());
    for seed in seeds {
        let mut rng = Rand::new_pcg(seed, stream);
        // The queries name nodes of this program, which lives until the seed's last trial.
        let query_program = FuzzProgram(create_program_with_checkers(
            Arc::clone(host),
            fuzz_config,
            None,
            true,
            false,
        ));
        let mut queries = fuzz_queries(query_program.0, &mut rng);
        let assign = fuzz_assign_checkers(&mut rng);
        let diverges = |queries: &[FuzzQuery]| {
            !fuzz_diff(&expected, &fuzz_run(ctx, host, fuzz_config, assign.clone(), queries))
                .is_empty()
        };
        if !diverges(&queries) {
            continue;
        }
        let mut b = String::new();
        let _ =
            write!(b, "check order fuzzing with TS_CHECK_ORDER_FUZZ_SEED={seed} changed results");
        if let Some(assign) = &assign {
            b.push_str(" with files checked by checkers:\n");
            let owner = FuzzProgram(create_program_with_checkers(
                Arc::clone(host),
                fuzz_config,
                None,
                true,
                false,
            ));
            let program = owner.0.program();
            let files = program.get_source_files();
            for (i, c) in assign(files).into_iter().enumerate() {
                if !program.is_source_file_default_library(files[i].path()) {
                    let _ = writeln!(b, "    {}: {c}", files[i].file_name());
                }
            }
        } else {
            b.push('\n');
        }
        if diverges(&[]) {
            queries = Vec::new();
        } else {
            queries = fuzz_minimize(queries, &diverges);
            b.push_str("after querying:\n");
            for q in &queries {
                let _ = writeln!(b, "    {q}");
            }
        }
        b.push_str("results in program order (-) and after the queries (+):\n");
        b.push_str(&fuzz_diff(&expected, &fuzz_run(ctx, host, fuzz_config, assign, &queries)));
        test_error(b);
    }
}

// fuzzQueries returns the queries for one seed: a random selection of every
// possible query, often only a few so that the first query matters.
fn fuzz_queries(program: &dyn ProgramLike, rng: &mut Rand) -> Vec<FuzzQuery> {
    let mut queries = Vec::new();
    for file in fuzz_checked_files(program) {
        queries.push(FuzzQuery { file, node: None, index: 0, kind: FuzzQueryKind::Diagnostics });
        queries.push(FuzzQuery { file, node: None, index: 0, kind: FuzzQueryKind::Emit });
        if *FUZZ_LS {
            queries.push(FuzzQuery { file, node: None, index: 0, kind: FuzzQueryKind::InlayHints });
        }
        for (i, node) in fuzz_nodes(file).into_iter().enumerate() {
            for kind in fuzz_node_query_kinds(node) {
                queries.push(FuzzQuery { file, node: Some(node), index: i, kind });
            }
        }
    }
    let len = queries.len();
    rng.shuffle(len, |i, j| queries.swap(i, j));
    if queries.is_empty() {
        return Vec::new();
    }
    match rng.int_n(3) {
        0 => {
            let end = 1 + rng.int_n(queries.len().min(4));
            queries.truncate(end);
        }
        1 => {
            let end = rng.int_n(queries.len() + 1);
            queries.truncate(end);
        }
        _ => {}
    }
    queries
}

// fuzzMinimize returns a 1-minimal sublist of queries for which diverges
// still holds (Zeller's ddmin).
fn fuzz_minimize(
    mut queries: Vec<FuzzQuery>,
    diverges: &dyn Fn(&[FuzzQuery]) -> bool,
) -> Vec<FuzzQuery> {
    let mut n = 2;
    while queries.len() >= 2 {
        let chunk = queries.len().div_ceil(n);
        let mut reduced = false;
        let mut start = 0;
        while start < queries.len() {
            let mut complement = queries[..start].to_vec();
            complement.extend_from_slice(&queries[(start + chunk).min(queries.len())..]);
            if diverges(&complement) {
                queries = complement;
                n = (n - 1).max(2);
                reduced = true;
                break;
            }
            start += chunk;
        }
        if !reduced {
            if n >= queries.len() {
                break;
            }
            n = (n * 2).min(queries.len());
        }
    }
    queries
}

fn fuzz_checked_files(program: &dyn ProgramLike) -> Vec<P<SourceFile>> {
    let mut files = Vec::new();
    files.extend(
        program
            .get_source_files()
            .iter()
            .copied()
            .filter(|&file| !program.program().skip_type_checking(file, false)),
    );
    files
}

// fuzzNodes returns the nodes of file that queryNodes queries.
pub(crate) fn fuzz_nodes(file: P<SourceFile>) -> Vec<P<Node>> {
    fn visit(n: P<Node>, nodes: &mut Vec<P<Node>>) -> bool {
        if !n.flags().intersects(NodeFlags::Reparsed)
            && (ast::is_expression_node(n)
                || n.kind() == Kind::Identifier
                || ast::is_declaration_name(n))
        {
            nodes.push(n);
        }
        n.for_each_child(&mut |child| visit(child, nodes));
        false
    }

    let mut nodes = Vec::new();
    file.as_node().for_each_child(&mut |n| visit(n, &mut nodes));
    nodes
}

fn fuzz_has_type(node: P<Node>) -> bool {
    !ast::is_omitted_expression(node)
}

// fuzzNodeQueryKinds returns the kinds of query that apply to node.
fn fuzz_node_query_kinds(node: P<Node>) -> Vec<FuzzQueryKind> {
    let mut kinds = fuzz_basic_query_kinds(node);
    if ast::is_identifier(node) {
        kinds.extend([FuzzQueryKind::TypeOfSymbol, FuzzQueryKind::DerivedTypes]);
        if ast::is_declaration_name(node) {
            kinds.push(FuzzQueryKind::Members);
        }
    }
    fuzz_ls_node_query_kinds(node, kinds)
}

// fuzzBasicQueryKinds returns the kinds of query that apply to node that
// the typesfirst check order asks of every node.
pub(crate) fn fuzz_basic_query_kinds(node: P<Node>) -> Vec<FuzzQueryKind> {
    let mut kinds = Vec::with_capacity(8);
    if fuzz_has_type(node) {
        kinds.push(FuzzQueryKind::Type);
        if ast::is_expression(node) {
            kinds.push(FuzzQueryKind::ContextualType);
        }
    }
    kinds.push(FuzzQueryKind::Symbol);
    if ast::is_call_like_expression(node) {
        kinds.push(FuzzQueryKind::Signature);
    }
    kinds
}

// fuzzSymbolIDs matches the symbol IDs that the names of unique symbol
// properties end with, which depend on the order symbols were created in.
static FUZZ_SYMBOL_IDS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(\\uFFFD@[^@"]*)@[0-9]+"#).unwrap());

// fuzzQueryResult answers a query of a node, returning its result as text,
// or "" if it has none.
pub(crate) fn fuzz_query_result(c: &mut Checker, node: P<Node>, kind: FuzzQueryKind) -> String {
    FUZZ_SYMBOL_IDS.replace_all(&fuzz_query_result_with_ids(c, node, kind), "$1").into_owned()
}

fn fuzz_query_result_with_ids(c: &mut Checker, node: P<Node>, kind: FuzzQueryKind) -> String {
    match kind {
        FuzzQueryKind::Type => {
            let t = c.get_type_at_location(node);
            return c.type_to_string_exported(t);
        }
        FuzzQueryKind::Symbol => {
            if let Some(symbol) = c.get_symbol_at_location_exported(node) {
                return c.symbol_to_string_exported(symbol);
            }
        }
        FuzzQueryKind::ContextualType => {
            if let Some(t) = c.get_contextual_type_exported(node, ContextFlags::None) {
                return c.type_to_string_exported(t);
            }
        }
        FuzzQueryKind::Signature => {
            let signature = c.get_resolved_signature_exported(node);
            return c.signature_to_string_ex(signature, None, TypeFormatFlags::None, None);
        }
        FuzzQueryKind::TypeOfSymbol => {
            if let Some(symbol) = c.get_symbol_at_location_exported(node) {
                let t = c.get_type_of_symbol_exported(symbol);
                let mut result = c.type_to_string_exported(t);
                if symbol.flags().intersects(
                    SymbolFlags::Class
                        | SymbolFlags::Interface
                        | SymbolFlags::TypeAlias
                        | SymbolFlags::Enum
                        | SymbolFlags::TypeParameter,
                ) {
                    let declared = c.get_declared_type_of_symbol_exported(symbol);
                    result += "; declared ";
                    result += &c.type_to_string_exported(declared);
                }
                return result;
            }
        }
        FuzzQueryKind::Members => return fuzz_members(c, node),
        FuzzQueryKind::DerivedTypes => {
            let t = c.get_type_at_location(node);
            let derived = [
                Some(c.get_apparent_type_exported(t)),
                c.get_awaited_type_exported(t),
                c.get_base_constraint_of_type_exported(t),
            ];
            let mut parts = Vec::with_capacity(derived.len());
            for d in derived {
                parts.push(match d {
                    None => "none".to_string(),
                    Some(d) => c.type_to_string_exported(d),
                });
            }
            return parts.join("; ");
        }
        _ => {}
    }
    String::new()
}

// fuzzMembers returns the properties, signatures and base types of the type
// of a declaration name, the first few of each.
fn fuzz_members(c: &mut Checker, node: P<Node>) -> String {
    const LIMIT: usize = 12;
    let mut b = String::new();
    let t = c.get_type_at_location(node);
    for (i, &prop) in c.get_properties_of_type_exported(t).iter().enumerate() {
        if i == LIMIT {
            b.push_str("...; ");
            break;
        }
        let name = c.symbol_to_string_exported(prop);
        let prop_type = c.get_type_of_symbol_exported(prop);
        let _ = write!(b, "{name}: {}; ", c.type_to_string_exported(prop_type));
    }
    for kind in [SignatureKind::Call, SignatureKind::Construct] {
        for (i, &signature) in c.get_signatures_of_type_exported(t, kind).iter().enumerate() {
            if i == LIMIT {
                b.push_str("...; ");
                break;
            }
            let _ = write!(
                b,
                "{}; ",
                c.signature_to_string_ex(signature, None, TypeFormatFlags::None, None)
            );
        }
    }
    if let Some(symbol) = c.get_symbol_at_location_exported(node)
        && symbol.flags().intersects(SymbolFlags::Class | SymbolFlags::Interface)
    {
        let declared = c.get_declared_type_of_symbol_exported(symbol);
        for &base in c.get_base_types_exported(declared) {
            let _ = write!(b, "base {}; ", c.type_to_string_exported(base));
        }
    }
    b
}

// fuzzAssignCheckers returns, for half of the seeds, a random assignment of
// files to up to four checkers, so that results cannot depend on which
// files share a checker.
fn fuzz_assign_checkers(rng: &mut Rand) -> Option<AssignCheckers> {
    if rng.int_n(2) == 0 {
        return None;
    }
    let count = 2 + rng.int_n(3);
    let seed = rng.uint64();
    Some(Arc::new(move |files: &[P<SourceFile>]| {
        let mut r = Rand::new_pcg(seed, 0);
        let mut associations = vec![0; files.len()];
        for association in &mut associations {
            *association = r.int_n(count);
        }
        associations
    }))
}

// tsrs-only: a program of the fuzzing, freed when this is dropped (Go's garbage collector takes it once nothing refers
// to it). A minimized divergence makes hundreds of programs for one test, which would otherwise all stay. What the
// fuzzing keeps of a program is owned text (FuzzResult, the report); the nodes its queries name belong to a program
// that outlives them (`query_program`). Trial programs put their checkers in regions of their own
// (`create_program_with_checkers`), which the program gives back; their trees stay with the thread's arenas.
struct FuzzProgram(&'static dyn ProgramLike);

impl Drop for FuzzProgram {
    fn drop(&mut self) {
        // SAFETY: `create_program_with_checkers` made the program for this value alone, and it shares nothing with
        // another program. Everything taken from it (checker handles, the language service, node lists, queries) is
        // dropped before it: they are made after it, in the same scope.
        unsafe { compiler::free_unshared_program(self.0.program()) };
    }
}

// fuzzRun answers queries, given in the files of the program that
// fuzzQueries was given, in a fresh program, then returns its results.
fn fuzz_run(
    ctx: &compiler::Context,
    host: &Arc<dyn CompilerHost>,
    config: P<ParsedCommandLine>,
    assign: Option<AssignCheckers>,
    queries: &[FuzzQuery],
) -> FuzzResult {
    let owner =
        FuzzProgram(create_program_with_checkers(Arc::clone(host), config, assign, true, true));
    let program = owner.0;
    let files = fuzz_checked_files(program);
    // Queries name nodes of another program over the same files, so find
    // the same nodes here by their index.
    let mut nodes_by_file: FxHashMap<String, Vec<P<Node>>> = FxHashMap::default();
    for &file in &files {
        nodes_by_file.insert(file.file_name().to_string(), fuzz_nodes(file));
    }
    let lang = FUZZ_LS.then(|| fuzz_language_service(program.program()));
    for q in queries {
        let file = program.get_source_file(q.file.file_name());
        match q.kind {
            FuzzQueryKind::Diagnostics => {
                program.get_semantic_diagnostics(ctx, file);
                continue;
            }
            FuzzQueryKind::Emit => {
                let discard: compiler::WriteFile<'_> = &fuzz_discard_output;
                program.emit(
                    ctx,
                    compiler::EmitOptions {
                        target_source_files: Some(file.into_iter().collect()),
                        write_file: Some(discard),
                        ..Default::default()
                    },
                );
                continue;
            }
            FuzzQueryKind::InlayHints => {
                fuzz_ls_result(ctx, lang.as_ref().unwrap(), file.unwrap(), None, q.kind);
                continue;
            }
            _ => {}
        }
        let file = file.unwrap();
        let node = nodes_by_file[file.file_name()][q.index];
        if fuzz_is_ls_query(q.kind) {
            fuzz_ls_result(ctx, lang.as_ref().unwrap(), file, Some(node), q.kind);
            continue;
        }
        let mut c = program.program().get_type_checker_for_file(ctx, file);
        fuzz_query_result(&mut c, node, q.kind);
    }

    let mut diags = Vec::new();
    diags.extend(program.get_syntactic_diagnostics(ctx, None));
    diags.extend(program.get_semantic_diagnostics(ctx, None));
    diags.extend(program.get_global_diagnostics(ctx));
    if program.options().get_emit_declarations() {
        diags.extend(program.get_declaration_diagnostics(ctx, None));
    }
    let mut result = FuzzResult::new();
    for d in compiler::sort_and_deduplicate_diagnostics(&diags) {
        let mut b = String::new();
        fuzz_format_diagnostic(&mut b, d, "");
        result.push(b);
    }
    let emitted = Mutex::new(Vec::new());
    let write_file: compiler::WriteFile<'_> =
        &|file_name: &str, text: &str, _: &mut compiler::WriteFileData| {
            emitted.lock().unwrap().push(format!("emit of {file_name}:\n{text}"));
            Ok(())
        };
    program.emit(ctx, compiler::EmitOptions { write_file: Some(write_file), ..Default::default() });
    result.extend(emitted.into_inner().unwrap());
    for &file in &files {
        let mut c = program.program().get_type_checker_for_file(ctx, file);
        for (i, &node) in nodes_by_file[file.file_name()].iter().enumerate() {
            for kind in fuzz_node_query_kinds(node) {
                if fuzz_is_ls_query(kind) {
                    continue;
                }
                let r = fuzz_query_result(&mut c, node, kind);
                if !r.is_empty() {
                    result.push(format!(
                        "{}: {r}",
                        FuzzQuery { file, node: Some(node), index: i, kind }
                    ));
                }
            }
        }
    }
    if let Some(lang) = &lang {
        // Language service requests take the checker themselves.
        for &file in &files {
            let r = fuzz_ls_result(ctx, lang, file, None, FuzzQueryKind::InlayHints);
            if !r.is_empty() {
                result.push(format!(
                    "{}: {r}",
                    FuzzQuery { file, node: None, index: 0, kind: FuzzQueryKind::InlayHints }
                ));
            }
            for (i, &node) in nodes_by_file[file.file_name()].iter().enumerate() {
                for kind in fuzz_node_query_kinds(node) {
                    if !fuzz_is_ls_query(kind) {
                        continue;
                    }
                    let r = fuzz_ls_result(ctx, lang, file, Some(node), kind);
                    if !r.is_empty() {
                        result.push(format!(
                            "{}: {r}",
                            FuzzQuery { file, node: Some(node), index: i, kind }
                        ));
                    }
                }
            }
        }
    }
    result
}

#[expect(clippy::unnecessary_wraps, reason = "the signature is the emit WriteFile callback's")]
fn fuzz_discard_output(_: &str, _: &str, _: &mut compiler::WriteFileData) -> Result<(), String> {
    Ok(())
}

fn fuzz_format_diagnostic(b: &mut String, d: P<Diagnostic>, indent: &str) {
    b.push_str(indent);
    if let Some(file) = d.file() {
        let (line, character) =
            scanner::get_ecma_line_and_utf16_character_of_position(&*file, d.pos().unwrap_or(0));
        let _ = write!(b, "{}({},{}): ", file.file_name(), line + 1, character as usize + 1);
    }
    let _ = write!(b, "TS{}: {}", d.code(), d.localize());
    for &chained in d.message_chain() {
        b.push('\n');
        fuzz_format_diagnostic(b, chained, &format!("{indent}    "));
    }
    for &related in d.related_information() {
        b.push('\n');
        fuzz_format_diagnostic(b, related, &format!("{indent}    related "));
    }
}

// fuzzDiff describes how actual differs from expected, or returns "".
fn fuzz_diff(expected: &FuzzResult, actual: &FuzzResult) -> String {
    let mut count: FxHashMap<&str, i64> = FxHashMap::default();
    for line in expected {
        *count.entry(line).or_default() += 1;
    }
    for line in actual {
        *count.entry(line).or_default() -= 1;
    }
    let mut b = String::new();
    for line in expected {
        let c = count.get_mut(line.as_str()).unwrap();
        if *c > 0 {
            *c -= 1;
            let _ = writeln!(b, "- {line}");
        }
    }
    for line in actual {
        let c = count.get_mut(line.as_str()).unwrap();
        if *c < 0 {
            *c += 1;
            let _ = writeln!(b, "+ {line}");
        }
    }
    b
}

// Go's `hash/fnv` New64a over data.
fn fnv64a(data: &[u8]) -> u64 {
    let mut hash: u64 = 14_695_981_039_346_656_037;
    for &byte in data {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(1_099_511_628_211);
    }
    hash
}

// Go's `math/rand/v2` Rand over a PCG source (`rand.New(rand.NewPCG(seed1, seed2))`), as of the Go version `ts-ref`
// builds with: the methods the fuzzing uses, giving the same streams as Go on 64-bit machines.
struct Rand {
    hi: u64,
    lo: u64,
}

impl Rand {
    fn new_pcg(seed1: u64, seed2: u64) -> Rand {
        Rand { hi: seed1, lo: seed2 }
    }

    // pcg.go next
    fn next(&mut self) -> (u64, u64) {
        const MUL_HI: u64 = 2_549_297_995_355_413_924;
        const MUL_LO: u64 = 4_865_540_595_714_422_341;
        const INC_HI: u64 = 6_364_136_223_846_793_005;
        const INC_LO: u64 = 1_442_695_040_888_963_407;

        // state = state * mul + inc
        let product = u128::from(self.lo) * u128::from(MUL_LO);
        let mut hi = (product >> 64) as u64;
        let lo = product as u64;
        hi = hi
            .wrapping_add(self.hi.wrapping_mul(MUL_LO))
            .wrapping_add(self.lo.wrapping_mul(MUL_HI));
        let (lo, carry) = lo.overflowing_add(INC_LO);
        let hi = hi.wrapping_add(INC_HI).wrapping_add(u64::from(carry));
        self.lo = lo;
        self.hi = hi;
        (hi, lo)
    }

    // pcg.go Uint64: DXSM "double xorshift multiply"
    fn uint64(&mut self) -> u64 {
        const CHEAP_MUL: u64 = 0xda94_2042_e4dd_58b5;
        let (mut hi, lo) = self.next();
        hi ^= hi >> 32;
        hi = hi.wrapping_mul(CHEAP_MUL);
        hi ^= hi >> 48;
        hi.wrapping_mul(lo | 1)
    }

    // rand.go uint64n (64-bit machines)
    fn uint64n(&mut self, n: u64) -> u64 {
        if n.is_power_of_two() {
            // n is power of two, can mask
            return self.uint64() & (n - 1);
        }
        let mul = |x: u64| {
            let product = u128::from(x) * u128::from(n);
            ((product >> 64) as u64, product as u64)
        };
        let (mut hi, mut lo) = mul(self.uint64());
        if lo < n {
            let thresh = n.wrapping_neg() % n;
            while lo < thresh {
                (hi, lo) = mul(self.uint64());
            }
        }
        hi
    }

    // rand.go IntN
    fn int_n(&mut self, n: usize) -> usize {
        assert!(n > 0, "invalid argument to IntN");
        self.uint64n(n as u64) as usize
    }

    // rand.go Shuffle
    fn shuffle(&mut self, n: usize, mut swap: impl FnMut(usize, usize)) {
        // Fisher-Yates shuffle: https://en.wikipedia.org/wiki/Fisher%E2%80%93Yates_shuffle
        for i in (1..n).rev() {
            let j = self.uint64n(i as u64 + 1) as usize;
            swap(i, j);
        }
    }
}

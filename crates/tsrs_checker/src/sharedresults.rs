//! Finished declaration results shared between checkers (`TSRS_SHARED_RESULTS`; on in one-shot `--fast` compilations,
//! off elsewhere; notes/design-shared-results.md).
//!
//! Every checker computes the types of the declarations its files reach, so on t3code a checker that starts on a file
//! like `binCli.ts` spends about a second building types that other checkers have already built (the trace in the
//! note: 77% of that second is declarations another checker had finished first). It covers two kinds of declaration
//! in a TypeScript file, outside the leaf files the pool may free (fileregions.rs): the type of a top-level
//! `const`/`let`/`var` without a type annotation, and the return type of a top-level function, of a function or arrow
//! function such a variable is initialized with, or of a method or getter of a top-level class without type
//! parameters or heritage clauses, when the function has no type parameters, no return type annotation and is not
//! context sensitive. The type must be made only of declaration-anchored types: intrinsic and string, number and
//! bigint literal types, references to declared classes and interfaces and to tuple targets (not deferred) with such
//! arguments, instantiations of type aliases, the types of classes, enums, enum members, namespaces, functions and
//! variables (`typeof`), and unions without an origin and intersections of those.
//!
//! - **Publish.** A checker that computes such a type wraps the computation in a transparent flow memo frame
//!   (flowmemo.rs). If the frame saw no transient state older than itself (an in-progress or circular resolution, a
//!   resolving signature, a loop label, a `flowTypeCache` entry), and the computation added no diagnostic, met no
//!   circularity and reported no TS2590, the result is a function of the program, not of this checker's history. It
//!   is described in post order (`Desc`) and put in the program's store keyed by declaration.
//!   Even a diagnostic in the declaration's own file prevents sharing. An importer could cache a
//!   caller's type before checking that file and skip the computation that reports the error.
//! - **Diagnostics the importer skips.** A clean computation can still use a cached type whose
//!   computation reported an error in another file. See `add_diagnostic_while_sharing` and the
//!   compiler's `collect_semantic_diagnostics` for how these reports reach their files.
//! - **Import.** A checker about to compute the type of a declaration that is in the store, and not in progress on its
//!   own resolution stack, builds the type from the description with its own constructors instead: declared types of
//!   the anchoring declarations, `createTypeReference`, literal types and `getUnionType`, all of which intern. It
//!   ends at the same object its own computation would have ended at, since that computation would have built the
//!   same interned types; shadow mode checks exactly that.
//! - **Not copied:** everything else the computation would have done in this checker: the types of the declarations
//!   and expressions it went through, node links, relation and instantiation cache entries, the intermediate types.
//!   They are computed again if and when this checker needs them, later than in a sequential history, so this
//!   checker's creation order is no longer one that a single sequential checker could have had. Type ids reach
//!   output in two places (the note's section on exactness); the gates measure whether that changes any output.
//!
//! A one-shot `--fast` compilation imports unless `TSRS_SHARED_RESULTS=0`; `=1` imports in any program, `=shadow`
//! computes every time and, when the store had the declaration before the computation started, builds the description
//! too and panics unless both are the same type. Off under Go-compatible history and in a program whose checker pool
//! has one checker, whatever the variable says. `TSRS_SHARED_RESULTS_LOG=1` prints each publishing decision on stderr;
//! `TSRS_SHARED_RESULTS_STATS=1` prints the totals at exit (shadow mode prints nothing unless asked, so outputs
//! compare).

use crate::*;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SharedResultsMode {
    Off,
    On,
    Shadow,
}

/// Set by the CLI for a one-shot `--fast` compilation (`Checker::enable_shared_results_by_default`).
static ON_BY_DEFAULT: AtomicBool = AtomicBool::new(false);

/// `TSRS_SHARED_RESULTS` when it names a mode; unset or any other value leaves the default.
fn env_override() -> Option<SharedResultsMode> {
    static MODE: OnceLock<Option<SharedResultsMode>> = OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("TSRS_SHARED_RESULTS").as_deref() {
        Ok("1" | "on") => Some(SharedResultsMode::On),
        Ok("shadow") => Some(SharedResultsMode::Shadow),
        Ok("0" | "off") => Some(SharedResultsMode::Off),
        _ => None,
    })
}

fn configured_mode() -> SharedResultsMode {
    // Relaxed: set before the program and its checkers exist.
    env_override().unwrap_or(if ON_BY_DEFAULT.load(Ordering::Relaxed) {
        SharedResultsMode::On
    } else {
        SharedResultsMode::Off
    })
}

/// A program version's shared declaration results.
///
/// The program holds a weak reference so the last checker releases the descriptions
/// and their graph handles. A single-checker pool disables sharing at startup.
pub struct SharedResults<'db> {
    store: Mutex<Option<Weak<Store<'db>>>>,
}

impl Default for SharedResults<'_> {
    fn default() -> Self {
        Self { store: Mutex::new(Some(Weak::new())) }
    }
}

impl<'db> SharedResults<'db> {
    /// Number of checkers currently sharing results for this version.
    pub fn active_checkers(&self) -> usize {
        self.store.lock().unwrap().as_ref().map_or(0, Weak::strong_count)
    }

    fn join(&self) -> Option<Arc<Store<'db>>> {
        let mut slot = self.store.lock().unwrap();
        let weak = slot.as_mut()?;
        Some(weak.upgrade().unwrap_or_else(|| {
            let store = Arc::new(Store { shards: std::array::from_fn(|_| Mutex::default()) });
            *weak = Arc::downgrade(&store);
            store
        }))
    }
}

/// A checker's bookkeeping for the store, behind one pointer so that the checker grows by little while the prototype is
/// off. `events`, `reentry_min` and `loop_serial` are written at the flow memo's taint sites in every mode.
pub struct Track<'db> {
    /// Which flow memo taint sources fired (bits below).
    pub(crate) events: u8,
    /// The call nodes whose signatures are being resolved, innermost last (sharing on or in shadow mode).
    pub(crate) resolving_calls: Vec<P<'db, Node<'db>>>,
    /// The lowest `resolving_calls` index re-entered (`usize::MAX`: none).
    pub(crate) reentry_min: usize,
    /// The oldest flow loop stack serial whose in-process types were read (`u32::MAX`: none).
    pub(crate) loop_serial: u32,
    /// The diagnostics this checker added to a later file than the one it was checking (sharing on;
    /// `Checker::add_diagnostic_while_sharing`).
    cross_file: Vec<P<'db, Diagnostic<'db>>>,
    /// Files with a report we cannot forward. Publication resumes once all are collected.
    earlier_files: Vec<P<'db, SourceFile<'db>>>,
    store: Option<Arc<Store<'db>>>,
}

impl<'db> Track<'db> {
    fn boxed(store: Option<Arc<Store<'db>>>) -> Box<Self> {
        Box::new(Self {
            events: 0,
            resolving_calls: Vec::new(),
            reentry_min: usize::MAX,
            loop_serial: u32::MAX,
            cross_file: Vec::new(),
            earlier_files: Vec::new(),
            store,
        })
    }
}

/// Only checkers for the same live program version can exchange descriptions.
pub fn join<'db>(program: &dyn Program<'db>) -> (SharedResultsMode, Box<Track<'db>>) {
    let mode = configured_mode();
    if mode != SharedResultsMode::Off
        && !tsrs_core::compat::go_compatible_history()
        && let Some(store) = program.shared_results().and_then(SharedResults::join)
    {
        return (mode, Track::boxed(Some(store)));
    }
    (SharedResultsMode::Off, Track::boxed(None))
}

fn log_on() -> bool {
    static LOG: OnceLock<bool> = OnceLock::new();
    *LOG.get_or_init(|| {
        std::env::var("TSRS_SHARED_RESULTS_LOG").is_ok_and(|v| !v.is_empty() && v != "0")
    })
}

fn stats_on() -> bool {
    static STATS: OnceLock<bool> = OnceLock::new();
    *STATS.get_or_init(|| {
        std::env::var("TSRS_SHARED_RESULTS_STATS").is_ok_and(|v| !v.is_empty() && v != "0")
    })
}

/// One node of a description, in post order: arguments and members index earlier nodes.
enum Desc<'db> {
    Intrinsic(u8),
    String {
        value: Box<str>,
        fresh: bool,
    },
    Number {
        value: f64,
        fresh: bool,
    },
    BigInt {
        negative: bool,
        value: Box<str>,
        fresh: bool,
    },
    /// The declared type of the class or interface declared at `declaration` (no type parameters).
    Declared {
        declaration: P<'db, Node<'db>>,
    },
    /// The type of the symbol declared at `declaration` (`typeof` a class, enum, enum member, namespace, function or
    /// variable), not the root declaration itself.
    SymbolType {
        declaration: P<'db, Node<'db>>,
    },
    Reference {
        declaration: P<'db, Node<'db>>,
        args: Box<[u32]>,
    },
    /// The type alias declared at `declaration`, instantiated with `args` when it has type parameters.
    Alias {
        declaration: P<'db, Node<'db>>,
        args: Box<[u32]>,
    },
    /// A reference to the tuple target with these element infos (their labels are declarations) and readonly flag.
    Tuple {
        infos: Box<[TupleElementInfo<'db>]>,
        readonly: bool,
        args: Box<[u32]>,
    },
    Union {
        members: Box<[u32]>,
    },
    Intersection {
        members: Box<[u32]>,
    },
}

#[derive(Clone)]
enum Entry<'db> {
    Desc(Arc<[Desc<'db>]>),
    /// Computed, but not describable or not clean: nobody needs to try again.
    No,
}

const SHARDS: usize = 64;

type Shard<'db> = Mutex<FxHashMap<usize, Entry<'db>>>;

struct Store<'db> {
    shards: [Shard<'db>; SHARDS],
}

impl<'db> Store<'db> {
    fn shard(&self, key: usize) -> &Shard<'db> {
        &self.shards[(key >> 3).wrapping_mul(0x9E37_79B9) % SHARDS]
    }
    fn get(&self, key: usize) -> Option<Entry<'db>> {
        self.shard(key).lock().unwrap().get(&key).cloned()
    }
    fn put(&self, key: usize, entry: Entry<'db>) {
        self.shard(key).lock().unwrap().entry(key).or_insert(entry);
    }
}

/// `Track::events` bits, one per flow memo taint source: 1 and 2 a re-entered call resolution, 4 an emptiness
/// answer read before the type's members were resolved, 8 the flow depth limit, 16 a reduce label, 32 the inlining
/// level, 64 a flow loop's in-process types, 128 a resolution cycle.
const HISTORY_FLOW_DEPTH: u8 = 8;
const HISTORY_FLOW_LIMITS: u8 = 8 | 32;

static IMPORTED: AtomicU64 = AtomicU64::new(0);
static FN_IMPORTED: AtomicU64 = AtomicU64::new(0);
static PUBLISHED: AtomicU64 = AtomicU64::new(0);
static FN_PUBLISHED: AtomicU64 = AtomicU64::new(0);
static NOT_CLEAN: AtomicU64 = AtomicU64::new(0);
static NOT_DESCRIBABLE: AtomicU64 = AtomicU64::new(0);
static SHADOW_SAME: AtomicU64 = AtomicU64::new(0);
static BUILD_FAILED: AtomicU64 = AtomicU64::new(0);

fn count(c: &AtomicU64) {
    if stats_on() {
        // Relaxed: a statistic, read once at exit after the checker threads are joined.
        c.fetch_add(1, Ordering::Relaxed);
    }
}

/// Whether `n` is in a leaf file, whose nodes the pool may free while other checkers run (fileregions.rs): a description
/// must not point into one.
fn node_in_leaf_file<'db>(n: P<'db, Node<'db>>) -> bool {
    ast::get_source_file_of_node(n).is_some_and(|f| f.is_check_leaf())
}

/// What `shared_results_enter` decided.
pub enum SharedEnter<'db, 'cx> {
    /// Not an eligible declaration: the worker computes it, nothing to do after.
    Plain,
    /// From the store.
    Imported(P<'cx, Type<'db, 'cx>>),
    /// The worker computes it, then `shared_results_exit` gets this.
    Compute(Box<Pending<'db>>),
}

pub struct Pending<'db> {
    declaration: P<'db, Node<'db>>,
    decl_file: P<'db, SourceFile<'db>>,
    key: usize,
    found: Option<Entry<'db>>,
    before: Effects,
    events_before: u8,
    reentry_before: usize,
    loop_before: u32,
    calls_before: usize,
    inline_before: u32,
    serial_before: u32,
    frame: crate::flowmemo::FlowFrame,
}

/// What a computation must leave unchanged to be published (module docs).
#[derive(PartialEq, Eq, Clone, Copy)]
struct Effects {
    diagnostics: u32,
    cycles: u32,
    too_complex: u32,
}

impl<'db: 'cx, 'cx> Checker<'db, 'cx> {
    fn shared_results_effects(&self) -> Effects {
        Effects {
            diagnostics: self.diagnostic_adds,
            cycles: self.resolution_cycles,
            too_complex: self.too_complex_reports,
        }
    }

    fn shared_results_intrinsics(&self) -> [P<'cx, Type<'db, 'cx>>; 20] {
        [
            self.any_type,
            self.unknown_type,
            self.undefined_type,
            self.undefined_widening_type,
            self.missing_type,
            self.optional_type,
            self.null_type,
            self.null_widening_type,
            self.string_type,
            self.number_type,
            self.bigint_type,
            self.regular_false_type,
            self.false_type,
            self.regular_true_type,
            self.true_type,
            self.boolean_type,
            self.es_symbol_type,
            self.void_type,
            self.never_type,
            self.non_primitive_type,
        ]
    }

    /// The file of `declaration` when the type of the variable it declares is shared (module docs).
    fn shared_results_eligible(declaration: P<'db, Node<'db>>) -> Option<P<'db, SourceFile<'db>>> {
        if !ast::is_variable_declaration(declaration)
            || declaration.type_node().is_some()
            || declaration.initializer().is_none()
            || ast::is_in_js_file(declaration)
        {
            return None;
        }
        let list = declaration.parent().filter(|&n| ast::is_variable_declaration_list(n))?;
        let statement = list.parent().filter(|&n| ast::is_variable_statement(n))?;
        let container = statement.parent()?;
        if !(ast::is_source_file(container) || ast::is_module_block(container)) {
            return None;
        }
        let sf = ast::get_source_file_of_node(declaration)?;
        if sf.is_check_leaf() {
            return None;
        }
        Some(sf)
    }

    /// The file of `declaration` when the return type its body gives is shared (module docs). Callers pass only
    /// declarations of signatures that are not instantiations.
    fn shared_results_fn_eligible(
        &mut self,
        declaration: P<'db, Node<'db>>,
    ) -> Option<P<'db, SourceFile<'db>>> {
        if declaration.type_node().is_some()
            || !declaration.type_parameters().is_empty()
            || ast::is_in_js_file(declaration)
        {
            return None;
        }
        let parent = declaration.parent()?;
        let ok_pos = if ast::is_function_declaration(declaration) {
            ast::is_source_file(parent) || ast::is_module_block(parent)
        } else if ast::is_arrow_function(declaration) || ast::is_function_expression(declaration) {
            Self::shared_results_eligible(parent).is_some()
        } else {
            (ast::is_method_declaration(declaration)
                || ast::is_get_accessor_declaration(declaration))
                && ast::is_class_declaration(parent)
                && parent.type_parameters().is_empty()
                && parent.as_class_declaration().heritage_clauses().is_none()
                && parent
                    .parent()
                    .is_some_and(|gp| ast::is_source_file(gp) || ast::is_module_block(gp))
        };
        if !ok_pos || self.is_context_sensitive(declaration) {
            return None;
        }
        let sf = ast::get_source_file_of_node(declaration)?;
        if sf.is_check_leaf() {
            return None;
        }
        Some(sf)
    }

    /// `tag` 0 is the type of a variable, 1 the return type of a function (declarations are at least 2-byte aligned).
    fn shared_results_key(declaration: P<'db, Node<'db>>, tag: usize) -> usize {
        declaration.addr() | tag
    }

    fn shared_results_store(&self) -> &Store<'db> {
        self.shared_track.store.as_deref().expect("sharing enabled without a store")
    }

    /// What `shared_results_exit` needs after the worker computes the result of an eligible declaration.
    fn shared_results_begin_compute(
        &mut self,
        declaration: P<'db, Node<'db>>,
        decl_file: P<'db, SourceFile<'db>>,
        key: usize,
        found: Option<Entry<'db>>,
    ) -> SharedEnter<'db, 'cx> {
        let before = self.shared_results_effects();
        let events_before = std::mem::take(&mut self.shared_track.events);
        let reentry_before = std::mem::replace(&mut self.shared_track.reentry_min, usize::MAX);
        let loop_before = std::mem::replace(&mut self.shared_track.loop_serial, u32::MAX);
        let calls_before = self.shared_track.resolving_calls.len();
        let inline_before = self.inline_level;
        let serial_before = self.flow_memo.source_now();
        let frame = self.flow_frame_begin();
        SharedEnter::Compute(Box::new(Pending {
            declaration,
            decl_file,
            key,
            found,
            before,
            events_before,
            reentry_before,
            loop_before,
            calls_before,
            inline_before,
            serial_before,
            frame,
        }))
    }

    /// Before `getTypeOfVariableOrParameterOrProperty`'s worker computes the type of `symbol`: the type from the store
    /// when it has one (on mode), otherwise what `shared_results_exit` needs after the worker (eligible declarations).
    /// The worker keeps its single call site, as without the prototype.
    #[inline(never)]
    pub(crate) fn shared_results_enter(
        &mut self,
        symbol: P<'db, Symbol<'db>>,
    ) -> SharedEnter<'db, 'cx> {
        let (declaration, decl_file) = match symbol.value_declaration() {
            Some(d) => match Self::shared_results_eligible(d) {
                Some(sf) => (d, sf),
                None => return SharedEnter::Plain,
            },
            None => return SharedEnter::Plain,
        };
        let key = Self::shared_results_key(declaration, 0);
        let found = self.shared_results_store().get(key);
        if self.shared_results == SharedResultsMode::On
            && let Some(Entry::Desc(desc)) = &found
            && !self.shared_results_resolving(symbol)
        {
            if let Some(t) = self.shared_results_build(desc) {
                count(&IMPORTED);
                return SharedEnter::Imported(t);
            }
            count(&BUILD_FAILED);
        }
        self.shared_results_begin_compute(declaration, decl_file, key, found)
    }

    /// `get_return_type_from_body(declaration, CheckMode::Normal)` through the store when sharing is on. Both places
    /// that infer the return type of a function or getter declaration that is not an instantiation call it:
    /// `getReturnTypeOfSignature` and `getTypeOfAccessors` (a getter read as a property), which infer the same type
    /// from the same body, so they share one entry.
    pub(crate) fn return_type_from_body_shared(
        &mut self,
        declaration: P<'db, Node<'db>>,
    ) -> P<'cx, Type<'db, 'cx>> {
        if self.shared_results == SharedResultsMode::Off {
            return self.get_return_type_from_body(declaration, CheckMode::Normal);
        }
        match self.shared_results_enter_fn_return(declaration) {
            SharedEnter::Imported(t) => t,
            shared => {
                let t = self.get_return_type_from_body(declaration, CheckMode::Normal);
                if let SharedEnter::Compute(pending) = shared {
                    self.shared_results_exit_fn_return(declaration, *pending, t);
                }
                t
            }
        }
    }

    /// `shared_results_enter` for the return type that the body of `declaration` gives.
    #[inline(never)]
    fn shared_results_enter_fn_return(
        &mut self,
        declaration: P<'db, Node<'db>>,
    ) -> SharedEnter<'db, 'cx> {
        let Some(decl_file) = self.shared_results_fn_eligible(declaration) else {
            return SharedEnter::Plain;
        };
        let key = Self::shared_results_key(declaration, 1);
        let found = self.shared_results_store().get(key);
        if self.shared_results == SharedResultsMode::On
            && let Some(Entry::Desc(desc)) = &found
        {
            if let Some(t) = self.shared_results_build(desc) {
                count(&FN_IMPORTED);
                return SharedEnter::Imported(t);
            }
            count(&BUILD_FAILED);
        }
        self.shared_results_begin_compute(declaration, decl_file, key, found)
    }

    /// After the worker computed `t` for an eligible declaration: decide whether the computation was clean, compare
    /// with the store in shadow mode, publish.
    #[inline(never)]
    pub(crate) fn shared_results_exit(
        &mut self,
        symbol: P<'db, Symbol<'db>>,
        pending: Pending<'db>,
        t: P<'cx, Type<'db, 'cx>>,
    ) {
        self.shared_results_finish_compute(symbol.name(), pending, t, false);
    }

    /// `shared_results_exit` for the return type the body of `declaration` gave.
    #[inline(never)]
    fn shared_results_exit_fn_return(
        &mut self,
        declaration: P<'db, Node<'db>>,
        pending: Pending<'db>,
        t: P<'cx, Type<'db, 'cx>>,
    ) {
        let name = declaration.symbol().map_or("<fn>", |s| s.name());
        self.shared_results_finish_compute(name, pending, t, true);
    }

    /// `shared_results_exit` for a variable (`is_fn` false) or a return type named `name`.
    fn shared_results_finish_compute(
        &mut self,
        name: &str,
        pending: Pending<'db>,
        t: P<'cx, Type<'db, 'cx>>,
        is_fn: bool,
    ) {
        let Pending {
            declaration,
            decl_file,
            key,
            found,
            before,
            events_before,
            reentry_before,
            loop_before,
            calls_before,
            inline_before,
            serial_before,
            frame,
        } = pending;
        // Transparent: what the computation did reaches the enclosing frames as if this frame had not been begun.
        let (_transient, _height, flags) = self.flow_memo.end_transparent(frame);
        let after = self.shared_results_effects();
        let track = &mut *self.shared_track;
        let events = track.events;
        track.events |= events_before;
        let reentry = track.reentry_min;
        track.reentry_min = reentry_before.min(reentry);
        let loop_serial = track.loop_serial;
        track.loop_serial = loop_before.min(loop_serial);
        // The flow memo's transient taint is stricter than this needs: it also counts state that began inside this
        // computation. Only what began before it makes the result depend on this checker's history.
        let unclean = if reentry < calls_before {
            Some("not clean: re-entered an outer call")
        } else if loop_serial < serial_before {
            Some("not clean: outer flow loop")
        } else if events & HISTORY_FLOW_LIMITS != 0
            && (inline_before > 0 || events & HISTORY_FLOW_DEPTH != 0)
        {
            Some("not clean: flow depth or inlining limit")
        } else if flags & crate::flowmemo::FLAG_TYPE_CACHE != 0 {
            Some("not clean: flow type cache")
        } else if after.diagnostics != before.diagnostics {
            Some("not clean: diagnostics")
        } else if found.is_none() && self.earlier_files_pending() {
            Some("not clean: a diagnostic in an earlier file not collected yet")
        } else if after.cycles != before.cycles {
            Some("not clean: circularity")
        } else if after.too_complex != before.too_complex {
            Some("not clean: TS2590")
        } else {
            None
        };
        let clean = unclean.is_none();
        if let Some(Entry::Desc(desc)) = &found
            && self.shared_results == SharedResultsMode::Shadow
        {
            match self.shared_results_build(desc) {
                Some(built) if built == t => count(&SHADOW_SAME),
                built => {
                    let file = decl_file.get().file_name();
                    let local = self.type_to_string_exported(t);
                    let other = built.map_or_else(
                        || "(not buildable)".to_string(),
                        |b| self.type_to_string_exported(b),
                    );
                    panic!(
                        "TSRS_SHARED_RESULTS=shadow: the type of `{name}` ({file}) computed here is `{local}` (id {:?}), the shared description builds `{other}` (id {:?}); clean here: {clean}",
                        t.id,
                        built.map(|b| b.id)
                    );
                }
            }
            return;
        }
        if found.is_none() {
            // Not clean depends on this checker's history: another checker's computation may still publish it.
            // Not describable depends on the type only.
            let outcome = if let Some(reason) = unclean {
                count(&NOT_CLEAN);
                Err(reason)
            } else {
                match self.shared_results_describe(t, declaration) {
                    Ok(desc) => {
                        count(if is_fn { &FN_PUBLISHED } else { &PUBLISHED });
                        self.shared_results_store().put(key, Entry::Desc(desc.into()));
                        Ok(())
                    }
                    Err(reason) => {
                        count(&NOT_DESCRIBABLE);
                        self.shared_results_store().put(key, Entry::No);
                        Err(reason)
                    }
                }
            };
            if log_on() {
                let file = decl_file.get().file_name();
                eprintln!(
                    "tsrs: shared results: {}{} {} {file}: {:?} events {events:#04x}",
                    if is_fn { "fn:" } else { "" },
                    name,
                    t.id.0,
                    outcome
                );
            }
        }
    }

    /// A clean published type can depend on a cached computation that reported a diagnostic. An
    /// importer skips both computations. Single-threaded Go collects each file just after checking
    /// it, so keep reports in *later* files. For earlier files we cannot tell whether Go would
    /// report them. Don't publish from this checker until those files have been collected.
    #[inline(never)]
    pub(crate) fn add_diagnostic_while_sharing(
        &mut self,
        diagnostic: P<'db, Diagnostic<'db>>,
    ) -> P<'db, Diagnostic<'db>> {
        let count = self.diagnostics.count();
        let added = self.diagnostics.add(diagnostic);
        if self.diagnostics.count() != count
            && let Some(file) = added.file()
            && self.checking_file != Some(file)
            && !file.is_check_leaf()
            && let Some((target, collected)) = self.program.diagnostics_slot(file)
        {
            let checking = self.checking_file.and_then(|f| self.program.diagnostics_slot(f));
            if checking.is_some_and(|(position, _)| position < target) {
                // Don't re-open a file this same checker already finished in a reordered pass.
                if !self
                    .source_file_links
                    .try_get(file)
                    .is_some_and(|links| links.type_checked.get())
                {
                    self.shared_track.cross_file.push(added);
                }
            } else if !collected
                && !self.shared_track.earlier_files.contains(&file)
                && !self.program.hidden_by_ts_ignore(added)
            {
                self.shared_track.earlier_files.push(file);
            }
        }
        added
    }

    fn earlier_files_pending(&mut self) -> bool {
        while let Some(&file) = self.shared_track.earlier_files.last() {
            if self.program.diagnostics_slot(file).is_some_and(|(_, collected)| !collected) {
                return true;
            }
            self.shared_track.earlier_files.pop();
        }
        false
    }

    /// Whether this checker imports results other checkers finished (sharing on for its program).
    pub fn imports_shared_results(&self) -> bool {
        self.shared_results == SharedResultsMode::On
    }

    /// Take the reports saved by `add_diagnostic_while_sharing` for later files in program order.
    pub fn take_cross_file_diagnostics(&mut self) -> Vec<P<'db, Diagnostic<'db>>> {
        std::mem::take(&mut self.shared_track.cross_file)
    }

    /// `getResolvedSignature` starts resolving `node` (sharing on or in shadow mode).
    #[inline(never)]
    pub(crate) fn shared_results_call_enter(&mut self, node: P<'db, Node<'db>>) {
        self.shared_track.resolving_calls.push(node);
    }

    #[inline(never)]
    pub(crate) fn shared_results_call_exit(&mut self) {
        self.shared_track.resolving_calls.pop();
    }

    /// A call whose signature is being resolved was asked for again (`getResolvedSignature`,
    /// `getContextualTypeForArgumentAtIndex`): remember how far out it is.
    #[cold]
    #[inline(never)]
    pub(crate) fn note_call_reentry(&mut self, node: P<'db, Node<'db>>) {
        if self.shared_results != SharedResultsMode::Off {
            let track = &mut *self.shared_track;
            let at = track.resolving_calls.iter().rposition(|&n| n == node).unwrap_or(0);
            track.reentry_min = track.reentry_min.min(at);
        }
    }

    /// Whether the type of `symbol` is being resolved on this checker's stack (then the normal path reports the cycle).
    fn shared_results_resolving(&self, symbol: P<'db, Symbol<'db>>) -> bool {
        self.type_resolutions.iter().any(|r| {
            r.target == TypeSystemEntity::Symbol(symbol)
                && r.property_name == TypeSystemPropertyName::Type
        })
    }

    /// The post-order description of `t`, or what part of it is outside the category.
    fn shared_results_describe(
        &mut self,
        t: P<'cx, Type<'db, 'cx>>,
        root_decl: P<'db, Node<'db>>,
    ) -> Result<Vec<Desc<'db>>, &'db str> {
        let mut out = Vec::new();
        let mut index: FxHashMap<P<'cx, Type<'db, 'cx>>, u32> = FxHashMap::default();
        let mut visiting: FxHashSet<P<'cx, Type<'db, 'cx>>> = FxHashSet::default();
        let intrinsics = self.shared_results_intrinsics();
        self.shared_results_describe_into(
            t,
            root_decl,
            &intrinsics,
            &mut out,
            &mut index,
            &mut visiting,
        )?;
        Ok(out)
    }

    /// The declaration that anchors a class or interface target, if it leads back to `target` in this checker.
    fn shared_results_anchor(
        &mut self,
        target: P<'cx, Type<'db, 'cx>>,
    ) -> Option<P<'db, Node<'db>>> {
        let found = self.shared_results_anchor_worker(target);
        if let Err(why) = found
            && log_on()
        {
            let name = target.symbol().map_or("?", |s| s.name());
            eprintln!(
                "tsrs: shared results: anchor {name}: {why} (object flags {:?})",
                target.object_flags()
            );
        }
        found.ok()
    }

    fn shared_results_anchor_worker(
        &mut self,
        target: P<'cx, Type<'db, 'cx>>,
    ) -> Result<P<'db, Node<'db>>, &'db str> {
        if !target.object_flags().intersects(ObjectFlags::ClassOrInterface) {
            return Err("not a class or interface");
        }
        if target.object_flags().intersects(ObjectFlags::Tuple) {
            return Err("tuple");
        }
        let symbol = target.symbol().ok_or("no symbol")?;
        let declaration = *symbol.declarations().first().ok_or("no declaration")?;
        if node_in_leaf_file(declaration) {
            return Err("leaf declaration");
        }
        let s = self.get_symbol_of_declaration(declaration).ok_or("declaration has no symbol")?;
        if self.get_declared_type_of_symbol(s) != target {
            return Err(if s == symbol {
                "declared type differs"
            } else {
                "declaration leads to another symbol"
            });
        }
        Ok(declaration)
    }

    /// The declaration whose symbol's type is `t` (`Desc::SymbolType`), if it leads back to `t` in this checker and is
    /// not `root_decl`, the declaration being described.
    fn shared_results_symbol_type_anchor(
        &mut self,
        t: P<'cx, Type<'db, 'cx>>,
        root_decl: P<'db, Node<'db>>,
    ) -> Option<P<'db, Node<'db>>> {
        let symbol = t.symbol()?;
        if symbol.flags().intersects(SymbolFlags::Transient) {
            return None;
        }
        let declaration =
            symbol.value_declaration().or_else(|| symbol.declarations().first().copied())?;
        if declaration == root_decl || node_in_leaf_file(declaration) {
            return None;
        }
        let ok_kind = ast::is_class_declaration(declaration)
            || ast::is_enum_declaration(declaration)
            || ast::is_enum_member(declaration)
            || ast::is_module_declaration(declaration)
            || ast::is_function_declaration(declaration)
            || ast::is_variable_declaration(declaration);
        if !ok_kind {
            return None;
        }
        let s = self.get_symbol_of_declaration(declaration)?;
        if s == symbol && self.get_type_of_symbol(s) == t { Some(declaration) } else { None }
    }

    /// The declaration and type arguments of `t`'s alias (`Desc::Alias`), if they lead back to `t` in this checker.
    fn shared_results_alias_anchor(
        &mut self,
        t: P<'cx, Type<'db, 'cx>>,
        alias: P<'cx, TypeAlias<'db, 'cx>>,
    ) -> Option<(P<'db, Node<'db>>, &'cx [P<'cx, Type<'db, 'cx>>])> {
        let symbol = alias.symbol()?;
        let declaration = *symbol.declarations().first()?;
        if node_in_leaf_file(declaration) {
            return None;
        }
        let s = self.get_symbol_of_declaration(declaration)?;
        if s != symbol {
            return None;
        }
        let raw_args = alias.type_arguments();
        let rebuilt = if raw_args.is_empty() {
            self.get_declared_type_of_symbol(s)
        } else {
            self.get_type_alias_instantiation(s, raw_args, None)
        };
        if rebuilt == t { Some((declaration, raw_args)) } else { None }
    }

    /// Describes `t` once, after its arguments and members, and returns its index in `out`.
    fn shared_results_describe_into(
        &mut self,
        t: P<'cx, Type<'db, 'cx>>,
        root_decl: P<'db, Node<'db>>,
        intrinsics: &[P<'cx, Type<'db, 'cx>>; 20],
        out: &mut Vec<Desc<'db>>,
        index: &mut FxHashMap<P<'cx, Type<'db, 'cx>>, u32>,
        visiting: &mut FxHashSet<P<'cx, Type<'db, 'cx>>>,
    ) -> Result<u32, &'db str> {
        if let Some(&i) = index.get(&t) {
            return Ok(i);
        }
        if out.len() > 4096 {
            return Err("too large");
        }
        if !visiting.insert(t) {
            return Err("recursive type");
        }
        let res = self.shared_results_describe_node(t, root_decl, intrinsics, out, index, visiting);
        visiting.remove(&t);
        let node = res?;
        out.push(node);
        let i = (out.len() - 1) as u32;
        index.insert(t, i);
        Ok(i)
    }

    /// The description node of `t`, whose arguments and members `shared_results_describe_into` adds first.
    fn shared_results_describe_node(
        &mut self,
        t: P<'cx, Type<'db, 'cx>>,
        root_decl: P<'db, Node<'db>>,
        intrinsics: &[P<'cx, Type<'db, 'cx>>; 20],
        out: &mut Vec<Desc<'db>>,
        index: &mut FxHashMap<P<'cx, Type<'db, 'cx>>, u32>,
        visiting: &mut FxHashSet<P<'cx, Type<'db, 'cx>>>,
    ) -> Result<Desc<'db>, &'db str> {
        if let Some(i) = intrinsics.iter().position(|&x| x == t) {
            return Ok(Desc::Intrinsic(i as u8));
        }
        if let Some(alias) = t.alias() {
            if let Some((declaration, raw_args)) = self.shared_results_alias_anchor(t, alias) {
                let mut args = Vec::with_capacity(raw_args.len());
                for &a in raw_args {
                    args.push(self.shared_results_describe_into(
                        a, root_decl, intrinsics, out, index, visiting,
                    )?);
                }
                return Ok(Desc::Alias { declaration, args: args.into() });
            }
            return Err("alias");
        }
        let flags = t.flags();
        if flags.intersects(TypeFlags::EnumLiteral | TypeFlags::UniqueESSymbol) {
            if let Some(declaration) = self.shared_results_symbol_type_anchor(t, root_decl) {
                return Ok(Desc::SymbolType { declaration });
            }
            return Err(if flags.intersects(TypeFlags::EnumLiteral) {
                "enum literal"
            } else {
                "unique symbol"
            });
        }
        if flags.intersects(
            TypeFlags::StringLiteral | TypeFlags::NumberLiteral | TypeFlags::BigIntLiteral,
        ) {
            let lit = t.as_literal_type();
            let fresh = lit.regular_type() != Some(t);
            return match lit.value() {
                Some(LiteralValue::String(s)) => Ok(Desc::String { value: s.into(), fresh }),
                Some(LiteralValue::Number(n)) => Ok(Desc::Number { value: n.0, fresh }),
                Some(LiteralValue::BigInt(b)) => {
                    Ok(Desc::BigInt { negative: b.negative, value: b.base10_value.into(), fresh })
                }
                _ => Err("literal kind"),
            };
        }
        if flags.intersects(TypeFlags::Union) {
            if t.as_union_type().origin().is_some() {
                return Err("union origin");
            }
            let mut members = Vec::with_capacity(t.types().len());
            for &m in t.types() {
                members.push(self.shared_results_describe_into(
                    m, root_decl, intrinsics, out, index, visiting,
                )?);
            }
            return Ok(Desc::Union { members: members.into() });
        }
        if flags.intersects(TypeFlags::Intersection) {
            let mut members = Vec::with_capacity(t.types().len());
            for &m in t.types() {
                members.push(self.shared_results_describe_into(
                    m, root_decl, intrinsics, out, index, visiting,
                )?);
            }
            return Ok(Desc::Intersection { members: members.into() });
        }
        if flags.intersects(TypeFlags::Object) {
            let of = t.object_flags();
            if of.intersects(ObjectFlags::ClassOrInterface) {
                if !t.as_interface_type().type_parameters().is_empty() {
                    return Err("generic declared type");
                }
                return Ok(Desc::Declared {
                    declaration: self.shared_results_anchor(t).ok_or("anchor")?,
                });
            }
            if of.intersects(ObjectFlags::Reference)
                && t.target()
                    .is_some_and(|target| target.object_flags().intersects(ObjectFlags::Tuple))
            {
                if t.as_type_reference().node().is_some() {
                    return Err("deferred reference");
                }
                let target = t.target().unwrap();
                let tuple = target.as_tuple_type();
                let infos: Box<[TupleElementInfo<'db>]> = tuple.element_infos.get().into();
                if infos.iter().any(|i| i.labeled_declaration.is_some_and(node_in_leaf_file)) {
                    return Err("tuple leaf label");
                }
                let readonly = tuple.readonly;
                let type_args = self.get_type_arguments(t);
                let mut args = Vec::with_capacity(type_args.len());
                for &a in type_args {
                    args.push(self.shared_results_describe_into(
                        a, root_decl, intrinsics, out, index, visiting,
                    )?);
                }
                return Ok(Desc::Tuple { infos, readonly, args: args.into() });
            }
            if of.intersects(ObjectFlags::Reference) {
                if t.as_type_reference().node().is_some() {
                    return Err("deferred reference");
                }
                let declaration = t
                    .target()
                    .and_then(|target| self.shared_results_anchor(target))
                    .ok_or("anchor")?;
                let type_args = self.get_type_arguments(t);
                let mut args = Vec::with_capacity(type_args.len());
                for &a in type_args {
                    args.push(self.shared_results_describe_into(
                        a, root_decl, intrinsics, out, index, visiting,
                    )?);
                }
                return Ok(Desc::Reference { declaration, args: args.into() });
            }
            if of.intersects(ObjectFlags::Anonymous) {
                if let Some(declaration) = self.shared_results_symbol_type_anchor(t, root_decl) {
                    return Ok(Desc::SymbolType { declaration });
                }
                return Err("anonymous object");
            }
            if of.intersects(ObjectFlags::Mapped) {
                return Err("mapped");
            }
            return Err("other object");
        }
        Err("other type")
    }

    fn shared_results_declared(
        &mut self,
        declaration: P<'db, Node<'db>>,
    ) -> Option<P<'cx, Type<'db, 'cx>>> {
        let s = self.get_symbol_of_declaration(declaration)?;
        let t = self.get_declared_type_of_symbol(s);
        t.object_flags().intersects(ObjectFlags::ClassOrInterface).then_some(t)
    }

    fn shared_results_build(&mut self, desc: &[Desc<'db>]) -> Option<P<'cx, Type<'db, 'cx>>> {
        let intrinsics = self.shared_results_intrinsics();
        let mut built: Vec<P<'cx, Type<'db, 'cx>>> = Vec::with_capacity(desc.len());
        for d in desc {
            let t = match d {
                Desc::Intrinsic(i) => intrinsics[*i as usize],
                Desc::String { value, fresh } => {
                    let r = self.get_string_literal_type(value);
                    if *fresh { self.get_fresh_type_of_literal_type(r) } else { r }
                }
                Desc::Number { value, fresh } => {
                    let r = self.get_number_literal_type(jsnum::Number(*value));
                    if *fresh { self.get_fresh_type_of_literal_type(r) } else { r }
                }
                Desc::BigInt { negative, value, fresh } => {
                    let r = self.get_big_int_literal_type(jsnum::new_pseudo_big_int(
                        self.db.config,
                        value,
                        *negative,
                    ));
                    if *fresh { self.get_fresh_type_of_literal_type(r) } else { r }
                }
                Desc::Declared { declaration } => self.shared_results_declared(*declaration)?,
                Desc::SymbolType { declaration } => {
                    let s = self.get_symbol_of_declaration(*declaration)?;
                    self.get_type_of_symbol(s)
                }
                Desc::Reference { declaration, args } => {
                    let target = self.shared_results_declared(*declaration)?;
                    let args: Vec<P<'cx, Type<'db, 'cx>>> =
                        args.iter().map(|&i| built[i as usize]).collect();
                    self.create_type_reference(target, &args)
                }
                Desc::Alias { declaration, args } => {
                    let s = self.get_symbol_of_declaration(*declaration)?;
                    if args.is_empty() {
                        self.get_declared_type_of_symbol(s)
                    } else {
                        let args: Vec<P<'cx, Type<'db, 'cx>>> =
                            args.iter().map(|&i| built[i as usize]).collect();
                        self.get_type_alias_instantiation(s, &args, None)
                    }
                }
                Desc::Tuple { infos, readonly, args } => {
                    let target = self.get_tuple_target_type(infos, *readonly);
                    if !target.object_flags().intersects(ObjectFlags::Tuple) {
                        return None;
                    }
                    let args: Vec<P<'cx, Type<'db, 'cx>>> =
                        args.iter().map(|&i| built[i as usize]).collect();
                    self.create_type_reference(target, &args)
                }
                Desc::Union { members } => {
                    let members: Vec<P<'cx, Type<'db, 'cx>>> =
                        members.iter().map(|&i| built[i as usize]).collect();
                    self.get_union_type(&members)
                }
                Desc::Intersection { members } => {
                    let members: Vec<P<'cx, Type<'db, 'cx>>> =
                        members.iter().map(|&i| built[i as usize]).collect();
                    self.get_intersection_type(&members)
                }
            };
            built.push(t);
        }
        built.last().copied()
    }

    /// Turns sharing on for checkers created from here on, unless `TSRS_SHARED_RESULTS` says otherwise. The CLI calls
    /// it before a one-shot `--fast` compilation creates its program; watch mode, `--build`, the language server, the
    /// API, the linter and the test harnesses don't.
    pub fn enable_shared_results_by_default() {
        // Relaxed: see `configured_mode`.
        ON_BY_DEFAULT.store(true, Ordering::Relaxed);
    }

    /// Records how many checkers `program`'s pool creates. A program with one checker stays out of the store, whatever
    /// the mode: no other checker could import what it publishes. The pool calls it before creating the checkers.
    pub fn note_shared_results_checker_count(program: &dyn Program<'db>, count: usize) {
        if let Some(results) = program.shared_results() {
            let mut slot = results.store.lock().unwrap();
            if count == 1 {
                *slot = None;
            } else {
                slot.get_or_insert_with(Weak::new);
            }
        }
    }

    /// Prints the process totals when `TSRS_SHARED_RESULTS_STATS` is set (call at exit).
    pub fn shared_results_finish() {
        if !stats_on() {
            return;
        }
        // Relaxed: read at exit, after the checker threads that counted were joined.
        let g = |c: &AtomicU64| c.load(Ordering::Relaxed);
        eprintln!(
            "tsrs: shared results: {} imported, {} published, {} not clean, {} not describable, {} builds failed, {} shadow checks equal",
            g(&IMPORTED) + g(&FN_IMPORTED),
            g(&PUBLISHED) + g(&FN_PUBLISHED),
            g(&NOT_CLEAN),
            g(&NOT_DESCRIBABLE),
            g(&BUILD_FAILED),
            g(&SHADOW_SAME)
        );
    }
}

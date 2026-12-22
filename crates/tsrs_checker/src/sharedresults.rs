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
//! variables (`typeof`), type parameters and `this` types, the types of type nodes (type literals, function,
//! constructor and mapped types, deferred references) and their instantiations, and unions and intersections of those.
//! Nothing interns the type of an object literal, so a rebuilt one would be a different type. One inside the type of
//! another top-level variable is described by its place there (`Desc::Within`), and any other is left out.
//!
//! - **Publish.** A checker that computes such a type wraps the computation in a transparent flow memo frame
//!   (flowmemo.rs). If the frame saw no transient state older than itself (an in-progress or circular resolution, a
//!   signature being resolved or put off, a loop label, a `flowTypeCache` entry), and the computation added no diagnostic other than a suggestion, met no
//!   circularity and reported no TS2590, the result is a function of the program, not of this checker's history. It
//!   is described in post order (`Desc`) and put in a process-wide store keyed by the program and the declaration.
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
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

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

/// The program whose checkers use the store, and how many of them are alive (`join`).
static ACTIVE: Mutex<(usize, usize)> = Mutex::new((0, 0));

/// The program whose checker pool has a single checker (`Checker::note_shared_results_checker_count`), 0 if none.
static ONE_CHECKER_PROGRAM: AtomicUsize = AtomicUsize::new(0);

fn program_addr(program: &'static dyn Program) -> usize {
    std::ptr::from_ref(program).cast::<()>() as usize
}

/// Held by a checker that uses the store; dropping the last one lets the next program start with an empty store.
pub struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        let mut active = ACTIVE.lock().unwrap();
        active.1 -= 1;
    }
}

/// A checker's bookkeeping for the store, behind one pointer so that the checker grows by little while the prototype is
/// off. `events`, `reentry_min` and `loop_serial` are written at the flow memo's taint sites in every mode.
pub struct Track {
    /// Which flow memo taint sources fired (bits below).
    pub(crate) events: u8,
    /// The call nodes whose signatures are being resolved, innermost last (sharing on or in shadow mode).
    pub(crate) resolving_calls: Vec<P<Node>>,
    /// The lowest `resolving_calls` index re-entered (`usize::MAX`: none).
    pub(crate) reentry_min: usize,
    /// The calls whose resolution was put off (`CheckMode::SkipGenericFunctions`), by when. Their links keep
    /// `resolvingSignature` although nothing resolves them any more, as in Go.
    deferred_calls: FxHashMap<P<Node>, u32>,
    /// Counts deferrals and computations of eligible declarations, to order one against the other.
    clock: u32,
    /// The earliest `deferred_calls` time whose leftover marker was read (`u32::MAX`: none).
    deferred_min: u32,
    /// The oldest flow loop stack serial whose in-process types were read (`u32::MAX`: none).
    pub(crate) loop_serial: u32,
    /// The oldest `flowTypeCache` entry read, by the flow memo serial at which it was made (`u32::MAX`: none).
    pub(crate) type_cache_min: u32,
    /// The diagnostics this checker added to a later file than the one it was checking (sharing on;
    /// `Checker::add_diagnostic_while_sharing`).
    cross_file: Vec<P<Diagnostic>>,
    /// Files with a report we cannot forward. Publication resumes once all are collected.
    earlier_files: Vec<P<SourceFile>>,
    /// Keeps this checker's program the store's while the checker lives; held for its drop.
    _guard: Option<Guard>,
}

impl Track {
    fn boxed(guard: Option<Guard>) -> Box<Self> {
        Box::new(Self {
            events: 0,
            resolving_calls: Vec::new(),
            reentry_min: usize::MAX,
            deferred_calls: FxHashMap::default(),
            clock: 0,
            deferred_min: u32::MAX,
            loop_serial: u32::MAX,
            type_cache_min: u32::MAX,
            cross_file: Vec::new(),
            earlier_files: Vec::new(),
            _guard: guard,
        })
    }
}

/// The mode for a checker of `program` created now, and the bookkeeping it keeps while it lives. One program at a time
/// uses the store, which is keyed by declaration addresses: the first checker of a program after every checker of
/// the previous one is gone empties it; a checker of a second program alive at the same time gets `Off`. Checkers
/// that are never dropped keep their program's store, so later programs in the process run without sharing.
pub fn join(program: &'static dyn Program) -> (SharedResultsMode, Box<Track>) {
    let mode = configured_mode();
    let addr = program_addr(program);
    // Relaxed: the pool sets it before it creates the program's checkers.
    if tsrs_core::compat::go_compatible_history()
        || mode == SharedResultsMode::Off
        || ONE_CHECKER_PROGRAM.load(Ordering::Relaxed) == addr
    {
        return (SharedResultsMode::Off, Track::boxed(None));
    }
    let mut active = ACTIVE.lock().unwrap();
    if active.1 == 0 {
        for shard in &store().shards {
            shard.lock().unwrap().clear();
        }
        active.0 = addr;
    } else if active.0 != addr {
        return (SharedResultsMode::Off, Track::boxed(None));
    }
    active.1 += 1;
    (mode, Track::boxed(Some(Guard)))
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

/// One step of `Desc::Within`. None depends on type ids, so it leads to the same place in every checker.
#[derive(Clone, Debug)]
enum Step {
    TypeArgument(u32),
    AliasArgument(u32),
    /// What the type of a type node has for an outer type parameter.
    Target(u32),
    Property(&'static str),
    /// A member of an intersection, which keeps its object types in source order.
    Member(u32),
}

/// One node of a description, in post order: arguments and members index earlier nodes.
enum Desc {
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
        declaration: P<Node>,
    },
    /// The type of the symbol declared at `declaration` (`typeof` a class, enum, enum member, namespace, function or
    /// variable), not the root declaration itself.
    SymbolType {
        declaration: P<Node>,
    },
    Reference {
        declaration: P<Node>,
        args: Box<[u32]>,
    },
    /// The type alias declared at `declaration`, instantiated with `args` when it has type parameters.
    Alias {
        declaration: P<Node>,
        args: Box<[u32]>,
    },
    /// A reference to the tuple target with these element infos (their labels are declarations) and readonly flag.
    Tuple {
        infos: Box<[TupleElementInfo]>,
        readonly: bool,
        args: Box<[u32]>,
    },
    /// The type of the type node `node` (a type literal, function, constructor or mapped type, or a deferred array, tuple
    /// or type reference), instantiated with `targets` for the type parameters `sources` when there are any.
    TypeNode {
        node: P<Node>,
        sources: Box<[u32]>,
        targets: Box<[u32]>,
    },
    /// A type found inside the type of the variable declared at `declaration`, by following `path`.
    Within {
        declaration: P<Node>,
        path: Box<[Step]>,
    },
    /// The type parameter declared at `declaration`.
    TypeParameter {
        declaration: P<Node>,
    },
    /// The `this` type of the class or interface declared at `declaration`.
    ThisType {
        declaration: P<Node>,
    },
    Union {
        members: Box<[u32]>,
    },
    Intersection {
        members: Box<[u32]>,
    },
}

#[derive(Clone)]
enum Entry {
    Desc(Arc<[Desc]>),
    /// Computed, but not describable or not clean: nobody needs to try again.
    No,
}

const SHARDS: usize = 64;

type Shard = Mutex<FxHashMap<(usize, usize), Entry>>;

struct Store {
    shards: Vec<Shard>,
}

fn store() -> &'static Store {
    static STORE: OnceLock<Store> = OnceLock::new();
    STORE.get_or_init(|| Store {
        shards: std::iter::repeat_with(|| Mutex::new(FxHashMap::default())).take(SHARDS).collect(),
    })
}

impl Store {
    fn shard(&self, key: (usize, usize)) -> &Shard {
        &self.shards[(key.1 >> 3).wrapping_mul(0x9E37_79B9) % SHARDS]
    }
    fn get(&self, key: (usize, usize)) -> Option<Entry> {
        self.shard(key).lock().unwrap().get(&key).cloned()
    }
    fn put(&self, key: (usize, usize), entry: Entry) {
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
fn node_in_leaf_file(n: P<Node>) -> bool {
    ast::get_source_file_of_node(n).is_some_and(|f| f.is_check_leaf())
}

/// What `shared_results_enter` decided.
pub enum SharedEnter {
    /// Not an eligible declaration: the worker computes it, nothing to do after.
    Plain,
    /// From the store.
    Imported(P<Type>),
    /// The worker computes it, then `shared_results_exit` gets this.
    Compute(Box<Pending>),
}

pub struct Pending {
    declaration: P<Node>,
    decl_file: P<SourceFile>,
    key: (usize, usize),
    found: Option<Entry>,
    before: Effects,
    events_before: u8,
    reentry_before: usize,
    deferred_before: u32,
    /// `Track::clock` when the computation began.
    began: u32,
    loop_before: u32,
    type_cache_before: u32,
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

impl Checker {
    fn shared_results_effects(&self) -> Effects {
        Effects {
            diagnostics: self.diagnostic_adds.wrapping_sub(self.suggestion_adds),
            cycles: self.resolution_cycles,
            too_complex: self.too_complex_reports,
        }
    }

    fn shared_results_intrinsics(&self) -> [P<Type>; 20] {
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
    fn shared_results_eligible(declaration: P<Node>) -> Option<P<SourceFile>> {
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
    fn shared_results_fn_eligible(&mut self, declaration: P<Node>) -> Option<P<SourceFile>> {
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
        } else if ast::is_method_declaration(declaration)
            || ast::is_get_accessor_declaration(declaration)
        {
            ast::is_class_declaration(parent)
                && parent.type_parameters().is_empty()
                && parent.as_class_declaration().heritage_clauses().is_none()
                && parent
                    .parent()
                    .is_some_and(|gp| ast::is_source_file(gp) || ast::is_module_block(gp))
        } else {
            false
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
    fn shared_results_key(&self, declaration: P<Node>, tag: usize) -> (usize, usize) {
        // One program at a time uses the store (`join`); the program is in the key as a second guard.
        (std::ptr::from_ref(self.program).cast::<()>() as usize, declaration.addr() | tag)
    }

    /// What `shared_results_exit` needs after the worker computes the result of an eligible declaration.
    fn shared_results_begin_compute(
        &mut self,
        declaration: P<Node>,
        decl_file: P<SourceFile>,
        key: (usize, usize),
        found: Option<Entry>,
    ) -> SharedEnter {
        let before = self.shared_results_effects();
        let events_before = std::mem::take(&mut self.shared_track.events);
        let reentry_before = std::mem::replace(&mut self.shared_track.reentry_min, usize::MAX);
        let deferred_before = std::mem::replace(&mut self.shared_track.deferred_min, u32::MAX);
        self.shared_track.clock += 1;
        let began = self.shared_track.clock;
        let loop_before = std::mem::replace(&mut self.shared_track.loop_serial, u32::MAX);
        let type_cache_before = std::mem::replace(&mut self.shared_track.type_cache_min, u32::MAX);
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
            deferred_before,
            began,
            loop_before,
            type_cache_before,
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
    pub(crate) fn shared_results_enter(&mut self, symbol: P<Symbol>) -> SharedEnter {
        let (declaration, decl_file) = match symbol.value_declaration() {
            Some(d) => match Self::shared_results_eligible(d) {
                Some(sf) => (d, sf),
                None => return SharedEnter::Plain,
            },
            None => return SharedEnter::Plain,
        };
        let key = self.shared_results_key(declaration, 0);
        let found = store().get(key);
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
    pub(crate) fn return_type_from_body_shared(&mut self, declaration: P<Node>) -> P<Type> {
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
    fn shared_results_enter_fn_return(&mut self, declaration: P<Node>) -> SharedEnter {
        let Some(decl_file) = self.shared_results_fn_eligible(declaration) else {
            return SharedEnter::Plain;
        };
        let key = self.shared_results_key(declaration, 1);
        let found = store().get(key);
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
    pub(crate) fn shared_results_exit(&mut self, symbol: P<Symbol>, pending: Pending, t: P<Type>) {
        self.shared_results_finish_compute(symbol.name(), pending, t, false);
    }

    /// `shared_results_exit` for the return type the body of `declaration` gave.
    #[inline(never)]
    fn shared_results_exit_fn_return(
        &mut self,
        declaration: P<Node>,
        pending: Pending,
        t: P<Type>,
    ) {
        let name = declaration.symbol().map_or("<fn>", |s| s.name());
        self.shared_results_finish_compute(name, pending, t, true);
    }

    /// `shared_results_exit` for a variable (`is_fn` false) or a return type named `name`.
    fn shared_results_finish_compute(
        &mut self,
        name: &str,
        pending: Pending,
        t: P<Type>,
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
            deferred_before,
            began,
            loop_before,
            type_cache_before,
            calls_before,
            inline_before,
            serial_before,
            frame,
        } = pending;
        // Transparent: what the computation did reaches the enclosing frames as if this frame had not been begun.
        self.flow_memo.end_transparent(frame);
        let after = self.shared_results_effects();
        let track = &mut *self.shared_track;
        let events = track.events;
        track.events |= events_before;
        let reentry = track.reentry_min;
        track.reentry_min = reentry_before.min(reentry);
        let deferred = track.deferred_min;
        track.deferred_min = deferred_before.min(deferred);
        let loop_serial = track.loop_serial;
        track.loop_serial = loop_before.min(loop_serial);
        let type_cache = track.type_cache_min;
        track.type_cache_min = type_cache_before.min(type_cache);
        // The flow memo's transient taint is stricter than this needs: it also counts state that began inside this
        // computation. Only what began before it makes the result depend on this checker's history.
        let unclean = if reentry < calls_before {
            Some("not clean: re-entered an outer call")
        } else if deferred < began {
            Some("not clean: read a call deferred earlier")
        } else if loop_serial < serial_before {
            Some("not clean: outer flow loop")
        } else if events & HISTORY_FLOW_LIMITS != 0
            && (inline_before > 0 || events & HISTORY_FLOW_DEPTH != 0)
        {
            Some("not clean: flow depth or inlining limit")
        } else if type_cache <= serial_before {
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
                        store().put(key, Entry::Desc(desc.into()));
                        Ok(())
                    }
                    Err(reason) => {
                        count(&NOT_DESCRIBABLE);
                        store().put(key, Entry::No);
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
        diagnostic: P<Diagnostic>,
    ) -> P<Diagnostic> {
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
    pub fn take_cross_file_diagnostics(&mut self) -> Vec<P<Diagnostic>> {
        std::mem::take(&mut self.shared_track.cross_file)
    }

    /// `getResolvedSignature` starts resolving `node` (sharing on or in shadow mode).
    #[inline(never)]
    pub(crate) fn shared_results_call_enter(&mut self, node: P<Node>) {
        self.shared_track.resolving_calls.push(node);
    }

    /// `getResolvedSignature` finished `node`; `deferred` when it left `resolvingSignature` in the links.
    #[inline(never)]
    pub(crate) fn shared_results_call_exit(&mut self, node: P<Node>, deferred: bool) {
        let track = &mut *self.shared_track;
        track.resolving_calls.pop();
        if deferred && !track.resolving_calls.contains(&node) {
            track.clock += 1;
            track.deferred_calls.insert(node, track.clock);
        }
    }

    /// A call whose signature is being resolved was asked for again (`getResolvedSignature`,
    /// `getContextualTypeForArgumentAtIndex`): remember how far out it is, or when it was deferred if no resolution of
    /// it is under way. A computation that deferred the call itself reads the same marker in every checker.
    #[cold]
    #[inline(never)]
    pub(crate) fn note_call_reentry(&mut self, node: P<Node>) {
        if self.shared_results != SharedResultsMode::Off {
            let track = &mut *self.shared_track;
            if let Some(at) = track.resolving_calls.iter().rposition(|&n| n == node) {
                track.reentry_min = track.reentry_min.min(at);
            } else {
                let at = track.deferred_calls.get(&node).copied().unwrap_or(0);
                track.deferred_min = track.deferred_min.min(at);
            }
        }
    }

    /// Whether the type of `symbol` is being resolved on this checker's stack (then the normal path reports the cycle).
    fn shared_results_resolving(&self, symbol: P<Symbol>) -> bool {
        self.type_resolutions.iter().any(|r| {
            r.target == TypeSystemEntity::Symbol(symbol)
                && r.property_name == TypeSystemPropertyName::Type
        })
    }

    /// The post-order description of `t`, or what part of it is outside the category.
    fn shared_results_describe(
        &mut self,
        t: P<Type>,
        root_decl: P<Node>,
    ) -> Result<Vec<Desc>, &'static str> {
        let mut out = Vec::new();
        let mut index: FxHashMap<P<Type>, u32> = FxHashMap::default();
        let mut visiting: FxHashSet<P<Type>> = FxHashSet::default();
        let intrinsics = self.shared_results_intrinsics();
        // Checking that instantiations lead back to the same types must not count towards TS2589.
        let counts = (self.instantiation_count, self.total_instantiation_count);
        let described = self.shared_results_describe_into(
            t,
            root_decl,
            &intrinsics,
            &mut out,
            &mut index,
            &mut visiting,
        );
        (self.instantiation_count, self.total_instantiation_count) = counts;
        described?;
        Ok(out)
    }

    /// The declaration that anchors a class or interface target, if it leads back to `target` in this checker.
    fn shared_results_anchor(&mut self, target: P<Type>) -> Option<P<Node>> {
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

    fn shared_results_anchor_worker(&mut self, target: P<Type>) -> Result<P<Node>, &'static str> {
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
        t: P<Type>,
        root_decl: P<Node>,
    ) -> Option<P<Node>> {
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
        t: P<Type>,
        alias: P<TypeAlias>,
    ) -> Option<(P<Node>, &'static [P<Type>])> {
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

    /// The type node that `t` is the type of (`Desc::TypeNode`), with the type parameters in scope there and what `t`
    /// has for them, if they lead back to `t` in this checker.
    fn shared_results_type_node_anchor(
        &mut self,
        t: P<Type>,
    ) -> Option<(P<Node>, &'static [P<Type>], &'static [P<Type>])> {
        let of = t.object_flags();
        if of
            .intersects(ObjectFlags::SingleSignatureType | ObjectFlags::InstantiationExpressionType)
        {
            return None;
        }
        let (node, mapper) = if of.intersects(ObjectFlags::Reference) {
            (t.as_type_reference().node.get()?, t.mapper())
        } else {
            let mapper = if of.intersects(ObjectFlags::Instantiated) { t.mapper() } else { None };
            (*t.symbol()?.declarations().first()?, mapper)
        };
        if !matches!(
            node.kind(),
            Kind::TypeLiteral
                | Kind::FunctionType
                | Kind::ConstructorType
                | Kind::MappedType
                | Kind::ArrayType
                | Kind::TupleType
                | Kind::TypeReference
        ) || node_in_leaf_file(node)
        {
            return None;
        }
        let declared = self.get_type_from_type_node(node);
        let Some(mapper) = mapper else {
            return (declared == t).then_some((node, &[], &[]));
        };
        let sources = self.type_node_links.get(node).outer_type_parameters()?;
        let targets: Vec<P<Type>> = sources
            .iter()
            .map(|&tp| self.map_type_with_composite_mapper(tp, None, mapper))
            .collect();
        let targets = alloc_slice(&targets);
        let rebuilt = self.instantiate_type(declared, Some(new_type_mapper(sources, targets)));
        (rebuilt == t).then_some((node, sources, targets))
    }

    /// The description of a type parameter that its declaration leads back to in this checker.
    fn shared_results_type_parameter(&mut self, t: P<Type>) -> Option<Desc> {
        let symbol = t.symbol()?;
        let declaration = *symbol.declarations().first()?;
        if node_in_leaf_file(declaration)
            || self.get_symbol_of_declaration(declaration) != Some(symbol)
        {
            return None;
        }
        if t.as_type_parameter().is_this_type() {
            return (self.shared_results_this_type(declaration) == Some(t))
                .then_some(Desc::ThisType { declaration });
        }
        (ast::is_type_parameter_declaration(declaration)
            && self.get_declared_type_of_type_parameter(symbol) == t)
            .then_some(Desc::TypeParameter { declaration })
    }

    fn shared_results_this_type(&mut self, declaration: P<Node>) -> Option<P<Type>> {
        self.shared_results_declared(declaration)?.as_interface_type().this_type()
    }

    /// Describes `types` in order and returns their indexes in `out`.
    fn shared_results_describe_list(
        &mut self,
        types: &[P<Type>],
        root_decl: P<Node>,
        intrinsics: &[P<Type>; 20],
        out: &mut Vec<Desc>,
        index: &mut FxHashMap<P<Type>, u32>,
        visiting: &mut FxHashSet<P<Type>>,
    ) -> Result<Box<[u32]>, &'static str> {
        types
            .iter()
            .map(|&t| {
                self.shared_results_describe_into(t, root_decl, intrinsics, out, index, visiting)
            })
            .collect()
    }

    /// Describes `t` once, after its arguments and members, and returns its index in `out`.
    fn shared_results_describe_into(
        &mut self,
        t: P<Type>,
        root_decl: P<Node>,
        intrinsics: &[P<Type>; 20],
        out: &mut Vec<Desc>,
        index: &mut FxHashMap<P<Type>, u32>,
        visiting: &mut FxHashSet<P<Type>>,
    ) -> Result<u32, &'static str> {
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
        t: P<Type>,
        root_decl: P<Node>,
        intrinsics: &[P<Type>; 20],
        out: &mut Vec<Desc>,
        index: &mut FxHashMap<P<Type>, u32>,
        visiting: &mut FxHashSet<P<Type>>,
    ) -> Result<Desc, &'static str> {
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
            let fresh = lit.regular_type.get() != Some(t);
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
            // A union of named unions remembers them in its origin. Building it from them gives it the same one.
            let members = match t.as_union_type().origin() {
                None => t.types(),
                Some(origin) if origin.flags().intersects(TypeFlags::Union) => {
                    let members = origin.types();
                    if self.get_union_type(members) != t {
                        return Err("union origin");
                    }
                    members
                }
                Some(_) => return Err("union origin"),
            };
            let members = self.shared_results_describe_list(
                members, root_decl, intrinsics, out, index, visiting,
            )?;
            return Ok(Desc::Union { members });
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
        if flags.intersects(TypeFlags::TypeParameter) {
            return self.shared_results_type_parameter(t).ok_or("type parameter");
        }
        if flags.intersects(TypeFlags::Object) {
            let of = t.object_flags();
            if let Some((node, sources, targets)) = self.shared_results_type_node_anchor(t) {
                let sources = self.shared_results_describe_list(
                    sources, root_decl, intrinsics, out, index, visiting,
                )?;
                let targets = self.shared_results_describe_list(
                    targets, root_decl, intrinsics, out, index, visiting,
                )?;
                return Ok(Desc::TypeNode { node, sources, targets });
            }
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
                if t.as_type_reference().node.get().is_some() {
                    return Err("deferred reference");
                }
                let tuple = t.target().unwrap().as_tuple_type();
                let infos: Box<[TupleElementInfo]> = tuple.element_infos.get().into();
                if infos.iter().any(|i| i.labeled_declaration.is_some_and(node_in_leaf_file)) {
                    return Err("tuple leaf label");
                }
                let readonly = tuple.readonly.get();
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
                if t.as_type_reference().node.get().is_some() {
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
                if let Some((declaration, path)) = self.shared_results_within(t, root_decl) {
                    return Ok(Desc::Within { declaration, path });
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

    /// Where `t`, which nothing interns, sits inside the type of the top-level variable whose declaration has its
    /// node. Every checker keeps one type for that variable, so the same place holds the one type to use there.
    #[cold]
    #[inline(never)]
    fn shared_results_within(
        &mut self,
        t: P<Type>,
        root_decl: P<Node>,
    ) -> Option<(P<Node>, Box<[Step]>)> {
        let mut node = *t.symbol()?.declarations().first()?;
        while !(ast::is_variable_declaration(node) && Self::shared_results_eligible(node).is_some())
        {
            node = node.parent()?;
        }
        if node == root_decl {
            return None;
        }
        let s = self.get_symbol_of_declaration(node)?;
        // Only a type this checker already has: computing one here would add to the history of the computation.
        let start = self.value_symbol_links.get(s).resolved_type.get()?;
        let mut queue: Vec<(P<Type>, Vec<Step>)> = vec![(start, Vec::new())];
        let mut seen: FxHashSet<P<Type>> = FxHashSet::default();
        let mut at = 0;
        while at < queue.len() && at < 256 {
            let (x, path) = queue[at].clone();
            at += 1;
            if x == t {
                return Some((node, path.into()));
            }
            if path.len() >= 8 || !seen.insert(x) {
                continue;
            }
            let mut next: Vec<Step> = Vec::new();
            if let Some(alias) = x.alias() {
                next.extend((0..alias.type_arguments().len() as u32).map(Step::AliasArgument));
            }
            if x.flags().intersects(TypeFlags::Intersection) {
                next.extend((0..x.types().len() as u32).map(Step::Member));
            }
            if x.flags().intersects(TypeFlags::Object) {
                let of = x.object_flags();
                if let Some((_, _, targets)) = self.shared_results_type_node_anchor(x) {
                    next.extend((0..targets.len() as u32).map(Step::Target));
                } else if of.intersects(ObjectFlags::Reference) {
                    next.extend(
                        (0..self.get_type_arguments(x).len() as u32).map(Step::TypeArgument),
                    );
                } else if x.symbol().is_some_and(|s| {
                    s.declarations()
                        .first()
                        .is_some_and(|d| d.kind() == Kind::ObjectLiteralExpression)
                }) {
                    next.extend(
                        self.get_properties_of_type(x).iter().map(|p| Step::Property(p.name())),
                    );
                }
            }
            for step in next {
                if let Some(y) = self.shared_results_step(x, &step) {
                    let mut path = path.clone();
                    path.push(step);
                    queue.push((y, path));
                }
            }
        }
        None
    }

    #[cold]
    #[inline(never)]
    fn shared_results_step(&mut self, t: P<Type>, step: &Step) -> Option<P<Type>> {
        match step {
            Step::TypeArgument(i) => {
                t.object_flags().intersects(ObjectFlags::Reference).then_some(())?;
                self.get_type_arguments(t).get(*i as usize).copied()
            }
            Step::Member(i) => {
                t.flags().intersects(TypeFlags::Intersection).then_some(())?;
                t.types().get(*i as usize).copied()
            }
            Step::AliasArgument(i) => t.alias()?.type_arguments().get(*i as usize).copied(),
            Step::Target(i) => self.shared_results_type_node_anchor(t)?.2.get(*i as usize).copied(),
            Step::Property(name) => {
                let p = self.get_property_of_type(t, name)?;
                Some(self.get_type_of_symbol(p))
            }
        }
    }

    fn shared_results_declared(&mut self, declaration: P<Node>) -> Option<P<Type>> {
        let s = self.get_symbol_of_declaration(declaration)?;
        let t = self.get_declared_type_of_symbol(s);
        t.object_flags().intersects(ObjectFlags::ClassOrInterface).then_some(t)
    }

    fn shared_results_build(&mut self, desc: &[Desc]) -> Option<P<Type>> {
        let intrinsics = self.shared_results_intrinsics();
        let mut built: Vec<P<Type>> = Vec::with_capacity(desc.len());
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
                    let r =
                        self.get_big_int_literal_type(jsnum::new_pseudo_big_int(value, *negative));
                    if *fresh { self.get_fresh_type_of_literal_type(r) } else { r }
                }
                Desc::Declared { declaration } => self.shared_results_declared(*declaration)?,
                Desc::SymbolType { declaration } => {
                    let s = self.get_symbol_of_declaration(*declaration)?;
                    self.get_type_of_symbol(s)
                }
                Desc::Reference { declaration, args } => {
                    let target = self.shared_results_declared(*declaration)?;
                    let args: Vec<P<Type>> = args.iter().map(|&i| built[i as usize]).collect();
                    self.create_type_reference(target, &args)
                }
                Desc::Alias { declaration, args } => {
                    let s = self.get_symbol_of_declaration(*declaration)?;
                    if args.is_empty() {
                        self.get_declared_type_of_symbol(s)
                    } else {
                        let args: Vec<P<Type>> = args.iter().map(|&i| built[i as usize]).collect();
                        self.get_type_alias_instantiation(s, &args, None)
                    }
                }
                Desc::Tuple { infos, readonly, args } => {
                    let target = self.get_tuple_target_type(infos, *readonly);
                    if !target.object_flags().intersects(ObjectFlags::Tuple) {
                        return None;
                    }
                    let args: Vec<P<Type>> = args.iter().map(|&i| built[i as usize]).collect();
                    self.create_type_reference(target, &args)
                }
                Desc::TypeNode { node, sources, targets } => {
                    let declared = self.get_type_from_type_node(*node);
                    if sources.is_empty() {
                        declared
                    } else {
                        let sources: Vec<P<Type>> =
                            sources.iter().map(|&i| built[i as usize]).collect();
                        let targets: Vec<P<Type>> =
                            targets.iter().map(|&i| built[i as usize]).collect();
                        let mapper = new_type_mapper(alloc_slice(&sources), alloc_slice(&targets));
                        self.instantiate_type(declared, Some(mapper))
                    }
                }
                Desc::Within { declaration, path } => {
                    let s = self.get_symbol_of_declaration(*declaration)?;
                    if self.shared_results_resolving(s) {
                        return None;
                    }
                    let mut t = self.get_type_of_symbol(s);
                    for step in path {
                        t = self.shared_results_step(t, step)?;
                    }
                    t
                }
                Desc::TypeParameter { declaration } => {
                    let s = self.get_symbol_of_declaration(*declaration)?;
                    self.get_declared_type_of_type_parameter(s)
                }
                Desc::ThisType { declaration } => self.shared_results_this_type(*declaration)?,
                Desc::Union { members } => {
                    let members: Vec<P<Type>> =
                        members.iter().map(|&i| built[i as usize]).collect();
                    self.get_union_type(&members)
                }
                Desc::Intersection { members } => {
                    let members: Vec<P<Type>> =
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
    pub fn note_shared_results_checker_count(program: &'static dyn Program, count: usize) {
        let addr = program_addr(program);
        if count == 1 {
            // Relaxed: see `join`.
            ONE_CHECKER_PROGRAM.store(addr, Ordering::Relaxed);
        } else {
            // Relaxed: see `join`.
            let _ =
                ONE_CHECKER_PROGRAM.compare_exchange(addr, 0, Ordering::Relaxed, Ordering::Relaxed);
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

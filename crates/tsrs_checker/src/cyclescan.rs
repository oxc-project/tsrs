//! tsrs-only: does a program declare interfaces or classes whose base types reach each other in a loop?
//!
//! TypeScript breaks such a loop at whichever member a checker resolves first (`get_base_types`): that member drops
//! its base in the loop, so what the members inherit, and the diagnostics that follow, depend on the order in which
//! a checker visits files, and tsgo's output on its checker count and file assignment. `--fast` visits files in
//! another order, so the compiler asks this before it creates the checkers of a `--fast` program (`tsrs_compiler`
//! program.rs `init_checker_pool`) and checks a program with a loop the way default mode does.
//!
//! The answer may be a loop TypeScript never meets: that program is only checked at default-mode speed. A loop it
//! misses keeps `--fast`'s rule of entering the loop at its member declared first (`checker_09.rs`
//! `canonicalize_base_type_cycles`), which can print something tsgo does not. An edge goes from a class or interface
//! to each class or interface whose base types resolving its `extends` clause can resolve:
//! - the clause's name, through import aliases, `export =`, import types, namespaces and merged declarations;
//! - for a type alias, every type its type names: through other aliases, conditional, indexed-access, `keyof`,
//!   `infer U extends` and mapped-type constraints, function and constructor types, and the declared type of the
//!   variable, parameter or function a `typeof` query names; and the type arguments of a reference to the alias, or
//!   its type parameters' defaults, where its type uses that type parameter so (not `B` in `Pick<B, "x">`, which only
//!   a mapped type's template reads);
//! - the type arguments of a class or interface reference, which are resolved with it, where resolving them reads a
//!   type's members (`Base<ReturnType<typeof expect.containing>>` reads `expect`'s type).
//!
//! Not followed: the members of object type literals, an inferred type behind `typeof`, the property types an indexed
//! access reads, and what a constructor a class extends constructs when it is not itself a class or interface
//! (`extends mixin(Base)`, a variable of a constructor type). A walk deeper than `MAX_DEPTH` answers that there may
//! be a loop.
//!
//! The declarations come from the binder (`SourceFile::heritage_declarations`), so the scan reads no file it has no
//! clause in. Names are resolved from outside each declaration: from inside, the lookup reads the declaration's
//! member list, which `--fast` leaves unparsed in declaration files until something needs it. The checker that runs
//! the scan checks the program afterwards, so the scan leaves no reference marks behind (`--noUnusedLocals`): a lookup
//! from outside a declaration counts its references to itself, which TypeScript does not.

use crate::*;
use rustc_hash::{FxHashMap, FxHashSet};
use std::rc::Rc;
use tsrs_ast as ast;

// A walk this many aliases or variable annotations deep stops, and the scan answers that there may be a loop.
const MAX_DEPTH: u32 = 64;

// How a type is used, which decides what naming a class or interface in it means.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Use {
    // The type is a base type, or what an alias in a base type resolves to: every class or interface it names counts.
    Base,
    // The type is only resolved, as a type argument of a class or interface reference is: a class or interface counts
    // only where resolving the type reads its members (`B["x"]`, `keyof B`, `typeof b.x`, a conditional's check).
    Resolved,
}

// The stronger of two uses of a type parameter.
fn stronger(known: Option<Use>, usage: Use) -> Option<Use> {
    if known == Some(Use::Base) { known } else { Some(usage) }
}

// Where a walk is: how the type is used, where names are looked up from (None: from the name itself), and how many
// aliases deep it is.
#[derive(Clone, Copy)]
struct At {
    usage: Use,
    scope: Option<P<Node>>,
    depth: u32,
}

impl At {
    fn with(self, usage: Use) -> At {
        At { usage, ..self }
    }
}

// One type parameter of an alias, as its type uses it.
#[derive(Clone)]
struct Param {
    // None: nowhere the walk follows, as `Pick`'s `T` (only in `T[P]`, a mapped type's template).
    usage: Option<Use>,
    // What the parameter's default names, used so: a reference that omits the argument resolves it.
    default_targets: Vec<P<Symbol>>,
}

// What walking a type alias's type finds, for one use of the alias.
#[derive(Default)]
struct AliasSummary {
    // The classes and interfaces the type names itself.
    own: Vec<P<Symbol>>,
    params: Vec<Param>,
    // The alias reached itself again while its type was walked (see `BaseGraph::walking`).
    in_progress: bool,
}

// The type parameters of the alias whose type is being walked, by position, and how the walk has met each.
struct Frame {
    params: Vec<Option<P<Symbol>>>,
    uses: Vec<Option<Use>>,
}

#[derive(Default)]
struct BaseGraph {
    edges: FxHashMap<P<Symbol>, Vec<P<Symbol>>>,
    // The keys of `edges` in the order they were added: the search for a loop starts from each in turn.
    sources: Vec<P<Symbol>>,
    summaries: FxHashMap<(P<Symbol>, Use), Rc<AliasSummary>>,
    // What the declarations of a variable, parameter or function name, for `typeof`.
    declared: FxHashMap<(P<Symbol>, Use), Rc<[P<Symbol>]>>,
    // The aliases (and `typeof` declarations) being walked. One that reaches itself again gets a summary that uses
    // every type parameter as a base and names nothing itself (the walk in progress collects that), and `cut` marks
    // every answer that depends on it as incomplete: those are kept only for the rest of the current clause, in
    // `clause_summaries` and `clause_declared`, where the walks in progress add what they miss, and using one there
    // makes the answer that uses it incomplete too.
    walking: FxHashSet<(P<Symbol>, Use)>,
    walking_declared: FxHashSet<(P<Symbol>, Use)>,
    frames: Vec<Frame>,
    clause_summaries: FxHashMap<(P<Symbol>, Use), Rc<AliasSummary>>,
    clause_declared: FxHashMap<(P<Symbol>, Use), Rc<[P<Symbol>]>>,
    cut: bool,
    // Aliases that reached themselves again through a reference that omits a type argument: their defaults count as
    // named by the alias itself.
    recursive_defaults: FxHashSet<(P<Symbol>, Use)>,
    // A walk reached `MAX_DEPTH`.
    too_deep: bool,
}

impl Checker {
    /// The members of one loop of at least two interfaces or classes whose base types can reach each other in
    /// `files`, if there is one (see the module comment).
    pub fn find_base_type_cycle(&mut self, files: &[P<SourceFile>]) -> Option<Vec<P<Symbol>>> {
        let references = self.symbol_reference_links.slots.clone();
        let cycle = self.find_base_type_cycle_in(files);
        self.symbol_reference_links.slots = references;
        cycle
    }

    fn find_base_type_cycle_in(&mut self, files: &[P<SourceFile>]) -> Option<Vec<P<Symbol>>> {
        let mut graph = BaseGraph::default();
        for &file in files {
            for &declaration in file.heritage_declarations() {
                let Some(symbol) = self.get_symbol_of_declaration(declaration) else {
                    continue;
                };
                let (elements, meaning) = if ast::is_interface_declaration(declaration) {
                    (ast::get_extends_heritage_clause_elements(declaration), SymbolFlags::Type)
                } else {
                    (
                        ast::get_heritage_elements(declaration, Kind::ExtendsKeyword),
                        SymbolFlags::Value,
                    )
                };
                // From outside the declaration: inside, a lookup reads its member list (type parameters are members).
                let at = At { usage: Use::Base, scope: declaration.parent(), depth: 0 };
                let mut targets = Vec::new();
                for &element in elements {
                    let name = ast::get_heritage_clause_element_name(element);
                    // An interface's clause is a type reference (`NodeJS.ProcessEnv` is a qualified name), a class's an
                    // expression.
                    if !ast::is_entity_name(name) && !ast::is_entity_name_expression(name) {
                        continue;
                    }
                    graph.clause_summaries.clear();
                    graph.clause_declared.clear();
                    graph.cut = false;
                    self.add_reference_targets(
                        name,
                        element.type_arguments(),
                        meaning,
                        at,
                        &mut graph,
                        &mut targets,
                    );
                }
                if graph.too_deep {
                    return Some(vec![symbol]);
                }
                let mut seen = FxHashSet::default();
                targets.retain(|&target| target != symbol && seen.insert(target));
                if !targets.is_empty() {
                    let edges = graph.edges.entry(symbol).or_insert_with(|| {
                        graph.sources.push(symbol);
                        Vec::new()
                    });
                    edges.extend(targets);
                }
            }
        }
        find_cycle(&graph.edges, &graph.sources)
    }

    // The classes and interfaces a reference to `name` with `type_arguments` can resolve the base types of, into
    // `targets`.
    fn add_reference_targets(
        &mut self,
        name: P<Node>,
        type_arguments: &[P<Node>],
        meaning: SymbolFlags,
        at: At,
        graph: &mut BaseGraph,
        targets: &mut Vec<P<Symbol>>,
    ) {
        let Some(symbol) = self.resolve_entity_name(name, meaning, true, false, at.scope) else {
            return;
        };
        let symbol = self.get_merged_symbol(symbol);
        self.add_symbol_targets(symbol, type_arguments, at, graph, targets);
    }

    fn add_symbol_targets(
        &mut self,
        symbol: P<Symbol>,
        type_arguments: &[P<Node>],
        at: At,
        graph: &mut BaseGraph,
        targets: &mut Vec<P<Symbol>>,
    ) {
        if graph.too_deep {
            return;
        }
        if symbol.flags().intersects(SymbolFlags::Interface | SymbolFlags::Class) {
            // A base reference to a class or interface is based on it whatever its type arguments (`has_base_type`
            // follows the reference's target), but resolving the reference resolves them.
            if at.usage == Use::Base {
                targets.push(symbol);
            }
            for &argument in type_arguments {
                self.add_type_node_targets(argument, at.with(Use::Resolved), graph, targets);
            }
            return;
        }
        if symbol.flags().intersects(SymbolFlags::TypeParameter) {
            if let Some(frame) = graph.frames.last_mut()
                && let Some(i) = frame.params.iter().position(|&p| p == Some(symbol))
            {
                frame.uses[i] = stronger(frame.uses[i], at.usage);
            }
            return;
        }
        if !symbol.flags().intersects(SymbolFlags::TypeAlias) {
            return;
        }
        if at.depth >= MAX_DEPTH {
            graph.too_deep = true;
            return;
        }
        let summary = self.alias_summary(symbol, at, graph);
        targets.extend_from_slice(&summary.own);
        for (i, param) in summary.params.iter().enumerate() {
            let Some(usage) = param.usage else {
                continue;
            };
            if let Some(&argument) = type_arguments.get(i) {
                self.add_type_node_targets(argument, at.with(usage), graph, targets);
            } else if summary.in_progress {
                graph.recursive_defaults.insert((symbol, at.usage));
            } else {
                targets.extend_from_slice(&param.default_targets);
            }
        }
    }

    // What the type of the alias `symbol` names when used as `at` says (TypeScript reads the first declaration).
    fn alias_summary(
        &mut self,
        symbol: P<Symbol>,
        at: At,
        graph: &mut BaseGraph,
    ) -> Rc<AliasSummary> {
        let key = (symbol, at.usage);
        if let Some(known) = graph.summaries.get(&key) {
            return Rc::clone(known);
        }
        if let Some(known) = graph.clause_summaries.get(&key) {
            graph.cut = true;
            return Rc::clone(known);
        }
        let Some(declaration) = symbol
            .declarations()
            .iter()
            .copied()
            .find(|&d| ast::is_type_or_js_type_alias_declaration(d))
        else {
            return Rc::default();
        };
        let parameters = declaration.type_parameters();
        if !graph.walking.insert(key) {
            graph.cut = true;
            let param = Param { usage: Some(Use::Base), default_targets: Vec::new() };
            return Rc::new(AliasSummary {
                own: Vec::new(),
                params: vec![param; parameters.len()],
                in_progress: true,
            });
        }
        let outer_cut = std::mem::take(&mut graph.cut);
        let params = parameters.iter().map(|&p| self.get_symbol_of_declaration(p)).collect();
        graph.frames.push(Frame { params, uses: vec![None; parameters.len()] });
        let inner = At { usage: at.usage, scope: None, depth: at.depth + 1 };
        let mut own = Vec::new();
        if let Some(type_node) = declaration.as_type_alias_declaration().type_.get() {
            self.add_type_node_targets(type_node, inner, graph, &mut own);
        }
        // The defaults of the parameters the type uses, as it uses them; a default can use an earlier parameter
        // (`type Pass<T, U = T> = U`), so repeat until no use gets stronger.
        let mut default_targets: Vec<Vec<P<Symbol>>> = vec![Vec::new(); parameters.len()];
        let mut walked: Vec<Option<Use>> = vec![None; parameters.len()];
        loop {
            let uses = graph.frames.last().map_or_default(|frame| frame.uses.clone());
            let mut changed = false;
            for (i, &parameter) in parameters.iter().enumerate() {
                let (Some(usage), Some(default)) =
                    (uses[i], parameter.as_type_parameter_declaration().default_type)
                else {
                    continue;
                };
                if walked[i] == Some(usage) || walked[i] == Some(Use::Base) {
                    continue;
                }
                walked[i] = Some(usage);
                changed = true;
                self.add_type_node_targets(
                    default,
                    inner.with(usage),
                    graph,
                    &mut default_targets[i],
                );
            }
            if !changed {
                break;
            }
        }
        let uses = graph.frames.pop().map_or_default(|frame| frame.uses);
        graph.walking.remove(&key);
        if graph.recursive_defaults.remove(&key) {
            for targets in &default_targets {
                own.extend_from_slice(targets);
            }
        }
        // A type that names a class or interface many times (`T extends B ? B : B`) names it once.
        dedup(&mut own);
        let params = uses
            .into_iter()
            .zip(default_targets)
            .map(|(usage, mut default_targets)| {
                dedup(&mut default_targets);
                Param { usage, default_targets }
            })
            .collect();
        let summary = Rc::new(AliasSummary { own, params, in_progress: false });
        if graph.cut {
            graph.clause_summaries.insert(key, Rc::clone(&summary));
        } else {
            graph.summaries.insert(key, Rc::clone(&summary));
        }
        graph.cut |= outer_cut;
        summary
    }

    // The classes and interfaces that resolving the type `node` can resolve the base types of.
    fn add_type_node_targets(
        &mut self,
        node: P<Node>,
        at: At,
        graph: &mut BaseGraph,
        targets: &mut Vec<P<Symbol>>,
    ) {
        if graph.too_deep {
            return;
        }
        match node.kind() {
            Kind::TypeReference => {
                self.add_reference_targets(
                    node.as_type_reference_node().type_name,
                    node.type_arguments(),
                    SymbolFlags::Type,
                    at,
                    graph,
                    targets,
                );
            }
            Kind::ExpressionWithTypeArguments => {
                let name = node.as_expression_with_type_arguments().expression;
                if ast::is_entity_name_expression(name) {
                    self.add_reference_targets(
                        name,
                        node.type_arguments(),
                        SymbolFlags::Type,
                        at,
                        graph,
                        targets,
                    );
                }
            }
            Kind::IntersectionType => {
                for &t in node.as_intersection_type_node().types().nodes() {
                    self.add_type_node_targets(t, at, graph, targets);
                }
            }
            Kind::UnionType => {
                for &t in node.as_union_type_node().types().nodes() {
                    self.add_type_node_targets(t, at, graph, targets);
                }
            }
            // Choosing a branch relates the check type to the extends type, which reads their members.
            Kind::ConditionalType => {
                let conditional = node.as_conditional_type_node();
                self.add_type_node_targets(
                    conditional.check_type,
                    at.with(Use::Base),
                    graph,
                    targets,
                );
                self.add_type_node_targets(
                    conditional.extends_type,
                    at.with(Use::Base),
                    graph,
                    targets,
                );
                self.add_type_node_targets(conditional.true_type, at, graph, targets);
                self.add_type_node_targets(conditional.false_type, at, graph, targets);
            }
            Kind::IndexedAccessType => {
                let access = node.as_indexed_access_type_node();
                self.add_type_node_targets(access.object_type, at.with(Use::Base), graph, targets);
                self.add_type_node_targets(access.index_type, at.with(Use::Base), graph, targets);
            }
            Kind::TypeOperator => {
                let operator = node.as_type_operator_node();
                let usage =
                    if operator.operator == Kind::KeyOfKeyword { Use::Base } else { at.usage };
                self.add_type_node_targets(operator.type_, at.with(usage), graph, targets);
            }
            // An array or tuple is a reference to `Array` or a tuple target: its element types are only resolved.
            Kind::ArrayType => {
                let element = node.as_array_type_node().element_type;
                self.add_type_node_targets(element, at.with(Use::Resolved), graph, targets);
            }
            Kind::TupleType => {
                for &element in node.as_tuple_type_node().elements().nodes() {
                    self.add_type_node_targets(element, at.with(Use::Resolved), graph, targets);
                }
            }
            Kind::ParenthesizedType
            | Kind::NamedTupleMember
            | Kind::OptionalType
            | Kind::RestType
            | Kind::TemplateLiteralTypeSpan => {
                if let Some(t) = node.type_node() {
                    self.add_type_node_targets(t, at, graph, targets);
                }
            }
            Kind::TemplateLiteralType => {
                for &span in node.as_template_literal_type_node().template_spans().nodes() {
                    self.add_type_node_targets(span, at.with(Use::Resolved), graph, targets);
                }
            }
            // Whether a mapped type is generic reads its constraint (`keyof B` resolves `B`'s properties); its template
            // is not a base.
            Kind::MappedType => {
                let parameter = node.as_mapped_type_node().type_parameter;
                if let Some(constraint) = parameter.as_type_parameter_declaration().constraint {
                    self.add_type_node_targets(constraint, at, graph, targets);
                }
            }
            // Inferring `infer U extends B` checks the inferred type against `B`.
            Kind::InferType => {
                let parameter = node.as_infer_type_node().type_parameter;
                if let Some(constraint) = parameter.as_type_parameter_declaration().constraint {
                    self.add_type_node_targets(constraint, at.with(Use::Base), graph, targets);
                }
            }
            // `ReturnType<() => B>` and `Parameters<(b: B) => void>[0]` infer a base from a signature.
            Kind::FunctionType | Kind::ConstructorType => {
                self.add_signature_targets(node, at, graph, targets);
            }
            Kind::TypeQuery => self.add_type_query_targets(node, at, graph, targets),
            Kind::ImportType => self.add_import_type_targets(node, at, graph, targets),
            _ => {}
        }
    }

    // The parameter and return types of the signature `node`.
    fn add_signature_targets(
        &mut self,
        node: P<Node>,
        at: At,
        graph: &mut BaseGraph,
        targets: &mut Vec<P<Symbol>>,
    ) {
        for &parameter in node.parameters() {
            if let Some(type_node) = parameter.type_node() {
                self.add_type_node_targets(type_node, at, graph, targets);
            }
        }
        if let Some(type_node) = node.type_node() {
            self.add_type_node_targets(type_node, at, graph, targets);
        }
    }

    // `typeof x`: the declared type of the variable, parameter or function `x`. `typeof x.y` reads the members of
    // `x`'s type, or of `x.y`'s when `x` is a namespace.
    fn add_type_query_targets(
        &mut self,
        node: P<Node>,
        at: At,
        graph: &mut BaseGraph,
        targets: &mut Vec<P<Symbol>>,
    ) {
        let mut name = node.as_type_query_node().expr_name;
        if !ast::is_entity_name(name) {
            return;
        }
        let mut usage = at.usage;
        loop {
            if let Some(symbol) =
                self.resolve_entity_name(name, SymbolFlags::Value, true, false, at.scope)
            {
                let symbol = self.get_merged_symbol(symbol);
                if usage == Use::Base
                    && symbol.flags().intersects(SymbolFlags::Interface | SymbolFlags::Class)
                {
                    targets.push(symbol);
                }
                self.add_declared_type_targets(symbol, at.with(usage), graph, targets);
                return;
            }
            if !ast::is_qualified_name(name) {
                return;
            }
            // The longest prefix that names a value: a member of its type is read.
            name = name.as_qualified_name().left;
            usage = Use::Base;
        }
    }

    // What the variables, parameters or functions `symbol` declares are annotated with.
    fn add_declared_type_targets(
        &mut self,
        symbol: P<Symbol>,
        at: At,
        graph: &mut BaseGraph,
        targets: &mut Vec<P<Symbol>>,
    ) {
        if graph.too_deep {
            return;
        }
        if at.depth >= MAX_DEPTH {
            graph.too_deep = true;
            return;
        }
        let key = (symbol, at.usage);
        if let Some(known) = graph.declared.get(&key) {
            targets.extend_from_slice(known);
            return;
        }
        if let Some(known) = graph.clause_declared.get(&key) {
            graph.cut = true;
            targets.extend_from_slice(known);
            return;
        }
        if !graph.walking_declared.insert(key) {
            graph.cut = true;
            return;
        }
        let outer_cut = std::mem::take(&mut graph.cut);
        // A parameter of a function type in an alias can be annotated with the alias's type parameter: that answer
        // belongs to the walk of that alias only.
        let uses_before = graph.frames.last().map(|frame| frame.uses.clone());
        let inner = At { usage: at.usage, scope: None, depth: at.depth + 1 };
        let mut own = Vec::new();
        for &declaration in symbol.declarations() {
            match declaration.kind() {
                Kind::VariableDeclaration | Kind::Parameter => {
                    if let Some(type_node) = declaration.type_node() {
                        self.add_type_node_targets(type_node, inner, graph, &mut own);
                    }
                }
                Kind::FunctionDeclaration => {
                    self.add_signature_targets(declaration, inner, graph, &mut own);
                }
                _ => {}
            }
        }
        graph.walking_declared.remove(&key);
        dedup(&mut own);
        targets.extend_from_slice(&own);
        if graph.frames.last().map(|frame| &frame.uses) == uses_before.as_ref() {
            let own: Rc<[P<Symbol>]> = own.into();
            if graph.cut {
                graph.clause_declared.insert(key, own);
            } else {
                graph.declared.insert(key, own);
            }
        }
        graph.cut |= outer_cut;
    }

    // `import("./m").A<B>`: what `A` names in that module; `import("./m")`: what the module's `export =` names (not
    // `typeof import(...)`).
    fn add_import_type_targets(
        &mut self,
        node: P<Node>,
        at: At,
        graph: &mut BaseGraph,
        targets: &mut Vec<P<Symbol>>,
    ) {
        let import = node.as_import_type_node();
        if import.is_type_of || !ast::is_literal_import_type_node(node) {
            return;
        }
        let literal = import.argument.as_literal_type_node().literal;
        let Some(module) = self.resolve_external_module_name(node, literal, true, None) else {
            return;
        };
        let mut current = self.resolve_external_module_symbol(module, false);
        let chain = import.qualifier.map_or_default(Self::get_identifier_chain);
        for (i, &part) in chain.iter().enumerate() {
            let meaning =
                if i + 1 == chain.len() { SymbolFlags::Type } else { SymbolFlags::Namespace };
            let resolved = self.resolve_symbol(current);
            let resolved = self.get_merged_symbol(resolved);
            let exports = self.get_exports_of_symbol(resolved);
            let Some(next) = self.get_symbol(exports, part.text(), meaning) else {
                return;
            };
            current = next;
        }
        let target = self.resolve_symbol(current);
        let target = self.get_merged_symbol(target);
        self.add_symbol_targets(target, node.type_arguments(), at, graph, targets);
    }
}

// Keeps the first of each symbol.
fn dedup(symbols: &mut Vec<P<Symbol>>) {
    let mut seen = FxHashSet::default();
    symbols.retain(|&symbol| seen.insert(symbol));
}

// One loop of at least two symbols in `edges` (self-edges are not recorded), searched from `sources` in order.
fn find_cycle(
    edges: &FxHashMap<P<Symbol>, Vec<P<Symbol>>>,
    sources: &[P<Symbol>],
) -> Option<Vec<P<Symbol>>> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        Open,
        Done,
    }
    let mut marks: FxHashMap<P<Symbol>, Mark> = FxHashMap::default();
    for &root in sources {
        if marks.contains_key(&root) {
            continue;
        }
        marks.insert(root, Mark::Open);
        let mut path: Vec<(P<Symbol>, usize)> = vec![(root, 0)];
        while let Some(&(node, i)) = path.last() {
            let Some(next) = edges.get(&node).and_then(|e| e.get(i)).copied() else {
                marks.insert(node, Mark::Done);
                path.pop();
                continue;
            };
            path.last_mut().unwrap().1 += 1;
            match marks.get(&next) {
                Some(Mark::Open) => {
                    let start = path.iter().position(|&(s, _)| s == next).unwrap();
                    return Some(path[start..].iter().map(|&(s, _)| s).collect());
                }
                Some(Mark::Done) => {}
                None => {
                    marks.insert(next, Mark::Open);
                    path.push((next, 0));
                }
            }
        }
    }
    None
}

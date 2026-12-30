use crate::NodeHandle as _;
use std::rc::Rc;

use tsrs_core::{P, alloc_slice, alloc_vec};

use crate::ast::{ModifierList, Node, NodeFactory, NodeList};
use crate::kind::Kind;

// NodeVisitor
//
// Go stores plain func values that close over the visitor itself. In Rust the callbacks are shared
// `Rc<dyn Fn>` values that receive the visitor back as an argument, so a callback may re-enter the
// visitor (e.g. `v.visit_each_child(node)` from inside `visit`). The visitor owns a factory handle;
// to run a visitor with an existing factory (Go passes the same `*NodeFactory`), pass `f.clone()`,
// which shares hooks and counters.

// Visitors by default live on the same graph as their syntax. A transform
// may instead borrow its checker for just the callback lifetime.
pub type VisitFn<'db> = ScopedVisitFn<'db, 'db>;
pub type VisitNodeHook<'db> = ScopedVisitNodeHook<'db, 'db>;
pub type VisitNodesHook<'db> = ScopedVisitNodesHook<'db, 'db>;
pub type VisitModifiersHook<'db> = ScopedVisitModifiersHook<'db, 'db>;
pub type NodeVisitor<'db> = ScopedNodeVisitor<'db, 'db>;
pub type NodeVisitorData<'db> = ScopedNodeVisitorData<'db, 'db>;
pub type NodeVisitorHooks<'db> = ScopedNodeVisitorHooks<'db, 'db>;

pub type ScopedVisitFn<'db, 'v> = Rc<
    dyn Fn(&mut ScopedNodeVisitor<'db, 'v>, P<'db, Node<'db>>) -> Option<P<'db, Node<'db>>> + 'v,
>;
pub type ScopedVisitNodeHook<'db, 'v> = Rc<
    dyn Fn(Option<P<'db, Node<'db>>>, &mut ScopedNodeVisitor<'db, 'v>) -> Option<P<'db, Node<'db>>>
        + 'v,
>;
pub type ScopedVisitNodesHook<'db, 'v> = Rc<
    dyn Fn(
            Option<P<'db, NodeList<'db>>>,
            &mut ScopedNodeVisitor<'db, 'v>,
        ) -> Option<P<'db, NodeList<'db>>>
        + 'v,
>;
pub type ScopedVisitModifiersHook<'db, 'v> = Rc<
    dyn Fn(
            Option<P<'db, ModifierList<'db>>>,
            &mut ScopedNodeVisitor<'db, 'v>,
        ) -> Option<P<'db, ModifierList<'db>>>
        + 'v,
>;

// A handle (one `Rc`): transformers hand out a fresh `&mut NodeVisitor` for every `visit_each_child` by cloning the
// one they keep, and the visitor itself is never modified after construction.
#[derive(Clone)]
pub struct ScopedNodeVisitor<'db: 'v, 'v>(Rc<ScopedNodeVisitorData<'db, 'v>>);

pub struct ScopedNodeVisitorData<'db, 'v> {
    pub visit: Option<ScopedVisitFn<'db, 'v>>, // Required. The callback used to visit a node
    pub factory: NodeFactory<'db>, // Required. The NodeFactory used to produce new nodes when passed to VisitEachChild
    pub hooks: ScopedNodeVisitorHooks<'db, 'v>, // Hooks to be invoked when visiting a node
}

impl<'db: 'v, 'v> std::ops::Deref for ScopedNodeVisitor<'db, 'v> {
    type Target = ScopedNodeVisitorData<'db, 'v>;
    fn deref(&self) -> &ScopedNodeVisitorData<'db, 'v> {
        &self.0
    }
}

// These hooks are used to intercept the default behavior of the visitor
#[derive(Default, Clone)]
pub struct ScopedNodeVisitorHooks<'db, 'v> {
    pub visit_node: Option<ScopedVisitNodeHook<'db, 'v>>, // Overrides visiting a Node. Only invoked by the VisitEachChild method on a given Node subtype.
    pub visit_token: Option<ScopedVisitNodeHook<'db, 'v>>, // Overrides visiting a TokenNode. Only invoked by the VisitEachChild method on a given Node subtype.
    pub visit_nodes: Option<ScopedVisitNodesHook<'db, 'v>>, // Overrides visiting a NodeList. Only invoked by the VisitEachChild method on a given Node subtype.
    pub visit_modifiers: Option<ScopedVisitModifiersHook<'db, 'v>>, // Overrides visiting a ModifierList. Only invoked by the VisitEachChild method on a given Node subtype.
    pub visit_embedded_statement: Option<ScopedVisitNodeHook<'db, 'v>>, // Overrides visiting a Node when it is the embedded statement body of an iteration statement, `if` statement, or `with` statement.
    pub visit_iteration_body: Option<ScopedVisitNodeHook<'db, 'v>>, // Overrides visiting a Node when it is the embedded statement body of an iteration statement.
    pub visit_parameters: Option<ScopedVisitNodesHook<'db, 'v>>, // Overrides visiting a ParameterList.
    pub visit_function_body: Option<ScopedVisitNodeHook<'db, 'v>>, // Overrides visiting a function body.
    pub visit_top_level_statements: Option<ScopedVisitNodesHook<'db, 'v>>, // Overrides visiting a variable environment.
}

pub fn new_node_visitor<'db: 'v, 'v>(
    db: crate::Db<'db>,
    visit: Option<ScopedVisitFn<'db, 'v>>,
    factory: Option<NodeFactory<'db>>,
    hooks: ScopedNodeVisitorHooks<'db, 'v>,
) -> ScopedNodeVisitor<'db, 'v> {
    ScopedNodeVisitor(Rc::new(ScopedNodeVisitorData {
        visit,
        factory: factory.unwrap_or_else(|| NodeFactory::fresh(db)),
        hooks,
    }))
}

/// Generated child walks can use either shared callbacks or a stack borrow.
pub trait ChildVisitor<'db>: Sized {
    fn factory(&self) -> &NodeFactory<'db>;
    /// Get the callback without borrowing the visitor across the call. Shared
    /// visitors clone their callback. A borrowed visitor can return a function
    /// that uses the mutable receiver passed to it.
    fn callback(
        &self,
    ) -> Option<impl Fn(&mut Self, P<'db, Node<'db>>) -> Option<P<'db, Node<'db>>> + use<'db, Self>>;
    fn enabled(&self) -> bool {
        true
    }

    fn visit_source_file(&mut self, node: P<'db, Node<'db>>) -> P<'db, Node<'db>> {
        let visited = self.visit_node(Some(node)).unwrap();
        visited.as_source_file();
        visited
    }

    // Visits a Node, possibly returning a new Node in its place.
    //
    //   - If the input node is nil, then the output is nil.
    //   - If v.Visit is nil, then the output is the input.
    //   - If v.Visit returns nil, then the output is nil.
    //   - If v.Visit returns a SyntaxList Node, then the output is the only child of the SyntaxList Node.
    fn visit_node(&mut self, node: Option<P<'db, Node<'db>>>) -> Option<P<'db, Node<'db>>> {
        let node = node?;
        let Some(visit) = self.callback() else {
            return Some(node);
        };
        let mut visited = visit(self, node);
        if let Some(v) = visited
            && v.kind() == Kind::SyntaxList
        {
            let nodes = v.as_syntax_list().children;
            assert!(nodes.len() == 1, "Expected only a single node to be written to output");
            visited = Some(nodes[0]);
            assert!(
                nodes[0].kind() != Kind::SyntaxList,
                "The result of visiting and lifting a Node may not be SyntaxList"
            );
        }
        visited
    }

    // Visits an embedded Statement (i.e., the single statement body of a loop, `if..else` branch, etc.), possibly returning a new Statement in its place.
    //
    //   - If the input node is nil, then the output is nil.
    //   - If v.Visit is nil, then the output is the input.
    //   - If v.Visit returns nil, then the output is nil.
    //   - If v.Visit returns a SyntaxList Node, then the output is either the only child of the SyntaxList Node, or a Block containing the nodes in the list.
    fn visit_embedded_statement(
        &mut self,
        node: Option<P<'db, Node<'db>>>,
    ) -> Option<P<'db, Node<'db>>> {
        let node = node?;
        let Some(visit) = self.callback() else {
            return Some(node);
        };
        let visited = visit(self, node)?;
        Some(self.lift_to_block(Some(visited)))
    }

    // Visits a NodeList, possibly returning a new NodeList in its place.
    //
    //   - If the input NodeList is nil, the output is nil.
    //   - If v.Visit is nil, then the output is the input.
    //   - If v.Visit returns nil, the visited Node will be absent in the output.
    //   - If v.Visit returns a different Node than the input, a new NodeList will be generated and returned.
    //   - If v.Visit returns a SyntaxList Node, then the children of that node will be merged into the output and a new NodeList will be returned.
    //   - If this method returns a new NodeList for any reason, it will have the same Loc as the input NodeList.
    fn visit_nodes(
        &mut self,
        nodes: Option<P<'db, NodeList<'db>>>,
    ) -> Option<P<'db, NodeList<'db>>> {
        let nodes = nodes?;
        if !self.enabled() {
            return Some(nodes);
        }
        let (result, changed) = self.visit_slice(nodes.nodes());
        if changed {
            let list = self.factory().new_node_list_from_static(result);
            list.loc.set(nodes.loc.get());
            return Some(list);
        }
        Some(nodes)
    }

    // Visits a ModifierList, possibly returning a new ModifierList in its place.
    // Same contract as visit_nodes.
    fn visit_modifiers(
        &mut self,
        nodes: Option<P<'db, ModifierList<'db>>>,
    ) -> Option<P<'db, ModifierList<'db>>> {
        let nodes = nodes?;
        if !self.enabled() {
            return Some(nodes);
        }
        let (result, changed) = self.visit_slice(nodes.list.nodes());
        if changed {
            let list = self.factory().new_modifier_list(result.to_vec());
            list.list.loc.set(nodes.list.loc.get());
            return Some(list);
        }
        Some(nodes)
    }

    // Visits a slice of Nodes, returning the resulting slice and a value indicating whether the slice was changed.
    //
    //   - If v.Visit is nil, then the output is the input.
    //   - If v.Visit returns nil, the visited Node will be absent in the output.
    //   - If v.Visit returns a different Node than the input, a new slice will be generated and returned.
    //   - If v.Visit returns a SyntaxList Node, then the children of that node will be merged into the output and a new slice will be returned.
    fn visit_slice(&mut self, nodes: &'db [P<'db, Node<'db>>]) -> (&'db [P<'db, Node<'db>>], bool) {
        let Some(visit) = self.callback() else {
            return (nodes, false);
        };
        let mut i = 0;
        while i < nodes.len() {
            let node = nodes[i];
            let mut visited = visit(self, node);
            if visited != Some(node) {
                let mut updated: Vec<P<'db, Node<'db>>> = nodes[..i].to_vec();
                loop {
                    // finish prior loop
                    match visited {
                        None => {}
                        Some(v) if v.kind() == Kind::SyntaxList => {
                            updated.extend_from_slice(v.as_syntax_list().children);
                        }
                        Some(v) => updated.push(v),
                    }
                    i += 1;
                    // loop over remaining elements
                    if i >= nodes.len() {
                        break;
                    }
                    if let Some(visit) = self.callback() {
                        visited = visit(self, nodes[i]);
                    } else {
                        updated.extend_from_slice(&nodes[i..]);
                        break;
                    }
                }
                return (alloc_vec(self.factory().db, updated), true);
            }
            i += 1;
        }
        (nodes, false)
    }

    // Visits each child of a Node, possibly returning a new Node of the same kind in its place.
    // Panics if visiting a non-nil required child returns nil.
    fn visit_each_child(&mut self, node: Option<P<'db, Node<'db>>>) -> Option<P<'db, Node<'db>>> {
        let node = node?;
        if !self.enabled() {
            return Some(node);
        }
        Some(node.visit_each_child(self))
    }

    // Go's unexported helpers (visitNode, visitToken, ...), called from the generated visit_each_child.

    fn visit_node_hooked(&mut self, node: Option<P<'db, Node<'db>>>) -> Option<P<'db, Node<'db>>> {
        self.visit_node(node)
    }

    fn visit_embedded_statement_hooked(
        &mut self,
        node: Option<P<'db, Node<'db>>>,
    ) -> Option<P<'db, Node<'db>>> {
        self.visit_embedded_statement(node)
    }

    fn visit_iteration_body_hooked(
        &mut self,
        node: Option<P<'db, Node<'db>>>,
    ) -> Option<P<'db, Node<'db>>> {
        self.visit_embedded_statement_hooked(node)
    }

    fn visit_function_body_hooked(
        &mut self,
        node: Option<P<'db, Node<'db>>>,
    ) -> Option<P<'db, Node<'db>>> {
        self.visit_node_hooked(node)
    }

    fn visit_token_hooked(&mut self, node: Option<P<'db, Node<'db>>>) -> Option<P<'db, Node<'db>>> {
        self.visit_node(node)
    }

    fn visit_nodes_hooked(
        &mut self,
        nodes: Option<P<'db, NodeList<'db>>>,
    ) -> Option<P<'db, NodeList<'db>>> {
        self.visit_nodes(nodes)
    }

    fn visit_modifiers_hooked(
        &mut self,
        nodes: Option<P<'db, ModifierList<'db>>>,
    ) -> Option<P<'db, ModifierList<'db>>> {
        self.visit_modifiers(nodes)
    }

    fn visit_parameters_hooked(
        &mut self,
        nodes: Option<P<'db, NodeList<'db>>>,
    ) -> Option<P<'db, NodeList<'db>>> {
        self.visit_nodes_hooked(nodes)
    }

    fn visit_top_level_statements_hooked(
        &mut self,
        nodes: Option<P<'db, NodeList<'db>>>,
    ) -> Option<P<'db, NodeList<'db>>> {
        self.visit_nodes_hooked(nodes)
    }

    fn lift_to_block(&self, node: Option<P<'db, Node<'db>>>) -> P<'db, Node<'db>> {
        let nodes: Vec<P<'db, Node<'db>>> = match node {
            Some(n) if n.kind() == Kind::SyntaxList => n.as_syntax_list().children.to_vec(),
            Some(n) => vec![n],
            None => Vec::new(),
        };
        let node = if nodes.len() == 1 {
            nodes[0]
        } else {
            let list = self.factory().new_node_list(nodes);
            self.factory().new_block(list, true /*multiLine*/)
        };
        assert!(
            node.kind() != Kind::SyntaxList,
            "The result of visiting and lifting a Node may not be SyntaxList"
        );
        node
    }
}

impl<'db: 'v, 'v> ChildVisitor<'db> for ScopedNodeVisitor<'db, 'v> {
    fn factory(&self) -> &NodeFactory<'db> {
        &self.factory
    }
    fn enabled(&self) -> bool {
        self.visit.is_some()
    }
    fn callback(
        &self,
    ) -> Option<impl Fn(&mut Self, P<'db, Node<'db>>) -> Option<P<'db, Node<'db>>> + use<'db, 'v>>
    {
        let visit = self.visit.clone()?;
        Some(move |v: &mut Self, node| visit(v, node))
    }

    fn visit_node_hooked(&mut self, node: Option<P<'db, Node<'db>>>) -> Option<P<'db, Node<'db>>> {
        if let Some(hook) = self.hooks.visit_node.clone() {
            return hook(node, self);
        }
        self.visit_node(node)
    }

    fn visit_embedded_statement_hooked(
        &mut self,
        node: Option<P<'db, Node<'db>>>,
    ) -> Option<P<'db, Node<'db>>> {
        if let Some(hook) = self.hooks.visit_embedded_statement.clone() {
            return hook(node, self);
        }
        if let Some(hook) = self.hooks.visit_node.clone() {
            let visited = hook(node, self);
            return Some(self.lift_to_block(visited));
        }
        self.visit_embedded_statement(node)
    }

    fn visit_iteration_body_hooked(
        &mut self,
        node: Option<P<'db, Node<'db>>>,
    ) -> Option<P<'db, Node<'db>>> {
        if let Some(hook) = self.hooks.visit_iteration_body.clone() {
            return hook(node, self);
        }
        self.visit_embedded_statement_hooked(node)
    }

    fn visit_function_body_hooked(
        &mut self,
        node: Option<P<'db, Node<'db>>>,
    ) -> Option<P<'db, Node<'db>>> {
        if let Some(hook) = self.hooks.visit_function_body.clone() {
            return hook(node, self);
        }
        self.visit_node_hooked(node)
    }

    fn visit_token_hooked(&mut self, node: Option<P<'db, Node<'db>>>) -> Option<P<'db, Node<'db>>> {
        if let Some(hook) = self.hooks.visit_token.clone() {
            return hook(node, self);
        }
        self.visit_node(node)
    }

    fn visit_nodes_hooked(
        &mut self,
        nodes: Option<P<'db, NodeList<'db>>>,
    ) -> Option<P<'db, NodeList<'db>>> {
        if let Some(hook) = self.hooks.visit_nodes.clone() {
            return hook(nodes, self);
        }
        self.visit_nodes(nodes)
    }

    fn visit_modifiers_hooked(
        &mut self,
        nodes: Option<P<'db, ModifierList<'db>>>,
    ) -> Option<P<'db, ModifierList<'db>>> {
        if let Some(hook) = self.hooks.visit_modifiers.clone() {
            return hook(nodes, self);
        }
        self.visit_modifiers(nodes)
    }

    fn visit_parameters_hooked(
        &mut self,
        nodes: Option<P<'db, NodeList<'db>>>,
    ) -> Option<P<'db, NodeList<'db>>> {
        if let Some(hook) = self.hooks.visit_parameters.clone() {
            return hook(nodes, self);
        }
        self.visit_nodes_hooked(nodes)
    }

    fn visit_top_level_statements_hooked(
        &mut self,
        nodes: Option<P<'db, NodeList<'db>>>,
    ) -> Option<P<'db, NodeList<'db>>> {
        if let Some(hook) = self.hooks.visit_top_level_statements.clone() {
            return hook(nodes, self);
        }
        self.visit_nodes_hooked(nodes)
    }
}

/// A synchronous child walk may borrow state directly from its caller.
pub struct BorrowedVisitor<'db, 'a> {
    pub factory: &'a NodeFactory<'db>,
    pub visit: &'a mut dyn FnMut(P<'db, Node<'db>>) -> Option<P<'db, Node<'db>>>,
}

impl<'db, 'a> ChildVisitor<'db> for BorrowedVisitor<'db, 'a> {
    fn factory(&self) -> &NodeFactory<'db> {
        self.factory
    }
    fn callback(
        &self,
    ) -> Option<impl Fn(&mut Self, P<'db, Node<'db>>) -> Option<P<'db, Node<'db>>> + use<'db, 'a>>
    {
        Some(|v: &mut Self, node| (v.visit)(node))
    }
}

/// Go `requiredChild(original, child)` for a required child whose Rust field is not optional, so the original is
/// never nil: panics if visiting it returned nil.
pub(crate) fn required_child<T>(child: Option<T>) -> T {
    child.expect("Visitor returned nil for a required child")
}

/// Go `requiredChild(original, child)` for a required child whose Rust field is optional because Go leaves it nil
/// in some trees (`tools/gen-ast/nilable-fields.json`): panics if visiting a non-nil child returned nil.
pub(crate) fn required_nilable_child<T: Copy>(original: Option<T>, child: Option<T>) -> Option<T> {
    assert!(original.is_none() || child.is_some(), "Visitor returned nil for a required child");
    child
}

/// Go `core.SameMap` over a raw node slice: returns `nodes` itself when `f` maps every element to itself.
pub(crate) fn same_map_nodes<'db>(
    db: crate::Db<'db>,
    nodes: &'db [P<'db, Node<'db>>],
    mut f: impl FnMut(P<'db, Node<'db>>) -> P<'db, Node<'db>>,
) -> &'db [P<'db, Node<'db>>] {
    for (i, &node) in nodes.iter().enumerate() {
        let mapped = f(node);
        if mapped != node {
            let mut result: Vec<P<'db, Node<'db>>> = Vec::with_capacity(nodes.len());
            result.extend_from_slice(&nodes[..i]);
            result.push(mapped);
            result.extend(nodes[i + 1..].iter().map(|&rest| f(rest)));
            return alloc_slice(db, &result);
        }
    }
    nodes
}

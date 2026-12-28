use std::cell::RefCell;
use std::rc::Rc;
use tsrs_ast::NodeHandle as _;

use tsrs_ast::{self as ast, Node, NodeList, NodeVisitorHooks};
use tsrs_core::P;

// Rust adapter for callbacks that cannot borrow the caller's traversal state: collect individual nodes and
// node lists in VisitEachChild order, then let the caller process them without changing the tree.
pub enum VisitedChild<'db> {
    Node(P<'db, Node<'db>>),
    Nodes(P<'db, NodeList<'db>>),
}

pub fn collect_visited_children<'db>(
    db: tsrs_ast::Db<'db>,
    node: P<'db, Node<'db>>,
) -> Vec<VisitedChild<'db>> {
    let items: Rc<RefCell<Vec<VisitedChild<'db>>>> = Rc::new(RefCell::new(Vec::new()));
    let visit_items = Rc::clone(&items);
    let nodes_items = Rc::clone(&items);
    let mut visitor = ast::new_node_visitor(
        db,
        Some(Rc::new(move |_: &mut ast::NodeVisitor<'db>, child: P<'db, Node<'db>>| {
            visit_items.borrow_mut().push(VisitedChild::Node(child));
            Some(child)
        })),
        None,
        NodeVisitorHooks {
            visit_nodes: Some(Rc::new(
                move |nodes: Option<P<'db, NodeList<'db>>>, _: &mut ast::NodeVisitor<'db>| {
                    if let Some(list) = nodes {
                        nodes_items.borrow_mut().push(VisitedChild::Nodes(list));
                    }
                    nodes
                },
            )),
            ..Default::default()
        },
    );
    node.visit_each_child(&mut visitor);
    items.take()
}

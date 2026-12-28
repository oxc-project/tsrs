use tsrs_core::collections::SyncSet;

use std::sync::Arc;

use rustc_hash::FxHashMap;
use tsrs_core::bfs::*;

fn graph(edges: &[(&'static str, &[&'static str])]) -> FxHashMap<&'static str, Vec<&'static str>> {
    edges.iter().map(|(k, v)| (*k, v.to_vec())).collect()
}

#[test]
fn search_borrows_nodes_from_the_project() {
    let names = [String::from("root"), String::from("child"), String::from("leaf")];
    let result = breadth_first_search_parallel(
        names[0].as_str(),
        |name| match *name {
            "root" => vec![names[1].as_str()],
            "child" => vec![names[2].as_str()],
            _ => Vec::new(),
        },
        |name| (*name == "leaf", true),
    );
    assert!(result.stopped);
    assert_eq!(result.path, ["leaf", "child", "root"]);
}

#[test]
fn test_breadth_first_search_parallel() {
    let g = graph(&[("A", &["B", "C"]), ("B", &["D"]), ("C", &["D"]), ("D", &[])]);
    let children = |n: &&'static str| g[n].clone();

    let result = breadth_first_search_parallel("A", children, |node| (*node == "D", true));
    assert!(result.stopped);
    assert_eq!(result.path, vec!["D", "B", "A"]);

    let mut visited_nodes = Vec::new();
    let result = breadth_first_search_parallel("A", children, |node| {
        visited_nodes.push(*node);
        (false, false)
    });
    assert!(!result.stopped);
    assert_eq!(result.path, [] as [&str; 0]);
    visited_nodes.sort_unstable();
    assert_eq!(visited_nodes, vec!["A", "B", "C", "D"]);

    // early termination
    let g2 = graph(&[
        ("Root", &["L1A", "L1B"]),
        ("L1A", &["L2A", "L2B"]),
        ("L1B", &["L2C"]),
        ("L2A", &["L3A"]),
        ("L2B", &[]),
        ("L2C", &[]),
        ("L3A", &[]),
    ]);
    let visited = SyncSet::default();
    breadth_first_search_parallel_ex(
        "Root",
        |n: &&'static str| g2[n].clone(),
        |node| (*node == "L2B", true),
        BreadthFirstSearchOptions { visited: Some(&visited), preprocess_level: None },
        |n| *n,
    );
    assert!(visited.has(&"Root"));
    assert!(visited.has(&"L1A"));
    assert!(visited.has(&"L2B"));
    assert!(!visited.has(&"L3A"));

    assert!(visited.has(&"L1B"));
    assert!(visited.has(&"L2A"));

    // returns fallback when no other result found
    let visited = SyncSet::default();
    let result = breadth_first_search_parallel_ex(
        "A",
        children,
        |node| (*node == "A", false),
        BreadthFirstSearchOptions { visited: Some(&visited), preprocess_level: None },
        |n| *n,
    );
    assert!(!result.stopped);
    assert_eq!(result.path, vec!["A"]);
    assert!(visited.has(&"B") && visited.has(&"C") && visited.has(&"D"));

    // returns a stop result over a fallback
    let result = breadth_first_search_parallel("A", children, |node| match *node {
        "A" => (true, false),
        "D" => (true, true),
        _ => (false, false),
    });
    assert!(result.stopped);
    assert_eq!(result.path, vec!["D", "B", "A"]);
}

// Nodes can own data (the project system searches projects, which keep their programs alive): a search must not
// keep the nodes it visited after it returns.
#[test]
fn test_breadth_first_search_releases_visited_nodes() {
    let nodes: FxHashMap<&'static str, Arc<&'static str>> =
        ["A", "B", "C", "D"].into_iter().map(|n| (n, Arc::new(n))).collect();
    let g = graph(&[("A", &["B", "C"]), ("B", &["D"]), ("C", &["D"]), ("D", &[])]);
    let children = |n: &Arc<&'static str>| g[**n].iter().map(|c| Arc::clone(&nodes[c])).collect();

    let result =
        breadth_first_search_parallel(Arc::clone(&nodes["A"]), children, |n| (**n == "D", true));
    assert_eq!(result.path.iter().map(|n| **n).collect::<Vec<_>>(), vec!["D", "B", "A"]);
    drop(result);
    let result =
        breadth_first_search_parallel(Arc::clone(&nodes["A"]), children, |_| (false, false));
    assert!(!result.stopped);
    for name in ["A", "B", "C", "D"] {
        assert_eq!(
            Arc::strong_count(&nodes[name]),
            1,
            "{name} is still referenced after the search"
        );
    }
}

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use serde_json::Value;

#[test]
fn checked_in_graphify_graph_references_repository_sources() {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR"));
    let graph_path = repository.join("graphify-out").join("graph.json");
    let contents = fs::read(&graph_path).expect("Graphify graph should be checked in");
    let graph: Value =
        serde_json::from_slice(&contents).expect("Graphify graph should be valid JSON");

    let metadata = graph
        .get("graph")
        .expect("Graphify graph metadata should exist");
    assert!(metadata
        .get("schema_version")
        .and_then(Value::as_u64)
        .is_some());
    assert!(metadata
        .get("graphify_version")
        .and_then(Value::as_str)
        .is_some_and(|version| !version.is_empty()));

    let nodes = graph
        .get("nodes")
        .and_then(Value::as_array)
        .expect("Graphify nodes should be an array");
    assert!(!nodes.is_empty(), "Graphify graph should contain nodes");

    let mut node_ids = HashSet::with_capacity(nodes.len());
    let mut sourced_nodes = 0;
    for node in nodes {
        let id = node
            .get("id")
            .and_then(Value::as_str)
            .expect("Graphify node should have an id");
        assert!(node_ids.insert(id), "duplicate Graphify node id: {id}");

        let source_file = node
            .get("source_file")
            .and_then(Value::as_str)
            .expect("Graphify node should have a source file");
        if source_file.is_empty() {
            continue;
        }
        let source_path = Path::new(source_file);
        assert!(
            !source_path.is_absolute(),
            "Graphify source path should be repository-relative: {source_file}"
        );
        assert!(
            repository.join(source_path).is_file(),
            "Graphify source file does not exist: {source_file}"
        );
        sourced_nodes += 1;
    }
    assert!(
        sourced_nodes > 0,
        "Graphify nodes should reference source files"
    );

    let links = graph
        .get("links")
        .and_then(Value::as_array)
        .expect("Graphify links should be an array");
    assert!(!links.is_empty(), "Graphify graph should contain links");
    for link in links {
        for endpoint in ["source", "target"] {
            let id = link
                .get(endpoint)
                .and_then(Value::as_str)
                .expect("Graphify link should have source and target ids");
            assert!(
                node_ids.contains(id),
                "Graphify link references unknown node: {id}"
            );
        }
    }
}

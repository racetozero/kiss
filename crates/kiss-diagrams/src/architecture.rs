//! `architecture`: services in groups, drawn as a flowchart from top to bottom.

use crate::Result;
use crate::flow::{Direction, Drawer, Edge, Graph, Node, Shape, Stroke, Subgraph, Tip};
use crate::text::{first_word, is_description, split_header, split_word, widest_line};
use std::collections::HashMap;

/// `group ID(icon)[label]` or `service ID(icon)[label] in GROUP`. Icons are not drawn.
struct Service<'a> {
    id: &'a str,
    label: &'a str,
    group: &'a str,
}

pub fn draw(source: &str, width: usize) -> Result<String> {
    let graph = parse(source)?;
    if graph.nodes.is_empty() {
        return Ok(String::new());
    }
    let drawer = Drawer::new(&graph);
    let mut text = drawer.draw((2, 1))?;
    for gaps in [(1, 1), (1, 0)] {
        if widest_line(&text) > width {
            text = drawer.draw(gaps)?;
        }
    }
    Ok(text)
}

fn parse(source: &str) -> Result<Graph> {
    let (head, lines) = split_header(source, "`architecture-beta` or `architecture`")?;
    if !matches!(
        &*first_word(head).to_ascii_lowercase(),
        "architecture-beta" | "architecture"
    ) {
        refuse!("expected `architecture-beta` or `architecture` header, got {head:?}");
    }
    let mut groups = Vec::new();
    let mut services = Vec::new();
    let mut edges = Vec::new();
    for line in lines.into_iter().filter(|line| !is_description(line)) {
        let (word, rest) = split_word(line);
        match &*word.to_ascii_lowercase() {
            "group" => groups.push(read_service(rest)?),
            "service" => services.push(read_service(rest)?),
            "junction" => {}
            _ => edges.push(read_edge(line)?),
        }
    }

    let mut graph = Graph::new(Direction::Down);
    let mut nodes = HashMap::new();
    let mut names = HashMap::new();
    for group in &groups {
        let number = graph.subgraphs.len();
        graph
            .mentions
            .push(*names.entry(group.id).or_insert(number));
        let mut subgraph = Subgraph::new(group.id.to_owned(), group.label.to_owned());
        for service in services.iter().filter(|s| s.group == group.id) {
            let node = add_service(&mut graph, &mut nodes, service);
            if !subgraph.nodes.contains(&node) {
                subgraph.nodes.push(node);
            }
        }
        graph.subgraphs.push(subgraph);
    }
    for service in services.iter().filter(|s| s.group.is_empty()) {
        add_service(&mut graph, &mut nodes, service);
    }
    for (from, to) in edges {
        let end = |id: &str| {
            let subgraph = || {
                let number = *names.get(id)?;
                let is_shown = !graph.subgraphs[number].nodes.is_empty();
                is_shown.then(|| graph.nodes.len() + number)
            };
            nodes.get(id).copied().or_else(subgraph)
        };
        match (end(from), end(to)) {
            (Some(from), Some(to)) => graph.edges.push(Edge {
                from,
                to,
                label: None,
                stroke: Stroke::Solid,
                start: Tip::Plain,
                end: Tip::Plain,
            }),
            // An edge to something that is not there is not drawn, but its other end counts as
            // connected.
            ends => graph.loose.push(ends),
        }
    }
    Ok(graph)
}

/// Adds a node for a service. A second one with the same id shares the place of the first.
fn add_service<'a>(
    graph: &mut Graph,
    nodes: &mut HashMap<&'a str, usize>,
    service: &Service<'a>,
) -> usize {
    let label = service.label.to_owned();
    if let Some(&node) = nodes.get(service.id) {
        graph.nodes[node].relabeled.push(label);
        return node;
    }
    let node = graph.nodes.len();
    nodes.insert(service.id, node);
    let id = service.id.to_owned();
    graph.nodes.push(Node::new(id, label, Shape::Rectangle));
    node
}

fn read_service(rest: &str) -> Result<Service<'_>> {
    let end = rest.find(|c: char| c == '(' || c == '[' || c.is_ascii_whitespace());
    let (id, after) = rest.split_at(end.unwrap_or(rest.len()));
    let id = id.trim();
    if id.is_empty() {
        refuse!("missing identifier in: {rest:?}");
    }
    let mut after = after.trim_start();
    if after.starts_with('(')
        && let Some((_, rest)) = after.split_once(')')
    {
        after = rest.trim_start();
    }
    let mut label = "";
    if let Some((text, rest)) = after.strip_prefix('[').and_then(|a| a.split_once(']')) {
        label = text.trim();
        after = rest;
    }
    let group = after.trim().strip_prefix("in");
    let group = group.filter(|group| group.starts_with([' ', '\t']));
    Ok(Service {
        id,
        label: if label.is_empty() { id } else { label },
        group: group.map_or("", first_word),
    })
}

/// Reads `ID:R -- L:ID` or `ID --> ID`. The sides do not change the drawing.
fn read_edge(line: &str) -> Result<(&str, &str)> {
    let Some((from, to)) = line.split_once(" -- ") else {
        let Some((from, to)) = line.split_once("-->") else {
            refuse!("unrecognised architecture-beta line: {line:?}");
        };
        let (from, to) = (from.trim(), to.trim());
        if from.is_empty() {
            refuse!("empty source in simple edge: {line:?}");
        }
        if to.is_empty() {
            refuse!("empty target in simple edge: {line:?}");
        }
        return Ok((from, to));
    };
    let (mut from, mut to) = (from.trim(), to.trim());
    if let Some((id, side)) = from.rsplit_once(':') {
        check_side(side.trim(), "source", line)?;
        from = id.trim();
    }
    if let Some((side, id)) = to.split_once(':').filter(|(side, _)| side.len() == 1) {
        check_side(side, "target", line)?;
        to = id.trim();
    }
    if from.is_empty() {
        refuse!("empty source in port edge: {line:?}");
    }
    if to.is_empty() {
        refuse!("empty target in port edge: {line:?}");
    }
    Ok((from, to))
}

fn check_side(side: &str, end: &str, line: &str) -> Result<()> {
    let side = side.to_uppercase();
    if !matches!(&*side, "L" | "R" | "T" | "B") {
        refuse!(
            "malformed {end} in port edge {line:?}: unknown port {side:?}: must be L, R, T, or B"
        );
    }
    Ok(())
}

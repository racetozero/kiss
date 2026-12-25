//! Turns the levels of a graph into cells of the drawing: direction, gaps, room for labels, and the
//! borders of subgraphs.

use super::layers::{Cluster, Dag, Placed, doubled_median, layer_nodes};
use super::{Cell, Direction, Geom, Graph, Shape, Subgraph, label_height};
use crate::text::{rising, widest_line, width};
use std::collections::HashMap;

/// What the layout of a graph needs and what does not depend on the gaps. The caller tries several
/// gaps on one graph, so this part is worked out once.
pub struct Plan {
    pub(super) geoms: Vec<Geom>,
    parallel: Vec<Vec<usize>>,
    layers: Vec<Placed>,
}

/// The border of a subgraph.
#[derive(Clone, Copy)]
pub struct Bounds {
    pub subgraph: usize,
    pub col: usize,
    pub row: usize,
    pub width: usize,
    pub height: usize,
    depth: usize,
}

const BORDER_PAD: usize = 2;

impl Plan {
    pub fn new(graph: &Graph) -> Plan {
        let nodes = graph.nodes.iter();
        let geoms: Vec<Geom> = nodes.map(|n| Geom::of(&n.label, n.shape)).collect();
        // The layout goes from top to bottom, so a horizontal graph lies on its side.
        let (mut widths, mut heights): (Vec<_>, Vec<_>) =
            geoms.iter().map(|geom| (geom.width, geom.height)).unzip();
        if graph.direction.is_horizontal() {
            std::mem::swap(&mut widths, &mut heights);
        }

        // Every mention of a subgraph from the outside in; a later mention outranks an earlier one.
        let mut queue = graph.mentions.clone();
        let mut at = 0;
        while at < queue.len() {
            queue.extend(&graph.subgraphs[queue[at]].children);
            at += 1;
        }
        let mut order = Vec::new();
        let mut number = vec![None; graph.subgraphs.len()];
        for subgraph in queue.into_iter().rev() {
            if number[subgraph].replace(0).is_none() {
                order.push(subgraph);
            }
        }
        order.reverse();
        for (i, &subgraph) in order.iter().enumerate() {
            number[subgraph] = Some(i);
        }
        let cluster = |&subgraph: &usize| Cluster {
            parent: None,
            label_len: graph.subgraphs[subgraph].label.len(),
        };
        let mut clusters: Vec<Cluster> = order.iter().map(cluster).collect();
        let mut owner = vec![None; graph.nodes.len()];
        for (i, &subgraph) in order.iter().enumerate() {
            for &node in &graph.subgraphs[subgraph].nodes {
                owner[node] = Some(i);
            }
            for &child in &graph.subgraphs[subgraph].children {
                if let Some(child) = number[child] {
                    clusters[child].parent = Some(i);
                }
            }
        }

        let mut skip = vec![false; graph.edges.len()];
        for subgraph in &graph.subgraphs {
            mark_crosswise_edges(graph, subgraph, graph.direction, &mut skip);
        }
        let is_node = |end| end < graph.nodes.len();
        let edges = graph.edges.iter().zip(skip);
        let edges = edges.filter(|(e, skip)| !skip && is_node(e.from) && is_node(e.to));
        let edges: Vec<_> = edges.map(|(edge, _)| edge).collect();
        let dag = Dag {
            widths,
            heights,
            edges: edges.iter().map(|e| (e.from, e.to)).collect(),
            labeled: edges.iter().any(|e| e.label.is_some()),
            owner,
            clusters,
        };
        Plan {
            geoms,
            parallel: graph.parallel_groups(),
            layers: layer_nodes(&dag),
        }
    }
}

/// Marks the edges inside subgraphs that run across their parent. Those nodes are placed in a row
/// afterwards, so their edges must not spread them over levels.
fn mark_crosswise_edges(graph: &Graph, subgraph: &Subgraph, parent: Direction, skip: &mut [bool]) {
    let inner = subgraph.direction.unwrap_or(parent);
    for &child in &subgraph.children {
        mark_crosswise_edges(graph, &graph.subgraphs[child], inner, skip);
    }
    if inner.is_horizontal() != parent.is_horizontal() {
        for (edge, skip) in graph.edges.iter().zip(skip) {
            *skip |= subgraph.nodes.contains(&edge.from) && subgraph.nodes.contains(&edge.to);
        }
    }
}

/// The top left cell of every node.
pub fn place_nodes(graph: &Graph, plan: &Plan, layer_gap: usize, node_gap: usize) -> Vec<Cell> {
    let across = graph.direction.is_horizontal();
    let at = |flow, side| match across {
        true => Cell {
            col: flow,
            row: side,
        },
        false => Cell {
            col: side,
            row: flow,
        },
    };
    let mut cells = vec![Cell::default(); graph.nodes.len()];
    let mut levels = vec![0; graph.nodes.len()];
    let mut layers = plan.layers.clone();
    let max_level = layers.iter().map(|p| p.level).max().unwrap_or(0);
    // The largest column and row up to here decide how the drawing is mirrored below.
    let first = layers.iter().map(|p| at(p.y, p.x));
    let mut max = first.fold(Cell::default(), larger);
    if max_level > 0 {
        align_ends(graph, plan, max_level, &mut layers);
    }
    let spread = layer_gap.saturating_sub(3);
    for p in &layers {
        cells[p.node] = at(p.y + p.level * spread, p.x);
        levels[p.node] = p.level;
        max = larger(max, cells[p.node]);
    }
    widen_parallel(graph, plan, &levels, max_level, &mut cells);
    for subgraph in &graph.subgraphs {
        turn_subgraphs(graph, plan, subgraph, graph.direction, node_gap, &mut cells);
    }

    // Room beside turned subgraphs, after the level where each starts.
    let mut extra = vec![0; max_level + 1];
    for subgraph in &graph.subgraphs {
        collect_label_room(graph, plan, subgraph, &levels, &mut extra);
    }
    push_levels(graph, &levels, &extra, &mut cells);
    center_lone_nodes(graph, plan, &mut cells);
    max = cells.iter().copied().fold(max, larger);
    for cell in &mut cells {
        match graph.direction {
            Direction::Left => cell.col = max.col - cell.col,
            Direction::Up => cell.row = max.row - cell.row,
            Direction::Right | Direction::Down => {}
        }
    }
    make_border_room(graph, &mut cells);
    cells
}

fn larger(a: Cell, b: Cell) -> Cell {
    Cell {
        col: a.col.max(b.col),
        row: a.row.max(b.row),
    }
}

/// Moves the nodes of each level by the sum of `extra` for the levels before it.
fn push_levels(graph: &Graph, levels: &[usize], extra: &[usize], cells: &mut [Cell]) {
    for (cell, &level) in cells.iter_mut().zip(levels) {
        let extra: usize = extra[..level].iter().sum();
        if graph.direction.is_horizontal() {
            cell.col += extra;
        } else {
            cell.row += extra;
        }
    }
}

/// Moves the end markers of a state diagram that nothing follows to the last level.
fn align_ends(graph: &Graph, plan: &Plan, max_level: usize, layers: &mut [Placed]) {
    let is_end = |id: &str| id.starts_with("__end__");
    let mut leaves: Vec<bool> = graph.nodes.iter().map(|n| is_end(&n.id)).collect();
    for edge in &graph.edges {
        if let Some(leaf) = leaves.get_mut(edge.from) {
            *leaf = false;
        }
    }
    let size = |node: usize| match graph.direction.is_horizontal() {
        true => plan.geoms[node].height,
        false => plan.geoms[node].width,
    };
    let last = || layers.iter().filter(|p| p.level == max_level);
    let flow = last().next().map_or(0, |p| p.y);
    let mut next = last().map(|p| p.x + size(p.node)).max().unwrap_or(0);
    for p in layers {
        if p.level != max_level && leaves[p.node] {
            p.level = max_level;
            p.y = flow;
            p.x = next + 1;
            next = p.x + size(p.node);
        }
    }
}

/// Moves levels apart where the labels of parallel edges stand side by side.
fn widen_parallel(
    graph: &Graph,
    plan: &Plan,
    levels: &[usize],
    max_level: usize,
    cells: &mut [Cell],
) {
    let mut extra = vec![0; max_level];
    for group in &plan.parallel {
        let first = &graph.edges[group[0]];
        let (Some(&a), Some(&b)) = (levels.get(first.from), levels.get(first.to)) else {
            continue;
        };
        let labels = group
            .iter()
            .filter_map(|&e| graph.edges[e].label.as_deref());
        let widths: Vec<usize> = labels.map(width).collect();
        if a.abs_diff(b) == 1
            && widths.len() >= 2
            && let Some(widest) = widths.iter().max()
        {
            let extra = &mut extra[a.min(b)];
            *extra = (*extra).max((widths.len() - 1) * (widest + 2));
        }
    }
    push_levels(graph, levels, &extra, cells);
}

/// Lays out the nodes of each subgraph that runs across its parent in one row or column.
fn turn_subgraphs(
    graph: &Graph,
    plan: &Plan,
    subgraph: &Subgraph,
    parent: Direction,
    node_gap: usize,
    cells: &mut [Cell],
) {
    let direction = subgraph.direction.unwrap_or(parent);
    for &child in &subgraph.children {
        let child = &graph.subgraphs[child];
        turn_subgraphs(graph, plan, child, direction, node_gap, cells);
    }
    let across = direction.is_horizontal();
    if across == parent.is_horizontal() || subgraph.nodes.is_empty() {
        return;
    }
    let inside = || subgraph.nodes.iter().map(|&node| cells[node]);
    let col = inside().map(|cell| cell.col).min().unwrap_or(0);
    let row = inside().map(|cell| cell.row).min().unwrap_or(0);
    let order = follow_edges(graph, &subgraph.nodes);
    let mut offsets = Vec::with_capacity(order.len());
    let mut offset = 0;
    for &node in &order {
        offsets.push(offset);
        let geom = plan.geoms[node];
        offset += node_gap + if across { geom.width } else { geom.height };
    }
    if matches!(direction, Direction::Left | Direction::Up) {
        let last = offsets[offsets.len() - 1];
        offsets
            .iter_mut()
            .for_each(|offset| *offset = last - *offset);
    }
    for (node, along) in order.into_iter().zip(offsets) {
        cells[node] = if across {
            Cell {
                col: col + along,
                row,
            }
        } else {
            Cell {
                col,
                row: row + along,
            }
        };
    }
}

/// `members` so that each comes after those with an edge to it; the rest of a cycle comes last.
fn follow_edges(graph: &Graph, members: &[usize]) -> Vec<usize> {
    let edges = graph.edges.iter().map(|e| (e.from, e.to));
    let inside = |&(from, to): &(usize, usize)| {
        from != to && members.contains(&from) && members.contains(&to)
    };
    let edges: Vec<(usize, usize)> = edges.filter(inside).collect();
    let mut waiting = vec![0; graph.nodes.len()];
    for &(_, to) in &edges {
        waiting[to] += 1;
    }
    let ready = members.iter().copied().filter(|&m| waiting[m] == 0);
    let mut order: Vec<usize> = ready.collect();
    let mut at = 0;
    while let Some(&node) = order.get(at) {
        at += 1;
        for &(_, to) in edges.iter().filter(|(from, _)| *from == node) {
            waiting[to] -= 1;
            if waiting[to] == 0 {
                order.push(to);
            }
        }
    }
    for &member in members {
        if !order.contains(&member) {
            order.push(member);
        }
    }
    order
}

fn collect_label_room(
    graph: &Graph,
    plan: &Plan,
    subgraph: &Subgraph,
    levels: &[usize],
    extra: &mut [usize],
) {
    let (wide, high) = graph.parallel_label_extra(&plan.parallel, subgraph);
    let room = if graph.direction.is_horizontal() {
        wide
    } else {
        high
    };
    if let Some(first) = subgraph.nodes.iter().map(|&node| levels[node]).min() {
        extra[first] = extra[first].max(room);
    }
    for &child in &subgraph.children {
        collect_label_room(graph, plan, &graph.subgraphs[child], levels, extra);
    }
}

/// Puts a node that is alone in its layer between the middle ones of its neighbors.
fn center_lone_nodes(graph: &Graph, plan: &Plan, cells: &mut [Cell]) {
    let across = graph.direction.is_horizontal();
    let layer = |cell: Cell| if across { cell.col } else { cell.row };
    let side = |cell: Cell| if across { cell.row } else { cell.col };
    let size = |node: usize| match across {
        true => plan.geoms[node].height,
        false => plan.geoms[node].width,
    };
    let mut layer_counts = HashMap::new();
    for &cell in cells.iter() {
        *layer_counts.entry(layer(cell)).or_insert(0) += 1;
    }
    #[derive(Clone, Default)]
    struct Links {
        near: Vec<usize>,
        enters: bool,
        leaves: bool,
    }
    let count = graph.nodes.len();
    let mut links = vec![Links::default(); count];
    let edges = graph.edges.iter().map(|e| (Some(e.from), Some(e.to)));
    for (from, to) in graph.loose.iter().copied().chain(edges) {
        // Subgraphs do not count.
        let [from, to] = [from, to].map(|end| end.filter(|&end| end < count));
        if from == to {
            continue;
        }
        for (end, other) in [(from, to), (to, from)] {
            if let (Some(end), Some(other)) = (end, other)
                && !links[end].near.contains(&other)
            {
                links[end].near.push(other);
            }
        }
        if let Some(from) = from {
            links[from].leaves = true;
        }
        if let Some(to) = to {
            links[to].enters = true;
        }
    }
    let before = cells.to_vec();
    for (node, links) in links.iter().enumerate() {
        if !links.enters
            || !links.leaves
            || links.near.is_empty()
            || !graph.nodes[node].relabeled.is_empty()
            || layer_counts[&layer(before[node])] != 1
        {
            continue;
        }
        // Twice the center of each neighbor.
        let near = links.near.iter();
        let mut centers: Vec<usize> = near
            .map(|&other| 2 * side(before[other]) + size(other) - 1)
            .collect();
        // `doubled_median` makes that four times. A half rounds up.
        let start = (doubled_median(&mut centers) + 2).saturating_sub(2 * (size(node) - 1)) / 4;
        if across {
            cells[node].row = start;
        } else {
            cells[node].col = start;
        }
    }
}

/// Shifts everything so that the borders around the nodes of subgraphs fit on the drawing.
fn make_border_room(graph: &Graph, cells: &mut [Cell]) {
    let subgraphs = graph.subgraphs.iter();
    let depth = subgraphs.map(|s| nesting_depth(graph, s)).max();
    let inside = || {
        let nodes = graph.subgraphs.iter().flat_map(|s| &s.nodes);
        nodes.map(|&node| cells[node])
    };
    let (Some(depth), Some(col), Some(row)) = (
        depth,
        inside().map(|cell| cell.col).min(),
        inside().map(|cell| cell.row).min(),
    ) else {
        return;
    };
    let pad = BORDER_PAD * (depth + 1);
    for cell in cells {
        cell.col += pad.saturating_sub(col);
        cell.row += pad.saturating_sub(row);
    }
}

fn nesting_depth(graph: &Graph, subgraph: &Subgraph) -> usize {
    let children = subgraph.children.iter();
    let depths = children.map(|&child| 1 + nesting_depth(graph, &graph.subgraphs[child]));
    depths.max().unwrap_or(0)
}

/// The borders of all subgraphs, outer ones first. A nested subgraph occurs once for each way to
/// it.
pub fn subgraph_bounds(graph: &Graph, plan: &Plan, cells: &[Cell]) -> Vec<Bounds> {
    let mut out = Vec::new();
    for subgraph in 0..graph.subgraphs.len() {
        add_bounds(graph, plan, cells, subgraph, 0, &mut out);
    }
    rising(out.iter().map(|b| b.depth))
        .map(|i| out[i])
        .collect()
}

/// Appends the borders of a subgraph and those inside it, and returns its own, unless there is
/// nothing in it.
fn add_bounds(
    graph: &Graph,
    plan: &Plan,
    cells: &[Cell],
    number: usize,
    depth: usize,
    out: &mut Vec<Bounds>,
) -> Option<Bounds> {
    let subgraph = &graph.subgraphs[number];
    // Column, row, width and height of everything inside.
    let mut inside = Vec::new();
    for &child in &subgraph.children {
        if let Some(b) = add_bounds(graph, plan, cells, child, depth + 1, out) {
            inside.push((b.col, b.row, b.width, b.height));
        }
    }
    for &number in &subgraph.nodes {
        let node = &graph.nodes[number];
        let mut geom = plan.geoms[number];
        // The crate measures the label of a fork or join bar here, not the bar.
        if matches!(node.shape, Shape::BarAcross | Shape::BarUpright) {
            geom.width = widest_line(&node.label) + 4;
            geom.height = 2 + label_height(&node.label);
        }
        let Cell { col, row } = cells[number];
        inside.push((col, row, geom.width, geom.height));
    }
    let left = inside.iter().map(|b| b.0).min()?;
    let top = inside.iter().map(|b| b.1).min()?;
    let right = inside.iter().map(|b| b.0 + b.2).max()?;
    let bottom = inside.iter().map(|b| b.1 + b.3).max()?;
    let (wide, high) = graph.parallel_label_extra(&plan.parallel, subgraph);
    let bounds = Bounds {
        subgraph: number,
        col: left.saturating_sub(BORDER_PAD),
        row: top.saturating_sub(BORDER_PAD),
        width: (right - left + 2 * BORDER_PAD + wide).max(width(&subgraph.label) + 4),
        height: bottom - top + 2 * BORDER_PAD + high,
        depth,
    };
    out.push(bounds);
    Some(bounds)
}

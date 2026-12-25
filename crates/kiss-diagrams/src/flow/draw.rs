//! Draws a placed graph: borders, edges, nodes and labels, in the order that `mermaid-text` uses.
//! Later steps repair or cover what earlier ones drew.

use super::grid::{DOWN, Grid, Kind, LEFT, RIGHT, UP, path_dirs};
use super::place::{Bounds, Plan};
use super::route::{Rect, Way, route_edges, tidy_paths};
use super::{Cell, Direction, Edge, Geom, Graph, Node, Shape, Tip, group_by_key};
use crate::Result;
use crate::glyphs::*;
use crate::text::{fitting, rising, widest_line, width};
use std::collections::HashMap;

/// A node or subgraph as edges see it.
#[derive(Clone, Copy, Default)]
struct Target {
    cell: Cell,
    geom: Geom,
}

impl Target {
    fn of(b: &Bounds) -> Target {
        Target {
            cell: Cell {
                col: b.col,
                row: b.row,
            },
            geom: Geom {
                width: b.width,
                height: b.height,
                text_row: 1,
            },
        }
    }
}

pub fn draw_graph(graph: &Graph, plan: &Plan, cells: &[Cell], bounds: &[Bounds]) -> Result<String> {
    let direction = graph.direction;
    let across = direction.is_horizontal();
    let mut targets = Vec::with_capacity(graph.nodes.len() + graph.subgraphs.len());
    let mut hidden = vec![false; graph.nodes.len()];
    for (number, node) in graph.nodes.iter().enumerate() {
        // A start or end marker of a composite state that only outside states use is not drawn;
        // its edges end at the border of the composite.
        let composite = marker_composite(graph, bounds, &node.id)
            .filter(|b| has_only_outside_edges(graph, b.subgraph, number));
        hidden[number] = composite.is_some();
        let mut target = composite.map_or(
            Target {
                cell: cells[number],
                geom: plan.geoms[number],
            },
            Target::of,
        );
        if let Some(label) = node.relabeled.last() {
            target.geom = Geom::of(label, node.shape);
        }
        targets.push(target);
    }
    // Edges can also end at a subgraph.
    for subgraph in 0..graph.subgraphs.len() {
        let bounds = bounds.iter().find(|b| b.subgraph == subgraph);
        targets.push(bounds.map(Target::of).unwrap_or_default());
    }
    let (width, height) = grid_size(graph, plan, cells, bounds, &targets);
    let mut grid = Grid::new(width, height)?;
    for b in bounds.iter().rev() {
        draw_border(&mut grid, b, &graph.subgraphs[b.subgraph].label);
    }
    let shown: Vec<usize> = (0..graph.nodes.len()).filter(|&n| !hidden[n]).collect();
    let boxes = shown.iter().map(|&node| Rect {
        col: cells[node].col,
        row: cells[node].row,
        width: targets[node].geom.width,
        height: targets[node].geom.height,
    });
    let boxes: Vec<Rect> = boxes.collect();
    for b in &boxes {
        grid.mark(b.col, b.row, b.width, b.height, Kind::Node);
    }
    mark_hull(&mut grid, &boxes);

    let is_plain = |node: &Node| matches!(node.shape, Shape::Rectangle | Shape::Cylinder);
    let fan = across && graph.subgraphs.is_empty() && graph.nodes.iter().all(is_plain);
    let mut lines = plan_lines(graph, &targets);
    attach_lines(graph, &targets, &mut lines, fan);
    let ways: Vec<Way> = lines.iter().map(|line| line.way).collect();
    let mut paths = route_edges(&mut grid, direction, &ways);
    let keep_ends = lines.iter().any(|line| line.shares_end);
    tidy_paths(&mut grid, &mut paths, &ways, &boxes, keep_ends, fan);

    let mut labels = Vec::new();
    let mut placed = Vec::new();
    // The cells of edges between the same two nodes.
    let mut earlier: HashMap<(usize, usize), Vec<Cell>> = HashMap::new();
    for (e, (edge, line)) in graph.edges.iter().zip(&lines).enumerate() {
        if paths[e].is_empty() {
            continue;
        }
        finish_edge(&mut grid, graph, edge, &paths, e, line, targets[edge.to]);
        let earlier = earlier.entry((edge.from, edge.to)).or_default();
        if let Some(label) = &edge.label {
            let spot = LabelSpot {
                path: &paths[e],
                width: widest_line(label),
                height: super::label_height(label),
                line,
            };
            if let Some(cell) = spot.place(&grid, &boxes, bounds, earlier, &mut placed) {
                labels.push((cell, label));
            }
        }
        earlier.extend(&paths[e]);
    }
    for &node in &shown {
        let (cell, geom) = (cells[node], targets[node].geom);
        for row in cell.row + 1..cell.row + geom.height - 1 {
            for col in cell.col + 1..cell.col + geom.width - 1 {
                grid.set(col, row, ' ');
            }
        }
        grid.shape(graph.nodes[node].shape, cell, geom);
    }
    join_back_edges(&mut grid, graph, &targets, &lines, &paths);
    for (cell, label) in labels {
        for (row, text) in (cell.row..).zip(label.lines()) {
            grid.write(cell.col, row, text, true);
        }
    }
    for &number in &shown {
        let node = &graph.nodes[number];
        let (cell, geom) = (cells[number], targets[number].geom);
        draw_label(
            &mut grid,
            node,
            &node.label,
            node.url.as_deref(),
            cell,
            geom,
        );
        for label in &node.relabeled {
            draw_label(&mut grid, node, label, None, cell, geom);
        }
    }
    Ok(grid.text())
}

/// The borders of the composite state that a start or end marker belongs to.
fn marker_composite<'a>(graph: &Graph, bounds: &'a [Bounds], id: &str) -> Option<&'a Bounds> {
    let name = id
        .strip_prefix("__start__")
        .or_else(|| id.strip_prefix("__end__"))
        .filter(|name| !name.is_empty())?;
    let inner = name.rsplit("__").next().unwrap_or(name);
    let find = |id: &str| bounds.iter().find(|b| graph.subgraphs[b.subgraph].id == id);
    find(name).or_else(|| find(inner))
}

fn has_only_outside_edges(graph: &Graph, subgraph: usize, node: usize) -> bool {
    let mut inside = vec![false; graph.nodes.len() + graph.subgraphs.len()];
    mark_inside(graph, subgraph, &mut inside);
    graph.edges.iter().all(|edge| {
        let other = if edge.from == node {
            edge.to
        } else {
            edge.from
        };
        (edge.from != node && edge.to != node) || !inside[other]
    })
}

fn mark_inside(graph: &Graph, subgraph: usize, inside: &mut [bool]) {
    for &node in &graph.subgraphs[subgraph].nodes {
        inside[node] = true;
    }
    for &child in &graph.subgraphs[subgraph].children {
        mark_inside(graph, child, inside);
    }
}

fn grid_size(
    graph: &Graph,
    plan: &Plan,
    cells: &[Cell],
    bounds: &[Bounds],
    targets: &[Target],
) -> (usize, usize) {
    let nodes = cells.iter().zip(&plan.geoms);
    let nodes = nodes.map(|(c, geom)| (c.col + geom.width, c.row + geom.height));
    let borders = bounds.iter().map(|b| (b.col + b.width, b.row + b.height));
    let ends = nodes.chain(borders);
    let (mut width, mut height) = ends.fold((0, 0), |(width, height), (right, bottom)| {
        (width.max(right + 4), height.max(bottom + 4))
    });
    let labels = graph.edges.iter().filter_map(|e| e.label.as_deref());
    match labels.map(self::width).max() {
        None | Some(0) => {}
        Some(label) => {
            width += label + 2;
            height += label + 2;
        }
    }
    let goes_back = |edge: &Edge| {
        let (from, to) = (targets[edge.from].cell, targets[edge.to].cell);
        edge.from == edge.to || runs_back(from, to, graph.direction)
    };
    if graph.edges.iter().any(goes_back) {
        if graph.direction.is_horizontal() {
            height += 4;
        } else {
            width += 4;
        }
    }
    (width.max(1), height.max(1))
}

/// Whether an edge from `a` to `b` runs against the direction.
fn runs_back(a: Cell, b: Cell, direction: Direction) -> bool {
    match direction {
        Direction::Right => b.col < a.col,
        Direction::Left => b.col > a.col,
        Direction::Down => b.row < a.row,
        Direction::Up => b.row > a.row,
    }
}

fn head_towards(direction: Direction) -> char {
    match direction {
        Direction::Right => HEAD_RIGHT,
        Direction::Left => HEAD_LEFT,
        Direction::Down => HEAD_DOWN,
        Direction::Up => HEAD_UP,
    }
}

/// The area between the nodes, where back edges should not run.
fn mark_hull(grid: &mut Grid, boxes: &[Rect]) {
    let left = boxes.iter().map(|b| b.col).min();
    let top = boxes.iter().map(|b| b.row).min();
    let right = boxes.iter().map(|b| b.col + b.width).max();
    let bottom = boxes.iter().map(|b| b.row + b.height).max();
    if let (Some(left), Some(top), Some(right), Some(bottom)) = (left, top, right, bottom) {
        grid.mark(left, top, right - left, bottom - top, Kind::Inner);
    }
}

fn draw_border(grid: &mut Grid, b: &Bounds, label: &str) {
    let corner = Target::of(b).cell;
    grid.frame(corner, b.width, b.height, ROUND);
    let (right, bottom) = (b.col + b.width - 1, b.row + b.height - 1);
    for col in b.col..=right {
        grid.protect(col, b.row, true);
        grid.protect(col, bottom, true);
    }
    for row in b.row + 1..bottom {
        for col in [b.col, right] {
            grid.protect(col, row, true);
            // An edge that crosses the border makes a junction with it.
            grid.note_dirs(col, row, |dirs| dirs | UP | DOWN);
        }
    }
    grid.write(b.col + 2, b.row, fitting(label, b.width - 4), true);
    // The horizontal sides, though, stay as they are.
    for col in b.col + 1..right {
        for row in [b.row, bottom] {
            grid.note_dirs(col, row, |_| 0);
        }
    }
}

fn draw_label(
    grid: &mut Grid,
    node: &Node,
    label: &str,
    url: Option<&str>,
    cell: Cell,
    geom: Geom,
) {
    if matches!(node.shape, Shape::BarAcross | Shape::BarUpright) {
        return;
    }
    for (row, text) in (cell.row + geom.text_row..).zip(label.lines()) {
        let width = width(text);
        let col = cell.col + 1 + (geom.width - 2).saturating_sub(width) / 2;
        grid.write(col, row, text, false);
        if let Some(url) = url {
            grid.link(col, row, width.max(1), url);
        }
    }
}

/// How an edge is drawn.
struct Line {
    way: Way,
    /// The direction it leaves in: across the graph for two nodes of the same layer.
    direction: Direction,
    /// Back edges that share an end keep their first and last cells, if both nodes are rectangles.
    shares_end: bool,
    /// Other edges start at the same node.
    fans_out: bool,
    /// A rectangle in a left to right graph starts its self loop on the right side.
    loops_from_side: bool,
}

/// Decides for every edge how it runs, with ends in the middle of the sides of the nodes.
fn plan_lines(graph: &Graph, targets: &[Target]) -> Vec<Line> {
    let mut sent = vec![0; targets.len()];
    let mut returned = vec![0; targets.len()];
    let lines = graph.edges.iter().map(|edge| {
        let (a, b) = (targets[edge.from], targets[edge.to]);
        let across = graph.direction.is_horizontal();
        let same_layer = if across {
            a.cell.col == b.cell.col
        } else {
            a.cell.row == b.cell.row
        };
        let is_loop = edge.from == edge.to;
        let direction = match graph.direction {
            direction if is_loop || !same_layer => direction,
            direction if direction.is_horizontal() => Direction::Down,
            _ => Direction::Right,
        };
        let back = is_loop || runs_back(a.cell, b.cell, direction);
        if back {
            returned[edge.to] += 1;
        } else {
            sent[edge.from] += 1;
        }
        let is_box = |end| graph.has_shape(end, Shape::Rectangle);
        let loops_from_side = is_loop && direction == Direction::Right && is_box(edge.from);
        let tip = match direction {
            direction if !back => head_towards(direction),
            Direction::Right | Direction::Left => HEAD_UP,
            Direction::Down | Direction::Up => HEAD_LEFT,
        };
        let way = Way {
            from: if back && !loops_from_side {
                a.outside(back_side(direction))
            } else {
                a.outside(direction)
            },
            to: if back {
                b.back_entrance(direction)
            } else {
                b.entrance(direction)
            },
            tip,
            back,
            labeled: edge.label.is_some(),
        };
        Line {
            way,
            direction,
            shares_end: is_box(edge.from) && is_box(edge.to),
            fans_out: false,
            loops_from_side,
        }
    });
    let mut lines: Vec<Line> = lines.collect();
    for (line, edge) in lines.iter_mut().zip(&graph.edges) {
        line.shares_end &= returned[edge.to] > 1;
        line.fans_out = sent[edge.from] > 1;
    }
    lines
}

/// The side on which back edges leave and enter a node.
fn back_side(direction: Direction) -> Direction {
    if direction.is_horizontal() {
        Direction::Down
    } else {
        Direction::Right
    }
}

impl Target {
    /// The cell beside the middle of a side.
    fn outside(&self, side: Direction) -> Cell {
        let Target { cell, geom } = *self;
        let col = cell.col + geom.width / 2;
        let row = cell.row + geom.height / 2;
        match side {
            Direction::Right => Cell {
                col: cell.col + geom.width,
                row,
            },
            Direction::Left => Cell {
                col: cell.col.saturating_sub(1),
                row,
            },
            Direction::Down => Cell {
                col,
                row: cell.row + geom.height,
            },
            Direction::Up => Cell {
                col,
                row: cell.row.saturating_sub(1),
            },
        }
    }

    /// The cell where an edge in `direction` ends: beside a node, but on its upper or lower border.
    fn entrance(&self, direction: Direction) -> Cell {
        let mut cell = self.outside(direction.opposite());
        match direction {
            Direction::Right | Direction::Left => {}
            Direction::Down => cell.row = self.cell.row,
            Direction::Up => cell.row = cell.row.saturating_sub(1),
        }
        cell
    }

    fn back_entrance(&self, direction: Direction) -> Cell {
        let mut cell = self.outside(back_side(direction));
        if direction.is_horizontal() {
            cell.row = cell.row.saturating_sub(1);
        }
        cell
    }
}

/// Spreads edges that share their first or last cell along the side of the node.
fn attach_lines(graph: &Graph, targets: &[Target], lines: &mut [Line], fan: bool) {
    let along: Vec<usize> = (0..lines.len())
        .filter(|&e| lines[e].direction == graph.direction)
        .collect();
    for leaving in [true, false] {
        let ends = along.iter().map(|&e| match leaving {
            true => lines[e].way.from,
            false => lines[e].way.to,
        });
        for group in group_by_key(ends) {
            let mut group: Vec<usize> = group.into_iter().map(|i| along[i]).collect();
            if group.len() < 2 {
                continue;
            }
            let edge = &graph.edges[group[0]];
            let target = targets[if leaving { edge.from } else { edge.to }];
            let mut across = graph.direction.is_horizontal();
            let mut inner = false;
            let sort = |group: &mut Vec<usize>, key: &dyn Fn(&Way) -> usize| {
                let keys = group.iter().map(|&e| key(&lines[e].way));
                *group = rising(keys).map(|i| group[i]).collect();
            };
            let is_box = |end| graph.has_shape(end, Shape::Rectangle);
            let from_side = group.iter().all(|&e| {
                let edge = &graph.edges[e];
                lines[e].way.back && is_box(edge.from) && is_box(edge.to)
            });
            if leaving && fan {
                // By distance, then by the row and column of the other end.
                sort(&mut group, &|way| way.to.col);
                sort(&mut group, &|way| way.to.row);
                sort(&mut group, &|way| way.from.col.abs_diff(way.to.col));
            } else if !leaving && from_side {
                across = !across;
            } else if !leaving && fan {
                inner = true;
                sort(&mut group, &|way| way.from.col);
                sort(&mut group, &|way| way.from.row);
            }
            let Target { cell, geom } = target;
            let (low, size) = if across {
                (cell.row, geom.height)
            } else {
                (cell.col, geom.width)
            };
            let count = group.len();
            if size < if leaving { 2 } else { count } {
                continue;
            }
            let slack = usize::from(inner && size >= count + 2);
            for (i, e) in group.into_iter().enumerate() {
                let way = &mut lines[e].way;
                let end = if leaving { &mut way.from } else { &mut way.to };
                let place = spread_place(low, size, slack, i, count);
                if across {
                    end.row = place;
                } else {
                    end.col = place;
                }
            }
        }
    }
}

/// The place of the `i`th of `count` edges on a side of `size` cells that starts at `low`.
fn spread_place(low: usize, size: usize, slack: usize, i: usize, count: usize) -> usize {
    let step = ((size - 1) / (count - 1)).clamp(1, 2) as isize;
    let offset = (2 * i as isize - (count as isize - 1)) * step / 2;
    let at = (low + size / 2).saturating_add_signed(offset);
    at.max(low + slack).min(low + size - 1 - slack)
}

/// Draws the ends of an edge and its line style over the routed path.
fn finish_edge(
    grid: &mut Grid,
    graph: &Graph,
    edge: &Edge,
    paths: &[Vec<Cell>],
    e: usize,
    line: &Line,
    target: Target,
) {
    let Some((&tip, cells)) = paths[e].split_last() else {
        return;
    };
    if edge.end != Tip::Arrow {
        grid.protect(tip.col, tip.row, false);
        let glyph = match edge.end {
            Tip::Circle => '○',
            Tip::Cross => '×',
            _ if line.way.back == graph.direction.is_horizontal() => UPRIGHT,
            _ => ACROSS,
        };
        grid.set(tip.col, tip.row, glyph);
        let is_note = |end| graph.has_shape(end, Shape::Note);
        if edge.end != Tip::Plain {
            grid.protect(tip.col, tip.row, true);
        } else if is_note(edge.from) || is_note(edge.to) {
            let border = if tip.col < target.cell.col {
                RIGHT
            } else if tip.col >= target.cell.col + target.geom.width {
                LEFT
            } else if tip.row < target.cell.row {
                DOWN
            } else {
                UP
            };
            grid.replace_dirs(tip.col, tip.row, dirs_through(paths, tip) | border);
        }
    }
    grid.restroke(cells, edge.stroke);
    if edge.start == Tip::Arrow {
        let from = line.way.from;
        let glyph = head_towards(graph.direction.opposite());
        grid.set_fixed(from.col, from.row, glyph);
    }
}

/// The directions in which any path leaves a cell.
fn dirs_through(paths: &[Vec<Cell>], cell: Cell) -> u8 {
    let mut dirs = 0;
    for path in paths {
        for i in (0..path.len()).filter(|&i| path[i] == cell) {
            dirs |= path_dirs(path, i);
        }
    }
    dirs
}

/// Connects each back edge to the border of the node it starts at.
fn join_back_edges(
    grid: &mut Grid,
    graph: &Graph,
    targets: &[Target],
    lines: &[Line],
    paths: &[Vec<Cell>],
) {
    let back = || graph.edges.iter().zip(lines).filter(|(_, l)| l.way.back);
    let is_exact = |line: &Line| line.loops_from_side || line.shares_end;
    let others = || back().filter(|(edge, line)| !is_exact(line) && edge.from != edge.to);
    // All borders first, then the cells beside them, then the exact joins.
    for (edge, line) in others() {
        let beside = targets[edge.from].outside(back_side(line.direction));
        let node = graph.nodes.get(edge.from);
        let is_round = node.is_some_and(|node| {
            use Shape::{Circle, DoubleCircle, Note, Rounded, Stadium};
            matches!(node.shape, Rounded | Circle | Stadium | Note | DoubleCircle)
        });
        if !line.direction.is_horizontal() {
            grid.set(beside.col - 1, beside.row, TEE_RIGHT);
        } else if !is_round {
            grid.set(beside.col, beside.row - 1, TEE_DOWN);
        }
    }
    for (edge, line) in others() {
        let beside = targets[edge.from].outside(back_side(line.direction));
        let glyph = match (grid.get(beside.col, beside.row), line.direction) {
            (TEE_RIGHT, Direction::Right | Direction::Left) => TEE_UP,
            (ACROSS | UPRIGHT, Direction::Right | Direction::Down) => CORNER_BR,
            (ACROSS | UPRIGHT, Direction::Left) => CORNER_BL,
            (ACROSS | UPRIGHT, Direction::Up) => CORNER_TR,
            _ => continue,
        };
        grid.set(beside.col, beside.row, glyph);
    }
    for (_, line) in back().filter(|(_, line)| is_exact(line)) {
        let from = line.way.from;
        let sideways = line.loops_from_side || !line.direction.is_horizontal();
        join_exactly(grid, from, sideways, dirs_through(paths, from));
    }
}

/// Joins the first cell of a path to the border left of it (`sideways`) or above it.
fn join_exactly(grid: &mut Grid, from: Cell, sideways: bool, through: u8) {
    let (col, row, plain, junction, border) = if sideways {
        (
            from.col.saturating_sub(1),
            from.row,
            UPRIGHT,
            TEE_RIGHT,
            LEFT,
        )
    } else {
        (from.col, from.row.saturating_sub(1), ACROSS, TEE_DOWN, UP)
    };
    if grid.get(col, row) == plain {
        grid.set(col, row, junction);
    }
    let mut dirs = through | border;
    if dirs == UP | DOWN | RIGHT {
        dirs = UP | LEFT | RIGHT;
    }
    grid.replace_dirs(from.col, from.row, dirs);
}

/// An edge label that needs a place.
struct LabelSpot<'a> {
    path: &'a [Cell],
    width: usize,
    height: usize,
    line: &'a Line,
}

impl LabelSpot<'_> {
    /// Finds a free place for the label near its edge and records it in `placed`.
    fn place(
        &self,
        grid: &Grid,
        boxes: &[Rect],
        bounds: &[Bounds],
        earlier: &[Cell],
        placed: &mut Vec<Rect>,
    ) -> Option<Cell> {
        if self.width == 0 {
            return None;
        }
        let candidates = if self.line.direction.is_horizontal() {
            self.cells_across(bounds)
        } else {
            self.cells_upright()
        };
        let free = candidates.into_iter();
        let free = free.filter(|c| !self.meets_label(*c, placed) && !self.meets_border(*c, bounds));
        let free: Vec<Cell> = free.collect();
        // First a place that touches nothing, then one that only avoids labels and borders.
        let touches = |c: &&Cell| {
            let end = c.col + self.width;
            let meets_box = boxes.iter().any(|b| {
                (b.row..b.row + b.height).contains(&c.row) && end > b.col && b.col + b.width > c.col
            });
            let meets_corner = c.col > 0 && is_corner(grid.get(c.col - 1, c.row))
                || is_corner(grid.get(end, c.row));
            let covers_line = || {
                let mut cells = earlier.iter();
                cells.any(|p| p.row == c.row && (c.col..end).contains(&p.col))
            };
            let reaches_border = || {
                let mut bounds = bounds.iter();
                bounds.any(|b| {
                    c.row > b.row && c.row < b.row + b.height - 1 && end == b.col + b.width - 1
                })
            };
            let next_rows = || {
                (1..self.height).any(|i| {
                    let row = c.row + i;
                    self.meets_border(Cell { col: c.col, row }, bounds)
                })
            };
            meets_box || meets_corner || covers_line() || reaches_border() || next_rows()
        };
        let cell = *free.iter().find(|c| !touches(c)).or(free.first())?;
        placed.push(Rect {
            col: cell.col,
            row: cell.row,
            width: self.width,
            height: self.height,
        });
        Some(cell)
    }

    fn meets_label(&self, c: Cell, placed: &[Rect]) -> bool {
        placed.iter().any(|p| {
            (p.row..p.row + p.height).contains(&c.row)
                && c.col + self.width + 1 > p.col
                && p.col + p.width > c.col.saturating_sub(1)
        })
    }

    /// Whether the label covers a cell of a subgraph border.
    fn meets_border(&self, c: Cell, bounds: &[Bounds]) -> bool {
        bounds.iter().any(|b| {
            let (right, bottom) = (b.col + b.width - 1, b.row + b.height - 1);
            let cols = c.col..c.col + self.width;
            if c.row == b.row || c.row == bottom {
                cols.end > b.col && right >= c.col
            } else {
                (b.row..bottom).contains(&c.row) && (cols.contains(&b.col) || cols.contains(&right))
            }
        })
    }

    fn cells_upright(&self) -> Vec<Cell> {
        let mut out = Vec::new();
        let Some(run) = stretches(self.path, true).into_iter().next() else {
            return out;
        };
        let (col, row) = (run.line, run.middle());
        if self.line.fans_out && !self.line.way.back {
            // The last turn of the path.
            let mut pairs = self.path.windows(2).rev();
            if let Some(pair) = pairs.find(|pair| pair[0].row == pair[1].row) {
                // On the side the branch comes from the label would cover its neighbor.
                let col = if pair[1].col < pair[0].col {
                    col.saturating_sub(self.width + 1)
                } else {
                    col + 1
                };
                out.extend(cells_around(col, row, &[0, -1, 1, -2, 2]));
            }
        }
        for col in [col + 1, col.saturating_sub(1), col + 2] {
            out.extend(cells_around(col, row, &[0, -1, 1, -2, 2, -3, 3, -4]));
        }
        out
    }

    fn cells_across(&self, bounds: &[Bounds]) -> Vec<Cell> {
        let mut out = Vec::new();
        let runs = stretches(self.path, false);
        let upright = stretches(self.path, true).into_iter().next();
        let last = runs.first().copied();
        // The first of the longest runs.
        let mut longest = runs.into_iter().rev().max_by_key(Stretch::len);
        if let (Some(best), Some(end)) = (longest, last)
            && self.line.way.back
            && best.line < end.line
        {
            longest = last;
        }
        let tall = upright.filter(|run| run.count >= 4);
        if tall.is_some() && longest.is_some_and(|best| best.len() < self.width) {
            longest = last.filter(|end| longest != Some(*end));
        }
        if let (Some(tall), Some(_)) = (tall, longest.filter(|best| best.len() >= self.width))
            && self.width >= 8
            && self.line.fans_out
            && !self.line.way.back
        {
            let left = tall.line.saturating_sub(self.width + 1);
            for by in [0, -1, 1, -2, 2] {
                out.extend(cells_around(left, tall.middle(), &[by]));
                out.extend(cells_around(tall.line + 1, tall.middle(), &[by]));
            }
        }
        match (longest, last) {
            (Some(best), Some(end)) => {
                let except = Some(end.line).filter(|&line| line != best.line);
                self.add_beside(bounds, best, except, &mut out);
                if end != best {
                    self.add_beside(bounds, end, None, &mut out);
                }
            }
            _ => self.add_at_tip(upright, &mut out),
        }
        out
    }

    /// Places above and below a horizontal run; those inside a subgraph come first.
    fn add_beside(
        &self,
        bounds: &[Bounds],
        run: Stretch,
        except: Option<usize>,
        out: &mut Vec<Cell>,
    ) {
        let middle = run.middle();
        let third = run.len() / 3;
        let cols = if !self.line.way.back {
            [middle, run.low + third, run.low + 2 * third]
        } else if self.line.direction == Direction::Right {
            let right = run.high.saturating_sub(self.width / 2);
            [right, run.low + 2 * third, middle]
        } else {
            [run.low + self.width / 2, run.low + third, middle]
        };
        let rows = [-1, 1, -2, 2, -3, 3, -4, 4];
        let cells = cols.map(|col| cells_around(col, run.line, &rows).collect::<Vec<_>>());
        let is_inside = |cell: &Cell| {
            let mut bounds = bounds.iter();
            bounds.any(|b| cell.row > b.row && cell.row < b.row + b.height - 1)
        };
        let cells = cells.into_iter().flatten();
        let cells = cells.filter(|cell| Some(cell.row) != except);
        let (inside, outside): (Vec<_>, Vec<_>) = cells.partition(is_inside);
        out.extend(inside);
        out.extend(outside);
    }

    /// Places for the label of an edge without a useful horizontal run.
    fn add_at_tip(&self, upright: Option<Stretch>, out: &mut Vec<Cell>) {
        let tip = self.path[self.path.len() - 1];
        let level = self.path.iter().rev().take_while(|c| c.row == tip.row);
        let level: Vec<&Cell> = level.collect();
        let (col, row) = upright.map_or((tip.col, tip.row), |run| (run.line, run.middle()));
        let rows = match level[..] {
            [] | [_] => [2, 1, 3, 0],
            [.., first] => {
                let rows = [0, -1, 1, -2];
                let col = first.col.min(tip.col).saturating_sub(self.width);
                out.extend(cells_around(col, tip.row, &rows));
                rows
            }
        };
        for col in [col + 1, col.saturating_sub(self.width + 1)] {
            out.extend(cells_around(col, row, &rows));
        }
    }
}

/// Cells of a column some rows away from `row`, but not above the first row.
fn cells_around(col: usize, row: usize, away: &[isize]) -> impl Iterator<Item = Cell> {
    away.iter().map(move |&by| Cell {
        col,
        row: row.saturating_add_signed(by),
    })
}

/// Whether a label beside this glyph would touch a corner, a junction, an arrow head or a styled
/// line.
fn is_corner(glyph: char) -> bool {
    "┘└┐┌┤├┬┴┼╯╰╮╭▴▾▸◂━┃┄┆╍╏".contains(glyph)
}

/// A run of cells in one row or column. `line` is that row or column.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stretch {
    line: usize,
    low: usize,
    high: usize,
    /// Cells of the path.
    count: usize,
}

impl Stretch {
    fn len(&self) -> usize {
        self.high - self.low
    }

    fn middle(&self) -> usize {
        (self.low + self.high) / 2
    }
}

/// The runs of two or more cells in one row (or column), from the end of the path to its start. The
/// last cell of the path does not count.
fn stretches(path: &[Cell], upright: bool) -> Vec<Stretch> {
    let parts = |c: &Cell| {
        if upright {
            (c.col, c.row)
        } else {
            (c.row, c.col)
        }
    };
    let mut out = Vec::new();
    let Some((_, cells)) = path.split_last() else {
        return out;
    };
    for run in cells.chunk_by(|a, b| parts(a).0 == parts(b).0) {
        if let [first, .., last] = run {
            let ((line, a), (_, b)) = (parts(first), parts(last));
            out.push(Stretch {
                line,
                low: a.min(b),
                high: a.max(b),
                count: run.len(),
            });
        }
    }
    out.reverse();
    out
}

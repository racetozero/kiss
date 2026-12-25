//! Flowcharts and state diagrams: the graph that both parse to, and its drawing.
//!
//! [`layers`] puts the nodes into levels, [`place`] turns the levels into cells, [`route`] finds
//! the ways of the edges on the [`grid`], and [`draw`] draws everything.

mod draw;
pub mod grid;
mod layers;
pub mod parse;
pub mod place;
mod route;
pub mod state;

use crate::text::{char_width, shown_width, visible_width, widest_line, width};
use crate::{Error, Result, checked_drawing, finished};
pub use layers::doubled_median;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Right,
    Down,
    Left,
    Up,
}

impl Direction {
    pub fn parse(text: &str) -> Option<Direction> {
        match text.to_ascii_uppercase().as_str() {
            "LR" => Some(Direction::Right),
            "TD" | "TB" => Some(Direction::Down),
            "RL" => Some(Direction::Left),
            "BT" => Some(Direction::Up),
            _ => None,
        }
    }

    pub fn is_horizontal(self) -> bool {
        matches!(self, Direction::Right | Direction::Left)
    }

    fn opposite(self) -> Direction {
        match self {
            Direction::Right => Direction::Left,
            Direction::Left => Direction::Right,
            Direction::Down => Direction::Up,
            Direction::Up => Direction::Down,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Rectangle,
    Rounded,
    Diamond,
    Circle,
    Stadium,
    Subroutine,
    Cylinder,
    Hexagon,
    Asymmetric,
    Parallelogram,
    Trapezoid,
    ParallelogramBackslash,
    TrapezoidInverted,
    DoubleCircle,
    BarAcross,
    BarUpright,
    Note,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Stroke {
    Solid,
    Dotted,
    Thick,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tip {
    Arrow,
    Plain,
    Circle,
    Cross,
}

#[derive(Clone)]
pub struct Node {
    pub id: String,
    pub label: String,
    pub shape: Shape,
    /// The address that a `click` statement gives.
    pub url: Option<String>,
    /// The labels of later nodes with the same id, which are drawn over this one.
    pub relabeled: Vec<String>,
}

impl Node {
    pub fn new(id: String, label: String, shape: Shape) -> Node {
        Node {
            id,
            label,
            shape,
            url: None,
            relabeled: Vec::new(),
        }
    }
}

/// An end is a node, or a subgraph: its number plus the number of nodes.
#[derive(Clone)]
pub struct Edge {
    pub from: usize,
    pub to: usize,
    pub label: Option<String>,
    pub stroke: Stroke,
    pub start: Tip,
    pub end: Tip,
}

#[derive(Clone)]
pub struct Subgraph {
    pub id: String,
    pub label: String,
    pub direction: Option<Direction>,
    pub nodes: Vec<usize>,
    pub children: Vec<usize>,
}

impl Subgraph {
    pub fn new(id: String, label: String) -> Subgraph {
        Subgraph {
            id,
            label,
            direction: None,
            nodes: Vec::new(),
            children: Vec::new(),
        }
    }
}

#[derive(Clone)]
pub struct Graph {
    pub direction: Direction,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    /// Each name once.
    pub subgraphs: Vec<Subgraph>,
    /// The subgraph of every `subgraph` statement, so with repeats.
    pub mentions: Vec<usize>,
    /// Edges with an end that does not exist, which is `None`.
    pub loose: Vec<(Option<usize>, Option<usize>)>,
}

/// A cell of the drawing.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Cell {
    pub col: usize,
    pub row: usize,
}

/// The size of a node.
#[derive(Clone, Copy, Default)]
struct Geom {
    width: usize,
    height: usize,
    /// The first row of the label, counted from the top border.
    text_row: usize,
}

fn label_height(label: &str) -> usize {
    label.lines().count().max(1)
}

impl Geom {
    fn of(label: &str, shape: Shape) -> Geom {
        let inner = widest_line(label) + 4;
        let lines = label_height(label);
        let (width, height, text_row) = match shape {
            Shape::Rectangle | Shape::Rounded | Shape::Diamond | Shape::Note => {
                (inner, 2 + lines, 1)
            }
            Shape::Cylinder => (inner, 3 + lines, 2),
            Shape::DoubleCircle => (inner + 4, 4 + lines, 2),
            Shape::BarAcross => (5, 3, 0),
            Shape::BarUpright => (3, 5, 0),
            _ => (inner + 2, 2 + lines, 1),
        };
        Geom {
            width,
            height,
            text_row,
        }
    }
}

/// How deep subgraphs may nest, and how often they may be visited from the outside in. A text can
/// name one subgraph again inside itself or many times inside others.
const MAX_DEPTH: usize = 100;
const MAX_VISITS: usize = 6000;

impl Graph {
    pub fn new(direction: Direction) -> Graph {
        Graph {
            direction,
            nodes: Vec::new(),
            edges: Vec::new(),
            subgraphs: Vec::new(),
            mentions: Vec::new(),
            loose: Vec::new(),
        }
    }

    /// Adds the links to their nodes and refuses subgraphs that contain themselves.
    fn finish(mut self, links: &HashMap<String, String>) -> Result<Graph> {
        for node in &mut self.nodes {
            node.url = links.get(&node.id).cloned();
        }
        let mut visits = vec![0; self.subgraphs.len()];
        let total = (0..self.subgraphs.len()).try_fold(0, |total, subgraph| {
            Some(total + self.count_visits(subgraph, 0, &mut visits)?).filter(|&n| n <= MAX_VISITS)
        });
        if total.is_none() {
            let why = "subgraphs are nested too deeply or contain themselves; give each subgraph its own name";
            return Err(Error::Parse(why.into()));
        }

        Ok(self)
    }

    /// The number of steps to walk a subgraph and all it contains, or `None` if that is too many.
    /// `visits` holds the results so far, and 0 for the others.
    fn count_visits(&self, at: usize, depth: usize, visits: &mut [usize]) -> Option<usize> {
        if visits[at] > 0 {
            return Some(visits[at]);
        }
        if depth > MAX_DEPTH {
            return None;
        }
        visits[at] = self.subgraphs[at]
            .children
            .iter()
            .try_fold(1, |sum, &child| {
                Some(sum + self.count_visits(child, depth + 1, visits)?)
                    .filter(|&n| n <= MAX_VISITS)
            })?;
        Some(visits[at])
    }

    /// Groups of two or more edges between the same two nodes, in either direction, by first edge.
    fn parallel_groups(&self) -> Vec<Vec<usize>> {
        let ends = self
            .edges
            .iter()
            .map(|e| (e.from.min(e.to), e.from.max(e.to)));
        let mut groups = group_by_key(ends);
        groups.retain(|group| group.len() >= 2);
        groups
    }

    /// The extra columns or rows that a subgraph needs beside its nodes for the labels of parallel
    /// edges, when it runs across the direction of the whole graph.
    fn parallel_label_extra(&self, groups: &[Vec<usize>], subgraph: &Subgraph) -> (usize, usize) {
        let Some(direction) = subgraph.direction else {
            return (0, 0);
        };
        if direction.is_horizontal() == self.direction.is_horizontal() {
            return (0, 0);
        }
        let inside = groups.iter().filter(|group| {
            let first = &self.edges[group[0]];
            subgraph.nodes.contains(&first.from) && subgraph.nodes.contains(&first.to)
        });
        let labels = inside
            .flatten()
            .filter_map(|&e| self.edges[e].label.as_deref());
        match labels.map(width).max().unwrap_or(0) {
            0 => (0, 0),
            widest if direction.is_horizontal() => (0, widest + 2),
            widest => (widest + 2, 0),
        }
    }

    fn has_shape(&self, end: usize, shape: Shape) -> bool {
        self.nodes.get(end).is_some_and(|node| node.shape == shape)
    }
}

/// The places of the items with equal keys, the groups in the order of their first item.
pub fn group_by_key<K: std::hash::Hash + Eq>(keys: impl Iterator<Item = K>) -> Vec<Vec<usize>> {
    let mut places = HashMap::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (i, key) in keys.enumerate() {
        let place = *places.entry(key).or_insert(groups.len());
        match groups.get_mut(place) {
            Some(group) => group.push(i),
            None => groups.push(vec![i]),
        }
    }
    groups
}

/// Space between levels and between the nodes of a level, widest first.
const GAPS: [(usize, usize); 4] = [(6, 2), (4, 2), (2, 1), (1, 0)];
/// These keep top-down flowcharts short.
const COMPACT_GAPS: (usize, usize) = (2, 2);
/// Below this many columns a width no longer makes labels wrap harder.
const MIN_HINT: usize = 24;

/// Draws a graph in `width` columns: first with compact gaps, then with each of [`GAPS`], then
/// with wrapped labels. If the source is `complete`, it wraps them harder and harder.
pub fn draw(graph: &Graph, width: usize, complete: bool) -> Result<String> {
    let mut drawer = Drawer::new(graph);
    let compact = drawer.draw(COMPACT_GAPS)?;
    if visible_width(&compact) <= width {
        return Ok(finished(&compact));
    }
    let text = drawer.fit(width)?;
    let mut columns = match checked_drawing(&text, width) {
        Err(Error::TooWide { columns }) => columns,
        drawn => return drawn,
    };
    let mut hint = width * 3 / 4;
    while complete && hint >= MIN_HINT {
        let smaller = drawer.fit(hint)?;
        let shown = shown_width(&smaller);
        if shown <= width {
            return Ok(finished(&smaller));
        }
        columns = columns.min(shown);
        hint = hint * 3 / 4;
    }
    Err(Error::TooWide { columns })
}

/// Draws one graph with different gaps.
pub struct Drawer<'a> {
    graph: &'a Graph,
    plan: place::Plan,
    /// The drawings with the first of [`GAPS`], and their widths.
    known: Vec<(String, usize)>,
}

impl<'a> Drawer<'a> {
    pub fn new(graph: &'a Graph) -> Self {
        Drawer {
            graph,
            plan: place::Plan::new(graph),
            known: Vec::new(),
        }
    }

    pub fn draw(&self, (layer_gap, node_gap): (usize, usize)) -> Result<String> {
        let cells = place::place_nodes(self.graph, &self.plan, layer_gap, node_gap);
        let bounds = place::subgraph_bounds(self.graph, &self.plan, &cells);
        draw::draw_graph(self.graph, &self.plan, &cells, &bounds)
    }

    /// Draws with the widest gaps that fit in `budget`. When none do, wraps the labels.
    fn fit(&mut self, budget: usize) -> Result<String> {
        for (i, gaps) in GAPS.into_iter().enumerate() {
            if i == self.known.len() {
                let text = self.draw(gaps)?;
                let width = widest_line(&text);
                self.known.push((text, width));
            }
            let (text, width) = &self.known[i];
            if *width <= budget {
                return Ok(text.clone());
            }
        }
        let (narrowest, narrowest_width) = &self.known[GAPS.len() - 1];
        let labels = self.graph.nodes.iter().map(|node| widest_line(&node.label));
        let longest = labels.max().unwrap_or(0);
        let target = (longest * budget / narrowest_width).max(6);
        if target < longest {
            let mut wrapped = self.graph.clone();
            for node in &mut wrapped.nodes {
                node.label = wrap_label(&node.label, target);
            }
            let text = Drawer::new(&wrapped).draw(GAPS[GAPS.len() - 1])?;
            let width = widest_line(&text);
            if width <= budget || width < *narrowest_width {
                return Ok(text);
            }
        }
        Ok(narrowest.clone())
    }
}

/// Breaks lines of a label between words, and words that are too long anywhere.
fn wrap_label(label: &str, max: usize) -> String {
    let mut out = String::new();
    for (i, line) in label.lines().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        if width(line) <= max {
            out.push_str(line);
            continue;
        }
        let mut used = 0;
        for (i, word) in line.split_whitespace().enumerate() {
            let needed = width(word);
            if i > 0 {
                if used + 1 + needed <= max {
                    out.push(' ');
                    out.push_str(word);
                    used += 1 + needed;
                    continue;
                }
                out.push('\n');
            }
            if needed <= max {
                out.push_str(word);
                used = needed;
                continue;
            }
            used = 0;
            for c in word.chars() {
                let cell = if c.is_control() { 1 } else { char_width(c) };
                if used + cell > max {
                    out.push('\n');
                    used = 0;
                }
                out.push(c);
                used += cell;
            }
        }
    }
    out
}

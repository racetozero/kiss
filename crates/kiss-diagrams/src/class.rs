//! `classDiagram`: boxes with members, in layers.

use crate::canvas::Canvas;
use crate::flow::{Cell, doubled_median, group_by_key};
use crate::glyphs::*;
use crate::text::{after_keyword, rising, split_header, width};
use crate::{Error, Result, TOO_LARGE};
use std::collections::HashMap;

struct Class {
    name: String,
    /// `<<text>>` above the name, or nothing.
    stereotype: String,
    /// The members as they are shown.
    members: Vec<String>,
}

#[derive(Clone, Copy)]
enum RelationKind {
    Inheritance,
    Composition,
    Aggregation,
    Directed,
    Plain,
    Realization,
    Dependency,
}

struct Relation<'a> {
    from: usize,
    to: usize,
    kind: RelationKind,
    label: &'a str,
}

#[derive(Default)]
struct Diagram<'a> {
    classes: Vec<Class>,
    names: HashMap<&'a str, usize>,
    relations: Vec<Relation<'a>>,
}

/// Statements that are not drawn, and how messages call them.
const REFUSED: [(&str, &str); 5] = [
    ("direction", "`direction` directive"),
    ("note", "`note for`"),
    ("link", "`link` directive"),
    ("click", "`click` directive"),
    ("namespace", "`namespace` blocks"),
];

impl<'a> Diagram<'a> {
    fn parse(source: &'a str) -> Result<Diagram<'a>> {
        let (head, lines) = split_header(source, "`classDiagram`")?;
        if !head.eq_ignore_ascii_case("classdiagram") {
            refuse!("expected `classDiagram` header, got {head:?}");
        }
        let mut d = Diagram::default();
        let mut open = None;
        for line in lines {
            if line == "}" {
                if open.take().is_none() {
                    refuse!("stray `}}` outside any class body");
                }
                continue;
            }
            let stereotype = line.strip_prefix("<<").and_then(|l| l.strip_suffix(">>"));
            if let Some(text) = stereotype.map(str::trim).filter(|text| !text.is_empty()) {
                // Outside of a body it belongs to the class before it.
                let class = open.or(d.classes.len().checked_sub(1));
                if let Some(class) = class {
                    d.classes[class].stereotype = format!("<<{text}>>");
                }
                continue;
            }
            if let Some(open) = open {
                d.classes[open].members.push(read_member(line)?);
                continue;
            }
            for (word, name) in REFUSED {
                if after_keyword(line, word).is_some() {
                    refuse!("classDiagram: {name} not yet supported");
                }
            }
            let is_relation = line.contains("--") || line.contains("..");
            let is_class = line.starts_with("class ") || line.starts_with("class\t");
            if line.contains(" : ") && !is_relation && !is_class {
                refuse!("classDiagram: colon-shorthand member form not yet supported");
            }
            if let Some(rest) = after_keyword(line, "class") {
                let name = rest.strip_suffix('{').map_or(rest, str::trim);
                if name.is_empty() {
                    refuse!("class declaration missing name");
                }
                refuse_generic(name, line)?;
                let class = d.class(name);
                open = rest.ends_with('{').then_some(class);
                continue;
            }
            let (arrow, label) = line.rsplit_once(" : ").unwrap_or((line, ""));
            let mut tokens = arrow.split_whitespace();
            let tokens = [tokens.next(), tokens.next(), tokens.next(), tokens.next()];
            let is_relation = arrow.contains("--") || arrow.contains("..");
            let ([Some(from), Some(kind), Some(to), None], true) = (tokens, is_relation) else {
                refuse!("classDiagram: unrecognised line: {line:?}");
            };
            let kind = relation_kind(kind, line)?;
            refuse_generic(from, line)?;
            refuse_generic(to, line)?;
            let (from, to) = (d.class(from), d.class(to));
            d.relations.push(Relation {
                from,
                to,
                kind,
                label: label.trim().trim_matches('"'),
            });
        }
        if let Some(open) = open {
            let name = &d.classes[open].name;
            refuse!("unclosed class body for `{name}` (missing `}}`)");
        }
        Ok(d)
    }

    fn class(&mut self, name: &'a str) -> usize {
        *self.names.entry(name).or_insert_with(|| {
            self.classes.push(Class {
                name: name.to_owned(),
                stereotype: String::new(),
                members: Vec::new(),
            });
            self.classes.len() - 1
        })
    }
}

fn refuse_generic(name: &str, line: &str) -> Result<()> {
    if name.contains('~') {
        refuse!("classDiagram: generics not yet supported (got {name:?} in {line:?})");
    }
    Ok(())
}

fn relation_kind(token: &str, line: &str) -> Result<RelationKind> {
    // Multiplicities like `"1"--"*"` are read but not drawn.
    let first = token.strip_prefix('"').and_then(|t| t.split_once('"'));
    let core = first.map_or(token, |(_, core)| core);
    let last = core.strip_suffix('"').and_then(|t| t.rsplit_once('"'));
    let core = last.map_or(core, |(core, _)| core);
    Ok(match core {
        "<|--" | "--|>" => RelationKind::Inheritance,
        "-->" | "<--" => RelationKind::Directed,
        "*--" | "--*" => RelationKind::Composition,
        "o--" | "--o" => RelationKind::Aggregation,
        "--" => RelationKind::Plain,
        "<|.." | "..|>" => RelationKind::Realization,
        "..>" | "<.." => RelationKind::Dependency,
        _ => refuse!("classDiagram: unrecognised relationship marker {core:?} in {line:?}"),
    })
}

/// Reads a member and returns it as its box shows it.
fn read_member(line: &str) -> Result<String> {
    let rest = line.strip_prefix(['+', '-', '#', '~']);
    let mut out = if rest.is_some() { &line[..1] } else { " " }.to_owned();
    let rest = rest.map_or(line, str::trim);
    if rest.is_empty() {
        refuse!("member line has only a visibility marker: {line:?}");
    }
    let Some((before, after)) = rest.split_once('(') else {
        let (body, is_static, _) = without_suffixes(rest);
        let mut words = body.split_whitespace();
        match (words.next(), words.next()) {
            (None, _) => refuse!("attribute missing tokens: {line:?}"),
            (Some(name), None) => out.push_str(name),
            // `name Type` or `type name`.
            (Some(a), Some(b)) => {
                let (name, other) = if b.starts_with(char::is_uppercase) {
                    (a, b)
                } else {
                    (b, a)
                };
                out.extend([name, " ", other]);
            }
        }
        if is_static {
            out.push('$');
        }
        return Ok(out);
    };
    let before = before.trim();
    if before.contains(')') {
        refuse!("method closing `)` precedes opening `(`: {rest:?}");
    }
    let Some((arguments, after)) = after.split_once(')') else {
        refuse!("method missing closing `)`: {rest:?}");
    };
    let (after, static_after, abstract_after) = without_suffixes(after.trim());
    let (clean, static_before, abstract_before) = without_suffixes(before);
    // The type can stand before the name or after the parentheses.
    let (kind, name) = match before.rfind(char::is_whitespace) {
        Some(space) => {
            let name = before[space..].trim();
            (before[..space].trim(), without_suffixes(name).0)
        }
        None => ("", clean),
    };
    if name.is_empty() {
        refuse!("method line missing name: {rest:?}");
    }
    let kind = if kind.is_empty() {
        after.trim_start_matches(':').trim()
    } else {
        kind
    };
    out.extend([name, "(", arguments.trim(), ")"]);
    if !kind.is_empty() {
        out.extend([" ", kind]);
    }
    if static_after || static_before {
        out.push('$');
    }
    if abstract_after || abstract_before {
        out.push('*');
    }
    Ok(out)
}

/// `text` without `$` (static) and `*` (abstract) at its end, and whether there was one of each.
fn without_suffixes(text: &str) -> (&str, bool, bool) {
    let mut text = text.trim_end();
    let (mut is_static, mut is_abstract) = (false, false);
    while let Some(rest) = text.strip_suffix(['$', '*']) {
        is_static |= text.ends_with('$');
        is_abstract |= text.ends_with('*');
        text = rest.trim_end();
    }
    (text, is_static, is_abstract)
}

/// The box of a class.
#[derive(Clone, Copy, Default)]
struct Area {
    col: usize,
    row: usize,
    width: usize,
    height: usize,
}

pub fn draw(source: &str) -> Result<String> {
    let d = Diagram::parse(source)?;
    if d.classes.is_empty() {
        return Ok(String::new());
    }
    let size = |class: &Class| {
        let texts = [&class.name, &class.stereotype].into_iter();
        let texts = texts.chain(&class.members).map(|text| width(text));
        let members = class.members.len();
        Area {
            width: texts.max().unwrap_or(0) + 6,
            height: 3
                + usize::from(!class.stereotype.is_empty())
                + if members > 0 { members + 1 } else { 0 },
            ..Area::default()
        }
    };
    let mut areas: Vec<Area> = d.classes.iter().map(size).collect();
    let edges: Vec<(usize, usize)> = d.relations.iter().map(|r| (r.from, r.to)).collect();
    let (mut row, mut right, mut bottom) = (0, 0, 0);
    for layer in order_layers(areas.len(), &edges)? {
        let mut col = 0;
        let mut height = 0;
        for class in layer {
            let area = &mut areas[class];
            (area.col, area.row) = (col, row);
            right = right.max(col + area.width);
            // One more column on each side of the box, and the gap.
            col += area.width + 4;
            height = height.max(area.height);
        }
        if height > 0 {
            bottom = row + height;
            row += height + 4;
        }
    }
    let mut c = Canvas::new(right + 2, bottom + 2)?;
    for (class, area) in d.classes.iter().zip(&areas) {
        draw_class(&mut c, class, area);
    }
    for r in &d.relations {
        draw_relation(&mut c, r, &areas[r.from], &areas[r.to]);
    }
    Ok(c.text())
}

fn draw_class(c: &mut Canvas, class: &Class, area: &Area) {
    let (left, right) = (area.col, area.col + area.width - 1);
    let mut row = area.row;
    c.line(row, left, right, CORNER_TL, CORNER_TR);
    for text in [&class.stereotype, &class.name] {
        if !text.is_empty() {
            row += 1;
            c.title(row, left, right, text);
        }
    }
    if !class.members.is_empty() {
        row += 1;
        c.line(row, left, right, TEE_RIGHT, TEE_LEFT);
    }
    for text in &class.members {
        row += 1;
        c.put(row, left, UPRIGHT);
        c.write(row, left + 3, text);
        c.put(row, right, UPRIGHT);
    }
    c.line(row + 1, left, right, CORNER_BL, CORNER_BR);
}

/// Draws a relation from the border of one box to that of another, over whatever is between.
fn draw_relation(c: &mut Canvas, r: &Relation, a: &Area, b: &Area) {
    let center = |area: &Area| Cell {
        col: area.col + area.width / 2,
        row: area.row + area.height / 2,
    };
    let (mut from, mut to) = (center(a), center(b));
    let middle = Cell {
        col: (from.col + to.col) / 2,
        row: (from.row + to.row) / 2,
    };
    // The place of a border, at the near or the far side of a box.
    let border = |start: usize, size: usize, far: bool| start + if far { size - 1 } else { 0 };
    // The head at the far end points back at the line, as the crate draws it.
    let head = if from.row.abs_diff(to.row) >= from.col.abs_diff(to.col) {
        let down = to.row > from.row;
        from.row = border(a.row, a.height, down);
        to.row = border(b.row, b.height, !down);
        if to.row > from.row {
            HEAD_UP
        } else {
            HEAD_DOWN
        }
    } else {
        let right = to.col > from.col;
        from.col = border(a.col, a.width, right);
        to.col = border(b.col, b.width, !right);
        if to.col > from.col {
            HEAD_LEFT
        } else {
            HEAD_RIGHT
        }
    };
    let (upright, across) = match r.kind {
        RelationKind::Realization | RelationKind::Dependency => ('┆', '┄'),
        _ => (UPRIGHT, ACROSS),
    };
    let is_junction = |glyph| matches!(glyph, CROSS | TEE_RIGHT | TEE_LEFT | TEE_DOWN | TEE_UP);
    if from.row != to.row {
        for row in from.row.min(to.row)..=from.row.max(to.row) {
            let under = c.get(row, from.col);
            let crosses = matches!(under, ACROSS | '┄' | '━') || is_junction(under);
            c.stamp(row, from.col, if crosses { CROSS } else { upright });
        }
    }
    if from.col != to.col {
        for col in from.col.min(to.col)..=from.col.max(to.col) {
            let under = c.get(to.row, col);
            let crosses = matches!(under, UPRIGHT | '┆' | '┃') || is_junction(under);
            c.stamp(to.row, col, if crosses { CROSS } else { across });
        }
    }
    match r.kind {
        RelationKind::Inheritance | RelationKind::Realization => c.stamp(from.row, from.col, '△'),
        RelationKind::Composition => c.stamp(from.row, from.col, '◆'),
        RelationKind::Aggregation => c.stamp(from.row, from.col, '◇'),
        RelationKind::Directed | RelationKind::Dependency => c.stamp(to.row, to.col, head),
        RelationKind::Plain => {}
    }
    c.write(middle.row.saturating_sub(1), middle.col, r.label);
}

/// More places for edges that skip layers than any real diagram needs.
const MAX_SKIPS: usize = 200_000;

/// Nodes in layers, with a place for each edge in every layer that it passes. Those have numbers
/// from the count of the nodes on.
struct Layers {
    layers: Vec<Vec<usize>>,
    layer_of: Vec<usize>,
    /// The parts of the edges, from one layer to the next.
    steps: Vec<(usize, usize)>,
    /// Steps between the same two layers; only those can cross.
    groups: Vec<Vec<usize>>,
    /// The place of each node in its layer.
    rank: Vec<usize>,
}

/// Puts nodes into layers and orders each layer so that few edges cross. This is an older layout of
/// the crate than the one for flowcharts. Layers can be empty.
fn order_layers(count: usize, edges: &[(usize, usize)]) -> Result<Vec<Vec<usize>>> {
    let mut l = Layers::new(count, edges)?;
    let mut next = vec![Vec::new(); l.layer_of.len()];
    let mut before = vec![Vec::new(); l.layer_of.len()];
    let mut touching = vec![Vec::new(); l.layer_of.len()];
    for (step, &(from, to)) in l.steps.iter().enumerate() {
        next[from].push(to);
        before[to].push(from);
        touching[from].push(step);
        if from != to {
            touching[to].push(step);
        }
    }
    let mut best = l.layers.clone();
    let mut fewest = l.crossings();
    let mut stale = 0;
    for pass in 0..8 {
        let median = pass % 2 == 1;
        for at in 1..l.layers.len() {
            l.order_by_neighbors(at, at - 1, &before, median);
        }
        for at in (1..l.layers.len()).rev() {
            l.order_by_neighbors(at - 1, at, &next, median);
        }
        l.swap_neighbors(&touching);
        let crossings = l.crossings();
        if crossings < fewest {
            best.clone_from(&l.layers);
            fewest = crossings;
            stale = 0;
        } else {
            stale += 1;
        }
        if fewest == 0 || stale == 4 {
            break;
        }
    }
    for layer in &mut best {
        layer.retain(|&node| node < count);
    }
    Ok(best)
}

impl Layers {
    fn new(count: usize, edges: &[(usize, usize)]) -> Result<Layers> {
        let mut layer_of = vec![0; count];
        // With a cycle this never settles, so the number of rounds is limited.
        for _ in 0..=count {
            let mut changed = false;
            for &(from, to) in edges {
                if layer_of[from] + 1 > layer_of[to] {
                    layer_of[to] = layer_of[from] + 1;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let mut steps = Vec::new();
        for &(from, to) in edges {
            let mut last = from;
            for layer in layer_of[from] + 1..layer_of[to] {
                steps.push((last, layer_of.len()));
                last = layer_of.len();
                layer_of.push(layer);
                if layer_of.len() > count + MAX_SKIPS {
                    return Err(Error::Parse(TOO_LARGE.into()));
                }
            }
            steps.push((last, to));
        }
        let depth = layer_of.iter().max().map_or(1, |layer| layer + 1);
        let mut layers = vec![Vec::new(); depth];
        for (node, &layer) in layer_of.iter().enumerate() {
            layers[layer].push(node);
        }
        let between = steps.iter().map(|&(a, b)| (layer_of[a], layer_of[b]));
        let mut l = Layers {
            groups: group_by_key(between),
            layers,
            rank: vec![0; layer_of.len()],
            layer_of,
            steps,
        };
        l.rank_all();
        Ok(l)
    }

    fn rank_layer(&mut self, layer: usize) {
        for (i, &node) in self.layers[layer].iter().enumerate() {
            self.rank[node] = i;
        }
    }

    fn rank_all(&mut self) {
        (0..self.layers.len()).for_each(|layer| self.rank_layer(layer));
    }

    /// Orders a layer by the mean or median place of what each node connects to in the layer
    /// `beside`.
    fn order_by_neighbors(&mut self, at: usize, beside: usize, near: &[Vec<usize>], median: bool) {
        let layer = &self.layers[at];
        let keys = layer.iter().enumerate().map(|(i, &node)| {
            let near = near[node].iter();
            let places = near.map(|&n| {
                if self.layer_of[n] == beside {
                    self.rank[n]
                } else {
                    i
                }
            });
            let mut places: Vec<usize> = places.collect();
            // Fractions as numbers that sort alike.
            match places.len() {
                0 => i << 32,
                _ if median => (doubled_median(&mut places) << 32) / 2,
                count => (places.iter().sum::<usize>() << 32) / count,
            }
        });
        let order: Vec<usize> = rising(keys).map(|i| layer[i]).collect();
        self.layers[at] = order;
        self.rank_layer(at);
    }

    fn crosses(&self, a: usize, b: usize) -> bool {
        let rank = |(from, to): (usize, usize)| (self.rank[from], self.rank[to]);
        let ((from_a, to_a), (from_b, to_b)) = (rank(self.steps[a]), rank(self.steps[b]));
        from_a < from_b && to_a > to_b || from_a > from_b && to_a < to_b
    }

    fn crossings(&self) -> usize {
        let crossings = |group: &Vec<usize>| {
            let pairs = |i: usize| group[i + 1..].iter().map(move |&b| (group[i], b));
            let pairs = (0..group.len()).flat_map(pairs);
            pairs.filter(|&(a, b)| self.crosses(a, b)).count()
        };
        self.groups.iter().map(crossings).sum()
    }

    /// Exchanges neighbors of a layer where that removes crossings, up to four times over.
    fn swap_neighbors(&mut self, touching: &[Vec<usize>]) {
        for _ in 0..4 {
            let mut improved = false;
            for layer in 0..self.layers.len() {
                for i in 1..self.layers[layer].len() {
                    let (a, b) = (self.layers[layer][i - 1], self.layers[layer][i]);
                    let old = self.local_crossings(&touching[a], &touching[b]);
                    self.rank.swap(a, b);
                    if self.local_crossings(&touching[a], &touching[b]) < old {
                        self.layers[layer].swap(i - 1, i);
                        improved = true;
                    } else {
                        self.rank.swap(a, b);
                    }
                }
            }
            if !improved {
                return;
            }
        }
    }

    /// The crossings between the steps of two nodes of one layer. No others change when these swap.
    fn local_crossings(&self, of_a: &[usize], of_b: &[usize]) -> usize {
        let layers = |step: usize| {
            let (from, to) = self.steps[step];
            (self.layer_of[from], self.layer_of[to])
        };
        let crosses = |e: usize, f: usize| {
            // A pair of steps that both touch both nodes comes up twice.
            let is_repeat = e > f && of_a.contains(&f) && of_b.contains(&e);
            e != f && !is_repeat && layers(e) == layers(f) && self.crosses(e, f)
        };
        let count = |&e: &usize| of_b.iter().filter(|&&f| crosses(e, f)).count();
        of_a.iter().map(count).sum()
    }
}

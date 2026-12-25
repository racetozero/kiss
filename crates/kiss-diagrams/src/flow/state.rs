//! Reads `stateDiagram` and `stateDiagram-v2` to the same graph as a flowchart: composite states
//! become subgraphs, and start and end markers, choices, forks and notes become nodes with their
//! own shapes.

use super::parse::{Links, add_link, strip_classes};
use super::{Direction, Edge, Graph, MAX_DEPTH, Node, Shape, Stroke, Subgraph, Tip};
use crate::text::{split_word, without_comment};
use crate::{Error, Result};
use std::collections::HashMap;

/// Everything known about one state name.
#[derive(Default)]
struct State {
    id: String,
    /// Something mentions it as a state.
    seen: bool,
    shape: Option<Shape>,
    label: Option<String>,
    descriptions: Vec<String>,
    /// The number of the composite state with this name.
    composite: Option<usize>,
    /// For a fork or join: the composites around it, whose direction decides how the bar lies.
    bar: Option<Vec<usize>>,
}

struct Parser {
    all: Vec<State>,
    names: HashMap<String, usize>,
    /// The seen states in order.
    order: Vec<usize>,
    /// Ends are places in `all`.
    edges: Vec<Edge>,
    direction: Direction,
    /// The composite states; `nodes` are places in `all`.
    composites: Vec<Subgraph>,
    /// The composites around each composite, with itself.
    paths: Vec<Vec<usize>>,
    open: Vec<usize>,
    /// The nameless choice of each scope.
    choices: HashMap<String, usize>,
    notes: usize,
    links: Links,
}

pub fn parse(source: &str) -> Result<Graph> {
    let statements = split_statements(source);
    let Some(((_, head), statements)) = statements.split_first() else {
        return Err(Error::Parse("no 'stateDiagram' header found".into()));
    };
    let (word, _) = split_word(head);
    if !matches!(&*word.to_lowercase(), "statediagram" | "statediagram-v2") {
        let why = format!("expected 'stateDiagram' or 'stateDiagram-v2' header, got '{word}'");
        return Err(Error::Parse(why));
    }
    let mut parser = Parser {
        all: Vec::new(),
        names: HashMap::new(),
        order: Vec::new(),
        edges: Vec::new(),
        direction: Direction::Right,
        composites: Vec::new(),
        paths: Vec::new(),
        open: Vec::new(),
        choices: HashMap::new(),
        notes: 0,
        links: Links::new(),
    };
    for (line, statement) in statements {
        parser
            .read(statement)
            .map_err(|why| Error::Parse(format!("line {line}: {why}")))?;
    }
    if let Some(&open) = parser.open.last() {
        let id = &parser.composites[open].id;
        let why = format!("composite state '{id}' is missing its closing `}}`");
        return Err(Error::Parse(why));
    }
    let links = std::mem::take(&mut parser.links);
    parser.graph().finish(&links)
}

/// Trimmed lines without comments, each with its number; a note over several lines becomes one
/// statement.
fn split_statements(source: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut lines = (1..).zip(source.lines());
    while let Some((number, line)) = lines.next() {
        let text = without_comment(line).trim();
        if text.is_empty() {
            continue;
        }
        if !text.starts_with("note ") || text.contains(':') {
            out.push((number, text.to_owned()));
            continue;
        }
        let body = lines
            .by_ref()
            .map(|(_, line)| line.trim())
            .take_while(|line| *line != "end note");
        let body: Vec<&str> = body.filter(|line| !line.is_empty()).collect();
        out.push((number, format!("{text} : {}", body.join("\n"))));
    }
    out
}

/// Whether `statement` is `keyword` alone or with white space or `:` after it.
fn is_keyword(statement: &str, keyword: &str) -> bool {
    let rest = statement.strip_prefix(keyword);
    rest.is_some_and(|rest| {
        rest.is_empty() || rest.starts_with(|c: char| c == ':' || c.is_whitespace())
    })
}

impl Parser {
    /// Reads one statement. The error comes after the number of the line.
    fn read(&mut self, statement: &str) -> std::result::Result<(), String> {
        if statement == "}" {
            let open = self.open.pop();
            return open.map(drop).ok_or("unexpected '}' at top level".into());
        }
        if let Some(word) = statement.strip_prefix("direction ") {
            if let Some(direction) = Direction::parse(word.trim()) {
                match self.open.last() {
                    Some(&open) => self.composites[open].direction = Some(direction),
                    None => self.direction = direction,
                }
            }
            return Ok(());
        }
        if let Some(note) = statement.strip_prefix("note ") {
            self.read_note(note);
            return Ok(());
        }
        if is_keyword(statement, "click") {
            add_link(&mut self.links, statement);
            return Ok(());
        }
        // Colors, which KISS does not show, and texts without a place in the drawing.
        let ignored = [
            "classDef",
            "class",
            "style",
            "linkStyle",
            "accTitle",
            "accDescr",
            "scale",
        ];
        if ignored.iter().any(|word| is_keyword(statement, word))
            || statement == "hide empty description"
        {
            return Ok(());
        }
        if let Some(body) = statement.strip_prefix("state ") {
            let body = body.trim();
            match body.strip_suffix('{') {
                Some(head) => self.open_composite(head.trim())?,
                None => self.declare(body),
            }
            return Ok(());
        }
        if let Some((from, after)) = statement.split_once("-->") {
            let colon = label_colon(after);
            let (from, to) = (from.trim(), after[..colon].trim());
            if !from.is_empty() && !to.is_empty() {
                let label = after.get(colon + 1..).unwrap_or_default().trim();
                let from = self.resolve(strip_classes(from), true);
                let to = self.resolve(strip_classes(to), false);
                self.edges.push(Edge {
                    from,
                    to,
                    label: (!label.is_empty()).then(|| label.to_owned()),
                    stroke: Stroke::Solid,
                    start: Tip::Plain,
                    end: Tip::Arrow,
                });
                return Ok(());
            }
        }
        if let Some((id, description)) = statement.split_once(':') {
            let (id, description) = (id.trim(), description.trim());
            if !id.is_empty() && !description.is_empty() && !id.contains(char::is_whitespace) {
                let state = self.see(id);
                self.all[state].descriptions.push(description.to_owned());
                return Ok(());
            }
        }
        Err(format!("unrecognised statement: '{statement}'"))
    }

    fn intern(&mut self, id: &str) -> usize {
        if let Some(&at) = self.names.get(id) {
            return at;
        }
        let at = self.all.len();
        self.names.insert(id.to_owned(), at);
        self.all.push(State {
            id: id.to_owned(),
            ..State::default()
        });
        at
    }

    /// Notes a mention of a state. The first one puts it into the innermost open composite.
    fn see(&mut self, id: &str) -> usize {
        self.see_in(id, self.open.last().copied())
    }

    fn see_in(&mut self, id: &str, composite: Option<usize>) -> usize {
        let at = self.intern(id);
        if !std::mem::replace(&mut self.all[at].seen, true) {
            self.order.push(at);
            if let Some(composite) = composite {
                self.composites[composite].nodes.push(at);
            }
        }
        at
    }

    /// The names of the composites of a path.
    fn scope_name(&self, path: &[usize]) -> String {
        let ids = path.iter().map(|&at| self.composites[at].id.as_str());
        ids.collect::<Vec<_>>().join("__")
    }

    /// The start or end marker of a scope.
    fn see_marker(&mut self, path: &[usize], is_start: bool) -> usize {
        let scope = self.scope_name(path);
        let (id, shape) = if is_start {
            (format!("__start__{scope}"), Shape::Circle)
        } else {
            (format!("__end__{scope}"), Shape::DoubleCircle)
        };
        let at = self.see_in(&id, path.last().copied());
        self.all[at].shape.get_or_insert(shape);
        at
    }

    /// The state that one end of a transition names.
    fn resolve(&mut self, name: &str, is_source: bool) -> usize {
        match name {
            "[*]" => {
                let path = self.open.clone();
                self.see_marker(&path, is_source)
            }
            "<<choice>>" | "[[choice]]" => {
                let scope = self.scope_name(&self.open);
                let known = self.choices.get(&scope).copied();
                let choice = known.unwrap_or_else(|| {
                    let number = self.choices.len() + 1;
                    let choice = self.intern(&if scope.is_empty() {
                        format!("__choice_{number}__")
                    } else {
                        format!("__choice_{number}_{scope}__")
                    });
                    self.choices.insert(scope, choice);
                    choice
                });
                let id = self.all[choice].id.clone();
                let at = self.see(&id);
                self.all[at].shape = Some(Shape::Diamond);
                at
            }
            _ => self.see(name),
        }
    }

    /// Reads `left of X : text`, `right of X : text` or `over X : text`. Other notes are left out.
    fn read_note(&mut self, body: &str) {
        let Some((anchor, text)) = body.split_once(':') else {
            return;
        };
        let (side, rest) = split_word(anchor.trim());
        let id = match (side, rest.strip_prefix("of ")) {
            ("left" | "right" | "over", Some(id)) => id.trim(),
            ("over", None) => rest,
            _ => return,
        };
        if id.is_empty() || id.contains(',') {
            return;
        }
        self.notes += 1;
        let note = self.see(&format!("__note_{}__", self.notes));
        self.all[note].shape = Some(Shape::Note);
        self.all[note].label = Some(text.trim().to_owned());
        let state = self.see(id);
        let (from, to) = if side == "left" {
            (note, state)
        } else {
            (state, note)
        };
        self.edges.push(Edge {
            from,
            to,
            label: None,
            stroke: Stroke::Dotted,
            start: Tip::Plain,
            end: Tip::Plain,
        });
    }

    /// Reads `X`, `"text" as X` or `X <<fork>>`.
    fn declare(&mut self, body: &str) {
        if let Some((label, id)) = quoted_name(body)
            && !id.is_empty()
        {
            let at = self.see(id);
            self.all[at].label = Some(label);
            return;
        }
        let (id, kind) = split_word(body);
        if id.is_empty() {
            return;
        }
        let at = self.see(strip_classes(id));
        match kind {
            "<<choice>>" | "[[choice]]" => self.all[at].shape = Some(Shape::Diamond),
            "<<fork>>" | "[[fork]]" | "<<join>>" | "[[join]]" => {
                self.all[at].bar = Some(self.open.clone());
            }
            _ => {}
        }
    }

    fn open_composite(&mut self, head: &str) -> std::result::Result<(), String> {
        let (label, id) = match quoted_name(head) {
            Some((_, "")) => {
                return Err(
                    "composite header has a quoted display but no `as <Id>` follows".into(),
                );
            }
            Some(named) => named,
            None if head.is_empty() => return Err("composite header is missing an id".into()),
            None => {
                let (id, _) = split_word(head);
                (id.to_owned(), id)
            }
        };
        if self.open.len() >= MAX_DEPTH {
            return Err(format!(
                "composite states are nested more than {MAX_DEPTH} deep; nest them less"
            ));
        }
        let at = self.intern(id);
        let number = self.all[at].composite.unwrap_or_else(|| {
            let number = self.composites.len();
            self.all[at].composite = Some(number);
            self.all[at].label.get_or_insert(label);
            if let Some(&outer) = self.open.last() {
                self.composites[outer].children.push(number);
            }
            let subgraph = Subgraph::new(id.to_owned(), String::new());
            self.composites.push(subgraph);
            self.paths.push([&self.open[..], &[number]].concat());
            number
        });
        self.open.push(number);
        Ok(())
    }

    fn graph(mut self) -> Graph {
        for state in &mut self.all {
            let Some(path) = &state.bar else {
                continue;
            };
            // The innermost composite with a direction decides.
            let directions = path.iter().rev();
            let direction = directions
                .filter_map(|&at| self.composites[at].direction)
                .next()
                .unwrap_or(self.direction);
            state.shape = Some(if direction.is_horizontal() {
                Shape::BarUpright
            } else {
                Shape::BarAcross
            });
        }
        // A transition from or to a composite uses its end or start marker.
        for e in 0..self.edges.len() {
            if let Some(composite) = self.all[self.edges[e].from].composite {
                let path = self.paths[composite].clone();
                self.edges[e].from = self.see_marker(&path, false);
            }
            if let Some(composite) = self.all[self.edges[e].to].composite {
                let path = self.paths[composite].clone();
                self.edges[e].to = self.see_marker(&path, true);
            }
        }
        let used = self.connected();
        let mut graph = Graph::new(self.direction);
        let mut place = vec![None; self.all.len()];
        for &at in &self.order {
            let state = &self.all[at];
            if state.composite.is_some() || is_marker(&state.id) && !used[at] {
                continue;
            }
            place[at] = Some(graph.nodes.len());
            let label = if is_marker(&state.id) {
                "●".to_owned()
            } else if self.choices.values().any(|&choice| choice == at) {
                String::new()
            } else if let Some(label) = &state.label {
                label.clone()
            } else if !state.descriptions.is_empty() {
                state.descriptions.join("\n")
            } else {
                state.id.clone()
            };
            let shape = state.shape.unwrap_or(Shape::Rounded);
            graph.nodes.push(Node::new(state.id.clone(), label, shape));
        }
        for edge in self.edges {
            if let (Some(from), Some(to)) = (place[edge.from], place[edge.to]) {
                graph.edges.push(Edge { from, to, ..edge });
            }
        }
        graph.mentions = (0..self.composites.len()).collect();
        for mut composite in self.composites {
            let state = &self.all[self.names[&composite.id]];
            composite.label = state.label.clone().unwrap_or_default();
            composite.nodes = composite.nodes.iter().filter_map(|&at| place[at]).collect();
            graph.subgraphs.push(composite);
        }
        graph
    }

    /// Which states some path of transitions connects to a state that is not a marker.
    fn connected(&self) -> Vec<bool> {
        let mut near = vec![Vec::new(); self.all.len()];
        for edge in &self.edges {
            near[edge.from].push(edge.to);
            near[edge.to].push(edge.from);
        }
        let mut used = vec![false; self.all.len()];
        let states = self.order.iter().copied();
        let mut stack: Vec<usize> = states.filter(|&at| !is_marker(&self.all[at].id)).collect();
        for &at in &stack {
            used[at] = true;
        }
        while let Some(at) = stack.pop() {
            for &next in &near[at] {
                if !std::mem::replace(&mut used[next], true) {
                    stack.push(next);
                }
            }
        }
        used
    }
}

fn is_marker(id: &str) -> bool {
    id.starts_with("__start__") || id.starts_with("__end__")
}

/// The place of the `:` before a label, or the end. `:::` starts a class instead.
fn label_colon(text: &str) -> usize {
    let mut at = 0;
    while let Some(colon) = text[at..].find(':') {
        at += colon;
        if !text[at..].starts_with(":::") {
            return at;
        }
        at += 3;
    }
    text.len()
}

/// Reads `"display text" as id`: the text, and the id, which is empty when there is none.
fn quoted_name(text: &str) -> Option<(String, &str)> {
    let (label, after) = text.strip_prefix('"')?.split_once('"')?;
    let after = after.trim_start();
    let id = after.split_at_checked(2).filter(|(word, rest)| {
        word.eq_ignore_ascii_case("as") && rest.starts_with(|c: char| c.is_ascii_whitespace())
    });
    let id = id.map_or("", |(_, rest)| split_word(rest.trim()).0);
    Some((label.replace("\\n", "\n"), id))
}

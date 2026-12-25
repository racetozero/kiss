//! Reads `graph` and `flowchart`. No statement is wrong: what is not an edge, a subgraph or a
//! keyword is a node.

use super::{Direction, Edge, Graph, Node, Shape, Stroke, Subgraph, Tip};
use crate::text::{char_width, first_word, replace_breaks, split_word, unquote, width};
use crate::{Error, Result};
use std::collections::HashMap;

/// Open brackets, and whether the text is inside of quotes. Statement and arrow characters count
/// only outside of both.
#[derive(Clone, Copy, Default)]
struct Nesting {
    square: usize,
    round: usize,
    curly: usize,
    quoted: bool,
    /// The last character that is not white space.
    last: Option<char>,
}

impl Nesting {
    fn in_brackets(&self) -> bool {
        self.square > 0 || self.round > 0 || self.curly > 0
    }

    fn is_top(&self) -> bool {
        !self.in_brackets() && !self.quoted
    }

    /// Takes one character into account. A quote opens only at the top or right after a bracket.
    fn observe(&mut self, c: char) {
        let after_bracket = matches!(self.last, Some('[' | '(' | '{' | '>'));
        if c == '"' && (self.quoted || !self.in_brackets() || after_bracket) {
            self.quoted = !self.quoted;
        }
        if !c.is_whitespace() {
            self.last = Some(c);
        }
        if self.quoted {
            return;
        }
        match c {
            '[' => self.square += 1,
            ']' => self.square = self.square.saturating_sub(1),
            '(' => self.round += 1,
            ')' => self.round = self.round.saturating_sub(1),
            '{' => self.curly += 1,
            '}' => self.curly = self.curly.saturating_sub(1),
            _ => {}
        }
    }
}

struct Parser {
    graph: Graph,
    nodes: HashMap<String, usize>,
    subgraphs: HashMap<String, usize>,
    /// The open subgraphs, innermost last.
    open: Vec<usize>,
}

/// The addresses that `click` statements give to nodes.
pub type Links = HashMap<String, String>;

pub fn parse(source: &str) -> Result<Graph> {
    let statements = split_statements(source);
    let Some((head, statements)) = statements.split_first() else {
        return Err(Error::Parse("no 'graph'/'flowchart' header found".into()));
    };
    // Two spaces before the direction hide it.
    let mut words = head.split(char::is_whitespace);
    let keyword = words.next().unwrap_or_default().to_lowercase();
    if keyword != "graph" && keyword != "flowchart" {
        let why = format!("expected 'graph' or 'flowchart', got '{keyword}'");
        return Err(Error::Parse(why));
    }
    let word = words.next().unwrap_or_default();
    let direction = Direction::parse(if word.is_empty() { "TD" } else { word })
        .ok_or_else(|| Error::Parse(format!("unknown direction '{word}'")))?;
    let mut parser = Parser {
        graph: Graph::new(direction),
        nodes: HashMap::new(),
        subgraphs: HashMap::new(),
        open: Vec::new(),
    };
    let mut links = Links::new();
    for statement in statements {
        match first_word(statement) {
            "subgraph" => parser.open_subgraph(statement),
            "end" => {
                if parser.open.pop().is_none() {
                    break;
                }
            }
            "direction" => {
                let direction = statement.split_whitespace().nth(1).map(Direction::parse);
                if let (Some(&inner), Some(Some(direction))) = (parser.open.last(), direction) {
                    parser.graph.subgraphs[inner].direction = Some(direction);
                }
            }
            "click" => add_link(&mut links, statement),
            // Colors, which KISS does not show, and texts for screen readers.
            "style" | "linkStyle" | "classDef" | "class" | "accTitle" | "accDescr" => {}
            _ => parser.add_statement(statement),
        }
    }
    parser.graph.finish(&links)
}

/// The statements: parts between `;` and line ends that are not in brackets or quotes, trimmed,
/// without comments. If a bracket or quote never closes, the text after it is split at every one.
fn split_statements(source: &str) -> Vec<String> {
    let is_boundary = |c| matches!(c, ';' | '\n' | '\r');
    let mut out = Vec::new();
    let mut push = |statement: &str| {
        let statement = statement.trim();
        if !statement.is_empty() && !statement.starts_with("%%") {
            out.push(statement.to_owned());
        }
    };
    let mut current = String::new();
    let mut nesting = Nesting::default();
    for c in source.chars() {
        nesting.observe(c);
        if is_boundary(c) && (nesting.is_top() || current.trim_start().starts_with("%%")) {
            push(&current);
            current.clear();
            nesting = Nesting::default();
        } else if c != '\r' {
            current.push(c);
        }
    }
    if nesting.is_top() {
        push(&current);
    } else {
        current.split(is_boundary).for_each(push);
    }
    out
}

/// Reads `click NODE "address"` or `click NODE href "address"`.
pub fn add_link(links: &mut Links, statement: &str) {
    let rest = statement["click".len()..].trim();
    let (node, address) = split_word(rest);
    let address = match address.strip_prefix("href") {
        Some(address) => address.trim(),
        None => address,
    };
    let quoted = address.strip_prefix('"').and_then(|a| a.split_once('"'));
    if let Some((address, _)) = quoted
        && !node.is_empty()
    {
        links.insert(node.to_owned(), address.to_owned());
    }
}

struct Arrow {
    label: Option<String>,
    stroke: Stroke,
    start: Tip,
    end: Tip,
}

impl Parser {
    fn open_subgraph(&mut self, statement: &str) {
        let rest = statement["subgraph".len()..].trim();
        let (id, label) = match rest.split_once('[') {
            _ if rest.is_empty() => ("__sg__", ""),
            Some((id, label)) => {
                let label = label.split(']').next().unwrap_or_default().trim();
                let id = id.trim();
                (if id.is_empty() { label } else { id }, label)
            }
            None => (rest, rest),
        };
        let at = *self.subgraphs.entry(id.to_owned()).or_insert_with(|| {
            let subgraph = Subgraph::new(id.to_owned(), label.to_owned());
            self.graph.subgraphs.push(subgraph);
            self.graph.subgraphs.len() - 1
        });
        if let Some(&outer) = self.open.last() {
            self.graph.subgraphs[outer].children.push(at);
        }
        self.graph.mentions.push(at);
        self.open.push(at);
    }

    fn add_statement(&mut self, statement: &str) {
        let mut arrows = Vec::new();
        let mut parts = Vec::new();
        let mut from = 0;
        let mut nesting = Nesting::default();
        let mut at = 0;
        while let Some(c) = statement[at..].chars().next() {
            if nesting.is_top()
                && nesting.last.is_some()
                && matches!(c, '-' | '=' | '<')
                && let Some((arrow, len)) = take_arrow(&statement[at..])
            {
                parts.push(statement[from..at].trim());
                arrows.push(read_arrow(&arrow));
                at += len;
                from = at;
                nesting.last = None;
                continue;
            }
            nesting.observe(c);
            at += c.len_utf8();
        }
        let rest = statement[from..].trim();
        if !rest.is_empty() {
            parts.push(rest);
        }
        if parts.len() < 2 {
            // Also a statement with an arrow that leads nowhere.
            self.add_node(statement);
            return;
        }
        let mut before: Vec<usize> = Vec::new();
        for (i, part) in parts.into_iter().enumerate() {
            let names = split_group(part);
            let here: Vec<usize> = names.into_iter().map(|name| self.add_node(name)).collect();
            for &from in &before {
                for &to in &here {
                    let arrow = &arrows[i - 1];
                    self.graph.edges.push(Edge {
                        from,
                        to,
                        label: arrow.label.clone(),
                        stroke: arrow.stroke,
                        start: arrow.start,
                        end: arrow.end,
                    });
                }
            }
            before = here;
        }
    }

    /// Adds the node that `token` defines to the graph and to the open subgraph. A definition with
    /// a label or shape replaces a plain name.
    fn add_node(&mut self, token: &str) -> usize {
        let name = strip_classes(token);
        let node = parse_node(name)
            .unwrap_or_else(|| Node::new(name.to_owned(), name.to_owned(), Shape::Rectangle));
        let is_plain = |node: &Node| node.label == node.id && node.shape == Shape::Rectangle;
        let nodes = &mut self.graph.nodes;
        let at = match self.nodes.get(&node.id) {
            Some(&at) => {
                if is_plain(&nodes[at]) && !is_plain(&node) {
                    nodes[at] = node;
                }
                at
            }
            None => {
                self.nodes.insert(node.id.clone(), nodes.len());
                nodes.push(node);
                nodes.len() - 1
            }
        };
        if let Some(&inside) = self.open.last() {
            let nodes = &mut self.graph.subgraphs[inside].nodes;
            if !nodes.contains(&at) {
                nodes.push(at);
            }
        }
        at
    }
}

/// `A & B` names several nodes. An empty part makes the whole text one name.
fn split_group(text: &str) -> Vec<&str> {
    let mut nesting = Nesting::default();
    let parts = text.split(|c| {
        let splits = c == '&' && nesting.is_top();
        if splits {
            nesting.last = None;
        } else {
            nesting.observe(c);
        }
        splits
    });
    let parts: Vec<&str> = parts.map(str::trim).collect();
    if parts.contains(&"") {
        vec![text.trim()]
    } else {
        parts
    }
}

/// `token` without `:::class` at its end.
pub fn strip_classes(token: &str) -> &str {
    let is_class = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
    let mut out = token;
    while let Some((name, class)) = out.rsplit_once(":::")
        && !class.is_empty()
        && class.chars().all(is_class)
    {
        out = name;
    }
    out
}

/// Opening and closing brackets of each shape, longer ones first.
const BRACKETS: [(&str, &str, Shape); 14] = [
    ("(((", ")))", Shape::DoubleCircle),
    ("([", "])", Shape::Stadium),
    ("[(", ")]", Shape::Cylinder),
    ("[[", "]]", Shape::Subroutine),
    ("[/", "/]", Shape::Parallelogram),
    ("[/", "\\]", Shape::Trapezoid),
    ("[\\", "\\]", Shape::ParallelogramBackslash),
    ("[\\", "/]", Shape::TrapezoidInverted),
    ("{{", "}}", Shape::Hexagon),
    ("((", "))", Shape::Circle),
    ("{", "}", Shape::Diamond),
    ("[", "]", Shape::Rectangle),
    ("(", ")", Shape::Rounded),
    (">", "]", Shape::Asymmetric),
];

/// Reads `id[label]` with any kind of brackets, unless there is no id.
fn parse_node(text: &str) -> Option<Node> {
    let token = text.trim();
    let at = token.find(['[', '{', '(', '>']).unwrap_or(token.len());
    let (id, rest) = token.split_at(at);
    let inner = BRACKETS.into_iter().find_map(|(open, close, shape)| {
        let label = rest.strip_prefix(open)?.strip_suffix(close)?;
        Some((label.trim(), shape))
    });
    let (id, label, shape) = match inner {
        Some((label, shape)) => (id.trim(), label, shape),
        None => (token, token, Shape::Rectangle),
    };
    (!id.is_empty()).then(|| Node::new(id.to_owned(), clean_label(label), shape))
}

/// The widest line that a label keeps.
const MAX_LABEL_WIDTH: usize = 40;

/// Text between quotes with its line breaks, and with lines that are too wide broken once more.
fn clean_label(text: &str) -> String {
    let text = replace_breaks(&unquote(text).replace("#34;", "\""), "\n");
    let mut out = String::new();
    for (i, line) in text.lines().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let mut line = line;
        while width(line) > MAX_LABEL_WIDTH {
            let mut used = 0;
            let fitting = line.char_indices().take_while(|&(_, c)| {
                used += char_width(c);
                used <= MAX_LABEL_WIDTH
            });
            let breaks = fitting.filter(|(_, c)| matches!(c, ',' | ' '));
            let Some((at, _)) = breaks.last() else {
                break;
            };
            out.push_str(line[..=at].trim_end());
            out.push('\n');
            line = line[at + 1..].trim_start();
        }
        out.push_str(line);
    }
    out
}

/// The arrow at the start of `text` and its length. A label inside the arrow moves behind it.
fn take_arrow(text: &str) -> Option<(String, usize)> {
    let plain = |len: usize| Some(with_pipe_label(text, len));
    if text.starts_with("<-->") {
        return plain(4);
    }
    if text.starts_with("-- ")
        && let Some(at) = text[3..].find("-->")
    {
        return Some((text[..at + 6].to_owned(), at + 6));
    }
    for (open, close, arrow, no_label) in [("-.", ".->", "-.->", "->"), ("==", "==>", "==>", ">")] {
        let Some(rest) = text.strip_prefix(open) else {
            continue;
        };
        if let Some(quoted) = rest.strip_prefix(" \"")
            && let Some((label, after)) = quoted.split_once('"')
            && let Some(after) = after.trim_start_matches(' ').strip_prefix(close)
        {
            return Some((format!("{arrow}|\"{label}\"|"), text.len() - after.len()));
        }
        if !rest.starts_with(no_label)
            && let Some((label, after)) = rest.split_once(close)
            && !label.trim().is_empty()
        {
            return Some((
                format!("{arrow}|{}|", label.trim()),
                text.len() - after.len(),
            ));
        }
    }
    if text.starts_with("-.->") {
        return plain(4);
    }
    if text.starts_with("-.-") {
        return plain(3);
    }
    if text.starts_with("==") {
        let line = text.trim_start_matches('=');
        return plain(text.len() - line.strip_prefix('>').unwrap_or(line).len());
    }
    if text.starts_with("--o") || text.starts_with("--x") {
        return Some((text[..3].to_owned(), 3));
    }
    if text.starts_with("-->") || text.starts_with("---") {
        return plain(3);
    }
    text.starts_with("--").then(|| ("--".to_owned(), 2))
}

/// The arrow of `len` bytes at the start of `text` with the `|label|` after it, if there is one.
fn with_pipe_label(text: &str, len: usize) -> (String, usize) {
    let label = text[len..].strip_prefix('|').and_then(pipe_label_end);
    let len = label.map_or(len, |end| len + 1 + end + 1);
    (text[..len].to_owned(), len)
}

/// The place of the `|` that ends a label. A label can contain `|`, so it is the last one before the
/// next arrow that has a node after it.
fn pipe_label_end(text: &str) -> Option<usize> {
    let mut end = None;
    let mut is_named = false;
    let mut nesting = Nesting::default();
    for (at, c) in text.char_indices() {
        if end.is_none() {
            match c {
                '|' => end = Some(at),
                '"' => nesting.quoted = !nesting.quoted,
                _ => {}
            }
            continue;
        }
        if nesting.is_top() {
            if c == '|' {
                end = Some(at);
                is_named = false;
                nesting.last = None;
                continue;
            }
            let rest = &text[at..];
            let is_arrow = ["--", "-.", "==", "<-"].iter().any(|a| rest.starts_with(a));
            if is_arrow && is_named {
                return end;
            }
        }
        is_named |= !c.is_whitespace();
        nesting.observe(c);
    }
    end.filter(|_| is_named)
}

fn read_arrow(arrow: &str) -> Arrow {
    let pipe = arrow.find('|').unwrap_or(arrow.len());
    let base = arrow[..pipe].trim();
    let has_head = base.ends_with('>');
    let head = if has_head { Tip::Arrow } else { Tip::Plain };
    let (stroke, start, end) = if base.starts_with('<') && has_head {
        (Stroke::Solid, Tip::Arrow, Tip::Arrow)
    } else if base.starts_with('-') && base.ends_with('o') {
        (Stroke::Solid, Tip::Plain, Tip::Circle)
    } else if base.starts_with('-') && base.ends_with('x') {
        (Stroke::Solid, Tip::Plain, Tip::Cross)
    } else if base.starts_with('=') {
        (Stroke::Thick, Tip::Plain, head)
    } else if base.contains(".-") || base.contains("-.") {
        (Stroke::Dotted, Tip::Plain, head)
    } else if base.starts_with('-') {
        (Stroke::Solid, Tip::Plain, head)
    } else {
        (Stroke::Solid, Tip::Plain, Tip::Arrow)
    };
    let label = match arrow.rfind('|') {
        Some(last) if last > pipe => &arrow[pipe + 1..last],
        _ if arrow.starts_with("-- ") => &arrow[3..arrow.rfind("-->").unwrap_or(3)],
        _ => "",
    };
    let label = clean_label(label.trim().trim_matches('"'));
    Arrow {
        label: (!label.is_empty()).then_some(label),
        stroke,
        start,
        end,
    }
}

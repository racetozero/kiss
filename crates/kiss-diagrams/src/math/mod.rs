//! TeX math as Unicode text.
//!
//! The renderer shows the source for every problem, so here each problem is just `None`.

mod parse;
mod symbols;

use crate::text::{centered, padded, width};
use parse::{Body, Group, Kind, Node};
use symbols::{SUBSCRIPTS, SUPERSCRIPTS, is_alias, small, symbol};

/// Commands that the crate lacks.
const RELATIONAL_JOINS: [(&str, &str); 7] = [
    ("\\leftouterjoin", "⟕"),
    ("\\rightouterjoin", "⟖"),
    ("\\fullouterjoin", "⟗"),
    ("\\bowtie", "⋈"),
    ("\\Join", "⋈"),
    ("\\ltimes", "⋉"),
    ("\\rtimes", "⋊"),
];

fn with_joins(source: &str) -> String {
    let joins = RELATIONAL_JOINS.into_iter();
    joins.fold(source.to_owned(), |text, (command, symbol)| {
        text.replace(command, symbol)
    })
}

/// Lays out the body of display math. All lines have the same width.
pub fn math_block(source: &str) -> Option<Vec<String>> {
    let source = with_joins(source);
    let body = parse::parse(&source)?;
    Some(Layout::of_body(&source, &body)?.lines)
}

/// Renders the body of inline math on one line. Math that needs more lines is translated in place,
/// unless that would lose something.
pub fn math_line(source: &str) -> Option<String> {
    let source = with_joins(source);
    let body = parse::parse(&source)?;
    match Layout::of_body(&source, &body).and_then(Layout::single) {
        Some(line) => Some(line),
        None => translate_between(&source, &body, 0, source.len()),
    }
}

/// Text lines of one width; `baseline` is the line that neighbors align with.
struct Layout {
    lines: Vec<String>,
    width: usize,
    baseline: usize,
}

impl Layout {
    fn new(mut lines: Vec<String>, baseline: usize) -> Layout {
        let width = lines.iter().map(|line| width(line)).max().unwrap_or(0);
        for line in &mut lines {
            *line = padded(line, width);
        }
        Layout {
            lines,
            width,
            baseline,
        }
    }

    fn line(text: &str) -> Layout {
        Layout::new(vec![text.to_owned()], 0)
    }

    /// The text, if it is one line.
    fn single(self) -> Option<String> {
        let mut lines = self.lines.into_iter();
        lines.next().filter(|_| lines.next().is_none())
    }

    /// Puts `right` beside `self`.
    fn beside(self, right: &Layout) -> Layout {
        let baseline = self.baseline.max(right.baseline);
        let below = |layout: &Layout| layout.lines.len() - layout.baseline;
        let height = baseline + below(&self).max(below(right));
        let row = |layout: &Layout, row: usize| {
            let line = (row + layout.baseline).checked_sub(baseline);
            let line = line.and_then(|line| layout.lines.get(line));
            line.map_or_else(|| " ".repeat(layout.width), String::clone)
        };
        let lines = (0..height).map(|i| row(&self, i) + &row(right, i));
        Layout::new(lines.collect(), baseline)
    }

    fn of_body(source: &str, body: &Body) -> Option<Layout> {
        let mut nodes = body.nodes.iter();
        nodes.try_fold(Layout::line(""), |left, node| {
            Some(left.beside(&Layout::of(source, node)?))
        })
    }

    fn of(source: &str, node: &Node) -> Option<Layout> {
        let text = &source[node.start..node.end];
        Some(match &node.kind {
            Kind::Text => Layout::line(text),
            Kind::Control => Layout::line(&text[1..]),
            Kind::Symbol => Layout::line(symbol(&text[1..])?),
            Kind::Group(group) => Layout::of_body(source, &group.body)?,
            Kind::Fraction { over, under } => {
                let over = Layout::of_body(source, &over.body)?;
                let under = Layout::of_body(source, &under.body)?;
                let width = over.width.max(under.width).max(1);
                let baseline = over.lines.len();
                let center = |line: &String| centered(line, width);
                let mut lines: Vec<String> = over.lines.iter().map(center).collect();
                lines.push("─".repeat(width));
                lines.extend(under.lines.iter().map(center));
                Layout::new(lines, baseline)
            }
            Kind::Root { degree, body } => {
                let body = Layout::of_body(source, &body.body)?;
                let degree = match degree {
                    Some(degree) => Layout::of_body(source, &degree.body)?.single()?,
                    None => String::new(),
                };
                let root = small(&degree, SUPERSCRIPTS)? + "√";
                let blank = " ".repeat(width(&root));
                let lines = body.lines.iter().enumerate().map(|(i, line)| {
                    let start = if i == body.baseline { &root } else { &blank };
                    [start, line.as_str()].concat()
                });
                Layout::new(lines.collect(), body.baseline)
            }
            Kind::Accent { mark, body } => {
                let text = Layout::of_body(source, &body.body)?.single()?;
                Layout::line(&accented(&text, *mark))
            }
            Kind::Script { base, sup, sub } => {
                let mut out = Layout::of(source, base)?;
                for (script, forms) in [(sup, SUPERSCRIPTS), (sub, SUBSCRIPTS)] {
                    if let Some(script) = script {
                        let text = Layout::of(source, script)?.single()?;
                        out.lines[out.baseline] += &small(&text, forms)?;
                    }
                }
                Layout::new(out.lines, out.baseline)
            }
            Kind::Delimited { open, body, close } => {
                let body = Layout::of_body(source, body)?;
                Layout::line(open)
                    .beside(&body)
                    .beside(&Layout::line(close))
            }
            Kind::Environment { name, rows } => Layout::of_environment(source, name, rows)?,
        })
    }

    fn of_environment(source: &str, name: &str, rows: &[Vec<Body>]) -> Option<Layout> {
        if rows.is_empty() && matches!(name, "aligned" | "split") {
            return Some(Layout::line(""));
        }
        let mut widths: Vec<usize> = Vec::new();
        let mut table: Vec<Vec<String>> = Vec::new();
        for row in rows {
            let cells = row
                .iter()
                .map(|cell| Layout::of_body(source, cell)?.single());
            let cells: Vec<String> = cells.collect::<Option<_>>()?;
            widths.resize(widths.len().max(cells.len()), 0);
            for (width, cell) in widths.iter_mut().zip(&cells) {
                *width = (*width).max(self::width(cell));
            }
            table.push(cells);
        }
        let (left, right) = match name {
            "pmatrix" => ("(", ")"),
            "bmatrix" => ("[", "]"),
            "Bmatrix" => ("{", "}"),
            "vmatrix" => ("|", "|"),
            "Vmatrix" => ("‖", "‖"),
            "cases" => ("{", ""),
            _ => ("", ""),
        };
        if table.is_empty() {
            table.push(Vec::new());
        }
        let lines = table.iter().map(|cells| {
            let cells = widths.iter().enumerate().map(|(i, &width)| {
                let cell = cells.get(i).map_or("", String::as_str);
                centered(cell, width)
            });
            cells.collect::<Vec<_>>().join("  ")
        });
        let mut inner = Layout::new(lines.collect(), rows.len() / 2);
        for line in &mut inner.lines {
            *line = format!("{left}{line}{right}");
        }
        Some(Layout::new(inner.lines, inner.baseline))
    }
}

/// `text` with a combining character after each character that is not white space.
fn accented(text: &str, mark: char) -> String {
    let mut out = String::new();
    for c in text.chars() {
        out.push(c);
        if !c.is_whitespace() {
            out.push(mark);
        }
    }
    out
}

/// The Unicode text for `start..end` of the source, with what lies between the nodes unchanged.
fn translate_between(source: &str, body: &Body, start: usize, end: usize) -> Option<String> {
    let mut out = String::new();
    let mut at = start;
    for node in &body.nodes {
        out.push_str(source.get(at..node.start).unwrap_or_default());
        out += &translate(source, node)?;
        at = node.end;
    }
    out.push_str(source.get(at..end).unwrap_or_default());
    Some(out)
}

fn translate_body(source: &str, body: &Body) -> Option<String> {
    translate_between(source, body, body.start, body.end)
}

/// The text of a group without its braces, which has to stay on one line.
fn translate_group(source: &str, group: &Group) -> Option<String> {
    translate_body(source, &group.body).filter(|text| !text.contains('\n'))
}

fn translate(source: &str, node: &Node) -> Option<String> {
    let text = &source[node.start..node.end];
    // The base or argument of a script.
    let operand = |node: &Node| match &node.kind {
        Kind::Group(group) => translate_group(source, group),
        _ => translate(source, node),
    };
    Some(match &node.kind {
        Kind::Text => text.to_owned(),
        Kind::Control => text[1..].to_owned(),
        Kind::Symbol if is_alias(&text[1..]) => return None,
        // A spacing command has no text.
        Kind::Symbol => symbol(&text[1..]).unwrap_or_default().to_owned(),
        Kind::Group(group) => {
            let inner = translate_body(source, &group.body)?;
            let (open, close) = (
                &source[node.start..group.body.start],
                &source[group.body.end..node.end],
            );
            [open, &inner, close].concat()
        }
        Kind::Root { degree, body } => {
            let degree = match degree {
                Some(degree) => small(&translate_group(source, degree)?, SUPERSCRIPTS)?,
                None => String::new(),
            };
            [&degree, "√", &translate_group(source, body)?].concat()
        }
        Kind::Accent { mark, body } => {
            let text = translate_group(source, body)?;
            if text.chars().filter(|c| !c.is_whitespace()).count() > 1 {
                format!("{{{text}}}{mark}")
            } else {
                accented(&text, *mark)
            }
        }
        Kind::Script { base, sup, sub } => {
            let mut out = operand(base)?;
            for (script, forms) in [(sub, SUBSCRIPTS), (sup, SUPERSCRIPTS)] {
                if let Some(script) = script {
                    out += &small(&operand(script)?, forms)?;
                }
            }
            out
        }
        Kind::Delimited { open, body, close } => {
            [open, &*translate_body(source, body)?, close].concat()
        }
        Kind::Fraction { .. } | Kind::Environment { .. } => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both forms of a formula, with `-` for none, so that one line shows a whole case.
    fn both_forms(source: &str) -> String {
        let block = math_block(source).map(|lines| lines.join("\n"));
        let [line, block] = [math_line(source), block].map(|form| form.unwrap_or("-".into()));
        format!("{line} / {block}")
    }

    #[test]
    fn math_renders_as_terminal_unicode() {
        assert_eq!(math_line("x^2 + \\pi").as_deref(), Some("x²+π"));
        let fraction = ["a", "─", "b"].map(str::to_owned).to_vec();
        assert_eq!(math_block("\\frac{a}{b}"), Some(fraction));
    }

    #[test]
    fn relational_joins_render_as_unicode() {
        let source = "R \\bowtie S \\ltimes T \\rtimes U \\leftouterjoin V \\rightouterjoin W \
                      \\fullouterjoin X";
        assert_eq!(math_line(source).as_deref(), Some("R⋈S⋉T⋊U⟕V⟖W⟗X"));
    }

    #[test]
    fn command_families_have_unicode_forms() {
        for (name, text) in [
            ("alpha", "α"),
            ("Gamma", "Γ"),
            ("times", "×"),
            ("le", "≤"),
            ("to", "→"),
            ("langle", "⟨"),
            ("sum", "∑"),
            ("infty", "∞"),
            ("sin", "sin"),
        ] {
            assert_eq!(both_forms(&format!("\\{name}")), format!("{text} / {text}"));
        }
    }

    #[test]
    fn structured_math_renders_and_translates_conservatively() {
        assert_eq!(both_forms("\\alpha_i + x^{2}"), "αᵢ+x² / αᵢ+x²");
        assert_eq!(both_forms("\\sqrt[n]{x}"), "ⁿ√x / ⁿ√x");
        assert_eq!(both_forms("\\vec{v}"), "v\u{20d7} / v\u{20d7}");
        // More than one line cannot stand in a sentence.
        assert_eq!(both_forms("\\frac{a}{b}"), "- / a\n─\nb");
        let matrix = "\\begin{matrix}a & b \\\\ c & d\\end{matrix}";
        assert_eq!(both_forms(matrix), "- / a  b\nc  d");
    }

    #[test]
    fn spacing_has_no_layout_but_translates_to_the_space_around_it() {
        assert_eq!(both_forms("a \\quad b"), "a  b / -");
    }

    #[test]
    fn unsupported_and_malformed_input_has_no_form() {
        for source in [
            "\\color{red}{x}",
            "\\frac{a",
            "\\newcommand{a}",
            "\\text{a}",
            "\\mathbb{R}",
            "x_",
            "}",
            "a & b",
            "\\",
            "\u{7}",
        ] {
            assert_eq!(both_forms(source), "- / -", "{source}");
        }
    }

    #[test]
    fn math_nested_too_deeply_is_refused_before_the_stack_ends() {
        assert_eq!(math_block(&("{".repeat(100_000) + "x")), None);
        let allowed = format!("{}x{}", "\\frac{".repeat(190), "}{y}".repeat(190));
        assert!(math_block(&allowed).is_some());
    }
}

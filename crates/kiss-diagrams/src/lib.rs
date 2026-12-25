//! Mermaid diagrams as box drawings and TeX math as Unicode text.
//!
//! The drawings equal those of the crates `mermaid-text` 0.58.0 and `mdwright-latex` 0.1.3, which
//! this one is translated from; `LICENSES.md` holds their notices. Where the crate takes hash maps
//! in any order and so draws a graph in several ways, this one always draws the same of these.
//! Sources that let the crate run forever or take all memory are refused with an error.

#![forbid(unsafe_code)]

/// Ends the function with the reason why a diagram cannot be read.
macro_rules! refuse {
    ($($message:tt)*) => {
        return Err($crate::Error::Parse(format!($($message)*)))
    };
}

mod architecture;
mod blocks;
mod canvas;
mod charts;
mod class;
mod er;
mod flow;
mod gantt;
mod git_graph;
mod glyphs;
mod lists;
mod math;
mod packet;
mod requirement;
mod sequence;
mod text;

pub use math::{math_block, math_line};

use text::{first_word, visible_width};

/// Why there is no drawing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Empty,
    /// The source starts with this word, which names no kind of diagram.
    UnknownKind(String),
    Parse(String),
    /// The narrowest attempt needs this many columns.
    TooWide {
        columns: usize,
    },
}

impl std::error::Error for Error {}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Empty => f.write_str("empty or blank input"),
            Error::UnknownKind(kind) => write!(f, "unsupported diagram type: '{kind}'"),
            Error::Parse(why) => write!(f, "parse error: {why}"),
            Error::TooWide { columns } => write!(f, "the diagram needs {columns} columns"),
        }
    }
}

type Result<T> = std::result::Result<T, Error>;

/// Wider than any terminal. Some kinds fill the width that they get.
const MAX_WIDTH: usize = 10_000;
/// More cells than any real diagram has.
const MAX_CELLS: usize = 16_000_000;
const TOO_LARGE: &str = "the diagram is too large to draw; split it into smaller diagrams";

/// Draws a Mermaid diagram in at most `width` columns, without a line end after it. The text is
/// empty if there is nothing to draw.
///
/// A flowchart or state diagram that is too wide gets smaller gaps and then wrapped labels. Set
/// `complete` when the source has arrived in full; only then the labels are wrapped harder and
/// harder.
pub fn mermaid(source: &str, width: usize, complete: bool) -> Result<String> {
    let source = source.trim();
    let width = width.min(MAX_WIDTH);
    let lines = source.lines().map(str::trim);
    let head = lines
        .filter(|line| !line.is_empty() && !line.starts_with("%%"))
        .map(|line| first_word(line).to_lowercase())
        .next();
    let kind = head.ok_or(Error::Empty)?;
    let text = match kind.as_str() {
        "graph" | "flowchart" => {
            return flow::draw(&flow::parse::parse(source)?, width, complete);
        }
        "statediagram" | "statediagram-v2" => {
            return flow::draw(&flow::state::parse(source)?, width, complete);
        }
        "erdiagram" => er::draw(source, width),
        "requirementdiagram" => requirement::draw(source, width),
        "architecture-beta" | "architecture" => architecture::draw(source, width),
        "quadrantchart" => charts::draw_quadrants(source, width),
        "sankey-beta" | "sankey" => charts::draw_sankey(source, width),
        "xychart-beta" | "xychart" => charts::draw_xy(source, width),
        "block-beta" | "block" => blocks::draw(source, width),
        "packet-beta" | "packet" => packet::draw(source, width),
        "classdiagram" => class::draw(source),
        "pie" => lists::draw_pie(source, width),
        "journey" => lists::draw_journey(source),
        "timeline" => lists::draw_timeline(source, width),
        "mindmap" => lists::draw_mindmap(source, width),
        "gantt" => gantt::draw(source, width),
        "gitgraph" => git_graph::draw(source, width),
        "sequencediagram" => sequence::draw(source),
        _ => return Err(Error::UnknownKind(kind)),
    };
    checked_drawing(&text?, width)
}

fn checked_drawing(text: &str, width: usize) -> Result<String> {
    let columns = visible_width(text);
    if columns > width {
        return Err(Error::TooWide { columns });
    }
    Ok(finished(text))
}

/// `text` without the line ends after it, or nothing if it is all white space.
fn finished(text: &str) -> String {
    if text.trim().is_empty() {
        return String::new();
    }
    text.trim_end_matches('\n').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(source: &str, width: usize) -> String {
        mermaid(source, width, true).unwrap_or_else(|error| match error {
            Error::TooWide { columns } => format!("wide {columns}"),
            error => format!("error {error}"),
        })
    }

    /// Sources with what the crate draws at 80 columns, or its error. They are its own regression
    /// corpus and cases written by hand; `blood/oracle/diagrams/golden.py` wrote the file.
    #[test]
    fn golden_sources_of_every_kind_draw_as_the_crate_draws_them() {
        let cases = include_str!("golden.txt").trim_end_matches('\n');
        for case in cases.split("\n#####\n") {
            let (source, expected) = case.split_once("\n=====\n").expect("a case has two parts");
            let expected = expected.strip_prefix("ok\n").unwrap_or(expected);
            let expected = if expected == "blank" { "" } else { expected };
            assert_eq!(draw(source, 80), expected, "{source}");
        }
    }

    #[test]
    fn inputs_that_crashed_older_renderers_render() {
        let class = draw("classDiagram\n  Животное <|-- Собака", 78);
        assert!(class.contains("Животное") && class.contains("Собака"));
        assert!(!class.contains("<|--"));
        assert!(mermaid("flowchart LR\n  A[/] --> B[\\]", 78, true).is_ok());
    }

    #[test]
    fn top_down_flowcharts_use_compact_gaps() {
        let source = "flowchart TD\n  A[Read config] --> B[Parse]\n  B --> C{Valid?}\n  \
                      C -->|yes| D[Run]\n  C -->|no| E[Report error]";
        let text = draw(source, 78);
        assert!(text.contains("Report error"));
        // With its own gaps the crate needs 37 lines.
        assert!(text.lines().count() < 37, "{text}");
    }

    #[test]
    fn a_drawing_wider_than_the_terminal_says_how_wide_it_is() {
        let source = "sequenceDiagram\n  Alice->>Bob: Hello\n  Bob->>Carol: Hello\n  \
                      Carol->>Dave: Hello\n  Dave->>Erin: Hello";
        assert_eq!(draw(source, 30), "wide 77");
        assert_eq!(draw(source, 76), "wide 77");
        assert!(mermaid(source, 77, true).is_ok());
    }

    #[test]
    fn flowcharts_wrap_labels_harder_to_fit_when_the_source_is_complete() {
        let source = "flowchart LR\n  A[First step with a long label] --> \
                      B[Second step with a long label] --> C[Third step with a long label] --> \
                      D[Fourth step with a long label]";
        let text = draw(source, 78);
        assert!(text.contains("Fourth"));
        assert!(text::widest_line(&text) <= 78);
        let growing = mermaid(source, 78, false);
        assert!(matches!(growing, Err(Error::TooWide { .. })));
    }

    #[test]
    fn errors_name_the_problem() {
        assert_eq!(draw("", 80), "error empty or blank input");
        assert_eq!(
            draw("this is not mermaid", 80),
            "error unsupported diagram type: 'this'"
        );
        assert_eq!(
            draw("graph XX", 80),
            "error parse error: unknown direction 'XX'"
        );
    }

    #[test]
    fn hostile_sources_end_with_an_answer() {
        let nested = "subgraph s\n".repeat(5000);
        let deep: String = (0..300).map(|i| format!("subgraph s{i}\n")).collect();
        let states: String = (0..300).map(|i| format!("state s{i} {{\n")).collect();
        // Every level holds the next one twice, so a plain walk would take 2^40 steps.
        let doubled = (0..40).map(|i| {
            let next = format!("subgraph d{}\nend\n", i + 1);
            format!("subgraph d{i}\n{next}{next}end\n")
        });
        let doubled: String = doubled.collect();
        let sources = [
            format!("graph TD\n{nested}"),
            format!("graph TD\n{deep}"),
            format!("graph TD\n{doubled}subgraph d40\nx\nend"),
            format!("stateDiagram-v2\n{states}"),
            format!("graph LR\nA[{}]", "x".repeat(20_000)),
            "block-beta\ncolumns 18446744073709551615\na:18446744073709551615 b".into(),
            "packet-beta\n0-4294967295: x".into(),
            "gantt\nx: 0001-01-01, 9223372036854775807w".into(),
            "sequenceDiagram\nautonumber 4294967295\nA->>B: x\nA->>B: y".into(),
            "xychart-beta\ny-axis nan --> nan\nbar [1]".into(),
            "xychart-beta\ny-axis -1e308 --> 1e308\nbar [1e308, inf, nan]".into(),
            "sankey-beta\na,b,1e308\na,c,1e308".into(),
            "pie\n\"a\" : 1e308\n\"b\" : 1e308".into(),
        ];
        for source in sources {
            for width in [0, 80, usize::MAX] {
                assert!(!draw(&source, width).is_empty());
            }
        }
    }

    #[test]
    fn deeply_nested_subgraphs_fit_on_the_stack_of_a_thread() {
        let nodes = (0..60).map(|i| format!("subgraph s{i}\nn{i}\n"));
        let source = format!("graph TD\n{}", nodes.collect::<String>());
        assert!(draw(&source, 80).starts_with("wide "));
    }
}

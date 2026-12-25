//! Draws the cases on standard input, for `blood/oracle/diagrams/compare.py`, which compares the
//! output with that of the crates `mermaid-text` and `mdwright-latex`.
//!
//! Input: records that end in NUL, each `KIND ARG`, a line end and the source. A kind is `mermaid`
//! with the width, `latex` with 1 for display math, or `width`. Output: one record per case, also
//! NUL-terminated. `cases bench N` renders every case N times and prints the time instead.

use kiss_diagrams::{Error, math_block, math_line, mermaid};
use std::io::Read;
use unicode_width::UnicodeWidthStr;

fn render(case: &str) -> String {
    let (head, source) = case.split_once('\n').expect("a case has two parts");
    let (kind, arg) = head.split_once(' ').expect("a kind has an argument");
    let arg: usize = arg.parse().expect("the argument is a number");
    let math = |text: Option<String>| text.map_or("none".into(), |text| format!("ok\n{text}"));
    match kind {
        "width" => source.width().to_string(),
        "latex" if arg == 1 => math(math_block(source).map(|lines| lines.join("\n"))),
        "latex" => math(math_line(source)),
        "mermaid" => match mermaid(source, arg, true) {
            Ok(text) if text.is_empty() => "blank".into(),
            Ok(text) => format!("ok\n{text}"),
            Err(Error::TooWide { columns }) => format!("wide {columns}"),
            Err(error) => format!("error {error}"),
        },
        _ => panic!("unknown case kind {kind}"),
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let rounds: Option<u32> = (args.next().as_deref() == Some("bench"))
        .then(|| args.next().and_then(|n| n.parse().ok()).unwrap_or(1));
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .expect("the cases are UTF-8");
    let started = std::time::Instant::now();
    let mut out = String::new();
    for _ in 0..rounds.unwrap_or(1) {
        out.clear();
        for case in input.split_terminator('\0') {
            out += &render(case);
            out.push('\0');
        }
    }
    match rounds {
        Some(rounds) => println!("{:?} per round", started.elapsed() / rounds),
        None => print!("{out}"),
    }
}

//! Prints what the Rust crates make of each case on standard input, called as kiss calls them.
//!
//! `../diagrams` prints the same records from the Blood package; `../diagrams/compare.py` runs both.
//! Input: records that end in NUL, each `KIND ARG\n` and then the source. Output: one record per
//! case, also NUL-terminated. A Mermaid case can have several results, separated by `\x01`: the
//! crate iterates hash maps while it lays out some flowcharts, so it does not always draw the same
//! picture. `diagrams-oracle bench N` renders every case N times and prints the time instead.

use mermaid_text::{Error, RenderOptions, detect::DiagramKind};
use std::alloc::{GlobalAlloc, Layout, System};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Ends the program before a layout that never finishes has taken all memory.
struct Limited;

static USED: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Limited {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if USED.fetch_add(layout.size(), Ordering::Relaxed) > 3 << 30 {
            std::process::exit(77);
        }
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        USED.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Limited = Limited;

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("chars") => return characters(),
        Some("escapes") => return ranges(|c| format!("{:?}", c.to_string()).contains("\\u{")),
        // Upper case without a lower case form, or the other way around.
        Some("odd-case") => return ranges(|c| c.is_uppercase() != (c.to_lowercase().next() != Some(c))),
        _ => {}
    }
    let rounds: Option<u32> = (std::env::args().nth(1).as_deref() == Some("bench"))
        .then(|| std::env::args().nth(2).unwrap().parse().unwrap());
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    std::panic::set_hook(Box::new(|_| {}));
    let mut out = String::new();
    let start = std::time::Instant::now();
    for _ in 0..rounds.unwrap_or(1) {
        out.clear();
        for case in input.split_terminator('\0') {
            let (head, source) = case.split_once('\n').unwrap();
            let (kind, arg) = head.split_once(' ').unwrap();
            let arg: usize = arg.parse().unwrap();
            let text = std::panic::catch_unwind(|| match kind {
                "latex" => latex(source, arg == 1),
                "mermaid" if rounds.is_some() => mermaid(source, arg),
                "mermaid" => every_layout(source, arg),
                "width" => source.width().to_string(),
                other => panic!("unknown case kind {other}"),
            });
            out.push_str(&text.unwrap_or_else(|_| "panic".to_string()));
            out.push('\0');
        }
    }
    match rounds {
        Some(n) => println!("{:.3} ms per round", start.elapsed().as_secs_f64() * 1000.0 / n as f64),
        None => std::io::stdout().write_all(out.as_bytes()).unwrap(),
    }
}

/// One line per character that the crates or Rust's `char` methods treat in a special way.
fn characters() {
    let mut out = String::new();
    for c in '\0'..=char::MAX {
        let flags = (c.is_whitespace() as u8)
            | (c.is_alphanumeric() as u8) << 1
            | (c.is_control() as u8) << 2;
        let lower: String = c.to_lowercase().collect();
        let folds = lower != c.to_string();
        if flags != 0 || folds || c.width() != Some(1) {
            let width = c.width().map_or("-".to_string(), |w| w.to_string());
            out.push_str(&format!("{:x} {width} {flags} {}\n", c as u32, if folds { &lower } else { "" }));
        }
    }
    std::io::stdout().write_all(out.as_bytes()).unwrap();
}

/// The ranges of characters above ASCII for which `test` holds. `gen/tables.py` reads them.
fn ranges(test: impl Fn(char) -> bool) {
    let holds = |c: u32| char::from_u32(c).is_some_and(&test);
    let mut start = None;
    for c in 0x80..=char::MAX as u32 + 1 {
        match (holds(c), start) {
            (true, None) => start = Some(c),
            (false, Some(first)) if !(0xD800..0xE000).contains(&c) => {
                println!("{first} {}", c - 1);
                start = None;
            }
            _ => {}
        }
    }
}

/// `markdown.rs` shows inline math on one line, and display math as it is laid out.
fn latex(source: &str, display: bool) -> String {
    let normalized = [
        ("\\leftouterjoin", "⟕"),
        ("\\rightouterjoin", "⟖"),
        ("\\fullouterjoin", "⟗"),
        ("\\bowtie", "⋈"),
        ("\\Join", "⋈"),
        ("\\ltimes", "⋉"),
        ("\\rtimes", "⋊"),
    ]
    .into_iter()
    .fold(source.to_string(), |text, (command, symbol)| text.replace(command, symbol));
    match mdwright_latex::render_unicode_math(&normalized) {
        Ok(rendered) if display => {
            assert!(rendered.lines().iter().all(|line| line.width() == rendered.width()));
            format!("ok\n{}", rendered.as_text())
        }
        Err(_) if display => "none".to_string(),
        Ok(rendered) if rendered.lines().len() == 1 => format!("ok\n{}", rendered.as_text()),
        _ => {
            let translated = mdwright_latex::translate_latex_to_unicode(&normalized);
            if translated.is_lossless() { format!("ok\n{}", translated.text()) } else { "none".to_string() }
        }
    }
}

fn every_layout(source: &str, width: usize) -> String {
    let mut seen = BTreeSet::new();
    let mut tries = 0;
    let mut most = if source.contains("subgraph") || source.contains("group") || source.contains("state ") || source.to_lowercase().contains("classdiagram") { 40 } else { 4 };
    while tries < most {
        seen.insert(mermaid(source, width));
        tries += 1;
        if seen.len() > 1 {
            most = 200;
        }
    }
    seen.into_iter().collect::<Vec<_>>().join("\x01")
}

/// `MarkdownRenderer::render_code_block` for a complete `mermaid` fence.
fn mermaid(source: &str, inner_width: usize) -> String {
    let kind = mermaid_text::detect::detect(source.trim()).ok();
    let diagram_source = match kind {
        Some(DiagramKind::Sequence) => Cow::Owned(sequence_arrows_mermaid_text_parses(source.trim())),
        _ => Cow::Borrowed(source.trim()),
    };
    let mut options = RenderOptions {
        max_width: Some(inner_width),
        max_width_strict: true,
        gaps_override: Some((2, 2)),
        ..Default::default()
    };
    let mut result = mermaid_text::render_with_options(&diagram_source, &options);
    if matches!(result, Err(Error::TooWide { .. })) {
        options.gaps_override = None;
        result = mermaid_text::render_with_options(&diagram_source, &options);
    }
    if matches!(kind, Some(DiagramKind::Flowchart | DiagramKind::State)) {
        let mut hint = inner_width;
        while let Err(Error::TooWide { requested, actual }) = result
            && hint * 3 / 4 >= 24
        {
            hint = hint * 3 / 4;
            options.max_width = Some(hint);
            options.max_width_strict = false;
            result = mermaid_text::render_with_options(&diagram_source, &options).and_then(|diagram| {
                let diagram_width = diagram.lines().map(display_width).max().unwrap_or_default();
                if diagram_width <= inner_width {
                    Ok(diagram)
                } else {
                    Err(Error::TooWide { requested, actual: actual.min(diagram_width) })
                }
            });
        }
    }
    match result {
        Ok(diagram) if diagram.trim().is_empty() => "blank".to_string(),
        Ok(diagram) => format!("ok\n{}", diagram.trim_end_matches('\n')),
        Err(Error::TooWide { actual, .. }) => format!("wide {actual}"),
        Err(error) => format!("error {error}"),
    }
}

/// `text.rs` of kiss-tui: the width without escape sequences.
fn display_width(s: &str) -> usize {
    let mut width = 0;
    let mut visible_start = 0;
    while let Some(offset) = s[visible_start..].find('\x1b') {
        let start = visible_start + offset;
        width += s[visible_start..start].width();
        visible_start = ansi_sequence_end(s, start);
    }
    width + s[visible_start..].width()
}

fn ansi_sequence_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut index = start + 1;
    match bytes.get(index) {
        Some(b'[') => {
            index += 1;
            while index < bytes.len() {
                let byte = bytes[index];
                index += 1;
                if (0x40..=0x7e).contains(&byte) {
                    break;
                }
            }
        }
        Some(b']' | b'_') => {
            index += 1;
            while index < bytes.len() {
                if bytes[index] == b'\x07' {
                    index += 1;
                    break;
                }
                if bytes[index] == b'\x1b' && bytes.get(index + 1) == Some(&b'\\') {
                    index += 2;
                    break;
                }
                index += 1;
            }
        }
        Some(_) => index += text[index..].chars().next().map_or(1, char::len_utf8),
        None => {}
    }
    index
}

fn sequence_arrows_mermaid_text_parses(source: &str) -> String {
    const ARROWS: [(&str, &str); 10] = [
        ("<<-->>", "-->>"),
        ("<<->>", "->>"),
        ("-->>", "-->>"),
        ("--x", "-->>"),
        ("--)", "-->>"),
        ("-->", "-->"),
        ("->>", "->>"),
        ("-x", "->>"),
        ("-)", "->>"),
        ("->", "->"),
    ];
    const KEYWORDS: [&str; 24] = [
        "participant", "actor", "create", "destroy", "note", "loop", "alt", "else", "opt", "par", "par_over",
        "and", "critical", "option", "break", "rect", "box", "end", "autonumber", "activate", "deactivate",
        "title", "link", "links",
    ];
    let mut out = String::with_capacity(source.len());
    for (index, line) in source.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        let head = &line[..line.find(':').unwrap_or(line.len())];
        let first_word = head.split_whitespace().next().unwrap_or_default();
        let arrow = if KEYWORDS.iter().any(|keyword| first_word.eq_ignore_ascii_case(keyword)) {
            None
        } else {
            head.char_indices().find_map(|(start, _)| {
                ARROWS
                    .iter()
                    .find(|(token, _)| head[start..].starts_with(token))
                    .map(|&(token, replacement)| (start, token, replacement))
            })
        };
        match arrow {
            Some((start, token, replacement))
                if token != replacement
                    && (token.starts_with('<') || !head[start + token.len()..].contains("->")) =>
            {
                out.push_str(&line[..start]);
                out.push_str(replacement);
                out.push_str(&line[start + token.len()..]);
            }
            _ => out.push_str(line),
        }
    }
    out
}

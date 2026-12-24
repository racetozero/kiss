//! Highlights samples as kiss does and prints every line. `oracle/highlight` prints the same from
//! Blood, so `diff` shows every difference.
//!
//!     render SAMPLES            a file of NUL-terminated language, code, language, code, ...
//!     render --bench FILE LANG  times one block, first use and median
//!
//! `highlight_code` below repeats kiss's function without the indent. Each sample that survives a
//! Markdown fence unchanged also goes through kiss's `MarkdownRenderer`, which must agree.

use kiss_tui::markdown::MarkdownRenderer;
use kiss_tui::theme::Theme;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;
use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, Style, Theme as SyntaxTheme};
use syntect::parsing::SyntaxSet;
use two_face::theme::EmbeddedThemeName;

fn syntax_set() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(two_face::syntax::extra_newlines)
}

fn syntax_theme(light: bool) -> &'static SyntaxTheme {
    static THEMES: [OnceLock<SyntaxTheme>; 2] = [OnceLock::new(), OnceLock::new()];
    THEMES[usize::from(light)].get_or_init(|| {
        let name = if light {
            EmbeddedThemeName::CatppuccinLatte
        } else {
            EmbeddedThemeName::CatppuccinMocha
        };
        two_face::theme::extra().get(name).clone()
    })
}

fn span(output: &mut String, style: Style, text: &str) {
    if text.is_empty() {
        return;
    }
    let color = style.foreground;
    output.push_str(&format!("\x1b[38;2;{};{};{}m", color.r, color.g, color.b));
    if style.font_style.contains(FontStyle::BOLD) {
        output.push_str("\x1b[1m");
    }
    if style.font_style.contains(FontStyle::ITALIC) {
        output.push_str("\x1b[3m");
    }
    if style.font_style.contains(FontStyle::UNDERLINE) {
        output.push_str("\x1b[4m");
    }
    output.push_str(text);
    output.push_str("\x1b[0m");
}

fn highlight_code(source: &str, language: &str, light: bool) -> Option<Vec<String>> {
    if source.len() > 512 * 1024
        || source.lines().count() > 10_000
        || source.split('\n').any(|line| line.len() > 4 * 1024)
    {
        return None;
    }
    let syntaxes = syntax_set();
    let syntax = syntaxes
        .find_syntax_by_token(language)
        .or_else(|| syntaxes.find_syntax_by_extension(language))?;
    let mut highlighter = HighlightLines::new(syntax, syntax_theme(light));
    source
        .trim_end_matches('\n')
        .split('\n')
        .map(|line| {
            let source_line = format!("{line}\n");
            let ranges = highlighter.highlight_line(&source_line, syntaxes).ok()?;
            let mut rendered = String::new();
            for (style, text) in ranges {
                span(&mut rendered, style, text.trim_end_matches('\n'));
            }
            Some(rendered)
        })
        .collect()
}

/// What kiss itself draws for a fence, or `None` if Markdown would change the sample.
fn kiss(source: &str, language: &str, light: bool) -> Option<Vec<String>> {
    if source.contains("~~~~")
        || source.contains('\r')
        || source.trim_end_matches('\n').is_empty()
        || language != language.to_ascii_lowercase()
        || language.contains(|c: char| c.is_whitespace() || "\\&".contains(c))
        || language == "mermaid"
    {
        return None;
    }
    let theme = if light { Theme::light() } else { Theme::dark() };
    let source = source.trim_end_matches('\n');
    Some(MarkdownRenderer::new(theme).render(&format!("~~~~{language}\n{source}\n~~~~"), 100))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args[0] == "--bench" {
        let code = std::fs::read_to_string(&args[1]).unwrap();
        let mut times = Vec::new();
        for _ in 0..21 {
            let started = std::time::Instant::now();
            let lines = highlight_code(&code, &args[2], false).unwrap();
            times.push((started.elapsed().as_secs_f64() * 1e3, lines.len()));
        }
        let first = times[0].0;
        times.sort_by(|a, b| a.0.total_cmp(&b.0));
        println!("rust: {} lines, first {first:.2} ms, median {:.2} ms, best {:.2} ms", times[0].1, times[10].0, times[0].0);
        return;
    }
    std::panic::set_hook(Box::new(|_| {}));
    let text = std::fs::read_to_string(&args[0]).expect("the samples are a readable UTF-8 file");
    let items: Vec<&str> = text.split_terminator('\0').collect();
    let (mut compared, mut disagree) = (0, 0);
    let mut out = String::new();
    for (i, sample) in items.chunks(2).enumerate() {
        for light in [false, true] {
            out.push_str(&format!("== {i} {} {}\n", sample[0], if light { "light" } else { "dark" }));
            match catch_unwind(AssertUnwindSafe(|| highlight_code(sample[1], sample[0], light))) {
                Err(_) => out.push_str("panic\n"),
                Ok(None) => out.push_str("none\n"),
                Ok(Some(lines)) => {
                    if let Some(drawn) = kiss(sample[1], sample[0], light) {
                        compared += 1;
                        let indented: Vec<String> = lines.iter().map(|l| format!("  {l}")).collect();
                        if drawn != indented {
                            disagree += 1;
                            eprintln!("sample {i} ({}) differs from kiss's renderer", sample[0]);
                        }
                    }
                    for l in lines {
                        out.push_str(&l);
                        out.push('\n');
                    }
                }
            }
        }
    }
    print!("{out}");
    eprintln!("{} samples; kiss's renderer drew {compared}, {disagree} differ", items.len() / 2);
}

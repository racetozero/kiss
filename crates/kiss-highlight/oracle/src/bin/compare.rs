//! Highlights code with `syntect` and with `kiss-highlight`, and counts the differences.
//!
//!     compare                       the samples and edge cases, both themes
//!     compare --fuzz COUNT [SEED]   random damage to them; each case has a time limit
//!     compare DIRECTORY...          every source file below, by its extension
//!     compare --bench LANGUAGE FILE the time for the first and for later blocks
//!
//! `highlight` below is what KISS did with syntect before this crate.

use kiss_highlight::{Highlighter, Theme};
use kiss_highlight_oracle::load;
use kiss_highlight_oracle::samples::{Random, Sample, damaged, samples};
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, Theme as SyntaxTheme};
use syntect::parsing::SyntaxSet;
use two_face::theme::EmbeddedThemeName;

/// The allocator of the `kiss` program, so that `--bench` shows its times.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

const THEMES: [Theme; 2] = [Theme::Dark, Theme::Light];
/// `kiss-highlight` may need this long for one case, on a loaded machine.
const LIMIT: Duration = Duration::from_secs(10);

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);
static SYNTAX_THEMES: LazyLock<[SyntaxTheme; 2]> = LazyLock::new(|| {
    let themes = two_face::theme::extra();
    [
        EmbeddedThemeName::CatppuccinMocha,
        EmbeddedThemeName::CatppuccinLatte,
    ]
    .map(|name| themes.get(name).clone())
});

fn highlight(source: &str, language: &str, theme: Theme) -> Option<Vec<String>> {
    if source.len() > 512 * 1024
        || source.lines().count() > 10_000
        || source.split('\n').any(|line| line.len() > 4 * 1024)
    {
        return None;
    }
    let syntax = SYNTAXES
        .find_syntax_by_token(language)
        .or_else(|| SYNTAXES.find_syntax_by_extension(language))?;
    let mut highlighter = HighlightLines::new(syntax, &SYNTAX_THEMES[theme as usize]);
    let lines = source.trim_end_matches('\n').split('\n');
    lines
        .map(|line| {
            let source_line = format!("{line}\n");
            let ranges = highlighter.highlight_line(&source_line, &SYNTAXES).ok()?;
            let mut out = String::from("  ");
            for (style, text) in ranges {
                let text = text.trim_end_matches('\n');
                if text.is_empty() {
                    continue;
                }
                let color = style.foreground;
                out.push_str(&format!("\x1b[38;2;{};{};{}m", color.r, color.g, color.b));
                for (font, code) in [
                    (FontStyle::BOLD, "\x1b[1m"),
                    (FontStyle::ITALIC, "\x1b[3m"),
                    (FontStyle::UNDERLINE, "\x1b[4m"),
                ] {
                    if style.font_style.contains(font) {
                        out.push_str(code);
                    }
                }
                out.push_str(text);
                out.push_str("\x1b[0m");
            }
            Some(out)
        })
        .collect()
}

#[derive(Default)]
struct Report {
    blocks: AtomicUsize,
    lines: AtomicUsize,
    different: AtomicUsize,
    panics: AtomicUsize,
    slowest: Mutex<(Duration, String)>,
}

impl Report {
    fn check(&self, highlighter: &mut Highlighter, name: &str, (language, code): &Sample) {
        for theme in THEMES {
            // syntect panics on a pattern that it cannot compile.
            let Ok(expected) = catch_unwind(AssertUnwindSafe(|| highlight(code, language, theme)))
            else {
                self.panics.fetch_add(1, Ordering::Relaxed);
                continue;
            };
            let started = Instant::now();
            let actual = highlighter.highlight(code, language, theme, "  ");
            let time = started.elapsed();
            self.blocks.fetch_add(1, Ordering::Relaxed);
            self.lines
                .fetch_add(actual.iter().flatten().count(), Ordering::Relaxed);
            {
                let mut slowest = self.slowest.lock().expect("no thread panics here");
                if time > slowest.0 {
                    *slowest = (time, format!("{name} ({language})"));
                }
            }
            if time > LIMIT {
                println!("{name} ({language}) took {time:?}");
            }
            if actual != expected {
                let number = self.different.fetch_add(1, Ordering::Relaxed);
                println!("{name} ({language}, {theme:?}) differs");
                if number < 3 {
                    let pairs = expected.iter().flatten().zip(actual.iter().flatten());
                    if let Some((line, (a, b))) = pairs.enumerate().find(|(_, (a, b))| a != b) {
                        println!("  line {line}\n  syntect   {a:?}\n  this crate {b:?}");
                    }
                }
            }
        }
    }

    /// Runs `work` on every number below `count`, on all processors.
    fn run(&self, count: usize, work: impl Fn(&Self, &mut Highlighter, usize) + Sync) {
        let next = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..std::thread::available_parallelism().map_or(4, usize::from) {
                scope.spawn(|| {
                    let mut highlighter = Highlighter::default();
                    loop {
                        let number = next.fetch_add(1, Ordering::Relaxed);
                        if number >= count {
                            break;
                        }
                        work(self, &mut highlighter, number);
                    }
                });
            }
        });
    }
}

fn collect(path: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => collect(&path, files),
            Ok(kind) if kind.is_file() => files.push(path),
            _ => {}
        }
    }
}

/// Files below `directories` that KISS would color, at most `most` for each syntax.
fn sources(directories: &[String], most: usize) -> Vec<(String, Sample)> {
    let mut files = Vec::new();
    for directory in directories {
        collect(Path::new(directory), &mut files);
    }
    files.sort();
    let mut taken: BTreeMap<&str, usize> = BTreeMap::new();
    let mut out = Vec::new();
    for path in files {
        let token = path
            .extension()
            .or(path.file_name())
            .and_then(|t| t.to_str());
        let Some(syntax) = token.and_then(|t| SYNTAXES.find_syntax_by_token(t)) else {
            continue;
        };
        let count = taken.entry(&syntax.name).or_default();
        if *count >= most {
            continue;
        }
        if let Ok(code) = std::fs::read_to_string(&path)
            && code.len() < 200_000
        {
            *count += 1;
            let token = token.unwrap_or_default().to_owned();
            out.push((path.display().to_string(), (token, code)));
        }
    }
    println!("{} files in {} syntaxes", out.len(), taken.len());
    out
}

/// Prints the best times in microseconds: other programs only make a run slower.
fn bench(language: &str, path: &str) {
    let code = std::fs::read_to_string(path).expect("FILE is readable UTF-8");
    let best = |count: usize, work: &mut dyn FnMut()| {
        let times = (0..count).map(|_| {
            let started = Instant::now();
            work();
            started.elapsed().as_secs_f64() * 1e6
        });
        times.fold(f64::INFINITY, f64::min)
    };
    let mut syntect = || drop(highlight(&code, language, Theme::Dark));
    let first = best(1, &mut syntect);
    println!(
        "syntect: first {first:.1}, later {:.1}",
        best(101, &mut syntect)
    );
    let first = best(501, &mut || {
        drop(Highlighter::default().highlight(&code, language, Theme::Dark, "  "));
    });
    let mut highlighter = Highlighter::default();
    let later = best(3001, &mut || {
        drop(highlighter.highlight(&code, language, Theme::Dark, "  "));
    });
    println!("this crate: first {first:.1}, later {later:.2}");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let report = Report::default();
    match args.first().map(String::as_str) {
        Some("--bench") => return bench(&args[1], &args[2]),
        Some("--fuzz") => {
            std::panic::set_hook(Box::new(|_| {}));
            let count = args[1].parse().expect("COUNT is a number");
            let seed: u64 = args
                .get(2)
                .map_or(1, |s| s.parse().expect("SEED is a number"));
            let samples: Vec<Sample> = samples()
                .into_iter()
                .filter(|(_, code)| code.len() < 20_000)
                .collect();
            let languages: Vec<String> = load().syntaxes.into_iter().map(|s| s.name).collect();
            report.run(count, |report, highlighter, number| {
                let case = (seed << 40) + number as u64 + 1;
                let mut random = Random(case.wrapping_mul(0x9e37_79b9_7f4a_7c15));
                let sample = damaged(&mut random, &samples, &languages);
                report.check(highlighter, &format!("case {number}"), &sample);
            });
        }
        Some(_) => {
            let files = sources(&args, 40);
            report.run(files.len(), |report, highlighter, number| {
                let (name, sample) = &files[number];
                report.check(highlighter, name, sample);
            });
        }
        None => {
            let samples = samples();
            report.run(samples.len(), |report, highlighter, number| {
                report.check(highlighter, &format!("sample {number}"), &samples[number]);
            });
        }
    }
    let different = report.different.into_inner();
    let (time, name) = report.slowest.into_inner().expect("no thread panics here");
    println!(
        "{} blocks, {} lines, {different} differences; syntect panicked {} times; slowest {time:?}: {name}",
        report.blocks.into_inner(),
        report.lines.into_inner(),
        report.panics.into_inner(),
    );
    std::process::exit(i32::from(different > 0));
}

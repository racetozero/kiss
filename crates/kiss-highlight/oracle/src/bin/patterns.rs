//! Runs every pattern of every syntax over every line of the samples, with Oniguruma as `syntect`
//! uses it and with the matcher of `kiss-highlight`, and compares the places of all groups of all
//! matches.
//!
//!     patterns

use kiss_highlight_oracle::samples::samples;
use kiss_highlight_oracle::{Pattern, load};
use onig::{MatchParam, Regex, RegexOptions, Region, SearchOptions, Syntax};
use regexes::Regexes;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};

// The crate does not offer its matcher to others, so its files are a part of this program, too.
macro_rules! part {
    ($name:ident, $path:literal) => {
        #[allow(dead_code)]
        #[path = $path]
        mod $name;
    };
}
part!(charset, "../../../src/charset.rs");
part!(data, "../../../src/data.rs");
part!(matcher, "../../../src/matcher.rs");
part!(pattern, "../../../src/pattern.rs");
part!(program, "../../../src/program.rs");
part!(regexes, "../../../src/regexes.rs");
part!(span, "../../../src/span.rs");
part!(table, "../../../src/table.rs");

/// The places of the groups of one match.
type Match = Vec<Option<(usize, usize)>>;

/// All matches in `line`, each search from the end of the match before.
fn matches(line: &str, mut search: impl FnMut(usize) -> Option<Match>) -> Vec<Match> {
    let mut out: Vec<Match> = Vec::new();
    let mut at = 0;
    while let Some(found) = search(at) {
        let (from, to) = found[0].expect("group 0 is the match");
        out.push(found);
        if to > from && to > at {
            at = to;
        } else {
            let from = from.max(at);
            let Some(c) = line[from..].chars().next() else {
                break;
            };
            at = from + c.len_utf8();
        }
    }
    out
}

fn with_oniguruma(regex: &Regex, line: &str) -> Vec<Match> {
    let mut region = Region::with_capacity(8);
    matches(line, |at| {
        let found = regex.search_with_param(
            line,
            at,
            line.len(),
            SearchOptions::SEARCH_OPTION_NONE,
            Some(&mut region),
            MatchParam::default(),
        );
        matches!(found, Ok(Some(_))).then(|| (0..region.len()).map(|g| region.pos(g)).collect())
    })
}

fn with_this_crate(regexes: &mut Regexes, regex: u32, line: &str) -> Vec<Match> {
    matches(line, |at| {
        regexes.search(regex, line, at).then(|| {
            let places = regexes.matcher.places().chunks(2);
            let groups = 0..places.len();
            let place = |(from, to)| (from as usize, to as usize);
            groups
                .map(|group| regexes.matcher.group(group).map(place))
                .collect()
        })
    })
}

fn main() {
    let mut patterns = BTreeSet::new();
    for context in load()
        .syntaxes
        .iter()
        .flat_map(|syntax| syntax.contexts().contexts)
    {
        for pattern in context.patterns {
            if let Pattern::Match(m) = pattern {
                patterns.insert(m.regex);
            }
        }
    }
    let patterns: Vec<String> = patterns.into_iter().collect();
    let samples = samples();
    // The limits of the samples are for the whole program; here a long line only costs time.
    let lines: BTreeSet<&str> = samples
        .iter()
        .flat_map(|(_, code)| code.split_inclusive('\n'))
        .filter(|line| line.len() < 300)
        .collect();
    let next = AtomicUsize::new(0);
    let different = AtomicUsize::new(0);
    let refused = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(4, usize::from) {
            scope.spawn(|| {
                while let number = next.fetch_add(1, Ordering::Relaxed)
                    && let Some(pattern) = patterns.get(number)
                {
                    let (_, sets) = data::Data::load();
                    let mut regexes = Regexes::new(sets);
                    let id = regexes.add(pattern);
                    regexes.keep_groups(id);
                    let regex = Regex::with_options(
                        pattern,
                        RegexOptions::REGEX_OPTION_CAPTURE_GROUP,
                        Syntax::default(),
                    );
                    let compiles = regexes.compile(id).is_some();
                    let (Ok(regex), true) = (&regex, compiles) else {
                        refused.fetch_add(1, Ordering::Relaxed);
                        if regex.is_ok() != compiles {
                            different.fetch_add(1, Ordering::Relaxed);
                            println!("only one of the two compiles {pattern:?}");
                        }
                        continue;
                    };
                    for line in &lines {
                        let expected = with_oniguruma(regex, line);
                        let actual = with_this_crate(&mut regexes, id, line);
                        if expected != actual {
                            different.fetch_add(1, Ordering::Relaxed);
                            println!("{pattern:?} on {line:?}:\n  {expected:?}\n  {actual:?}");
                            break;
                        }
                    }
                }
            });
        }
    });
    let different = different.into_inner();
    println!(
        "{} patterns over {} lines, {different} differences; both refuse {}",
        patterns.len(),
        lines.len(),
        refused.into_inner()
    );
    std::process::exit(i32::from(different > 0));
}

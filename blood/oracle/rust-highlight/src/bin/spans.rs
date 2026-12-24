//! Runs every pattern over every line with Oniguruma, compiled and searched as syntect does it,
//! and prints one line per pattern: `INDEX HASH MATCHES`, or `INDEX refused`.
//!
//!     spans PATTERNS LINES [INDEX]
//!
//! Both files hold NUL-terminated items. The hash covers every group of every match, found by
//! searching again from the end of each match. With INDEX, prints that pattern's matches instead.

use onig::{MatchParam, Regex, RegexOptions, Region, SearchOptions, Syntax};

fn items(path: &str) -> Vec<String> {
    let text = std::fs::read_to_string(path).expect("both files are readable UTF-8");
    text.split_terminator('\0').map(str::to_owned).collect()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let patterns = items(&args[1]);
    let lines = items(&args[2]);
    let only: Option<usize> = args.get(3).map(|i| i.parse().expect("INDEX is a number"));
    let started = std::time::Instant::now();
    let mut out = String::new();
    for (index, pattern) in patterns.iter().enumerate() {
        if only.is_some_and(|i| i != index) {
            continue;
        }
        let Ok(regex) = Regex::with_options(
            pattern,
            RegexOptions::REGEX_OPTION_CAPTURE_GROUP,
            Syntax::default(),
        ) else {
            out.push_str(&format!("{index} refused\n"));
            continue;
        };
        let (mut hash, mut matches) = (0xcbf2_9ce4_8422_2325_u64, 0_u64);
        let mut region = Region::with_capacity(8);
        for (at_line, line) in lines.iter().enumerate() {
            let mut at = 0;
            loop {
                let found = regex.search_with_param(
                    line,
                    at,
                    line.len(),
                    SearchOptions::SEARCH_OPTION_NONE,
                    Some(&mut region),
                    MatchParam::default(),
                );
                if !matches!(found, Ok(Some(_))) {
                    if only.is_some() && found.is_err() {
                        println!("line {at_line} from {at}: error {line:?}");
                    }
                    break;
                }
                matches += 1;
                for group in 0..region.len() {
                    let (from, to) = region.pos(group).unwrap_or((usize::MAX, usize::MAX));
                    for v in [from as u64, to as u64] {
                        hash = (hash ^ (v & 0xffff_ffff)).wrapping_mul(0x100_0000_01b3);
                    }
                }
                let (from, to) = region.pos(0).unwrap();
                if only.is_some() {
                    let groups: Vec<_> = (0..region.len()).map(|g| region.pos(g)).collect();
                    println!("line {at_line} from {at}: {groups:?} {line:?}");
                }
                if to > from && to > at {
                    at = to;
                } else {
                    match line[from.max(at)..].chars().next() {
                        Some(c) => at = from.max(at) + c.len_utf8(),
                        None => break,
                    }
                }
            }
        }
        out.push_str(&format!("{index} {hash:016x} {matches}\n"));
    }
    if only.is_none() {
        print!("{out}");
        eprintln!("{} ms", started.elapsed().as_millis());
    }
}

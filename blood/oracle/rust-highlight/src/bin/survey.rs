//! Counts what the syntaxes contain. With an argument, writes every distinct pattern to that file,
//! each one followed by a NUL byte.

use highlight_oracle::*;
use std::collections::BTreeSet;
use std::io::Write;

fn main() {
    let set = load();
    let mut regexes = BTreeSet::new();
    let (mut contexts, mut patterns, mut backrefs, mut unresolved) = (0, 0, 0, 0);
    for s in &set.syntaxes {
        let c = s.contexts();
        contexts += c.contexts.len();
        for ctx in &c.contexts {
            for p in &ctx.patterns {
                match p {
                    Pattern::Match(m) => {
                        patterns += 1;
                        if m.has_captures {
                            backrefs += 1;
                            println!("backref {}: {}", s.name, m.regex.replace('\n', "\\n"));
                        }
                        regexes.insert(m.regex.clone());
                    }
                    Pattern::Include(Reference::Direct(_)) => {}
                    Pattern::Include(r) => {
                        unresolved += 1;
                        println!("unresolved include {}: {:?}", s.name, r)
                    }
                }
            }
        }
    }
    println!(
        "syntaxes {} contexts {contexts} patterns {patterns} distinct {} backrefs {backrefs} \
         unresolved {unresolved} pattern bytes {}",
        set.syntaxes.len(),
        regexes.len(),
        regexes.iter().map(String::len).sum::<usize>()
    );
    if let Some(path) = std::env::args().nth(1) {
        let mut f = std::fs::File::create(path).unwrap();
        for r in &regexes {
            f.write_all(r.as_bytes()).unwrap();
            f.write_all(&[0]).unwrap();
        }
    }
}

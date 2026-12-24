//! Writes `blood/highlight/syntax_data.blood`: the linked syntaxes and the two themes of kiss.
//!
//!     export ../../highlight/syntax_data.blood
//!
//! Each syntax is one record of variable-length numbers (`Record` below shows the layout), and
//! `load.blood` reads it. Records are compressed one by one, so that each can be read alone.

use highlight_oracle::*;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;
use std::io::Read;
use syntect::highlighting::{FontStyle, Theme};
use two_face::theme::EmbeddedThemeName;

const NONE: u32 = u32::MAX;

struct Atoms(HashMap<String, u32>);

impl Atoms {
    fn of(&self, scope: &str) -> Vec<u32> {
        let scope = scope.trim().trim_end_matches('.');
        if scope.is_empty() {
            return Vec::new();
        }
        scope.split('.').map(|a| self.0[a]).collect()
    }
}

#[derive(Default)]
struct Record {
    out: Vec<u8>,
}

impl Record {
    fn number(&mut self, mut v: usize) {
        while v >= 128 {
            self.out.push(v as u8 | 128);
            v >>= 7;
        }
        self.out.push(v as u8);
    }

    /// `context * 2` in this syntax, or `context * 2 + 1` and the syntax. An unresolved reference
    /// names a syntax that does not exist.
    fn reference(&mut self, own: usize, r: &Reference) {
        let id = match r {
            Reference::Direct(id) => *id,
            _ => ContextId {
                syntax: 0x3fff,
                context: 0,
            },
        };
        self.context(own, id);
    }

    fn context(&mut self, own: usize, id: ContextId) {
        if id.syntax == own {
            self.number(id.context * 2);
        } else {
            self.number(id.context * 2 + 1);
            self.number(id.syntax);
        }
    }
}

fn record(own: usize, syntax: &Syntax, atoms: &Atoms) -> Vec<u8> {
    let contexts = syntax.contexts();
    let mut scope_ids: BTreeMap<String, usize> = BTreeMap::new();
    let mut scopes: Vec<String> = Vec::new();
    let mut text_ids: BTreeMap<String, usize> = BTreeMap::new();
    let mut texts: Vec<String> = Vec::new();
    let mut body = Record::default();
    let mut scope_list = |body: &mut Record, list: &[String]| {
        body.number(list.len());
        for s in list {
            let id = *scope_ids.entry(s.clone()).or_insert_with(|| {
                scopes.push(s.clone());
                scopes.len() - 1
            });
            body.number(id);
        }
    };
    for c in &contexts.contexts {
        let clear = match c.clear_scopes {
            None => 0,
            Some(ClearAmount::TopN(_)) => 1,
            Some(ClearAmount::All) => 2,
        };
        body.number(
            usize::from(c.uses_backrefs) | usize::from(c.prototype.is_some()) << 1 | clear << 2,
        );
        if let Some(ClearAmount::TopN(n)) = c.clear_scopes {
            body.number(n);
        }
        scope_list(&mut body, &c.meta_scope);
        scope_list(&mut body, &c.meta_content_scope);
        if let Some(id) = c.prototype {
            body.context(own, id);
        }
        // syntect passes over an include that it could not resolve.
        let items: Vec<&Pattern> = c
            .patterns
            .iter()
            .filter(|p| matches!(p, Pattern::Match(_) | Pattern::Include(Reference::Direct(_))))
            .collect();
        body.number(items.len());
        for p in items {
            let m = match p {
                Pattern::Include(r) => {
                    body.number(0);
                    body.reference(own, r);
                    continue;
                }
                Pattern::Match(m) => m,
            };
            let (kind, targets) = match &m.operation {
                Operation::None => (0, None),
                Operation::Pop => (1, None),
                Operation::Push(refs) => (2, Some(refs)),
                Operation::Set(refs) => (3, Some(refs)),
            };
            body.number(
                1 | kind << 1
                    | usize::from(m.has_captures) << 3
                    | usize::from(m.captures.is_some()) << 4
                    | usize::from(m.with_prototype.is_some()) << 5,
            );
            let text = *text_ids.entry(m.regex.clone()).or_insert_with(|| {
                texts.push(m.regex.clone());
                texts.len() - 1
            });
            body.number(text);
            scope_list(&mut body, &m.scope);
            if let Some(captures) = &m.captures {
                body.number(captures.len());
                for (group, scopes) in captures {
                    body.number(*group);
                    scope_list(&mut body, scopes);
                }
            }
            if let Some(refs) = targets {
                body.number(refs.len());
                for r in refs {
                    body.reference(own, r);
                }
            }
            if let Some(r) = &m.with_prototype {
                body.reference(own, r);
            }
        }
    }
    let start = contexts.context_ids["__start"];
    assert_eq!(start.syntax, own);
    let mut out = Record::default();
    out.number(start.context);
    out.number(scopes.len());
    for s in &scopes {
        let list = atoms.of(s);
        out.number(list.len());
        for a in list {
            out.number(a as usize);
        }
    }
    out.number(texts.len());
    for t in &texts {
        out.number(t.len());
    }
    for t in &texts {
        out.out.extend_from_slice(t.as_bytes());
    }
    out.number(contexts.contexts.len());
    out.out.extend_from_slice(&body.out);
    out.out
}

fn pack(atoms: &[u32]) -> (u64, u64) {
    let mut words = [0_u64; 2];
    for (i, a) in atoms.iter().enumerate() {
        words[i / 4] |= u64::from(a + 1) << ((3 - i % 4) * 16);
    }
    (words[0], words[1])
}

/// The selectors of a theme in syntect's order, as rows of numbers.
fn theme(out: &mut String, name: &str, theme: &Theme, atoms: &Atoms) {
    let color = |c: syntect::highlighting::Color| {
        u32::from(c.r) << 16 | u32::from(c.g) << 8 | u32::from(c.b)
    };
    let scope_atoms = |s: &syntect::parsing::Scope| atoms.of(&s.build_string());
    let mut single = Vec::new();
    let mut multi = Vec::new();
    for item in &theme.scopes {
        let fore = item.style.foreground.map_or(NONE, color);
        let font = item.style.font_style.map_or(NONE, |f| {
            u32::from(f.contains(FontStyle::BOLD))
                | u32::from(f.contains(FontStyle::ITALIC)) << 1
                | u32::from(f.contains(FontStyle::UNDERLINE)) << 2
        });
        if fore == NONE && font == NONE {
            continue;
        }
        for sel in &item.scope.selectors {
            if let Some(scope) = sel.extract_single_scope() {
                single.push((scope_atoms(&scope), fore, font));
            } else {
                assert!(
                    sel.excludes.is_empty() && !sel.path.is_empty(),
                    "a selector with an exclusion needs support in theme.blood"
                );
                let path: Vec<_> = sel.path.as_slice().iter().map(&scope_atoms).collect();
                multi.push((path, fore, font));
            }
        }
    }
    single.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
    writeln!(
        out,
        "\npriv const {name}_TEXT: u32 = {}\n\n/// Selectors of one scope: the scope, its length, \
         color and font.\npriv const {name}_ONE: [(u64, u64, u32, u32, u32); {}] = [",
        color(theme.settings.foreground.expect("both themes have a text color")),
        single.len()
    )
    .unwrap();
    for (scope, fore, font) in &single {
        let (a, b) = pack(scope);
        writeln!(out, "    ({a}, {b}, {}, {fore}, {font}),", scope.len()).unwrap();
    }
    out.push_str("]\n");
    let rows: usize = multi.iter().map(|(path, _, _)| path.len()).sum();
    writeln!(
        out,
        "\n/// Selectors of several scopes, one row per scope: the scope, its length, and in the \
         last row\n/// of a selector its color and font. `last` is 1 in that row.\n\
         priv const {name}_PATH: [(u64, u64, u32, u32, u32, u32); {rows}] = ["
    )
    .unwrap();
    for (path, fore, font) in &multi {
        for (i, scope) in path.iter().enumerate() {
            let (a, b) = pack(scope);
            let last = u32::from(i + 1 == path.len());
            writeln!(out, "    ({a}, {b}, {}, {fore}, {font}, {last}),", scope.len()).unwrap();
        }
    }
    out.push_str("]\n");
}

fn bytes(out: &mut String, name: &str, doc: &str, data: &[u8]) {
    write!(out, "\n/// {doc}\npriv const {name}: [u8; {}] = b\"", data.len()).unwrap();
    for &b in data {
        match b {
            b'"' | b'\\' => {
                out.push('\\');
                out.push(b as char);
            }
            32..=126 => out.push(b as char),
            _ => write!(out, "\\x{b:02x}").unwrap(),
        }
    }
    out.push_str("\"\n");
}

fn main() {
    let set = load();
    let themes = two_face::theme::extra();
    let mocha = themes.get(EmbeddedThemeName::CatppuccinMocha);
    let latte = themes.get(EmbeddedThemeName::CatppuccinLatte);

    // Frequent atoms get small numbers.
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut count = |scope: &str| {
        for a in scope.trim().trim_end_matches('.').split('.') {
            *counts.entry(a.to_owned()).or_default() += 1;
        }
    };
    for t in [mocha, latte] {
        for sel in t.scopes.iter().flat_map(|item| &item.scope.selectors) {
            sel.path.as_slice().iter().for_each(|s| count(&s.build_string()));
        }
    }
    for s in &set.syntaxes {
        for c in &s.contexts().contexts {
            c.meta_scope.iter().chain(&c.meta_content_scope).for_each(|s| count(s));
            for p in &c.patterns {
                if let Pattern::Match(m) = p {
                    m.scope.iter().for_each(|s| count(s));
                    for (_, scopes) in m.captures.iter().flatten() {
                        scopes.iter().for_each(|s| count(s));
                    }
                }
            }
        }
    }
    let mut order: Vec<(&String, &usize)> = counts.iter().collect();
    order.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    let atoms = Atoms(order.iter().enumerate().map(|(i, (a, _))| ((*a).clone(), i as u32)).collect());

    let records: Vec<Vec<u8>> =
        set.syntaxes.iter().enumerate().map(|(i, s)| record(i, s, &atoms)).collect();
    let raw: usize = records.iter().map(Vec::len).sum();
    let mut packed = Vec::new();
    let mut places = Vec::new();
    for r in &records {
        places.push((packed.len(), r.len()));
        flate2::read::DeflateEncoder::new(&r[..], flate2::Compression::best())
            .read_to_end(&mut packed)
            .unwrap();
    }

    // A later syntax wins over an earlier one, and any extension wins over any name.
    let mut tokens: BTreeMap<String, usize> = BTreeMap::new();
    for (i, s) in set.syntaxes.iter().enumerate() {
        tokens.insert(s.name.to_ascii_lowercase(), i);
    }
    for (i, s) in set.syntaxes.iter().enumerate() {
        for e in &s.file_extensions {
            tokens.insert(e.to_ascii_lowercase(), i);
        }
    }
    let mut list = String::from("\n");
    for (token, i) in &tokens {
        assert!(!token.contains(['\t', '\n']));
        writeln!(list, "{token}\t{i}").unwrap();
    }

    let mut out = String::from(
        "// Generated by blood/oracle/rust-highlight (`export`) from two-face 0.5.3. Do not edit.\n\
         namespace highlight\n",
    );
    theme(&mut out, "MOCHA", mocha, &atoms);
    theme(&mut out, "LATTE", latte, &atoms);
    write!(
        out,
        "\n/// A line for each lower-case language token: the token, a tab, and the number of its \
         syntax.\npriv const TOKENS: str = r##\"{list}\"##\n\n\
         /// Where the record of each syntax starts in `RECORDS`, and its length when inflated.\n\
         priv const RECORD_PLACES: [(u32, u32); {}] = [\n",
        places.len()
    )
    .unwrap();
    for row in places.chunks(8) {
        let row: Vec<String> = row.iter().map(|(a, b)| format!("({a}, {b})")).collect();
        writeln!(out, "    {},", row.join(", ")).unwrap();
    }
    out.push_str("]\n");
    bytes(&mut out, "RECORDS", "The records, each one compressed with Deflate.", &packed);
    let path = std::env::args().nth(1).expect("usage: export OUTPUT.blood");
    std::fs::write(&path, out).unwrap();
    eprintln!(
        "{path}: {} syntaxes, {} atoms, {} tokens, {raw} bytes packed into {}",
        records.len(),
        atoms.0.len(),
        tokens.len(),
        packed.len()
    );
}

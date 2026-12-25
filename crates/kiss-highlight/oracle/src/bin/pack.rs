//! Writes `data/syntaxes.bin`: the linked syntaxes of `two-face`, the two themes of KISS, and the
//! Unicode tables of Oniguruma.
//!
//!     cargo run --release --bin pack -- ../data/syntaxes.bin
//!
//! `src/data.rs` and the `read` functions of the crate describe the reading side. Each syntax is
//! one record, compressed alone, so that each can be read alone. The output is the same on every
//! run.

use kiss_highlight_oracle::*;
use onig::{Regex, RegexOptions, Syntax as OnigSyntax};
use std::collections::{BTreeMap, HashMap};
use std::ffi::{c_int, c_void};
use syntect::highlighting::{Color, FontStyle, Theme};
use two_face::theme::EmbeddedThemeName;

/// Gives numbers to the names that scopes consist of, small ones to frequent names.
struct Atoms(HashMap<String, usize>);

fn atoms_of(scope: &str) -> impl Iterator<Item = &str> {
    let scope = scope.trim().trim_end_matches('.');
    scope.split('.').filter(|atom| !atom.is_empty())
}

#[derive(Default)]
struct Record(Vec<u8>);

impl Record {
    fn number(&mut self, mut v: usize) {
        while v >= 128 {
            self.0.push(v as u8 | 128);
            v >>= 7;
        }
        self.0.push(v as u8);
    }

    fn list<T>(&mut self, items: &[T], mut write: impl FnMut(&mut Self, &T)) {
        self.number(items.len());
        items.iter().for_each(|item| write(self, item));
    }

    fn scope(&mut self, scope: &str, atoms: &Atoms) {
        let list: Vec<usize> = atoms_of(scope).map(|a| atoms.0[a]).collect();
        assert!(list.len() <= 8, "a scope has at most eight names");
        self.list(&list, |r, a| r.number(*a));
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
        self.number(id.context * 2 + usize::from(id.syntax != own));
        if id.syntax != own {
            self.number(id.syntax);
        }
    }

    fn packed(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let options = zopfli::Options {
            iteration_count: 60.try_into().expect("60 is not zero"),
            ..zopfli::Options::default()
        };
        zopfli::compress(options, zopfli::Format::Deflate, &self.0[..], &mut out)
            .expect("a Vec takes all bytes");
        out
    }
}

/// Numbers strings in the order of their first use.
#[derive(Default)]
struct Strings {
    ids: BTreeMap<String, usize>,
    all: Vec<String>,
}

impl Strings {
    fn id(&mut self, s: &str) -> usize {
        *self.ids.entry(s.to_owned()).or_insert_with(|| {
            self.all.push(s.to_owned());
            self.all.len() - 1
        })
    }
}

fn syntax_record(own: usize, syntax: &Syntax, atoms: &Atoms) -> Record {
    let contexts = syntax.contexts();
    let mut scopes = Strings::default();
    let mut texts = Strings::default();
    let mut body = Record::default();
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
        body.list(&c.meta_scope, |r, s| r.number(scopes.id(s)));
        body.list(&c.meta_content_scope, |r, s| r.number(scopes.id(s)));
        if let Some(id) = c.prototype {
            body.context(own, id);
        }
        // syntect passes over an include that it could not resolve.
        let resolved = |p: &&Pattern| {
            matches!(
                p,
                Pattern::Match(_) | Pattern::Include(Reference::Direct(_))
            )
        };
        let items: Vec<&Pattern> = c.patterns.iter().filter(resolved).collect();
        body.list(&items, |r, item| {
            let m = match item {
                Pattern::Include(reference) => {
                    r.number(0);
                    return r.reference(own, reference);
                }
                Pattern::Match(m) => m,
            };
            let (kind, targets) = match &m.operation {
                Operation::None => (0, None),
                Operation::Pop => (1, None),
                Operation::Push(refs) => (2, Some(refs)),
                Operation::Set(refs) => (3, Some(refs)),
            };
            r.number(
                1 | kind << 1
                    | usize::from(m.has_captures) << 3
                    | usize::from(m.captures.is_some()) << 4
                    | usize::from(m.with_prototype.is_some()) << 5,
            );
            r.number(texts.id(&m.regex));
            r.list(&m.scope, |r, s| r.number(scopes.id(s)));
            if let Some(captures) = &m.captures {
                r.list(captures, |r, (group, list)| {
                    r.number(*group);
                    r.list(list, |r, s| r.number(scopes.id(s)));
                });
            }
            if let Some(refs) = targets {
                r.list(refs, |r, reference| r.reference(own, reference));
            }
            if let Some(reference) = &m.with_prototype {
                r.reference(own, reference);
            }
        });
    }
    let start = contexts.context_ids["__start"];
    assert_eq!(start.syntax, own);
    let mut out = Record::default();
    out.number(start.context);
    out.list(&scopes.all, |r, s| r.scope(s, atoms));
    out.list(&texts.all, |r, t| r.number(t.len()));
    texts
        .all
        .iter()
        .for_each(|t| out.0.extend_from_slice(t.as_bytes()));
    out.number(contexts.contexts.len());
    out.0.extend_from_slice(&body.0);
    out
}

/// The selectors of a theme in syntect's order: those of one scope first. Colors and fonts count
/// from one, and zero leaves the part of the style as it is.
fn theme_record(theme: &Theme, atoms: &Atoms) -> Record {
    let color = |c: Color| usize::from(c.r) << 16 | usize::from(c.g) << 8 | usize::from(c.b);
    let mut single = Vec::new();
    let mut multi = Vec::new();
    for item in &theme.scopes {
        let fore = item.style.foreground.map_or(0, |c| color(c) + 1);
        let font = item.style.font_style.map_or(0, |f| {
            let bold = usize::from(f.contains(FontStyle::BOLD));
            let italic = usize::from(f.contains(FontStyle::ITALIC));
            let underline = usize::from(f.contains(FontStyle::UNDERLINE));
            1 + (bold | italic << 1 | underline << 2)
        });
        if fore == 0 && font == 0 {
            continue;
        }
        for selector in &item.scope.selectors {
            if let Some(scope) = selector.extract_single_scope() {
                single.push((vec![scope.build_string()], fore, font));
            } else {
                assert!(
                    selector.excludes.is_empty() && !selector.path.is_empty(),
                    "a selector with an exclusion needs support in styles.rs"
                );
                let path = selector.path.as_slice().iter().map(|s| s.build_string());
                multi.push((path.collect(), fore, font));
            }
        }
    }
    single.sort_by_key(|(scopes, ..)| std::cmp::Reverse(atoms_of(&scopes[0]).count()));
    single.extend(multi);
    let mut out = Record::default();
    out.number(color(
        theme
            .settings
            .foreground
            .expect("both themes have a text color"),
    ));
    out.list(&single, |r, (scopes, fore, font)| {
        r.list(scopes, |r, s| r.scope(s, atoms));
        r.number(*fore);
        r.number(*font);
    });
    out
}

/// The names in `src/charset.rs`, in the same order.
const PROPERTIES: [&str; 23] = [
    "word", "digit", "space", "xdigit", "alpha", "print", "ascii", "l", "m", "n", "p", "s", "lu",
    "ll", "lt", "lo", "nl", "nd", "mn", "mc", "pc", "sm", "so",
];

/// The character properties and the case folding, both as Oniguruma itself reports them. Appends the
/// first bytes in UTF-8 of the characters with each property to the index, and returns the record
/// with the rest.
fn unicode(index: &mut Record) -> Record {
    let regexes = PROPERTIES.map(|p| {
        let pattern = format!("\\p{{{p}}}");
        Regex::with_options(
            &pattern,
            RegexOptions::REGEX_OPTION_NONE,
            OnigSyntax::default(),
        )
        .expect("Oniguruma knows every property in the list")
    });
    // Runs of characters with equal properties: the distance from the start of the run before, and
    // the class.
    let mut classes: Vec<usize> = Vec::new();
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut last_start = 0;
    let mut first_bytes = [[false; 256]; PROPERTIES.len()];
    for code in 0..0x11_0000 {
        let mut mask = 0;
        if let Some(c) = char::from_u32(code) {
            let mut buffer = [0; 4];
            let text = c.encode_utf8(&mut buffer);
            for (bit, regex) in regexes.iter().enumerate() {
                if regex.is_match(text) {
                    mask |= 1 << bit;
                    first_bytes[bit][usize::from(text.as_bytes()[0])] = true;
                }
            }
        }
        if runs.last().is_none_or(|&(_, class)| classes[class] != mask) {
            let class = classes.iter().position(|&c| c == mask).unwrap_or_else(|| {
                classes.push(mask);
                classes.len() - 1
            });
            runs.push((code as usize - last_start, class));
            last_start = code as usize;
        }
    }
    for bytes in first_bytes {
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for byte in (0..256).filter(|&byte| bytes[byte]) {
            match runs.last_mut() {
                Some((first, len)) if *first + *len == byte => *len += 1,
                _ => runs.push((byte, 1)),
            }
        }
        index.list(&runs, |r, &(first, len)| {
            r.number(first);
            r.number(len);
        });
    }
    assert!(classes.len() <= 256, "a class is a byte in `Unicode::runs`");
    let mut out = Record::default();
    out.list(&classes, |r, mask| r.number(*mask));
    out.list(&runs, |r, &(distance, class)| {
        r.number(distance);
        r.number(class);
    });

    let mut last_start = 0;
    out.list(&fold_runs(), |r, &[first, last, step, down]| {
        r.number(first - last_start);
        r.number(last - first);
        r.number(step);
        r.number(down);
        last_start = first;
    });
    out
}

/// Runs of letters that have a smaller letter in another case: first, last, step, and the distance
/// down to the smallest one.
fn fold_runs() -> Vec<[usize; 4]> {
    unsafe extern "C" fn fold(from: u32, to: *mut u32, len: c_int, arg: *mut c_void) -> c_int {
        if len == 1 {
            let pairs = unsafe { &mut *arg.cast::<Vec<(u32, u32)>>() };
            pairs.push((from, unsafe { *to }));
        }
        0
    }
    let mut pairs: Vec<(u32, u32)> = Vec::new();
    unsafe {
        let utf8 = &raw const onig_sys::OnigEncodingUTF8;
        let apply = (*utf8).apply_all_case_fold.expect("UTF-8 has case folding");
        apply(0, Some(fold), (&raw mut pairs).cast());
    }
    let mut key: BTreeMap<u32, u32> = BTreeMap::new();
    for _ in 0..4 {
        for &(a, b) in &pairs {
            let least = (*key.get(&a).unwrap_or(&a)).min(*key.get(&b).unwrap_or(&b));
            key.insert(a, least);
            key.insert(b, least);
        }
    }
    let mut folds: Vec<[usize; 4]> = Vec::new();
    for (&code, &least) in key.iter().filter(|(code, least)| code != least) {
        let (code, down) = (code as usize, (code - least) as usize);
        if let Some(run) = folds.last_mut()
            && run[3] == down
            && code - run[1] <= 2
            && (run[0] == run[1] || code - run[1] == run[2])
        {
            run[2] = code - run[1];
            run[1] = code;
        } else {
            folds.push([code, code, 1, down]);
        }
    }
    folds
}

fn main() {
    let path = std::env::args().nth(1).expect("usage: pack OUTPUT");
    let set = load();
    let themes = two_face::theme::extra();
    let themes = [
        EmbeddedThemeName::CatppuccinMocha,
        EmbeddedThemeName::CatppuccinLatte,
    ]
    .map(|name| themes.get(name));

    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut count = |scope: &str| {
        for atom in atoms_of(scope) {
            *counts.entry(atom.to_owned()).or_default() += 1;
        }
    };
    for selector in themes
        .iter()
        .flat_map(|t| &t.scopes)
        .flat_map(|item| &item.scope.selectors)
    {
        selector
            .path
            .as_slice()
            .iter()
            .for_each(|s| count(&s.build_string()));
    }
    for context in set.syntaxes.iter().flat_map(|s| s.contexts().contexts) {
        context
            .meta_scope
            .iter()
            .chain(&context.meta_content_scope)
            .for_each(|s| count(s));
        for pattern in &context.patterns {
            if let Pattern::Match(m) = pattern {
                let captures = m.captures.iter().flatten().flat_map(|(_, scopes)| scopes);
                m.scope.iter().chain(captures).for_each(|s| count(s));
            }
        }
    }
    let mut order: Vec<(String, usize)> = counts.into_iter().collect();
    order.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let atoms = Atoms(
        order
            .into_iter()
            .enumerate()
            .map(|(i, (atom, _))| (atom, i))
            .collect(),
    );

    let syntaxes = set.syntaxes.iter().enumerate();
    let mut records: Vec<Record> = syntaxes.map(|(i, s)| syntax_record(i, s, &atoms)).collect();
    records.extend(themes.map(|theme| theme_record(theme, &atoms)));
    let mut properties = Record::default();
    records.push(unicode(&mut properties));
    let packed: Vec<Vec<u8>> = records.iter().map(Record::packed).collect();

    // A later syntax wins over an earlier one, and any extension wins over any name.
    let mut languages: BTreeMap<String, usize> = BTreeMap::new();
    for (i, s) in set.syntaxes.iter().enumerate() {
        languages.insert(s.name.to_ascii_lowercase(), i);
    }
    for (i, s) in set.syntaxes.iter().enumerate() {
        for extension in &s.file_extensions {
            languages.insert(extension.to_ascii_lowercase(), i);
        }
    }

    let mut index = Record::default();
    let sizes: Vec<(usize, usize)> = packed
        .iter()
        .zip(&records)
        .map(|(p, r)| (p.len(), r.0.len()))
        .collect();
    index.list(&sizes, |r, &(packed, size)| {
        r.number(packed);
        r.number(size);
    });
    let languages: Vec<(String, usize)> = languages.into_iter().collect();
    index.list(&languages, |r, (name, syntax)| {
        r.number(*syntax);
        r.number(name.len());
        r.0.extend_from_slice(name.as_bytes());
    });
    index.0.extend_from_slice(&properties.0);
    let packed_index = index.packed();

    let mut out = Vec::new();
    for size in [packed_index.len(), index.0.len()] {
        out.extend_from_slice(&(size as u32).to_le_bytes());
    }
    out.extend_from_slice(&packed_index);
    packed.iter().for_each(|p| out.extend_from_slice(p));
    std::fs::write(&path, &out).expect("the output can be written");
    println!(
        "{path}: {} syntaxes, {} names in scopes, {} languages, {} bytes packed into {}",
        set.syntaxes.len(),
        atoms.0.len(),
        languages.len(),
        records.iter().map(|r| r.0.len()).sum::<usize>() + index.0.len(),
        out.len()
    );
}

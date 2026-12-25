//! Compares the reader of YAML headers with serde-saphyr, which defines the right answer: the same
//! keys, the same choice between valid and invalid, and the same error text.
//!
//! Known differences: serde-saphyr also refuses a header with 100 or more aliases when there are more
//! than ten for each anchor. And where a header has two faults, one of them a tab in the line after
//! `? # comment`, the other one can be reported.

use crate::coding::frontmatter::parse_frontmatter;

/// The reader of kiss 0.0.51.
fn reference(text: &str) -> Result<[String; 4], String> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Value {
        Text(String),
        Flag(bool),
        Other(serde::de::IgnoredAny),
    }
    type Keys = std::collections::HashMap<String, Value>;
    let options = serde_saphyr::options! { strict_booleans: true, with_snippet: false };
    let keys = match serde_saphyr::from_str_with_options::<Option<Keys>>(text, options.clone()) {
        Ok(keys) => keys.unwrap_or_default(),
        Err(error) => {
            serde_saphyr::from_str_with_options::<serde::de::IgnoredAny>(text, options)
                .map_err(|_| {
                    let error = error.to_string();
                    // For the limits of size and depth it also tells where an alias stands.
                    let end = if error.starts_with("budget") { error.find(" (defined") } else { None };
                    error[..end.unwrap_or(error.len())].to_owned()
                })?;
            Keys::new()
        }
    };
    let text = |key: &str| match keys.get(key) {
        Some(Value::Text(text)) => format!("{:?}", Some(text.trim_end_matches(['\n', '\r']))),
        _ => "None".to_owned(),
    };
    let flag = matches!(keys.get("disable-model-invocation"), Some(Value::Flag(true)));
    Ok([text("name"), text("description"), text("argument-hint"), flag.to_string()])
}

fn answer(text: &str) -> Result<[String; 4], String> {
    let keys = parse_frontmatter(text).map_err(|error| error.to_string())?;
    Ok([
        format!("{:?}", keys.name),
        format!("{:?}", keys.description),
        format!("{:?}", keys.argument_hint),
        keys.disable_model_invocation.to_string(),
    ])
}

/// The generator SplitMix64.
pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % limit as u64) as usize
    }

    pub fn pick(&mut self, from: &[&'static str]) -> &'static str {
        from[self.below(from.len())]
    }
}

const KEYS: &[&str] = &[
    "name", "description", "argument-hint", "disable-model-invocation", "allowed-tools", "model",
    "metadata", "license",
];

const SCALARS: &[&str] = &[
    "Review code", "it's fine", "\"quoted: text\"", "'single ''quoted'' text'",
    "\"tab\\there é \\x41\"", "5", "5.5", "1e3", "0x1F", "0X1F", "0o17", "0O17", "0b11", "0B1",
    "007", "08", "1_000", "+5", "-3", ".5", "1.", "-.inf", ".nan", "-.nan", "1e999", "-1e999",
    "true", "True", "tRue", "yes", "no", "on", "~", "null", "Null", "", "2024-01-01", "12:30",
    "a # comment", "a#b", "text with: colon", "http://x.example/a?b=c", "[a, b]", "[a, b",
    "{a: 1}", "{{ARGS}}", "{a: 1", "\"open", "'open", "\"bad \\q escape\"", "- dash", "-dash",
    "? what", "?what", ": colon", ":colon", "@mention", "`code`", "%percent", "&anchor text",
    "*alias", "!tag text", "!!str 5", "!!int 5", "!!int x", "!!int -x", "!!bool true",
    "!!bool yes", "!!float 5", "!!float x", "!!null x", "!!binary aGk=", "!!timestamp 2024-01-01",
    "!!seq x", "!!map x", "!!seq [a]", "!!map {a: b}", "!!seq {a: b}", "!!map [a]", "| x", "> x",
    "a, b, c", "<b>", "x | y", "$1 and $2", "\\d+", "\ttab", "trailing   ", "é中", "ends with:",
    "[file] [mode]", "<file> [mode]", "\"a\" b", "'a' b", "a\tb", "=", "<<", "&a x", "*a",
    "[&a x, *a]", "\u{7f}", "a\u{7}b", "0x", "0xg", "1__0", "_1", "1_", "1e5_0", "1_0.5", "+",
    "-", ".", "..", "...", "---", "infinity", "inf", "nan", "+.inf", ".INF", "!", "! x", "!!str",
    "!<tag:yaml.org,2002:str> 5", "!<x> y", "!<x", "!a!b c",
    "99999999999999999999", "-99999999999999999999",
    "999999999999999999999999999999999999999999999", "0xffffffffffffffffffffffffffffffffffff",
];

const BLOCKS: &[&str] = &[
    "|\n  line one\n  line two", ">\n  folded\n  text\n\n  para", "|-\n  kept\n", ">+\n  a\n\n",
    "|2\n    deep\n   less", ">-\n    a\n  b", "|\n line\n   more\n", ">\n", "|\nno indent",
    "\n  next line\n  and more", "first\n  second", "first\nsecond", "\n  - a\n  - b", "\n- a\n- b",
    "\n  k: v\n  l: [1, 2]", "\"two\n  lines\"", "'x\n\n  y'", "|\n\ttab", "\"a\\\n  b\"",
    ">\n  a\n   b\n  c\n\n\n  d", "|+\n\n\n", "|\n\n\n  x", "|1\n x\n", ">9\n x\n", "|0\n x",
    "|+2-\n  x", "\n  # comment\n  text", "text # comment\n  more", "\n  ? a\n  : b", "[a,\n  b]",
    "{a: b,\n  c: d}", "[a\n: b]", "&x\n  - *x", "&x [a, *y]", "\n  <<: {a: b}",
];

const ODD_KEYS: &[&str] = &[
    "~", "null", "\"null\"", "", "5", "0x5", "05", ".inf", ".nan", "true", "[a, b]", "{a: 1}",
    "[]", "{}", "!!int 5", "!!int x", "!!str 5", "!!str ~", "!!null x", "!!bool true",
    "!!float 1.5", "!!binary aGk=", "!own key", "! ~", "&k name2", "!<tag:yaml.org,2002:int> 7",
    "? - a\n  - b\n", "<<", "a b", "'name'", "\"name\"", "=", "\"<<\"", "{a: 1, a: 2}",
    "? name\n", "! name", "!!str name", "&k name", "\"5\"", "5.0", "!!timestamp x",
];

const VALUES: &[&str] = &[
    "x", "5", "", "{<<: x}", "{a: 1, a: 2}", "{a: 1, \"a\": 2}", "[{name: a}, {name: b}]", "[x]",
    "{name: merged, name2: 5}", "{~: 1, \"~\": 2}", "{name: 5}", "[{name: a}, [{description: b}]]",
    "{<<: {name: deep}}", "{<<: {name: deep}, name: own}", "{description: 5}", "[]", "{}", "~",
    "{5: a, 5: b}", "{5: a, \"5\": b}", "{true: a, true: b}", "{5.0: a, 5.0: b}",
    "{[a]: b, [a]: c}", "{{a: b}: c, {a: b}: d}", "{a: b, ? a}", "[{~: x}]", "[{[a]: x}]",
];

/// Pieces of YAML that a text can be made of without any order.
const PIECES: &[&str] = &[
    "name", "description", "disable-model-invocation", "true", "a", "b", "5", "~", "<<", ": ", ":",
    ": ", ": ", "\n", "\n", "\n", "\n  ", "\n  ", "\n    ", "\n ", " ", "  ", "\t", "- ", "-", "? ",
    "[", "]", "{", "}", ", ", ",", "\"", "'", "|", ">", "|-", ">+", "|2", "#", " # c", "&a ", "*a",
    "&b ", "*b ", "!t ", "!!str ", "!!int ", "!!map ", "!!seq ", "---", "...", "%YAML 1.2", "%TAG ! x", "\\",
    "\\n", "\\x41", "\\u00e9", "\\ud83d\\ude00", "\u{feff}", "\r\n", "\r", "é", "\u{85}", "\u{2028}", "=", "\0",
];

fn header(random: &mut Random) -> String {
    let mut lines = Vec::new();
    for _ in 0..random.below(5) {
        let key = random.pick(KEYS);
        let value = match random.below(10) {
            0 | 1 => random.pick(BLOCKS),
            2..=4 => random.pick(&SCALARS[..4]),
            _ => random.pick(SCALARS),
        };
        let space = random.pick(&[" ", " ", " ", " ", " ", " ", "", "  ", "\t"]);
        lines.push(format!("{key}:{space}{value}"));
    }
    if random.below(5) == 0 {
        let line = format!("{}: {}", random.pick(ODD_KEYS), random.pick(VALUES));
        lines.insert(random.below(lines.len() + 1), line);
    }
    if random.below(8) == 0 {
        let line = random.pick(&[
            "  indented: x", "no colon here", "# comment", "\"quoted key\": x", "- item",
            "base: &b {name: x}\ncopy: *b", "base: &b {name: x}\n<<: *b", "base: &b text\nname: *b",
            "%YAML 1.2", "...", "---", "--- x", "... x", "\tkey: x", "? complex\n: value",
            "1: one\ntrue: two\n~: three", "anchor: *missing", "a: b: c", "x: [a", "*missing",
            "<<: [{name: a}, {name: b, description: c}]", "<<: {name: a}\n<<: {name: b}", "",
        ]);
        lines.insert(random.below(lines.len() + 1), line.to_owned());
    }
    lines.join("\n")
}

fn text(random: &mut Random) -> String {
    let mut text = match random.below(3) {
        0 => (0..random.below(16)).map(|_| random.pick(PIECES)).collect(),
        _ => header(random),
    };
    if random.below(3) == 0 {
        for _ in 0..=random.below(3) {
            let places: Vec<usize> = text.char_indices().map(|(at, _)| at).chain([text.len()]).collect();
            let from = random.below(places.len());
            let to = (from + random.below(3)).min(places.len() - 1);
            text.replace_range(places[from]..places[to], random.pick(PIECES));
        }
    }
    text
}

/// Texts that stand for very much, or are very deep.
fn extremes() -> Vec<String> {
    let chain = |count: usize, item: &dyn Fn(usize) -> String| -> String {
        let lines = (1..count).map(|n| format!("a{n}: &a{n} {}\n", item(n - 1)));
        std::iter::once("a0: &a0 x\n".to_owned()).chain(lines).collect()
    };
    let mut texts = vec!["name: x\n".repeat(2), format!("name: {}", "x".repeat(100_000))];
    for depth in [62, 63, 64, 65, 66, 200, 300] {
        texts.push(format!("name: {}{}", "[".repeat(depth), "]".repeat(depth)));
        texts.push(format!("name: x\nb: {}x", "- ".repeat(depth)));
        texts.push(chain(depth, &|n| format!("[*a{n}]")));
        texts.push(chain(depth, &|n| format!("{{b: *a{n}}}")));
    }
    for depth in [5, 20, 100] {
        texts.push(chain(depth, &|n| format!("[*a{n}, *a{n}, *a{n}, *a{n}, *a{n}, *a{n}, *a{n}]")));
    }
    texts.push(chain(3_000, &|n| format!("[*a{n}]")));
    texts.push(format!("a: &a {{name: x}}\n<<: [{}]", "*a, ".repeat(99)));
    texts.push((0..2_000).map(|n| format!("k{n}: {n}\n")).collect());
    texts
}

pub fn check(count: usize, seed: u64) {
    let mut random = Random(seed);
    let (mut valid, mut with_keys, mut differences) = (0, 0, 0);
    let mut extremes = extremes().into_iter();
    for _ in 0..count {
        let text = extremes.next().unwrap_or_else(|| text(&mut random));
        let expected = reference(&text);
        let actual = answer(&text);
        valid += usize::from(expected.is_ok());
        with_keys += usize::from(matches!(&expected, Ok(keys) if keys[..3].iter().any(|key| key != "None")));
        if expected != actual {
            differences += 1;
            if differences <= 25 {
                let text: String = text.chars().take(400).collect();
                println!("DIFFERENT: {text:?}\n  serde-saphyr {expected:?}\n  kiss         {actual:?}");
            }
        }
    }
    println!("{count} headers, {valid} valid, {with_keys} with texts: {differences} differences");
    std::process::exit(i32::from(differences > 0));
}

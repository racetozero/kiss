//! Requests for the oracle, the same on every run.

use serde_json::{Value, json};

pub struct Rng(pub u64);

impl Rng {
    pub fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % bound as u64) as usize
    }

    pub fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.below(from.len())]
    }
}

pub fn requests(kind: &str) -> Vec<Value> {
    match kind {
        "diff" => diffs(),
        "edit" => edits(),
        "truncate" => truncations(),
        "regex" => crate::regexes::requests(),
        "glob" => crate::trees::globs(),
        "trees" => crate::trees::requests(),
        "real" => crate::trees::real(),
        "schema" => crate::schemas::requests(),
        other => panic!("unknown kind {other}"),
    }
}

fn text_of(lines: &[String], trailing_newline: bool) -> String {
    let mut out = lines.join("\n");
    if trailing_newline && !lines.is_empty() {
        out.push('\n');
    }
    out
}

fn mutate(rng: &mut Rng, lines: &[String], words: &[&str], edits: usize) -> Vec<String> {
    let mut out = lines.to_vec();
    for _ in 0..edits {
        match rng.below(4) {
            0 if !out.is_empty() => {
                let at = rng.below(out.len());
                out.remove(at);
            }
            1 => {
                let at = rng.below(out.len() + 1);
                out.insert(at, rng.pick(words).to_string());
            }
            2 if !out.is_empty() => {
                let at = rng.below(out.len());
                out[at] = rng.pick(words).to_string();
            }
            _ if out.len() > 2 => {
                let from = rng.below(out.len());
                let line = out.remove(from);
                let to = rng.below(out.len() + 1);
                out.insert(to, line);
            }
            _ => {}
        }
    }
    out
}

/// Small texts over a small alphabet, then large ones that reach the record reduction, the front
/// anchors, the exact small side and the cost limits of the Myers search.
fn diffs() -> Vec<Value> {
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    let words = ["a", "b", "c", "d", "e", "f", "g", "h", "{", "}", "", "    x"];
    let mut out = Vec::new();
    let mut push = |old: String, new: String| out.push(json!({"op": "diff", "old": old, "new": new}));
    for (old, new) in [
        ("", ""),
        ("", "a\nb\n"),
        ("a\nb\n", ""),
        ("a\nb", "a\nb\n"),
        ("same\ntext\n", "same\ntext\n"),
        ("a\r\nb\rc\n", "a\nb\rc\r"),
        ("\r\r\n\n\r", "\n\r\n\r\r"),
    ] {
        push(old.into(), new.into());
    }
    for _ in 0..1500 {
        let some = 2 + rng.below(words.len() - 1);
        let words = &words[..some];
        let old: Vec<String> = (0..rng.below(40)).map(|_| rng.pick(words).to_string()).collect();
        let edits = 1 + rng.below(6);
        let new = mutate(&mut rng, &old, words, edits);
        let (old_ends, new_ends) = (rng.below(5) != 0, rng.below(5) != 0);
        push(text_of(&old, old_ends), text_of(&new, new_ends));
    }
    for case in 0..240 {
        let n = 150 + rng.below(1850);
        let old: Vec<String> = match case % 4 {
            0 => (0..n).map(|i| format!("line {i}")).collect(),
            1 => (0..n).map(|i| format!("fn f{}() {{}}", i % 17)).collect(),
            2 => (0..n).map(|_| rng.pick(&words[..4]).to_string()).collect(),
            _ => (0..n)
                .map(|i| if i % 3 == 0 { "}".into() } else { format!("stmt {}", rng.below(50)) })
                .collect(),
        };
        let mut new: Vec<String> = match case % 7 {
            0 => {
                let edits = 3 + rng.below(20);
                mutate(&mut rng, &old, &words, edits)
            }
            1 => {
                let head = 100 + rng.below(1400);
                (0..head).map(|i| format!("new header {i}")).chain(old.iter().cloned()).collect()
            }
            2 => {
                let tail = 100 + rng.below(2900);
                old.iter().cloned().chain((0..tail).map(|i| format!("appended {i}"))).collect()
            }
            3 => old
                .iter()
                .map(|line| if rng.below(2) == 0 { format!("{line} changed") } else { line.clone() })
                .collect(),
            4 => (0..n).map(|i| format!("unrelated {}", i * 7)).collect(),
            5 => (0..600 + rng.below(900)).map(|_| rng.pick(&words[..5]).to_string()).collect(),
            _ => {
                let from = rng.below(old.len() - 60);
                let mut part = old[from..from + 1 + rng.below(60)].to_vec();
                part.insert(rng.below(part.len()), "extra".into());
                part
            }
        };
        if case % 5 == 0 && !new.is_empty() {
            let last = new.len() - 1;
            new[0] = "different first".into();
            new[last] = "different last".into();
        }
        push(text_of(&old, true), text_of(&new, true));
    }
    out
}

/// File texts with mixed line endings, and edits that hit, miss, repeat and overlap.
fn edits() -> Vec<Value> {
    let mut rng = Rng(0x1234_5678_9abc_def1);
    let words = ["alpha", "beta", "gamma", "x", "é", "", "fn main() {", "}", "日本"];
    let endings = ["\n", "\r\n", "\r", "\n"];
    let mut out = Vec::new();
    for case in 0..2500 {
        let mut raw = String::new();
        if rng.below(6) == 0 {
            raw.push('\u{feff}');
        }
        let ending = *rng.pick(&endings);
        for _ in 0..1 + rng.below(14) {
            raw.push_str(rng.pick(&words));
            if rng.below(3) == 0 {
                raw.push_str(&format!(" {}", rng.below(90)));
            }
            raw.push_str(if case % 3 == 0 { *rng.pick(&endings) } else { ending });
        }
        if rng.below(4) == 0 {
            raw.push_str("tail");
        }
        let chars: Vec<char> = raw.trim_start_matches('\u{feff}').chars().collect();
        let mut list = Vec::new();
        for _ in 0..1 + rng.below(3) {
            let old: String = if rng.below(8) == 0 {
                "absent".into()
            } else {
                let from = rng.below(chars.len());
                let to = (from + 1 + rng.below(12)).min(chars.len());
                let piece: String = chars[from..to].iter().collect();
                if rng.below(2) == 0 { piece.replace("\r\n", "\n").replace('\r', "\n") } else { piece }
            };
            let new = match rng.below(5) {
                0 => String::new(),
                1 => "one\ntwo".into(),
                2 => "one\r\ntwo\r\n".into(),
                3 => format!("{old}\n"),
                _ => "\nnew".into(),
            };
            list.push(json!({"oldText": old, "newText": new}));
        }
        let args = match rng.below(12) {
            0 => json!({"path": "f.txt", "oldText": list[0]["oldText"], "newText": list[0]["newText"]}),
            1 => json!({"path": "f.txt", "edits": Value::from(list).to_string()}),
            2 => json!({"path": "f.txt", "edits": [], "oldText": "x"}),
            3 => json!({"path": "f.txt", "edits": [{"oldText": list[0]["oldText"]}, 5]}),
            _ => json!({"path": "f.txt", "edits": list}),
        };
        out.push(json!({"op": "edit", "raw": raw, "args": args}));
    }
    out
}

fn truncations() -> Vec<Value> {
    let mut rng = Rng(0x0dd0_beef_cafe_1111);
    let words = ["a", "bb", "", "  ", "é", "日本語", "long line of text", "\t", "\u{a0}", "🎉"];
    (0..1500)
        .map(|_| {
            let bits = 1 + rng.below(40);
            let mut text = String::new();
            for _ in 0..rng.below(12) {
                for _ in 0..rng.below(4) {
                    text.push_str(rng.pick(&words));
                }
                if rng.below(5) != 0 {
                    text.push('\n');
                }
            }
            json!({
                "op": "truncate",
                "text": text,
                "lines": rng.below(12),
                "bytes": rng.below(60),
                "size": rng.below(1 << bits),
            })
        })
        .collect()
}

//! Requests for the regular expression engine: the patterns in `patterns.txt`, layouts of error
//! texts, limits, and random patterns made of pieces of the syntax.

use crate::generate::Rng;
use serde_json::{Value, json};

/// Lines that the patterns meet at their edges, and lines of real source files.
fn haystacks() -> Vec<String> {
    let mut out: Vec<Vec<u8>> = [
        "", "a", "b", "z", "A", "K", "\u{212a}", "s", "ſ", "ß", "straße", "STRASSE", "σ", "ς", "Σ",
        " ", "\t", "\r", "\n", "\r\n", "a\n", "a\r", "a\r\n", "\na", "a\nb", "a b", "ab", "aab",
        "abab", "aaaaaaaaaa", "needle", "a needle in", "needle\n", "Needle", "fn main() {",
        "    fn x", "affn", "fnx", "é", "éa", "aé", " é ", "日本語", "a日b", "٣٤", "1234-56-78",
        "x = 1;", "let mut é = \"q\";", "// TODO: x", "#[test]", "a-b_c", "~&|", "\u{a0}",
        "\u{2028}", "e\u{301}", "🎉", "foo", "foobar", "xbazx", "'a\\'b'", "http://x.y/z?q",
        "HashMap", "std::vec::Vec", "\0", "a\0b", "\u{7f}", "\u{e000}", "\u{10ffff}", "Дa", "ひ",
        "\x07\x0c\t\n\r\x0b", "[]", "{", "}",
    ]
    .iter()
    .map(|text| text.as_bytes().to_vec())
    .collect();
    out.extend([
        b"\xff".to_vec(),
        b"a\xff".to_vec(),
        b"\xffa".to_vec(),
        b"a\xffb".to_vec(),
        b"\xc3".to_vec(),
        b"a\xc3".to_vec(),
        b"\xc3\xa9\xa9".to_vec(),
        b"\xa9a".to_vec(),
        b"a\x80".to_vec(),
        b"\xed\xa0\x80".to_vec(),
        b"\xf0\x9f\x8e".to_vec(),
        b"needle \xfe\n".to_vec(),
        b"\xe3\x81 fn \xc3\x28".to_vec(),
    ]);
    for (source, step) in [
        (include_str!("generate.rs"), 23),
        (include_str!("../../../../crates/kiss-coding/src/tools/grep.rs"), 29),
        (include_str!("../../../../README.md"), 17),
        (include_str!("../../../../crates/kiss-tui/src/lib.rs"), 7),
    ] {
        out.extend(source.lines().step_by(step).map(|line| line.as_bytes().to_vec()));
    }
    out.iter()
        .map(|bytes| bytes.iter().map(|b| format!("{b:02x}")).collect())
        .collect()
}

pub fn requests() -> Vec<Value> {
    let mut rng = Rng(0x7e57_ab1e_5eed_0001);
    let hay = haystacks();
    let mut out = Vec::new();
    for pattern in include_str!("patterns.txt").lines() {
        for flags in 0..4 {
            out.push(json!({
                "op": "regex", "pattern": pattern, "ignoreCase": flags & 1 == 1, "literal": flags & 2 == 2, "hay": hay,
            }));
        }
    }
    for pattern in [
        "",
        "a\n(",
        "(\na",
        "(?x)\n a # b\n ( c\n",
        "(?P<a>x)\n(?P<a>y)",
        "[\n\n",
        "a\r\n(\r\nb\n",
        "x{\n1,\n0}",
        "(?x)(?P<q>a)\n\n\n\n\n\n\n\n\n(?P<q>b)\n",
        "a\u{0}b",
        "é(",
        "日本(語[",
        "(?P<日本>a)(?P<日本>b)",
        "\n(?P<x>a)(?P<x>\nb)\n",
    ] {
        out.push(json!({"op": "regex", "pattern": pattern, "hay": hay}));
    }
    // Deep nesting stops at a limit, and huge automata stop at a size.
    for depth in [83, 124, 125, 249, 250, 251, 5000] {
        for pattern in [
            format!("{}a{}", "(".repeat(depth), ")".repeat(depth)),
            format!("{}a{}", "[".repeat(depth), "]".repeat(depth)),
            format!("{}a{}", "[b".repeat(depth), "]".repeat(depth)),
            format!("{}a{}", "(b|".repeat(depth), ")".repeat(depth)),
            format!("a{}", "+".repeat(depth)),
        ] {
            out.push(json!({"op": "regex", "pattern": pattern, "hay": ["61"]}));
        }
    }
    for pattern in [
        "(?:a{1000}){1000}{1000}",
        "(?:\\w{1000}){1000}",
        "a{1000}",
        "(?:ab){700}",
        "[a-c]{3000}x",
        "\\w{1000}",
    ] {
        out.push(json!({"op": "regex", "pattern": pattern, "hay": ["61", "61".repeat(1500)]}));
    }
    let pieces = [
        "a", "b", "c", "é", "n", "-", " ", "\n", "#", "1", "2", ",", ".", "^", "$", "|", "(", ")",
        "(?:", "(?i)", "(?i:", "(?x)", "(?m)", "(?s)", "(?-u)", "(?-u:", "(?R)", "(?mR)", "[", "]",
        "[^", "&&", "--", "~~", "a-z", "0-9", "[:alpha:]", "[:^space:]", "*", "+", "?", "{", "}",
        "{2}", "{1,3}", "{2,}", "\\", "\\w", "\\W", "\\d", "\\s", "\\S", "\\b", "\\B",
        "\\b{start}", "\\b{end-half}", "\\<", "\\>", "\\A", "\\z", "\\pL", "\\p{Lu}",
        "\\P{Greek}", "\\x61", "\\xff", "\\x{e9}", "\\n", "\\r", "\\t", "\\.", "\\]", "fn", "日",
    ];
    for _ in 0..12000 {
        let count = 1 + rng.below(9);
        let pattern: String = (0..count).map(|_| *rng.pick(&pieces)).collect();
        out.push(json!({
            "op": "regex", "pattern": pattern, "ignoreCase": rng.below(4) == 0, "hay": hay[..90],
        }));
    }
    out
}

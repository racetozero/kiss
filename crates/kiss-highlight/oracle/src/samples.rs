//! Code to highlight: the samples in `samples.txt`, edge cases, and random damage to both.

/// A language and the code in it.
pub type Sample = (String, String);

/// The samples of the file, then the edge cases.
pub fn samples() -> Vec<Sample> {
    let text = include_str!("../samples.txt");
    let mut all: Vec<Sample> = Vec::new();
    for line in text.lines() {
        if let Some(language) = line.strip_prefix("%%% ") {
            all.push((language.to_owned(), String::new()));
        } else if let Some(last) = all.last_mut() {
            last.1.push_str(line);
            last.1.push('\n');
        }
    }
    let rust = all[0].1.clone();
    let returns: Vec<Sample> = [
        "rust", "python", "bat", "html", "php", "yaml", "markdown", "bash",
    ]
    .into_iter()
    .map(|language| {
        let sample = all
            .iter()
            .find(|(l, _)| l == language)
            .expect("the file has it");
        (language.to_owned(), sample.1.replace('\n', "\r\n"))
    })
    .collect();
    let mut add = |language: &str, code: String| all.push((language.to_owned(), code));

    // Lookup: any case, names with spaces, names of hidden syntaxes, nothing.
    for language in [
        "RUST",
        "Rust",
        "C++",
        "objective-c",
        "Plain Text",
        "regular expressions (python)",
        "",
        "\n",
        "a\tb",
    ] {
        add(language, rust.clone());
    }
    // Text that is empty or only newlines, and trailing newlines.
    for code in [
        "",
        "\n",
        "\n\n\n",
        "fn f() {}",
        "fn f() {}\n\n\n",
        "\n\nfn f() {}",
    ] {
        add("rust", code.to_owned());
    }
    // Carriage returns stay in the text.
    for (language, code) in returns {
        add(&language, code);
    }
    // Strings and comments that never end.
    for (language, code) in [
        ("rust", "let s = \"open\nstill open\n/* never\n"),
        ("python", "x = \"\"\"open\nstill\n'''\nf'{a"),
        ("javascript", "let t = `a ${b\n + `c ${\n/* x\n"),
        ("c", "char *s = \"open\nint x; /* open\nint y;"),
        ("bash", "cat <<EOF\nno end $x\n\"open\n$(ls\n"),
        ("ruby", "x = <<~A + %w(\n a #{b\n"),
        ("php", "<?php $x = \"a {$b\n<<<EOT\n x"),
        ("perl", "my $x = <<'A';\nraw\n q{ {nested}\n"),
        ("html", "<div class=\"open\n<script>let a = '\n</div"),
        ("markdown", "```rust\nfn main() {\n\n    *x\n"),
        ("sql", "SELECT 'open\nFROM x /* c\n"),
        ("css", "a { color: red; b: url(\"x\n@media (\n"),
        ("lua", "x = [==[ open ]]\n --[[ c\n"),
        ("latex", "\\begin{verbatim}\n$x\n\\begin{equation}\n"),
    ] {
        add(language, code.to_owned());
    }
    // Wide characters, combining marks, case folding, and separators that are not newlines.
    let wide = "// é ß ẞ ſ K İ ı 日本語 \u{1F600} e\u{301} \u{a0}\u{2028}\u{85}\u{3000}\n\
                let naïve_变量 = \"Ωmega ﬁrst ﬀ ﬆ\"; ſelect ﬁrst STRAßE\n\u{feff}x\u{200d}y\u{202e}z\n";
    for language in [
        "rust",
        "javascript",
        "python",
        "sql",
        "go",
        "swift",
        "yaml",
        "css",
        "julia",
        "cs",
        "html",
        "php",
    ] {
        add(language, wide.to_owned());
    }
    // Control characters and escape sequences pass through.
    add(
        "rust",
        "let a = \"\u{1b}[31m\u{7}\u{b}\u{c}\u{1}\u{7f}\";\n".to_owned(),
    );
    add("bash", "echo -e '\u{1b}[0m'\u{8}\n".to_owned());
    // Long lines, up to the limit and past it.
    for n in [4000, 4096, 4097] {
        add("javascript", format!("x={}\n", "a,".repeat(n / 2 - 1)));
        add("json", format!("\"{}\"", "\\n".repeat(n / 2 - 1)));
        add("rust", "x".repeat(n));
        add("txt", "é".repeat(n / 2));
    }
    for (language, unit) in [
        ("javascript", "f(a[1],{b:`c${d}`});"),
        ("css", "a{b:c}"),
        ("html", "<b x='y'>z</b>"),
        ("python", "f'{a}'+[b],"),
    ] {
        add(language, unit.repeat(4096 / unit.len()));
    }
    // More contexts than syntect pushes, on one line and over several.
    for depth in [50, 98, 99, 100, 101, 150, 400] {
        for (language, open, close) in [
            ("json", "[", "]"),
            ("json", "{\"a\":[", "]}"),
            ("javascript", "(", ")"),
            ("javascript", "`${", "}`"),
            ("rust", "{(", ")}"),
            ("python", "[(", ")]"),
            ("clojure", "(a ", ")"),
            ("scss", "a{", "}"),
        ] {
            let (opens, closes) = (open.repeat(depth), close.repeat(depth));
            add(
                language,
                format!("{opens}1, \"x\"{closes} + 2; // c\nnext({{1}});"),
            );
            let opens = format!("{open}\n").repeat(depth);
            let closes = format!("\n{close}").repeat(depth);
            add(language, format!("{opens}1{closes}\nx"));
        }
    }
    // Patterns with nested repetition, where Oniguruma gives up after ten million steps.
    for n in [10, 20, 40, 80] {
        add(
            "yaml",
            format!("{}: {}\n", "a ".repeat(n), "'b' ".repeat(n)),
        );
        add(
            "php",
            format!("<?php /**{}x */ $a = \"{}\n", " ".repeat(n), "a".repeat(n)),
        );
        add(
            "typescript",
            format!("const f = {}(a{}) => 1\n", " ".repeat(n), "(".repeat(n)),
        );
        add("bash", format!("{}{}\n", "a".repeat(n), "\\ ".repeat(n)));
    }
    // The limits on the whole text.
    add("txt", "a\n".repeat(10_000));
    add("txt", "a\n".repeat(10_001));
    add("json", "[1, 2]\n".repeat(9_999));
    add("txt", format!("{}\n", "a".repeat(200)).repeat(2_609));
    all
}

/// A small generator of pseudo-random numbers (xorshift), so that a seed always gives the same
/// cases.
pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 33) as usize % limit.max(1)
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }

    fn place(&mut self, text: &str) -> usize {
        let mut at = self.below(text.len() + 1);
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        at
    }
}

/// Pieces that open, close or confuse contexts.
const PIECES: [&str; 64] = [
    "\"",
    "'",
    "`",
    "(",
    ")",
    "[",
    "]",
    "{",
    "}",
    "<",
    ">",
    "/*",
    "*/",
    "//",
    "#",
    "<!--",
    "-->",
    "<?php",
    "?>",
    "<%",
    "%>",
    "${",
    "#{",
    "{{",
    "}}",
    "\\",
    "\n",
    "\n\n",
    " ",
    "\t",
    "\r",
    ";",
    ":",
    ",",
    "=",
    "=>",
    "->",
    "|",
    "&",
    "$",
    "@",
    "%",
    "~",
    "^",
    "!",
    "0",
    "0x1F",
    "1.5e3",
    "a",
    "_x",
    "é",
    "ß",
    "日",
    "\u{1F600}",
    "\u{301}",
    "\0",
    "\u{b}",
    "<<EOF",
    "EOF",
    "\"\"\"",
    "---",
    "```",
    "<script>",
    "end",
];

/// Damages a sample, or makes one of random pieces.
pub fn damaged(random: &mut Random, samples: &[Sample], languages: &[String]) -> Sample {
    let (language, code) = random.pick(samples);
    let mut code: String = code.chars().take(3_000).collect();
    let mut language = language.clone();
    match random.below(4) {
        0 => language = random.pick(languages).clone(),
        1 => {
            language = random.pick(languages).clone();
            let count = random.below(120);
            code = (0..count).map(|_| *random.pick(&PIECES)).collect();
        }
        _ => {}
    }
    for _ in 0..1 + random.below(12) {
        let at = random.place(&code);
        match random.below(6) {
            0 => {
                let end = random.place(&code);
                code.replace_range(
                    at.min(end)..at.max(end).min(floor(&code, at.min(end) + 40)),
                    "",
                );
            }
            1 => {
                let end = floor(&code, at + random.below(60));
                let copy = code[at..end].to_owned();
                let to = random.place(&code);
                code.insert_str(to, &copy);
            }
            2 => {
                let other = &random.pick(samples).1;
                let from = floor(other, random.below(other.len() + 1));
                let end = floor(other, from + random.below(80));
                code.insert_str(at, &other[from..end]);
            }
            _ => {
                let piece = random.pick(&PIECES);
                let times = if random.below(8) == 0 {
                    1 + random.below(40)
                } else {
                    1
                };
                code.insert_str(at, &piece.repeat(times));
            }
        }
    }
    (language, code)
}

fn floor(text: &str, at: usize) -> usize {
    text.floor_char_boundary(at.min(text.len()))
}

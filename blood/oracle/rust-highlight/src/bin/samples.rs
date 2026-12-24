//! Turns `samples.txt` and the edge cases below into the file that `render` reads.
//!
//!     samples samples.txt > build/samples.bin
//!     samples --lines samples.txt > build/lines.bin    only the lines, for `spans`

use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = args.last().expect("usage: samples [--lines] samples.txt");
    let text = std::fs::read_to_string(path).expect("the samples are readable UTF-8");
    let mut all: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        if let Some(language) = line.strip_prefix("%%% ") {
            all.push((language.to_owned(), String::new()));
        } else if let Some(last) = all.last_mut() {
            last.1.push_str(line);
            last.1.push('\n');
        }
    }
    let from_file = all.len();
    let rust = all[0].1.clone();
    let mut add = |language: &str, code: String| all.push((language.to_owned(), code));

    // Lookup: any case, names with spaces, names of hidden syntaxes, nothing.
    for language in ["RUST", "Rust", "C++", "objective-c", "Plain Text", "regular expressions (python)", "", "\n", "a\tb"] {
        add(language, rust.clone());
    }
    // Text that is empty or only newlines, and trailing newlines.
    for code in ["", "\n", "\n\n\n", "fn f() {}", "fn f() {}\n\n\n", "\n\nfn f() {}"] {
        add("rust", code.to_owned());
    }
    // Carriage returns stay in the text.
    for language in ["rust", "python", "bat", "html", "php", "yaml", "markdown", "bash"] {
        let code = all_code(&text, language).replace('\n', "\r\n");
        add(language, code);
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
    for language in ["rust", "javascript", "python", "sql", "go", "swift", "yaml", "css", "julia", "cs", "html", "php"] {
        add(language, wide.to_owned());
    }
    // Control characters and escape sequences pass through.
    add("rust", "let a = \"\u{1b}[31m\u{7}\u{b}\u{c}\u{1}\u{7f}\";\n".to_owned());
    add("bash", "echo -e '\u{1b}[0m'\u{8}\n".to_owned());
    // Long lines, up to the limit and past it.
    for n in [4000, 4096, 4097] {
        add("javascript", format!("x={}\n", "a,".repeat(n / 2 - 1)));
        add("json", format!("\"{}\"", "\\n".repeat(n / 2 - 1)));
        add("rust", "x".repeat(n));
        add("txt", "é".repeat(n / 2));
    }
    for (language, unit) in [("javascript", "f(a[1],{b:`c${d}`});"), ("css", "a{b:c}"), ("html", "<b x='y'>z</b>"), ("python", "f'{a}'+[b],")] {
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
            add(language, format!("{}1, \"x\"{} + 2; // c\nnext({{1}});", open.repeat(depth), close.repeat(depth)));
            add(language, format!("{}1{}\nx", format!("{open}\n").repeat(depth), format!("\n{close}").repeat(depth)));
        }
    }
    // Patterns with nested repetition, where Oniguruma gives up after ten million steps.
    for n in [10, 20, 40, 80] {
        add("yaml", format!("{}: {}\n", "a ".repeat(n), "'b' ".repeat(n)));
        add("php", format!("<?php /**{}x */ $a = \"{}\n", " ".repeat(n), "a".repeat(n)));
        add("typescript", format!("const f = {}(a{}) => 1\n", " ".repeat(n), "(".repeat(n)));
        add("bash", format!("{}{}\n", "a".repeat(n), "\\ ".repeat(n)));
    }
    // The limits on the whole text.
    add("txt", "a\n".repeat(10_000));
    add("txt", "a\n".repeat(10_001));
    add("json", "[1, 2]\n".repeat(9_999));
    add("txt", format!("{}\n", "a".repeat(200)).repeat(2_609));

    let mut out = std::io::stdout().lock();
    if args[0] == "--lines" {
        let lines: std::collections::BTreeSet<&str> =
            all.iter().flat_map(|(_, code)| code.split_inclusive('\n')).filter(|l| l.len() < 300).collect();
        for line in lines {
            out.write_all(format!("{line}\0").as_bytes()).unwrap();
        }
        return;
    }
    for (language, code) in &all {
        out.write_all(format!("{language}\0{code}\0").as_bytes()).unwrap();
    }
    eprintln!("{} samples, {from_file} from the file", all.len());
}

/// The first sample of `language` in the file.
fn all_code(text: &str, language: &str) -> String {
    let (_, rest) = text.split_once(&format!("%%% {language}\n")).expect("the file has this language");
    rest.split("\n%%% ").next().unwrap_or_default().to_owned()
}

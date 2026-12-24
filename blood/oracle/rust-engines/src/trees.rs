//! Requests for globs and for the search tools. `trees` builds small random trees with nested
//! ignore files below `$ENGINES_WORK`; `real` searches the directories in `$ENGINES_TREES`.

use crate::generate::Rng;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

const GLOB_PIECES: [&str; 40] = [
    "*", "**", "**/", "/**", "/**/", "?", "/", "a", "b", "ab", ".rs", ".", "src", "é", "日", "[ab]",
    "[!a]", "[^b/]", "[a-c]", "[a-é]", "[é-ü]", "[]a]", "[a-]", "[-a]", "[+-0]", "[/]", "[[:alpha:]]", "[[:nope:]]",
    "[[:alpha:]x]", "[", "]", "{a,b}", "{a,{b,**/c}}", "{", "}", ",", "{,a}", "{}", "\\", "\\*",
];

const GLOB_PATHS: [&str; 34] = [
    "", "a", "b", "c", "ab", "ba", "a.rs", ".rs", "b.rs", "a/b", "b/a", "a/b/c", "a/a.rs", "src/a.rs", "src/b/a.rs",
    "src/b/c/ab.rs", "é", "éa", "a/é.rs", "日", "日/a", "[", "]", "[a", "a]", "{", "}", "a,b", "*", "a*", "\\", "-", "a-",
    "x/y/z/w/v/u/t/s/r/q/p/o/n/m/l/k/j/i/h/g/f/e/d/c/b/a/x/y/z/w/v/u/t/s/r/q/p/o/n/m/l/k/j/i/a.rs",
];

pub fn globs() -> Vec<Value> {
    let mut rng = Rng(0x6c0b_5e7d_0000_0007);
    let mut out = Vec::new();
    let fixed = [
        "", "**", "**/", "**/**", "**/*", "*.rs", "**/*.rs", "src/**/*.rs", "src/**", "a**b", "a/**b", "**a", "/a", "a//b",
        "{a,b}/{c,d}", "{**/a,b}.rs", "a{b,c", "a}", "[b-a]", "[é-a]", "a\\", "a\\/b", "**/[", "[a-z", "[[:alnum:]]*", "[[:x",
        "{{{{a}}}}", "?????", "a/*/c", "x/**/y/**/z/**/a.rs", "**/x/*/*/*/*/*/*/*/*/*/*/*/*/*/*/*/*/*/*/*/*/*/*/*/*/**/a.rs",
        "{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}{a,b}",
    ];
    let mut push = |glob: String| {
        for literal in [false, true] {
            out.push(json!({"op": "glob", "glob": glob, "literal": literal, "paths": GLOB_PATHS[..]}));
        }
    };
    fixed.iter().for_each(|glob| push(glob.to_string()));
    push("{".repeat(100) + "a" + &"}".repeat(100));
    push("{".repeat(101) + "a" + &"}".repeat(101));
    for _ in 0..6000 {
        let count = 1 + rng.below(6);
        push((0..count).map(|_| *rng.pick(&GLOB_PIECES)).collect());
    }
    out
}

const NAMES: [&str; 26] = [
    "a.rs", "b.rs", "a.txt", "b.txt", "main.js", "lib", "src", "target", "out.log", ".env", ".hidden.rs", "é.txt",
    "with space.txt", "x~", "Makefile", "foo", "foo.bar.rs", "README.md", "a-b", "a", "build", ".cfg", "test", "#x", "!y",
    "tail ",
];

const DIRS: [&str; 12] = ["src", "lib", "target", "a", "a-b", "build", ".hid", "foo", "é", "deep", "test", "b"];

const RULES: [&str; 60] = [
    "*.log", "target/", "/build", "build/", "foo", "!foo", "*.txt", "!a.txt", "/a.txt", "src/", "/src/*.rs", "src/**",
    "!src/**/b.rs", "**/lib", "**/lib/**", "a/**/b", "lib/*", "!lib/a.rs", ".*", "!.env", "!.hid/", "!.hidden.rs", "# note",
    "\\#x", "\\!y", "", "   ", "x~", "*~", "a-?", "[ab].rs", "[!a]*.js", "{a,b}.txt", "a.rs   ", "with\\ space.txt",
    "with space.txt", "tail\\ ", "**", "/**", "**/", "!", "/", "!/", "//", "*", "!*/", "!*.rs", "foo/", "foo\\/", "[", "[a",
    "deep/a/", "test", "!test/a.rs", "README.*", "*.bar.rs", "é*", "/é", "a//b", "target",
];

const LINES: [&str; 22] = [
    "fn main() {", "let needle = 1;", "NEEDLE", "needle", "", "  ", "// TODO: needle needle", "x", "}", "é needle", "日本語",
    "a\tb", "foo bar", "end needle", "needle ", "\r", "needle\r", "0123456789", "\0nul needle", "\u{feff}mark needle",
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa needle", "b.c",
];

fn write_content(rng: &mut Rng, path: &Path) {
    let mut text = String::new();
    for _ in 0..rng.below(14) {
        text.push_str(rng.pick(&LINES));
        text.push('\n');
    }
    if rng.below(3) == 0 {
        text.pop();
    }
    let bytes: Vec<u8> = match rng.below(24) {
        0 => [&[0xff, 0xfe][..], &text.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>()].concat(),
        1 => [&[0xfe, 0xff][..], &text.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<_>>()].concat(),
        2 => [&[0xef, 0xbb, 0xbf][..], text.as_bytes()].concat(),
        3 => [text.as_bytes(), b"broken \xff needle\n", text.as_bytes()].concat(),
        4 => [text.as_bytes(), b"broken \xff\n", text.as_bytes()].concat(),
        5 => vec![0xff, 0xfe],
        6 => vec![0xff, 0xfe, 0x00, 0xd8, 0x61, 0x00, 0x0a, 0x00, 0x00, 0xdc, 0x6e],
        7 => [&[0xff, 0xfe, 0xff, 0xfe][..], b"n\0e\0e\0d\0l\0e\0"].concat(),
        8 => {
            let long = "é".repeat(400) + " needle " + &"x".repeat(rng.below(300));
            (text + &long + "\n").into_bytes()
        }
        _ => text.into_bytes(),
    };
    fs::write(path, bytes).unwrap();
}

fn write_rules(rng: &mut Rng, path: &Path) {
    let mut text: Vec<u8> = Vec::new();
    if rng.below(8) == 0 {
        text.extend(b"\xef\xbb\xbf");
    }
    for _ in 0..1 + rng.below(5) {
        text.extend(rng.pick(&RULES).as_bytes());
        text.extend(if rng.below(6) == 0 { &b"\r\n"[..] } else { b"\n" });
        if rng.below(12) == 0 {
            text.extend(b"\xff.rs\n");
        }
    }
    if rng.below(3) == 0 {
        text.pop();
    }
    fs::write(path, text).unwrap();
}

fn fill(rng: &mut Rng, dir: &Path, depth: usize) {
    fs::create_dir_all(dir).unwrap();
    for _ in 0..2 + rng.below(6) {
        let path = dir.join(rng.pick(&NAMES));
        if !path.exists() {
            write_content(rng, &path);
        }
    }
    if rng.below(3) == 0 {
        write_rules(rng, &dir.join(".gitignore"));
    }
    if rng.below(6) == 0 {
        write_rules(rng, &dir.join(".ignore"));
    }
    match rng.below(12) {
        0 => {
            fs::create_dir_all(dir.join(".git/info")).unwrap();
            write_rules(rng, &dir.join(".git/info/exclude"));
            write_content(rng, &dir.join(".git/a.rs"));
        }
        1 => {
            let real = dir.join(".real/worktrees/w");
            fs::create_dir_all(&real).unwrap();
            fs::create_dir_all(dir.join(".real/info")).unwrap();
            write_rules(rng, &dir.join(".real/info/exclude"));
            fs::write(real.join("commondir"), "../..\n").unwrap();
            fs::write(dir.join(".git"), format!("gitdir: {}\n", real.display())).unwrap();
        }
        2 => {
            let _ = std::os::unix::fs::symlink("a.rs", dir.join("link.rs"));
            let _ = std::os::unix::fs::symlink("..", dir.join("up"));
            let _ = std::os::unix::fs::symlink("nowhere", dir.join("broken.rs"));
        }
        3 => {
            let _ = fs::create_dir(dir.join(".gitignore"));
        }
        _ => {}
    }
    if depth > 0 {
        for _ in 0..rng.below(4) {
            let path = dir.join(rng.pick(&DIRS));
            if !path.exists() {
                fill(rng, &path, depth - 1);
            }
        }
    }
}

const PATTERNS: [&str; 16] = [
    "needle", "needle$", "^", "$", "^$", "\\s", "[^a]", "é", "(?i)needle", "\\bx\\b", "TODO|main", "\\d+", "\\r$", "[", "nul", "zzz",
];
const GREP_GLOBS: [&str; 14] = [
    "*.rs", "*.txt", "src/*.rs", "./src/**", "**/lib/*", "a*", "{a,b}.*", "*", "**", "!a", "[ab]*", "/a.rs", "README.md", "{",
];
const FIND_GLOBS: [&str; 14] = [
    "*.rs", "*", "**", "src/*", "**/src/**", "./*.txt", "a", "[ab].*", "*.{rs,txt}", "?.rs", "lib/**/*.rs", "", "}", ".*",
];
const PATHS: [&str; 14] = [
    ".", "./", "src", "./src", "src/", "lib/../src", ".//src", "a.rs", "a", ".hid", "link.rs", "up", "missing", "src//lib",
];

pub fn requests() -> Vec<Value> {
    let mut rng = Rng(0x71ee_71ee_1234_4321);
    let base = PathBuf::from(std::env::var("ENGINES_WORK").expect("ENGINES_WORK names a work directory")).join("trees");
    let _ = fs::remove_dir_all(&base);
    let mut out = Vec::new();
    for tree in 0..160 {
        // Two trees share a parent, so its ignore files apply from above.
        let parent = base.join(format!("p{}", tree / 2));
        if tree % 2 == 0 {
            fs::create_dir_all(&parent).unwrap();
            if rng.below(2) == 0 {
                write_rules(&mut rng, &parent.join(".gitignore"));
            }
            if rng.below(6) == 0 {
                write_rules(&mut rng, &parent.join(".ignore"));
            }
        }
        let cwd = parent.join(format!("t{tree}"));
        fill(&mut rng, &cwd, 3);
        let mut push = |tool: &str, args: Value| {
            out.push(json!({"op": "tool", "tool": tool, "cwd": cwd.to_str().unwrap(), "args": args}));
        };
        push("find", json!({"pattern": "*"}));
        push("find", json!({"pattern": "**"}));
        push("grep", json!({"pattern": "needle"}));
        for _ in 0..10 {
            let path = if rng.below(2) == 0 { "." } else { *rng.pick(&PATHS) };
            let mut args = json!({"pattern": rng.pick(&PATTERNS), "path": path});
            if rng.below(2) == 0 {
                args["glob"] = json!(rng.pick(&GREP_GLOBS));
            }
            if rng.below(3) == 0 {
                args["limit"] = json!(rng.below(8));
            }
            if rng.below(4) == 0 {
                args["context"] = json!(rng.below(3));
            }
            if rng.below(5) == 0 {
                args["ignoreCase"] = json!(true);
            }
            if rng.below(6) == 0 {
                args["literal"] = json!(true);
            }
            push("grep", args);
            let path = if rng.below(2) == 0 { "." } else { *rng.pick(&PATHS) };
            let mut args = json!({"pattern": rng.pick(&FIND_GLOBS), "path": path});
            if rng.below(3) == 0 {
                args["limit"] = json!(rng.below(6));
            }
            push("find", args);
        }
        for path in PATHS {
            push("ls", json!({"path": path, "limit": 1 + rng.below(20)}));
        }
        push("grep", json!({"pattern": "needle", "path": cwd.join("src").to_str().unwrap()}));
        push("grep", json!({"pattern": "needle", "path": parent.to_str().unwrap(), "limit": 1000}));
        push("find", json!({"pattern": "*.rs", "path": "..", "limit": 5000}));
    }
    out
}

pub fn real() -> Vec<Value> {
    let trees = std::env::var("ENGINES_TREES").expect("ENGINES_TREES names directories, split by ':'");
    let mut out = Vec::new();
    for cwd in trees.split(':') {
        let mut push = |tool: &str, args: Value| {
            out.push(json!({"op": "tool", "tool": tool, "cwd": cwd, "args": args}));
        };
        for pattern in ["*", "*.rs", "*.md", "**/src/**", "src/*", "*.{toml,json}", "[A-Z]*", "**/test*/*"] {
            for limit in [10, 1000, 1_000_000] {
                push("find", json!({"pattern": pattern, "limit": limit}));
            }
        }
        for pattern in include_str!("patterns.txt").lines() {
            for limit in [5, 100] {
                push("grep", json!({"pattern": pattern, "limit": limit}));
            }
        }
        for pattern in [
            "TODO", "fn \\w+\\(", "unsafe", "[A-Z]{6,}", "\\bError\\b", "é", "[^\\x00-\\x7F]", "\\s+$", "impl<", "use std::.*;$",
            "(?i)license", "https?://\\S+", "zzzzzzzz", "\\.unwrap\\(\\)", "^\\s*#", "0x[0-9a-f]{8}",
        ] {
            for args in [
                json!({"pattern": pattern, "limit": 1_000_000}),
                json!({"pattern": pattern, "glob": "*.rs", "limit": 300, "ignoreCase": true}),
                json!({"pattern": pattern, "glob": "**/src/*", "limit": 1}),
                json!({"pattern": pattern, "literal": true, "context": 2}),
            ] {
                push("grep", args);
            }
        }
        push("ls", json!({}));
        push("ls", json!({"path": "src"}));
    }
    out
}

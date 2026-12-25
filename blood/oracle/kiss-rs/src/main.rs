//! What the Rust sources of kiss answer, one record per case. The Blood programs in `oracle/cli`
//! and `oracle/filesearch` print the same records.
//!
//! `check-args` compares the command line of kiss with clap instead, in one process. It reads the
//! cases of `oracle/cli/cases.py`:
//!
//!     python3 ../cli/cases.py 200000 1 | kiss-oracle check-args
//!
//! `check-frontmatter COUNT SEED` compares the YAML reader for skills and prompt templates with the
//! crate serde-saphyr on random headers. `check-acp COUNT SEED` compares how the ACP server reads
//! lines and parameters with the crate agent-client-protocol.
#![allow(dead_code)]

/// The directory of the sources, so that the modules find their files as in kiss.
#[path = "../../../../crates/kiss/src"]
mod kiss {
    pub mod args;
}
#[path = "../../../../crates/kiss-coding/src"]
mod coding {
    pub mod frontmatter;
}
#[path = "../../../../crates/kiss/src/modes/acp"]
mod acp {
    pub mod schema;
    pub mod wire;
}
mod clap_args;
mod editor;
mod files;
mod headers;
#[path = "../../../../crates/kiss/src/args/style.rs"]
mod style;

use kiss::args;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStringExt;

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    match argv.first().map(String::as_str) {
        Some("args") => print_args(),
        Some("check-args") => check_args(),
        Some("bench-args") => bench_args(),
        Some("check-frontmatter") => {
            headers::check(argv[1].parse().unwrap(), argv[2].parse().unwrap())
        }
        Some("check-acp") => editor::check(argv[1].parse().unwrap(), argv[2].parse().unwrap()),
        Some("walk") => files::walk(&argv[1]),
        Some("search") => files::search(&argv[1]),
        Some("query") => files::queries(),
        Some("bench") => files::bench(argv[1].parse().unwrap()),
        Some("walk-bench") => files::walk_bench(&argv[1]),
        _ => panic!(
            "use: kiss-oracle args | check-args | bench-args | check-frontmatter COUNT SEED | check-acp COUNT SEED | walk ROOT | search ROOT | query | bench COUNT | walk-bench ROOT"
        ),
    }
}

/// A case: the value of `COLUMNS`, then the arguments, separated by `\x1f`. Each case ends in NUL.
struct ArgsCase<'a> {
    line: &'a [u8],
    columns: String,
    argv: Vec<OsString>,
}

fn args_cases(input: &[u8]) -> impl Iterator<Item = ArgsCase<'_>> {
    let lines = input.split(|byte| *byte == 0).filter(|line| !line.is_empty());
    lines.map(|line| {
        let mut parts = line.split(|byte| *byte == 0x1f);
        let columns = String::from_utf8(parts.next().unwrap().to_vec()).unwrap();
        let argv = parts.map(|part| OsString::from_vec(part.to_vec())).collect();
        ArgsCase { line, columns, argv }
    })
}

fn read_input() -> Vec<u8> {
    let mut input = Vec::new();
    std::io::stdin().read_to_end(&mut input).unwrap();
    input
}

/// What kiss answers: the parsed arguments, or the exit code, the stream and both forms of the text.
fn answer(case: &ArgsCase) -> String {
    match args::Args::try_parse_cli(case.argv.iter().cloned()) {
        Ok(args) => format!("ok {args:?}\n"),
        Err(stop) => {
            let styled = stop.render(case.columns.parse().unwrap_or(100));
            let stream = if stop.is_error() { "stderr" } else { "stdout" };
            let plain = style::plain(&styled);
            format!("exit {} {stream}\n{styled}-- plain\n{plain}", stop.exit_code())
        }
    }
}

fn clap_answer(case: &ArgsCase) -> String {
    // SAFETY: this program has one thread.
    unsafe {
        if case.columns.is_empty() {
            std::env::remove_var("COLUMNS");
        } else {
            std::env::set_var("COLUMNS", &case.columns);
        }
    }
    match clap_args::Args::try_parse_cli(case.argv.iter().cloned()) {
        Ok(args) => format!("ok {args:?}\n"),
        Err(error) => {
            let styled = error.render().ansi().to_string();
            let stream = if error.use_stderr() { "stderr" } else { "stdout" };
            let plain = anstream::adapter::strip_bytes(styled.as_bytes()).into_vec();
            let plain = String::from_utf8(plain).unwrap();
            format!("exit {} {stream}\n{styled}-- plain\n{plain}", error.exit_code())
        }
    }
}

fn print_args() {
    let input = read_input();
    let mut out = Vec::new();
    for case in args_cases(&input) {
        let line: Vec<u8> = case.line.iter().map(|byte| if *byte == 0x1f { b' ' } else { *byte }).collect();
        out.extend_from_slice(b"== ");
        out.extend_from_slice(&line);
        out.push(b'\n');
        out.extend_from_slice(answer(&case).as_bytes());
    }
    std::io::stdout().write_all(&out).unwrap();
}

/// The time that both parsers take for usual command lines.
fn bench_args() {
    for line in ["", "--version", "-p hello", "--model anthropic/claude --thinking high -c fix the tests"] {
        let argv = || std::iter::once("kiss").chain(line.split_whitespace());
        let time = |parse: &dyn Fn()| {
            let rounds = 2_000;
            let start = std::time::Instant::now();
            (0..rounds).for_each(|_| parse());
            start.elapsed().as_nanos() / rounds
        };
        let clap = time(&|| drop(std::hint::black_box(clap_args::Args::try_parse_cli(argv()))));
        let kiss = time(&|| drop(std::hint::black_box(args::Args::try_parse_cli(argv()))));
        println!("kiss {line}: clap {clap} ns, kiss {kiss} ns");
    }
}

fn check_args() {
    let input = read_input();
    let (mut cases, mut parsed, mut differences) = (0, 0, 0);
    for case in args_cases(&input) {
        cases += 1;
        let (expected, actual) = (clap_answer(&case), answer(&case));
        parsed += usize::from(expected.starts_with("ok "));
        if expected != actual {
            differences += 1;
            if differences <= 5 {
                println!("DIFFERENT: {:?} COLUMNS={:?}\nclap {expected:?}\nkiss {actual:?}", case.argv, case.columns);
            }
        }
    }
    println!("{cases} command lines, {parsed} of them valid: {differences} differences");
    std::process::exit(i32::from(differences > 0));
}

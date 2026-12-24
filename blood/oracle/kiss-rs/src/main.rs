//! What the Rust sources of kiss answer, one record per case. The Blood programs in `oracle/cli`
//! and `oracle/filesearch` print the same records.
#![allow(dead_code)]

#[path = "../../../../crates/kiss/src/args.rs"]
mod args;
mod files;

use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStringExt;

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    match argv.first().map(String::as_str) {
        Some("args") => parse_cases(),
        Some("walk") => files::walk(&argv[1]),
        Some("search") => files::search(&argv[1]),
        Some("query") => files::queries(),
        Some("bench") => files::bench(argv[1].parse().unwrap()),
        Some("walk-bench") => files::walk_bench(&argv[1]),
        _ => panic!(
            "use: kiss-oracle args | walk ROOT | search ROOT | query | bench COUNT | walk-bench ROOT"
        ),
    }
}

/// Reads NUL-ended cases: the value of `COLUMNS`, then the arguments, separated by `\x1f`.
fn parse_cases() {
    let mut input = Vec::new();
    std::io::stdin().read_to_end(&mut input).unwrap();
    let mut out = Vec::new();
    for case in input
        .split(|byte| *byte == 0)
        .filter(|case| !case.is_empty())
    {
        let mut parts = case.split(|byte| *byte == 0x1f);
        let columns = String::from_utf8(parts.next().unwrap().to_vec()).unwrap();
        // SAFETY: this program has one thread.
        unsafe {
            if columns.is_empty() {
                std::env::remove_var("COLUMNS");
            } else {
                std::env::set_var("COLUMNS", &columns);
            }
        }
        let argv = parts.map(|part| OsString::from_vec(part.to_vec()));
        out.extend_from_slice(b"== ");
        out.extend(
            case.iter()
                .map(|byte| if *byte == 0x1f { b' ' } else { *byte }),
        );
        out.push(b'\n');
        match args::Args::try_parse_cli(argv) {
            Ok(args) => writeln!(out, "ok {args:?}").unwrap(),
            Err(error) => {
                let styled = error.render().ansi().to_string();
                let stream = if error.use_stderr() { "stderr" } else { "stdout" };
                writeln!(out, "exit {} {stream}", error.exit_code()).unwrap();
                out.extend_from_slice(styled.as_bytes());
                out.extend_from_slice(b"-- plain\n");
                out.extend(anstream::adapter::strip_bytes(styled.as_bytes()).into_vec());
            }
        }
    }
    std::io::stdout().write_all(&out).unwrap();
}

//! What the Rust crate makes of the oracle cases. `blood/oracle/coding-cases` prints the same lines
//! from the Blood package, and `blood/oracle/coding_check.sh` compares them.

mod sessions;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or("");
    match arg(0) {
        "run" => sessions::run(arg(1), arg(2)),
        "open" => sessions::open(arg(1)),
        "list" => sessions::list(arg(1), arg(2)),
        "times" => sessions::times(arg(1)),
        "bench" => sessions::bench(arg(1), arg(2)),
        other => panic!("unknown mode {other}"),
    }
}

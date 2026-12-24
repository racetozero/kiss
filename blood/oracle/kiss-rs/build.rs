//! `include!` lets the oracle reach the private items of `file_search.rs`, but refuses its `//!`
//! lines.
fn main() {
    let source = "../../../crates/kiss/src/file_search.rs";
    println!("cargo:rerun-if-changed={source}");
    let text = std::fs::read_to_string(source).unwrap();
    let body: Vec<&str> = text
        .lines()
        .filter(|line| !line.starts_with("//!"))
        .collect();
    let out = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("file_search.rs");
    std::fs::write(out, body.join("\n")).unwrap();
}

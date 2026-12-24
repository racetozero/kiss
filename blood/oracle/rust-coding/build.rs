//! `include!` lets the oracle reach private items of the crate, but refuses `//!` lines. The tests of
//! each file and the parts that need the session facade are left out.
fn main() {
    let out = std::env::var("OUT_DIR").unwrap();
    for name in ["compaction", "advisor", "decision", "context_file", "skills"] {
        let source = format!("../../../crates/kiss-coding/src/{name}.rs");
        println!("cargo:rerun-if-changed={source}");
        let text = std::fs::read_to_string(&source).unwrap();
        let end = ["#[cfg(test)]\nmod tests", "pub(crate) struct AdvisorTool"]
            .iter()
            .filter_map(|mark| text.find(mark))
            .min()
            .unwrap();
        let body: Vec<&str> = text[..end]
            .lines()
            .filter(|line| !line.starts_with("//!") && !line.starts_with("use crate::session_runner"))
            .collect();
        let body = body
            .join("\n")
            .replace("crate::session::manager::SessionManager", "kiss_coding::SessionManager");
        std::fs::write(format!("{out}/{name}.rs"), body).unwrap();
    }
}

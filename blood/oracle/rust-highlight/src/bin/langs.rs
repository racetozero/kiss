//! Lists the syntaxes with the file extensions and names that select them.
fn main() {
    for (i, s) in highlight_oracle::load().syntaxes.iter().enumerate() {
        let c = s.contexts();
        let patterns: usize = c.contexts.iter().map(|c| c.patterns.len()).sum();
        println!("{i}\t{}\t{}\t{patterns}\t{}", s.name, s.scope, s.file_extensions.join(" "));
    }
}

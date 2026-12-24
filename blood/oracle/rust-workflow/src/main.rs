mod unicode;

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("unicode") => unicode::print_tables(),
        Some("mapping") => unicode::print_mapping(),
        _ => eprintln!("usage: workflow-oracle unicode|mapping"),
    }
}

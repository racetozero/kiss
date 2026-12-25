//! Link settings of the program.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    // The crate `libc` names libiconv, which kiss never calls. The loader would open it at every
    // start.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo::rustc-link-arg-bins=-Wl,-dead_strip_dylibs");
    }
}

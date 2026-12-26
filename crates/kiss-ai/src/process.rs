//! The start of other programs.

/// The token that signs the resume command of a terminal (OSC 7577). A program that has it could
/// register a command that later runs with the user's rights.
pub const RESUME_TOKEN: &str = "OSC7577_TOKEN";

/// A command without [`RESUME_TOKEN`]. Every process that kiss starts comes from here, and
/// `clippy.toml` refuses the other way.
#[allow(clippy::disallowed_methods)]
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    command.env_remove(RESUME_TOKEN);
    command
}

//! How an answer of the parser gets to the user.

use super::parser::Stop;
use super::{help, style};
use std::env::var_os;
use std::io::{self, IsTerminal, Write};

impl Stop {
    pub fn is_error(&self) -> bool {
        match self {
            Self::Help { is_error, .. } => *is_error,
            Self::Version(_) => false,
            Self::Error(_) => true,
        }
    }

    pub fn exit_code(&self) -> i32 {
        if self.is_error() { 2 } else { 0 }
    }

    /// The text with styles, for a terminal of `width` columns.
    pub fn render(&self, width: usize) -> String {
        match self {
            Self::Help { command, path, .. } => help::render(command, path, width),
            Self::Version(command) => format!("{} {}\n", command.name, command.version),
            Self::Error(text) => text.clone(),
        }
    }

    /// Writes help and the version to standard output, and errors to standard
    /// error. A closed output is no reason to fail.
    pub fn print(&self) {
        let text = self.render(match self {
            Self::Help { .. } => width(),
            Self::Version(_) | Self::Error(_) => 0,
        });
        let _ = if self.is_error() {
            write(io::stderr().lock(), &text)
        } else {
            write(io::stdout().lock(), &text)
        };
    }
}

fn write(mut out: impl Write + IsTerminal, text: &str) -> io::Result<()> {
    if has_styles(out.is_terminal()) {
        out.write_all(text.as_bytes())?;
    } else {
        out.write_all(style::plain(text).as_bytes())?;
    }
    out.flush()
}

/// Whether to keep styles, by the usual variables of the environment.
fn has_styles(is_terminal: bool) -> bool {
    let is_set = |name| var_os(name).is_some_and(|value| !value.is_empty());
    let clicolor = var_os("CLICOLOR");
    if is_set("NO_COLOR") {
        return false;
    }
    if !is_set("CLICOLOR_FORCE") {
        let is_known = var_os("TERM").map_or(cfg!(windows), |term| term != "dumb");
        let is_wanted = is_known || clicolor.is_some() || var_os("CI").is_some();
        if clicolor.is_some_and(|value| value == "0") || !is_terminal || !is_wanted {
            return false;
        }
    }
    // An old Windows console shows escape sequences as text.
    #[cfg(windows)]
    let shows_colors = !is_terminal || crossterm::ansi_support::supports_ansi();
    #[cfg(not(windows))]
    let shows_colors = true;
    shows_colors
}

/// The width of the terminal on standard output, error or input, else
/// `COLUMNS`, else 100.
fn width() -> usize {
    #[cfg(unix)]
    let size = [
        rustix::stdio::stdout(),
        rustix::stdio::stderr(),
        rustix::stdio::stdin(),
    ]
    .into_iter()
    .filter_map(|stream| rustix::termios::tcgetwinsize(stream).ok())
    .find(|size| size.ws_row > 0 && size.ws_col > 0)
    .map(|size| size.ws_col);
    #[cfg(not(unix))]
    let size =
        (io::stdout().is_terminal() || io::stderr().is_terminal() || io::stdin().is_terminal())
            .then(crossterm::terminal::size)
            .and_then(Result::ok)
            .map(|(columns, _)| columns);
    size.map(usize::from)
        .or_else(|| var_os("COLUMNS")?.to_str()?.parse().ok())
        .unwrap_or(100)
}

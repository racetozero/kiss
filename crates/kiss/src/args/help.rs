//! The help screen. Widths count bytes, because all names and texts of the
//! command line are ASCII.

use super::error::{describe, usage};
use super::parser::{Arg, Command};
use super::style::{bold, heading};
use std::fmt::Write as _;

/// The help of a command that the user calls as `path`, for a terminal of
/// `width` columns.
pub fn render(command: &Command, path: &str, width: usize) -> String {
    let mut out = String::new();
    push_wrapped(&mut out, command.about, width, 0);
    let _ = write!(out, "\n\n{}", usage(command, path));
    let commands = command.commands.iter().map(|command| Row {
        name: bold(command.name).to_string(),
        width: command.name.len(),
        text: command.about.to_owned(),
    });
    push_rows(&mut out, "Commands:", commands.collect(), width);
    let positionals = command.positionals().map(row_of);
    push_rows(&mut out, "Arguments:", positionals.collect(), width);
    let options = command.args().filter(|arg| !arg.is_positional());
    push_rows(&mut out, "Options:", options.map(row_of).collect(), width);
    out.truncate(out.trim_end().len());
    out.push('\n');
    out
}

/// A line of a section: a styled name of `width` columns and what it means.
struct Row {
    name: String,
    width: usize,
    text: String,
}

fn row_of(arg: &'static Arg) -> Row {
    let mut notes = Vec::new();
    if !arg.help.is_empty() {
        notes.push(arg.help.to_owned());
    }
    if !arg.default.is_empty() {
        notes.push(format!("[default: {}]", arg.default));
    }
    if !arg.visible_alias.is_empty() {
        notes.push(format!("[alias: --{}]", arg.visible_alias));
    }
    let choices = arg.accepts.choices();
    if !choices.is_empty() {
        notes.push(format!("[possible values: {}]", choices.join(", ")));
    }
    let name = describe(arg, arg.required, true);
    let width = describe(arg, arg.required, false).len();
    let (name, width) = match arg.short {
        _ if arg.is_positional() => (name, width),
        Some(short) => (
            format!("{}, {name}", bold(format_args!("-{short}"))),
            width + 4,
        ),
        None => (format!("    {name}"), width + 4),
    };
    Row {
        name,
        width,
        text: notes.join(" "),
    }
}

/// Adds a section. Its texts stand beside the names, or all on the lines below
/// them when the names take more than 40% of the width and a text does not fit.
fn push_rows(out: &mut String, title: &str, rows: Vec<Row>, width: usize) {
    if rows.is_empty() {
        return;
    }
    let longest = rows.iter().map(|row| row.width).max().unwrap_or(0).max(2);
    let taken = longest + 4;
    let below = width >= taken
        && taken as f32 / width as f32 > 0.40
        && rows.iter().any(|row| row.text.len() > width - taken);
    let indent = if below { 10 } else { taken };
    let _ = write!(out, "\n\n{}", heading(title));
    for row in rows {
        let _ = write!(out, "\n  {}", row.name);
        if below {
            let _ = write!(out, "\n{:indent$}", "");
        } else {
            let _ = write!(out, "{:1$}", "", longest + 2 - row.width);
        }
        push_wrapped(out, &row.text, width.saturating_sub(indent), indent);
    }
}

/// Breaks `text` at spaces into lines of at most `width` columns, each after
/// the first behind `indent` spaces. A longer word stays whole.
fn push_wrapped(out: &mut String, text: &str, width: usize, indent: usize) {
    let mut column = 0;
    for (index, word) in text.split(' ').enumerate() {
        if index > 0 {
            if column + 1 + word.len() > width {
                let _ = write!(out, "\n{:indent$}", "");
                column = 0;
            } else {
                out.push(' ');
                column += 1;
            }
        }
        out.push_str(word);
        column += word.len();
    }
}

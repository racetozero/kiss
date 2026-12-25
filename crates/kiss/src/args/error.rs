//! Usage lines and the text of every error of the command line.

use super::parser::{Arg, Command, Scope, Stop};
use super::style::{ERROR, bold, heading, invalid, valid};
use std::ffi::OsString;
use std::fmt::Write as _;

/// `--name <VALUE>`, `[VALUE]...` and the like. A positional argument shows as
/// `<VALUE>` where it is required.
pub fn describe(arg: &Arg, required: bool, styled: bool) -> String {
    let mut out = if arg.is_positional() {
        String::new()
    } else if styled {
        bold(format_args!("--{}", arg.long)).to_string()
    } else {
        format!("--{}", arg.long)
    };
    if arg.takes_value() {
        let value = arg.value_name;
        let more = if arg.max > 1 || (arg.is_positional() && arg.repeats) {
            "..."
        } else {
            ""
        };
        let _ = match (arg.is_positional(), required) {
            (true, true) => write!(out, "<{value}>{more}"),
            (true, false) => write!(out, "[{value}]{more}"),
            (false, _) if arg.min == 0 => write!(out, " [<{value}>{more}]"),
            (false, _) => write!(out, " <{value}>{more}"),
        };
    }
    out
}

/// The plain form that error texts use.
fn name_of(arg: &Arg) -> String {
    describe(arg, arg.required, false)
}

fn has(args: &[&Arg], arg: &Arg) -> bool {
    args.iter().any(|other| other.id() == arg.id())
}

fn required(command: &Command) -> Vec<&'static Arg> {
    command.args().filter(|arg| arg.required).collect()
}

/// `args`, each one after the argument that it requires.
fn with_requirements(command: &Command, args: &[&'static Arg]) -> Vec<&'static Arg> {
    args.iter()
        .flat_map(|arg| command.find(arg.requires).into_iter().chain([*arg]))
        .collect()
}

/// The usage line of the help screen.
pub fn usage(command: &Command, path: &str) -> String {
    usage_with(command, path, &required(command), &[], false)
}

/// A usage line. It names the arguments that are `needed` and `used`, or shows
/// `[OPTIONS]` when nothing is `used`. A `grouped` one shows the last list of
/// arguments as one group.
fn usage_with(
    command: &Command,
    path: &str,
    needed: &[&'static Arg],
    used: &[&'static Arg],
    grouped: bool,
) -> String {
    let mut out = format!("{} {} ", heading("Usage:"), bold(path));
    let is_optional = |arg: &Arg| !arg.is_positional() && !arg.required;
    if used.is_empty() && command.args.iter().copied().flatten().any(is_optional) {
        out.push_str("[OPTIONS] ");
    }
    let group = match command.args.last() {
        Some(group) if grouped => *group,
        _ => &[],
    };
    let in_group = |arg: &Arg| group.iter().any(|other| other.id() == arg.id());
    let mut shown = with_requirements(command, needed);
    shown.extend(used);
    for (index, arg) in shown.iter().enumerate() {
        if !arg.is_positional() && !in_group(arg) && !has(&shown[..index], arg) {
            let _ = write!(out, "{} ", describe(arg, true, true));
        }
    }
    if !group.is_empty() {
        let names: Vec<String> = group
            .iter()
            .map(|arg| match arg.is_positional() {
                true => arg.value_name.to_owned(),
                false => name_of(arg),
            })
            .collect();
        let _ = write!(out, "<{}> ", names.join("|"));
    }
    for arg in command.positionals().filter(|arg| !in_group(arg)) {
        let given = has(&shown, arg);
        let text = describe(arg, given || arg.last, true);
        let _ = match (arg.last, given) {
            (false, _) => write!(out, "{text} "),
            (true, true) => write!(out, "{} {text} ", bold("--")),
            (true, false) => write!(out, "{} {text}{} ", bold("[--"), bold("]")),
        };
    }
    if command.needs_command() {
        out.push_str("<COMMAND>");
    } else if used.is_empty() && !command.commands.is_empty() {
        out.push_str("[COMMAND]");
    }
    out.truncate(out.trim_end().len());
    out
}

fn usage_of(scope: &Scope, used: &[&'static Arg]) -> String {
    let needed = required(scope.command);
    usage_with(scope.command, &scope.path(), &needed, used, false)
}

fn stop(message: &str, tips: &[String], usage: Option<String>) -> Stop {
    let mut text = format!("{ERROR} {message}");
    for (index, tip) in tips.iter().enumerate() {
        let lead = if index == 0 { "\n\n" } else { "\n" };
        let _ = write!(text, "{lead}  {} {tip}", valid("tip:"));
    }
    if let Some(usage) = usage {
        let _ = write!(text, "\n\n{usage}");
    }
    let help = bold("--help");
    let _ = write!(text, "\n\nFor more information, try '{help}'.\n");
    Stop::Error(text)
}

/// A word that matches nothing.
pub fn unknown(scope: &Scope, given: &str, tips: &[String], used: &[&'static Arg]) -> Stop {
    let message = format!("unexpected argument '{}' found", invalid(given));
    stop(&message, tips, Some(usage_of(scope, used)))
}

fn as_value(given: &str) -> String {
    let words = valid(format!("-- {given}"));
    format!("to pass '{}' as a value, use '{words}'", invalid(given))
}

/// An unknown flag of one letter.
pub fn unknown_short(scope: &Scope, given: &str) -> Stop {
    let takes_values = scope.command.positionals().next().is_some();
    let tip = takes_values.then(|| as_value(given));
    unknown(scope, given, tip.as_slice(), &[])
}

/// An unknown long flag. The usage line shows what was `given` before it, and
/// the flag that it resembles. `rest` is what follows it.
pub fn misspelled(
    scope: &Scope,
    name: &str,
    rest: &[OsString],
    mut given: Vec<&'static Arg>,
) -> Stop {
    let flag = format!("--{name}");
    let command = scope.command;
    let mut tips = Vec::new();
    if let Some(similar) = closest(name, long_names(command)) {
        let similar_flag = valid(format!("--{similar}"));
        tips.push(format!("a similar argument exists: '{similar_flag}'"));
        if command.positionals().any(|arg| arg.last) {
            tips.push(as_value(&flag));
        }
        given.extend(command.find_long(similar).filter(|arg| !has(&given, arg)));
        return unknown(scope, &flag, &tips, &given);
    }
    // A later word may name the command that has this flag. The first such
    // word wins.
    let elsewhere = command.commands.iter().filter_map(|child| {
        let similar = closest(name, long_names(child))?;
        let place = rest.iter().position(|word| word == child.name)?;
        Some((place, child.name, similar))
    });
    if let Some((_, child, similar)) = elsewhere.min_by_key(|(place, ..)| *place) {
        let words = valid(format!("{child} --{similar}"));
        tips.push(format!("'{words}' exists"));
    } else if command.positionals().next().is_some() {
        tips.push(as_value(&flag));
    }
    unknown(scope, &flag, &tips, &given)
}

fn long_names(command: &Command) -> impl Iterator<Item = &'static str> {
    command
        .args()
        .flat_map(|arg| [arg.long, arg.hidden_alias, arg.visible_alias])
        .filter(|name| !name.is_empty())
}

/// A value for which no position is left. `only_values` is true after `--`.
pub fn stray(scope: &Scope, given: &str, only_values: bool) -> Stop {
    let command = scope.command;
    if only_values && command.commands.iter().any(|child| child.name == given) {
        let tip = format!(
            "subcommand '{}' exists; to use it, remove the '{}' before it",
            valid(given),
            invalid("--")
        );
        return unknown(scope, given, &[tip], &[]);
    }
    let similar = similar_to(given, command.commands.iter().map(|child| child.name));
    // Every command that needs a command has no positional arguments.
    if similar.is_empty() && !command.needs_command() {
        return unknown(scope, given, &[], &[]);
    }
    let names: Vec<String> = similar
        .iter()
        .map(|name| format!("'{}'", valid(name)))
        .collect();
    let tip = match names.len() {
        0 => None,
        1 => Some(format!("a similar subcommand exists: {}", names[0])),
        _ => Some(format!(
            "some similar subcommands exist: {}",
            names.join(", ")
        )),
    };
    let message = format!("unrecognized subcommand '{}'", invalid(given));
    stop(&message, tip.as_slice(), Some(usage_of(scope, &[])))
}

/// A value for a flag. `given` is what came before it.
pub fn unneeded_value(
    scope: &Scope,
    value: &str,
    arg: &'static Arg,
    mut given: Vec<&'static Arg>,
) -> Stop {
    let group = scope.command.args.last().copied().unwrap_or_default();
    let grouped = group.iter().any(|arg| has(&given, arg));
    given.retain(|arg| !arg.required);
    given.push(arg);
    let message = format!(
        "unexpected value '{}' for '{}' found; no more were expected",
        invalid(value),
        bold(name_of(arg))
    );
    let needed = required(scope.command);
    let usage = usage_with(scope.command, &scope.path(), &needed, &given, grouped);
    stop(&message, &[], Some(usage))
}

/// A value that is not one of the choices. An empty one counts as missing.
pub fn wrong_choice(arg: &Arg, value: &str) -> Stop {
    let name = name_of(arg);
    let mut message = if value.is_empty() {
        format!(
            "a value is required for '{}' but none was supplied",
            invalid(name)
        )
    } else {
        format!("invalid value '{}' for '{}'", invalid(value), bold(name))
    };
    let choices = arg.accepts.choices();
    if !choices.is_empty() {
        let shown: Vec<String> = choices.iter().map(|name| valid(name).to_string()).collect();
        let _ = write!(message, "\n  [possible values: {}]", shown.join(", "));
    }
    let tip = closest(value, choices.iter().copied())
        .map(|similar| format!("a similar value exists: '{}'", valid(similar)));
    stop(&message, tip.as_slice(), None)
}

pub fn refused_value(arg: &Arg, value: &str, reason: &str) -> Stop {
    let name = bold(name_of(arg));
    let value = invalid(value);
    let message = format!("invalid value '{value}' for '{name}': {reason}");
    stop(&message, &[], None)
}

pub fn not_unicode(scope: &Scope) -> Stop {
    let message = "invalid UTF-8 was detected in one or more arguments";
    stop(message, &[], Some(usage_of(scope, &[])))
}

pub fn repeated(scope: &Scope, arg: &Arg) -> Stop {
    let name = invalid(name_of(arg));
    let message = format!("the argument '{name}' cannot be used multiple times");
    stop(&message, &[], Some(usage_of(scope, &[])))
}

pub fn conflict(scope: &Scope, arg: &Arg, others: &[&Arg], given: &[&'static Arg]) -> Stop {
    let name = invalid(name_of(arg));
    let mut message = format!("the argument '{name}' cannot be used with");
    if let [other] = others {
        let _ = write!(message, " '{}'", invalid(name_of(other)));
    } else {
        message.push(':');
        for other in others {
            let _ = write!(message, "\n  {}", invalid(name_of(other)));
        }
    }
    let kept = given.iter().copied().filter(|arg| !has(others, arg));
    let required = kept
        .clone()
        .filter_map(|arg| scope.command.find(arg.requires))
        .filter(|arg| !has(given, arg) && !has(others, arg));
    let used: Vec<_> = required.chain(kept).collect();
    stop(&message, &[], Some(usage_of(scope, &used)))
}

/// `needed` is every required argument, also those that a given one requires.
pub fn missing(
    scope: &Scope,
    missing: &[&'static Arg],
    needed: &[&'static Arg],
    given: &[&'static Arg],
) -> Stop {
    let command = scope.command;
    let mut shown = with_requirements(command, needed);
    shown.extend(missing);
    let mut message = "the following required arguments were not provided:".to_owned();
    // Options come first.
    for positional in [false, true] {
        for (index, arg) in shown.iter().enumerate() {
            if arg.is_positional() == positional && !has(given, arg) && !has(&shown[..index], arg) {
                let _ = write!(message, "\n  {}", valid(describe(arg, true, false)));
            }
        }
    }
    let used: Vec<_> = given.iter().chain(missing).copied().collect();
    let usage = usage_with(command, &scope.path(), needed, &used, false);
    stop(&message, &[], Some(usage))
}

/// The `known` names that resemble `name`, the closest last.
fn similar_to<'a>(name: &str, known: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut found: Vec<(f64, &str)> = known
        .map(|candidate| (jaro(name, candidate), candidate))
        .filter(|(score, _)| *score > 0.7)
        .collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found.into_iter().map(|(_, candidate)| candidate).collect()
}

fn closest<'a>(name: &str, known: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    similar_to(name, known).pop()
}

/// The Jaro similarity of two words: 0 for nothing in common, 1 for the same.
fn jaro(a: &str, b: &str) -> f64 {
    let b: Vec<char> = b.chars().collect();
    let a: Vec<char> = a.chars().collect();
    if a.is_empty() || b.is_empty() {
        return if a.len() == b.len() { 1.0 } else { 0.0 };
    }
    // Equal letters count when they are not far from each other.
    let reach = (a.len().max(b.len()) / 2).saturating_sub(1);
    let mut taken = vec![false; b.len()];
    let mut matched = Vec::with_capacity(a.len());
    for (at, letter) in a.iter().enumerate() {
        let near = at.saturating_sub(reach)..b.len().min(at + reach + 1);
        if let Some(found) = near.into_iter().find(|at| b[*at] == *letter && !taken[*at]) {
            taken[found] = true;
            matched.push(*letter);
        }
    }
    if matched.is_empty() {
        return 0.0;
    }
    let in_b = b.iter().zip(&taken).filter(|(_, taken)| **taken);
    let moved = in_b.zip(&matched).filter(|((b, _), a)| b != a).count();
    let hits = matched.len() as f64;
    let in_order = (matched.len() - moved / 2) as f64;
    (hits / a.len() as f64 + hits / b.len() as f64 + in_order / hits) / 3.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn similar_names_are_sorted_with_the_closest_last() {
        let known = ["test", "temp", "possible", "values"];
        assert_eq!(similar_to("tst", known.into_iter()), ["test"]);
        assert_eq!(similar_to("te", known.into_iter()), ["test", "temp"]);
        assert!(similar_to("hahaahahah", known.into_iter()).is_empty());
        let known = ["test", "alignmentStart", "alignmentScore"];
        assert_eq!(
            similar_to("alignmentScorr", known.into_iter()),
            ["alignmentStart", "alignmentScore"]
        );
    }
}

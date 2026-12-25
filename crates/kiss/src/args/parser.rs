//! A small command line parser. A [`Command`] is constant data, so describing
//! the command line costs nothing at startup.
//!
//! It answers like clap 4.6, byte for byte, because scripts and users know
//! those texts. The order of the checks below decides which error a user sees.

use super::error;
use std::ffi::{OsStr, OsString};
use std::path::Path;

/// One flag, option or positional argument.
#[derive(Debug)]
pub struct Arg {
    /// The name after `--`. A positional argument has none.
    pub long: &'static str,
    pub short: Option<char>,
    /// More names, which help does not show, except for `visible_alias`.
    pub short_alias: Option<char>,
    pub hidden_alias: &'static str,
    pub visible_alias: &'static str,
    /// The name of the value in help. A flag has none.
    pub value_name: &'static str,
    pub help: &'static str,
    /// How many values one use takes.
    pub min: usize,
    pub max: usize,
    /// It may be given more than once, or it takes a list.
    pub repeats: bool,
    pub required: bool,
    /// Only the words after `--` reach it.
    pub last: bool,
    pub default: &'static str,
    pub accepts: Accepts,
    /// The ids of arguments that cannot be given together with this one.
    pub conflicts: &'static [&'static str],
    /// The id of an argument that must be given too.
    pub requires: &'static str,
}

/// What a value must be.
#[derive(Debug, Clone, Copy)]
pub enum Accepts {
    Text,
    OneOf(&'static [&'static str]),
    /// One of the names of an enum. Text that is not Unicode is a wrong choice
    /// here, and not bad text as elsewhere.
    Variant(&'static [&'static str]),
    /// Fails with the reason why the text is not a value.
    Parsed(fn(&str) -> Result<(), String>),
}

impl Accepts {
    pub const fn choices(&self) -> &'static [&'static str] {
        match self {
            Self::OneOf(choices) | Self::Variant(choices) => choices,
            Self::Text | Self::Parsed(_) => &[],
        }
    }
}

impl Arg {
    const fn new(long: &'static str, value_name: &'static str, help: &'static str) -> Self {
        Self {
            long,
            short: None,
            short_alias: None,
            hidden_alias: "",
            visible_alias: "",
            value_name,
            help,
            min: 1,
            max: 1,
            repeats: false,
            required: false,
            last: false,
            default: "",
            accepts: Accepts::Text,
            conflicts: &[],
            requires: "",
        }
    }

    pub const fn flag(long: &'static str, help: &'static str) -> Self {
        Self::new(long, "", help)
    }

    pub const fn option(long: &'static str, value_name: &'static str, help: &'static str) -> Self {
        Self::new(long, value_name, help)
    }

    pub const fn positional(value_name: &'static str, help: &'static str) -> Self {
        Self::new("", value_name, help)
    }

    pub const fn short(mut self, short: char) -> Self {
        self.short = Some(short);
        self
    }

    pub const fn short_alias(mut self, short: char) -> Self {
        self.short_alias = Some(short);
        self
    }

    pub const fn aliases(mut self, hidden: &'static str, visible: &'static str) -> Self {
        self.hidden_alias = hidden;
        self.visible_alias = visible;
        self
    }

    pub const fn values(mut self, min: usize, max: usize) -> Self {
        self.min = min;
        self.max = max;
        self
    }

    pub const fn repeats(mut self) -> Self {
        self.repeats = true;
        self
    }

    pub const fn required(mut self) -> Self {
        self.required = true;
        self
    }

    pub const fn last(mut self) -> Self {
        self.last = true;
        self
    }

    pub const fn default(mut self, value: &'static str) -> Self {
        self.default = value;
        self
    }

    pub const fn accepts(mut self, accepts: Accepts) -> Self {
        self.accepts = accepts;
        self
    }

    pub const fn conflicts(mut self, ids: &'static [&'static str]) -> Self {
        self.conflicts = ids;
        self
    }

    pub const fn requires(mut self, id: &'static str) -> Self {
        self.requires = id;
        self
    }

    /// The name in [`Matches`]: the long name, or the value name of a
    /// positional argument.
    pub const fn id(&self) -> &'static str {
        if self.is_positional() {
            self.value_name
        } else {
            self.long
        }
    }

    pub const fn is_positional(&self) -> bool {
        self.long.is_empty()
    }

    pub const fn takes_value(&self) -> bool {
        !self.value_name.is_empty()
    }

    /// Whether `name` is one of its long names.
    fn is_named(&self, name: &str) -> bool {
        !name.is_empty() && [self.long, self.hidden_alias, self.visible_alias].contains(&name)
    }
}

pub const HELP: Arg = Arg::flag("help", "Print help").short('h');
pub const VERSION: Arg = Arg::flag("version", "Print version").short('V');

#[derive(Debug)]
pub struct Command {
    pub name: &'static str,
    pub about: &'static str,
    /// Its arguments in one or more lists, so that commands can share a list.
    /// One error text shows the last list as a group.
    pub args: &'static [&'static [Arg]],
    pub commands: &'static [Command],
    /// The root has one, and with it `--version`.
    pub version: &'static str,
}

impl Command {
    pub const fn new(
        name: &'static str,
        about: &'static str,
        args: &'static [&'static [Arg]],
    ) -> Self {
        Self {
            name,
            about,
            args,
            commands: &[],
            version: "",
        }
    }

    /// All arguments, with `--help` and `--version`.
    pub fn args(&self) -> impl Iterator<Item = &'static Arg> + use<> {
        let version = (!self.version.is_empty()).then_some(&VERSION);
        self.args
            .iter()
            .copied()
            .flatten()
            .chain([&HELP])
            .chain(version)
    }

    pub fn positionals(&self) -> impl Iterator<Item = &'static Arg> + use<> {
        self.args().filter(|arg| arg.is_positional())
    }

    pub fn find(&self, id: &str) -> Option<&'static Arg> {
        self.args().find(|arg| arg.id() == id)
    }

    pub fn find_long(&self, name: &str) -> Option<&'static Arg> {
        self.args().find(|arg| arg.is_named(name))
    }

    /// Whether the command does nothing without one of its own commands.
    pub fn needs_command(&self) -> bool {
        self.args.is_empty() && !self.commands.is_empty()
    }
}

/// A command and the words that call it, such as `kiss mcp add`.
#[derive(Clone, Copy)]
pub struct Scope<'a> {
    pub command: &'static Command,
    path: [&'a str; 3],
}

impl Scope<'_> {
    /// How the user calls the command.
    pub fn path(&self) -> String {
        let mut words = self.path.iter().filter(|word| !word.is_empty());
        let mut path = words
            .next()
            .map_or(self.command.name, |word| word)
            .to_owned();
        for word in words {
            path.push(' ');
            path.push_str(word);
        }
        path
    }
}

/// Why there is nothing to run: the user asked for a text, or made an error.
#[derive(Debug)]
pub enum Stop {
    Help {
        command: &'static Command,
        path: String,
        /// The user did not ask for help but left out the command.
        is_error: bool,
    },
    Version(&'static Command),
    /// The message, with styles for a terminal.
    Error(String),
}

/// What the user gave for one argument.
struct Match {
    arg: &'static Arg,
    values: Vec<String>,
}

/// What the user gave for a command.
#[derive(Default)]
pub struct Matches {
    /// In the order of first use; defaults come last.
    list: Vec<Match>,
    pub command: Option<(&'static str, Box<Matches>)>,
}

impl Matches {
    pub fn has(&self, id: &str) -> bool {
        self.list.iter().any(|given| given.arg.id() == id)
    }

    /// Takes all values of an argument.
    pub fn all(&mut self, id: &str) -> Vec<String> {
        let given = self.list.iter_mut().find(|given| given.arg.id() == id);
        given.map_or_else(Vec::new, |given| std::mem::take(&mut given.values))
    }

    /// Takes the value of an argument.
    pub fn one(&mut self, id: &str) -> Option<String> {
        self.all(id).pop()
    }

    /// Takes a value that is always there: one with a default, or one that the
    /// command requires.
    pub fn need(&mut self, id: &str) -> String {
        self.one(id)
            .unwrap_or_else(|| unreachable!("the parser lets no command pass without {id}"))
    }
}

/// A word of the command line, or its closest text when it is not Unicode.
type Word = Result<String, String>;

fn word(raw: OsString) -> Word {
    raw.into_string()
        .map_err(|raw| raw.to_string_lossy().into_owned())
}

/// The value inside of a word, such as `--name=VALUE`.
fn part(raw: &[u8]) -> Word {
    match std::str::from_utf8(raw) {
        Ok(text) => Ok(text.to_owned()),
        Err(_) => Err(String::from_utf8_lossy(raw).into_owned()),
    }
}

/// Parses a command line that starts with the name of the program.
pub fn parse(root: &'static Command, argv: Vec<OsString>) -> Result<Matches, Stop> {
    let mut words = argv.into_iter();
    let program = words.next().unwrap_or_default();
    let name = Path::new(&program).file_name().and_then(OsStr::to_str);
    let scope = Scope {
        command: root,
        path: [name.unwrap_or_default(), "", ""],
    };
    Parser::new(scope).parse(&mut words, 0)
}

/// Where the next word belongs.
enum State {
    Any,
    /// Options may still take a value.
    Option(&'static Arg),
    /// Inside a list of positional values, where no command can start.
    List,
}

struct Parser<'a> {
    scope: Scope<'a>,
    matches: Matches,
    /// Values that are not checked yet: a later word can bring an error that
    /// comes first.
    pending: Option<(&'static Arg, Vec<Word>)>,
}

impl<'a> Parser<'a> {
    fn new(scope: Scope<'a>) -> Self {
        Self {
            scope,
            matches: Matches::default(),
            pending: None,
        }
    }

    fn parse(
        mut self,
        words: &mut std::vec::IntoIter<OsString>,
        depth: usize,
    ) -> Result<Matches, Stop> {
        let command = self.scope.command;
        let mut positionals = command.positionals().peekable();
        let last = command.positionals().find(|arg| arg.last);
        let mut state = State::Any;
        let mut only_values = false;

        while let Some(raw) = words.next() {
            let bytes = raw.as_encoded_bytes();
            if !only_values {
                if let State::Any = state
                    && let Some(child) = command.commands.iter().find(|child| raw == child.name)
                {
                    let mut scope = Scope {
                        command: child,
                        ..self.scope
                    };
                    scope.path[depth + 1] = child.name;
                    let matches = Parser::new(scope).parse(words, depth + 1)?;
                    self.matches.command = Some((child.name, Box::new(matches)));
                    break;
                }
                if bytes == b"--" {
                    only_values = true;
                    continue;
                }
                if let Some(long) = bytes.strip_prefix(b"--") {
                    state = self.long(long, words.as_slice())?;
                    continue;
                }
                if let Some(shorts) = bytes.strip_prefix(b"-")
                    && !shorts.is_empty()
                {
                    state = self.shorts(shorts)?;
                    continue;
                }
                if let State::Option(arg) = state {
                    let (_, values) = self.pending.get_or_insert_with(|| (arg, Vec::new()));
                    values.push(word(raw));
                    if values.len() == arg.max {
                        state = State::Any;
                    }
                    continue;
                }
            }
            let next = if only_values && last.is_some() {
                last
            } else {
                positionals.peek().copied()
            };
            let Some(arg) = next else {
                self.settle();
                let given = raw.to_string_lossy();
                return Err(error::stray(&self.scope, &given, only_values));
            };
            if arg.last && !only_values {
                self.settle();
                let given = raw.to_string_lossy();
                return Err(error::unknown(&self.scope, &given, &[], &[]));
            }
            match &mut self.pending {
                Some((waiting, values)) if arg.repeats && waiting.id() == arg.id() => {
                    values.push(word(raw));
                }
                _ => {
                    self.resolve()?;
                    self.pending = Some((arg, vec![word(raw)]));
                }
            }
            if arg.repeats {
                state = State::List;
            } else {
                positionals.next();
                state = State::Any;
            }
        }
        self.resolve()?;
        self.validate()?;
        for arg in command.args() {
            if !arg.default.is_empty() && !self.matches.has(arg.id()) {
                self.matches.list.push(Match {
                    arg,
                    values: vec![arg.default.to_owned()],
                });
            }
        }
        Ok(self.matches)
    }

    /// Reads a word without its `--`. `rest` is what follows it.
    fn long(&mut self, raw: &[u8], rest: &[OsString]) -> Result<State, Stop> {
        let end = raw.iter().position(|byte| *byte == b'=');
        let (name, value) = match end {
            Some(end) => (&raw[..end], Some(&raw[end + 1..])),
            None => (raw, None),
        };
        let found = std::str::from_utf8(name)
            .ok()
            .and_then(|name| self.scope.command.find_long(name));
        let Some(arg) = found else {
            self.settle();
            let name = String::from_utf8_lossy(name);
            return Err(error::misspelled(&self.scope, &name, rest, self.given()));
        };
        if arg.takes_value() {
            return self.option(arg, value);
        }
        if let Some(value) = value {
            let given = self.given();
            self.settle();
            let value = String::from_utf8_lossy(value);
            return Err(error::unneeded_value(&self.scope, &value, arg, given));
        }
        self.apply(arg, Vec::new())?;
        Ok(State::Any)
    }

    /// Reads a word without its `-`: flags in a row, where the first option
    /// takes what is left as its value.
    fn shorts(&mut self, raw: &[u8]) -> Result<State, Stop> {
        let text = match std::str::from_utf8(raw) {
            Ok(text) => text,
            Err(fault) => std::str::from_utf8(&raw[..fault.valid_up_to()]).unwrap_or_default(),
        };
        for (at, short) in text.char_indices() {
            let found = self
                .scope
                .command
                .args()
                .find(|arg| arg.short == Some(short) || arg.short_alias == Some(short));
            let Some(arg) = found else {
                self.settle();
                return Err(error::unknown_short(&self.scope, &format!("-{short}")));
            };
            if !arg.takes_value() {
                self.apply(arg, Vec::new())?;
                continue;
            }
            let value = &raw[at + short.len_utf8()..];
            return match value {
                [] => self.option(arg, None),
                [b'=', value @ ..] | value => self.option(arg, Some(value)),
            };
        }
        if text.len() < raw.len() {
            let rest = String::from_utf8_lossy(&raw[text.len()..]);
            self.settle();
            return Err(error::unknown_short(&self.scope, &format!("-{rest}")));
        }
        Ok(State::Any)
    }

    fn option(&mut self, arg: &'static Arg, attached: Option<&[u8]>) -> Result<State, Stop> {
        if let Some(value) = attached {
            self.apply(arg, vec![part(value)])?;
            return Ok(State::Any);
        }
        self.resolve()?;
        self.pending = Some((arg, Vec::new()));
        Ok(State::Option(arg))
    }

    /// Checks and stores the values that wait.
    fn resolve(&mut self) -> Result<(), Stop> {
        match self.pending.take() {
            Some((arg, values)) => self.apply(arg, values),
            None => Ok(()),
        }
    }

    /// [`Self::resolve`] before another error. That error wins, but its usage
    /// line shows what was given so far.
    fn settle(&mut self) {
        let _ = self.resolve();
    }

    /// Acts on one use of an argument.
    fn apply(&mut self, arg: &'static Arg, words: Vec<Word>) -> Result<(), Stop> {
        self.resolve()?;
        if arg.long == HELP.long {
            return Err(Stop::Help {
                command: self.scope.command,
                path: self.scope.path(),
                is_error: false,
            });
        }
        if arg.long == VERSION.long {
            return Err(Stop::Version(self.scope.command));
        }
        if arg.takes_value() && words.is_empty() && arg.min > 0 {
            return Err(error::wrong_choice(arg, ""));
        }
        let given = self.matches.list.iter();
        let index = given.take_while(|given| given.arg.id() != arg.id()).count();
        if index == self.matches.list.len() {
            self.matches.list.push(Match {
                arg,
                values: Vec::new(),
            });
        } else if !arg.repeats {
            self.matches.list.remove(index);
            return Err(error::repeated(&self.scope, arg));
        }
        if !arg.takes_value() {
            return Ok(());
        }
        let mut values = Vec::with_capacity(words.len().max(1));
        if words.is_empty() {
            values.push(String::new());
        }
        for word in words {
            let text = match (word, arg.accepts) {
                (Ok(text), Accepts::Text) => text,
                (Ok(text), Accepts::OneOf(choices) | Accepts::Variant(choices))
                    if choices.contains(&&*text) =>
                {
                    text
                }
                (Ok(text), Accepts::Parsed(check)) => match check(&text) {
                    Ok(()) => text,
                    Err(why) => return Err(error::refused_value(arg, &text, &why)),
                },
                (Ok(text), Accepts::OneOf(_)) | (Ok(text) | Err(text), Accepts::Variant(_)) => {
                    return Err(error::wrong_choice(arg, &text));
                }
                (Err(_), _) => return Err(error::not_unicode(&self.scope)),
            };
            values.push(text);
        }
        let stored = &mut self.matches.list[index].values;
        if stored.is_empty() {
            *stored = values;
        } else {
            stored.append(&mut values);
        }
        Ok(())
    }

    fn given(&self) -> Vec<&'static Arg> {
        self.matches.list.iter().map(|given| given.arg).collect()
    }

    /// The checks after the last word: the missing command, then conflicts,
    /// then requirements.
    fn validate(&self) -> Result<(), Stop> {
        let command = self.scope.command;
        if command.needs_command() && self.matches.command.is_none() {
            return Err(Stop::Help {
                command,
                path: self.scope.path(),
                is_error: true,
            });
        }
        let given = self.given();
        for arg in &given {
            let others = conflicts(arg, &given);
            if !others.is_empty() {
                return Err(error::conflict(&self.scope, arg, &others, &given));
            }
        }
        let mut needed: Vec<_> = command.args().filter(|arg| arg.required).collect();
        for arg in &given {
            if let Some(required) = command.find(arg.requires)
                && !needed.iter().any(|arg| arg.id() == required.id())
            {
                needed.push(required);
            }
        }
        let is_missing =
            |arg: &&&Arg| !self.matches.has(arg.id()) && conflicts(arg, &given).is_empty();
        let missing: Vec<_> = needed.iter().filter(is_missing).copied().collect();
        if missing.is_empty() {
            Ok(())
        } else {
            Err(error::missing(&self.scope, &missing, &needed, &given))
        }
    }
}

/// Which of the `given` arguments exclude `arg`. One side declares it.
fn conflicts(arg: &Arg, given: &[&'static Arg]) -> Vec<&'static Arg> {
    let excludes = |other: &&&'static Arg| {
        arg.conflicts.contains(&other.id()) || other.conflicts.contains(&arg.id())
    };
    given.iter().filter(excludes).copied().collect()
}

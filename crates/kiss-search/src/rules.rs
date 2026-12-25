//! Ignore files, read as the crate `ignore` 0.4 reads `.gitignore`.

use crate::glob::{Glob, GlobOptions, Simple, parse};
use std::path::{Path, PathBuf};

/// What the last rule that matches a path says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    None,
    Ignore,
    /// A rule with `!` takes the path back in, also when it is hidden.
    Keep,
}

#[derive(Debug, Clone, Copy)]
struct Kind {
    keeps: bool,
    only_directories: bool,
}

/// Rule numbers by a text, sorted by the text.
#[derive(Debug, Default)]
struct Table(Vec<(Box<[u8]>, Vec<u32>)>);

impl Table {
    fn add(&mut self, key: String, number: u32) {
        let key = key.into_bytes().into_boxed_slice();
        match self.0.binary_search_by(|entry| entry.0.cmp(&key)) {
            Ok(at) => self.0[at].1.push(number),
            Err(at) => self.0.insert(at, (key, vec![number])),
        }
    }

    fn get(&self, key: &[u8]) -> &[u32] {
        match self.0.binary_search_by(|entry| (*entry.0).cmp(key)) {
            Ok(at) => &self.0[at].1,
            Err(_) => &[],
        }
    }
}

/// The rules of one ignore file.
#[derive(Debug, Default)]
pub struct Rules {
    kinds: Vec<Kind>,
    /// The rules that name a last component, its extension, or a whole path.
    names: Table,
    extensions: Table,
    paths: Table,
    /// The rules that need a real glob, last one first.
    globs: Vec<(u32, Glob)>,
}

impl Rules {
    /// Reads the text of an ignore file. A line that is not UTF-8 or not a glob is left out.
    pub fn parse(text: &[u8]) -> Self {
        let mut rules = Self::default();
        for (at, line) in text.split_inclusive(|byte| *byte == b'\n').enumerate() {
            let mut line = without_line_end(line);
            while at == 0
                && let Some(rest) = line.strip_prefix(b"\xEF\xBB\xBF")
            {
                line = rest;
            }
            if let Ok(line) = std::str::from_utf8(line) {
                rules.add_line(line);
            }
        }
        rules.globs.reverse();
        rules
    }

    /// The rules in a regular file, or none.
    pub fn read(path: &Path) -> Self {
        read_small(path).map_or_else(Self::default, |text| Self::parse(&text))
    }

    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }

    fn add_line(&mut self, text: &str) {
        if text.starts_with('#') {
            return;
        }
        let mut line = without_trailing_spaces(text);
        let (mut keeps, mut is_rooted) = (false, false);
        if line.starts_with("\\!") || line.starts_with("\\#") {
            line = &line[1..];
        } else {
            if let Some(rest) = line.strip_prefix('!') {
                (keeps, line) = (true, rest);
            }
            if let Some(rest) = line.strip_prefix('/') {
                (is_rooted, line) = (true, rest);
            }
        }
        if line.is_empty() {
            return;
        }
        let only_directories = line.ends_with('/');
        if only_directories {
            line = &line[..line.len() - 1];
            // The slash was escaped, so its escape goes too.
            line = line.strip_suffix('\\').unwrap_or(line);
        }
        // Without a slash inside, a rule holds at every depth.
        let anywhere = !is_rooted && !line.contains('/') && line != "**";
        // `directory/**` means what is inside the directory, not the directory itself.
        let inside = line.ends_with("/**");
        let glob = format!(
            "{}{line}{}",
            if anywhere { "**/" } else { "" },
            if inside { "/*" } else { "" }
        );
        let options = GlobOptions {
            literal_separator: true,
            allow_unclosed_class: true,
        };
        let Ok(tokens) = parse(&glob, options) else {
            return;
        };
        let number = self.kinds.len() as u32;
        self.kinds.push(Kind {
            keeps,
            only_directories,
        });
        match Simple::of(&tokens) {
            Some(Simple::Name(name)) => self.names.add(name, number),
            Some(Simple::Extension(extension)) => self.extensions.add(extension, number),
            Some(Simple::Path(path)) => self.paths.add(path, number),
            None => self.globs.push((number, Glob::of(&tokens, options))),
        }
    }

    /// The verdict on `path`, which is relative to the directory of the ignore file. Its last
    /// component starts at `name_at`.
    pub fn verdict(&self, path: &[u8], name_at: usize, is_directory: bool) -> Verdict {
        if self.kinds.is_empty() {
            return Verdict::None;
        }
        let holds = |number: u32| is_directory || !self.kinds[number as usize].only_directories;
        let name = &path[name_at..];
        let by_extension = match name.iter().rposition(|byte| *byte == b'.') {
            Some(dot) => self.extensions.get(&name[dot..]),
            None => &[],
        };
        let mut last = [self.names.get(name), by_extension, self.paths.get(path)]
            .into_iter()
            .flatten()
            .copied()
            .filter(|number| holds(*number))
            .max();
        for (number, glob) in &self.globs {
            if last.is_some_and(|last| last > *number) {
                break;
            }
            if holds(*number) && glob.is_match(path) {
                last = Some(*number);
                break;
            }
        }
        match last {
            None => Verdict::None,
            Some(number) if self.kinds[number as usize].keeps => Verdict::Keep,
            Some(_) => Verdict::Ignore,
        }
    }
}

/// A line without its line feed and the carriage return before that. A line that does not end keeps
/// a carriage return.
pub(crate) fn without_line_end(line: &[u8]) -> &[u8] {
    match line.strip_suffix(b"\n") {
        Some(line) => line.strip_suffix(b"\r").unwrap_or(line),
        None => line,
    }
}

/// Cuts spaces at the end, except after a backslash.
fn without_trailing_spaces(line: &str) -> &str {
    let mut end = 0;
    let mut bytes = line.bytes().enumerate();
    while let Some((at, byte)) = bytes.next() {
        if byte == b'\\' {
            if bytes.next().is_none() {
                return line;
            }
            end = at + 2;
        } else if byte != b' ' {
            end = at + 1;
        }
    }
    // An escape can end inside a character, whose other bytes follow and move the end.
    &line[..end]
}

/// The content of a regular file. Other things with this name count as no file.
pub(crate) fn read_small(path: &Path) -> Option<Vec<u8>> {
    path.metadata().ok().filter(|about| about.is_file())?;
    std::fs::read(path).ok()
}

/// Rules that hold everywhere: git's `core.excludesFile`. They are relative to the working directory
/// of the process, because the crate `ignore` reads them so.
#[derive(Debug, Default)]
pub struct GlobalRules {
    rules: Rules,
    root: Vec<u8>,
}

impl GlobalRules {
    /// Finds the file with the variables of the process, and reads it.
    pub fn from_env() -> Self {
        let named = |name| std::env::var_os(name).filter(|value| !value.is_empty());
        let home = std::env::home_dir();
        let config = named("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(home.as_ref()?.join(".config")));
        let sources = [
            named("GIT_CONFIG_GLOBAL").map(PathBuf::from),
            home.as_ref().map(|home| home.join(".gitconfig")),
            config.as_ref().map(|config| config.join("git/config")),
            named("GIT_CONFIG_SYSTEM")
                .map(PathBuf::from)
                .or_else(|| Some("/etc/gitconfig".into())),
        ];
        let excludes = sources.into_iter().flatten().find_map(|source| {
            let text = std::fs::read(source).ok()?;
            let path = excludes_file(&text)?;
            // `~` and `~/..` name the home directory; `~user` does not.
            Some(match (path.strip_prefix('~'), &home) {
                (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => {
                    let mut path = home.clone().into_os_string();
                    path.push(rest);
                    path.into()
                }
                _ => PathBuf::from(path),
            })
        });
        let file = excludes.or_else(|| Some(config?.join("git/ignore")));
        let Some(text) = file.and_then(|file| std::fs::read(file).ok()) else {
            return Self::default();
        };
        let root = std::env::current_dir().unwrap_or_default();
        Self {
            rules: Rules::parse(&text),
            root: root.as_os_str().as_encoded_bytes().to_vec(),
        }
    }

    /// The verdict on a path as the caller spells it.
    pub fn verdict(&self, path: &[u8], is_directory: bool) -> Verdict {
        if self.rules.is_empty() {
            return Verdict::None;
        }
        let mut path = path.strip_prefix(b"./").unwrap_or(path);
        if path.contains(&b'/')
            && let Some(rest) = path.strip_prefix(&*self.root)
            && !rest.is_empty()
        {
            path = rest.strip_prefix(b"/").unwrap_or(rest);
        }
        let name_at = path
            .iter()
            .rposition(|byte| *byte == b'/')
            .map_or(0, |at| at + 1);
        self.rules.verdict(path, name_at, is_directory)
    }
}

/// The value of `excludesFile` in the text of a git configuration. This follows the loose expression
/// of the crate `ignore`, not git's syntax: `(?im)^\s*excludesfile\s*=\s*"?\s*(\S+?)\s*"?\s*$`.
fn excludes_file(text: &[u8]) -> Option<&str> {
    const KEY: &[u8] = b"excludesfile";
    let skip_space = |mut at: usize| {
        while text.get(at).is_some_and(|byte| is_space(*byte)) {
            at += 1;
        }
        at
    };
    let starts = (0..text.len()).filter(|start| {
        // Only white space stands between the start of a line and the key.
        text[*start..]
            .get(..KEY.len())
            .is_some_and(|key| key.eq_ignore_ascii_case(KEY))
            && text[..*start]
                .iter()
                .rev()
                .find(|byte| **byte == b'\n' || !is_space(**byte))
                .is_none_or(|byte| *byte == b'\n')
    });
    for start in starts {
        let equals = skip_space(start + KEY.len());
        if text.get(equals) != Some(&b'=') {
            continue;
        }
        let from = skip_space(equals + 1);
        let quoted = (text.get(from) == Some(&b'"')).then(|| skip_space(from + 1));
        let value = quoted.and_then(|from| excludes_value(&text[from..]));
        if let Some(value) = value.or_else(|| excludes_value(&text[from..])) {
            return std::str::from_utf8(value).ok();
        }
    }
    None
}

/// The text up to the next white space, when only a quote and white space follow on its line.
fn excludes_value(text: &[u8]) -> Option<&[u8]> {
    let end = text
        .iter()
        .position(|byte| is_space(*byte))
        .unwrap_or(text.len());
    let (value, rest) = text.split_at(end);
    let line = rest
        .split(|byte| *byte == b'\n')
        .next()
        .unwrap_or_default()
        .trim_ascii();
    if value.is_empty() || !(line.is_empty() || line == b"\"") {
        return None;
    }
    Some(
        value
            .strip_suffix(b"\"")
            .filter(|value| !value.is_empty())
            .unwrap_or(value),
    )
}

fn is_space(byte: u8) -> bool {
    byte == b' ' || (b'\t'..=b'\r').contains(&byte)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The verdict of one ignore file for a file below it.
    fn verdict(rules: &str, path: &str) -> Verdict {
        let name_at = path.rfind('/').map_or(0, |at| at + 1);
        Rules::parse(rules.as_bytes()).verdict(path.as_bytes(), name_at, false)
    }

    #[test]
    fn the_last_matching_rule_wins_and_a_bang_allows() {
        assert_eq!(verdict("*.log\n!keep.log\n", "a/b/x.log"), Verdict::Ignore);
        assert_eq!(verdict("*.log\n!keep.log\n", "a/keep.log"), Verdict::Keep);
        assert_eq!(verdict("*.log\n", "a/log"), Verdict::None);
        assert_eq!(verdict("a?c\n!abc", "abc"), Verdict::Keep);
        assert_eq!(verdict("!abc\na?c", "abc"), Verdict::Ignore);
    }

    #[test]
    fn a_separator_anchors_a_rule_and_a_final_one_asks_for_a_directory() {
        assert_eq!(verdict("/build", "build"), Verdict::Ignore);
        assert_eq!(verdict("/build", "a/build"), Verdict::None);
        assert_eq!(verdict("a/build", "a/build"), Verdict::Ignore);
        assert_eq!(verdict("build/", "build"), Verdict::None);
        assert_eq!(
            Rules::parse(b"build/").verdict(b"build", 0, true),
            Verdict::Ignore
        );
    }

    #[test]
    fn double_stars_span_components() {
        assert_eq!(verdict("a/**/z", "a/z"), Verdict::Ignore);
        assert_eq!(verdict("**/gen/*.rs", "x/y/gen/m.rs"), Verdict::Ignore);
        assert_eq!(verdict("**/gen/*.rs", "gen/x/m.rs"), Verdict::None);
        assert_eq!(verdict("a/**", "a"), Verdict::None);
        assert_eq!(verdict("a/**", "a/b/c"), Verdict::Ignore);
    }

    #[test]
    fn lines_lose_spaces_marks_and_carriage_returns() {
        assert_eq!(
            verdict("\u{feff}a.txt  \r\nb.txt\r", "a.txt"),
            Verdict::Ignore
        );
        // The last line does not end, so its carriage return is a part of it.
        assert_eq!(verdict("a.txt\r\nb.txt\r", "b.txt"), Verdict::None);
        assert_eq!(verdict("a\\ ", "a "), Verdict::Ignore);
        assert_eq!(verdict("# a\n\\#b\n\\!c", "#b"), Verdict::Ignore);
        assert_eq!(verdict("# a\n\\#b\n\\!c", "!c"), Verdict::Ignore);
        // An invalid glob is skipped alone, and an open class is text.
        assert_eq!(verdict("[z-a]\n{a\nb", "b"), Verdict::Ignore);
        assert_eq!(verdict("[z", "[z"), Verdict::Ignore);
    }

    #[test]
    fn excludesfile_is_found_as_the_crate_finds_it() {
        let find = |text: &str| excludes_file(text.as_bytes()).map(str::to_owned);
        assert_eq!(
            find("[core]\n\texcludesFile = \"/a/b\"\n").as_deref(),
            Some("/a/b")
        );
        assert_eq!(
            find("excludesfile=~/x trailing\nEXCLUDESFILE = y").as_deref(),
            Some("y")
        );
        assert_eq!(
            find("excludesfile=\"/x y\"\nexcludesfile = \"/z\"  \n").as_deref(),
            Some("/z")
        );
        assert_eq!(find("my excludesfile = /x\n"), None);
        assert_eq!(find("[core]\n excludes = a\n"), None);
    }

    #[test]
    fn global_rules_are_relative_to_the_working_directory() {
        let global = GlobalRules {
            rules: Rules::parse(b"/top\n*.tmp"),
            root: b"/work".to_vec(),
        };
        assert_eq!(global.verdict(b"/work/top", false), Verdict::Ignore);
        assert_eq!(global.verdict(b"/work/a/top", false), Verdict::None);
        assert_eq!(global.verdict(b"/other/x.tmp", false), Verdict::Ignore);
    }
}

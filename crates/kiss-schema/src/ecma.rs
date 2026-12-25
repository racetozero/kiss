//! The grammar of JavaScript patterns: `Pattern[+UnicodeMode, +NamedCaptureGroups]` of ECMA 262.
//!
//! Beside that grammar a backslash is allowed before every character that is not a letter or a
//! digit, as patterns without the flag `u` have it. Names of Unicode properties are checked for
//! their form alone.

/// Whether `pattern` is a JavaScript pattern.
pub(crate) fn is_pattern(pattern: &str) -> bool {
    Parser::new(pattern).parse().is_some()
}

/// What a quantifier would apply to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Previous {
    Nothing,
    Atom,
    Assertion,
    Quantifier,
}

/// An open group with the names that its branches declared. Two groups can share a name only when
/// they are in different branches.
#[derive(Default)]
struct Frame {
    is_look_around: bool,
    current: Vec<String>,
    finished: Vec<String>,
}

struct Parser<'a> {
    rest: &'a str,
    previous: Previous,
    /// The whole pattern is the first frame.
    outer: Frame,
    open: Vec<Frame>,
    groups: u64,
    names: Vec<String>,
    back_numbers: Vec<u64>,
    back_names: Vec<String>,
}

impl<'a> Parser<'a> {
    fn new(pattern: &'a str) -> Self {
        Self {
            rest: pattern,
            previous: Previous::Nothing,
            outer: Frame::default(),
            open: Vec::new(),
            groups: 0,
            names: Vec::new(),
            back_numbers: Vec::new(),
            back_names: Vec::new(),
        }
    }

    fn bump(&mut self) -> Option<char> {
        let mut chars = self.rest.chars();
        let next = chars.next();
        self.rest = chars.as_str();
        next
    }

    fn eat(&mut self, mark: &str) -> bool {
        let after = self.rest.strip_prefix(mark);
        self.rest = after.unwrap_or(self.rest);
        after.is_some()
    }

    fn expect(&mut self, mark: &str) -> Option<()> {
        self.eat(mark).then_some(())
    }

    /// At least one character that `accepts` takes.
    fn word(&mut self, accepts: impl Fn(char) -> bool) -> Option<&'a str> {
        let end = self.rest.find(|c| !accepts(c)).unwrap_or(self.rest.len());
        let (word, rest) = self.rest.split_at(end);
        self.rest = rest;
        (!word.is_empty()).then_some(word)
    }

    fn frame(&mut self) -> &mut Frame {
        self.open.last_mut().unwrap_or(&mut self.outer)
    }

    fn parse(mut self) -> Option<()> {
        while let Some(c) = self.bump() {
            match c {
                '|' => {
                    let frame = self.frame();
                    frame.finished.append(&mut frame.current);
                    self.previous = Previous::Nothing;
                }
                '(' => {
                    self.open_group()?;
                    self.previous = Previous::Nothing;
                }
                ')' => self.close_group()?,
                '*' | '+' | '?' => self.quantified()?,
                '{' => {
                    self.count()?;
                    self.quantified()?;
                }
                '}' | ']' => return None,
                '^' | '$' => self.previous = Previous::Assertion,
                '\\' => self.previous = self.escape()?,
                '[' => {
                    self.class()?;
                    self.previous = Previous::Atom;
                }
                _ => self.previous = Previous::Atom,
            }
        }
        let is_sound = self.open.is_empty()
            && self.back_numbers.iter().all(|n| *n <= self.groups)
            && self.back_names.iter().all(|name| self.names.contains(name));
        is_sound.then_some(())
    }

    fn quantified(&mut self) -> Option<()> {
        if self.previous != Previous::Atom {
            return None;
        }
        self.eat("?");
        self.previous = Previous::Quantifier;
        Some(())
    }

    /// A number of any length, as its digits without leading zeros and how many they are. In this
    /// form numbers compare by value.
    fn number(&mut self) -> Option<(usize, &'a str)> {
        let digits = self.word(|c| c.is_ascii_digit())?.trim_start_matches('0');
        Some((digits.len(), digits))
    }

    /// `n}`, `n,}` or `n,m}`
    fn count(&mut self) -> Option<()> {
        let low = self.number()?;
        if self.eat(",") && !self.rest.starts_with('}') && low > self.number()? {
            return None;
        }
        self.expect("}")
    }

    fn open_group(&mut self) -> Option<()> {
        let mut is_look_around = false;
        if !self.eat("?") {
            self.groups += 1;
        } else if self.eat("=") || self.eat("!") || self.eat("<=") || self.eat("<!") {
            is_look_around = true;
        } else if self.eat("<") {
            let name = self.name()?;
            let is_known = |frame: &Frame| frame.current.contains(&name);
            if is_known(&self.outer) || self.open.iter().any(is_known) {
                return None;
            }
            self.names.push(name.clone());
            self.frame().current.push(name);
            self.groups += 1;
        } else if !self.eat(":") {
            self.modifiers()?;
        }
        self.open.push(Frame {
            is_look_around,
            ..Frame::default()
        });
        Some(())
    }

    /// `ims-ims:` with each letter once.
    fn modifiers(&mut self) -> Option<()> {
        let letters = self.word(|c| "ims-".contains(c))?;
        let is_repeated = |(at, c): (usize, char)| letters[..at].contains(c);
        if letters == "-" || letters.char_indices().any(is_repeated) {
            return None;
        }
        self.expect(":")
    }

    fn close_group(&mut self) -> Option<()> {
        let mut group = self.open.pop()?;
        let outer = &mut self.frame().current;
        outer.append(&mut group.current);
        outer.append(&mut group.finished);
        self.previous = if group.is_look_around {
            Previous::Assertion
        } else {
            Previous::Atom
        };
        Some(())
    }

    /// `name>`
    fn name(&mut self) -> Option<String> {
        let mut name = String::new();
        loop {
            let c = match self.bump()? {
                '>' => return (!name.is_empty()).then_some(name),
                '\\' => {
                    self.expect("u")?;
                    char::from_u32(self.unicode_escape()?)?
                }
                c => c,
            };
            let is_part = c.is_alphabetic()
                || matches!(c, '$' | '_')
                || !name.is_empty() && (c.is_numeric() || matches!(c, '\u{200C}' | '\u{200D}'));
            if !is_part {
                return None;
            }
            name.push(c);
        }
    }

    fn escape(&mut self) -> Option<Previous> {
        let before = self.rest;
        match self.bump()? {
            'b' | 'B' => return Some(Previous::Assertion),
            'd' | 'D' | 's' | 'S' | 'w' | 'W' => {}
            'p' | 'P' => self.property()?,
            'k' => {
                self.expect("<")?;
                let name = self.name()?;
                self.back_names.push(name);
            }
            '1'..='9' => {
                self.rest = before;
                let digits = self.word(|c| c.is_ascii_digit())?;
                self.back_numbers.push(digits.parse().unwrap_or(u64::MAX));
            }
            c => {
                self.character(c)?;
            }
        }
        Some(Previous::Atom)
    }

    /// The code point of an escape that starts with `c`.
    fn character(&mut self, c: char) -> Option<u32> {
        Some(match c {
            'f' => 0x0C,
            'n' => 0x0A,
            'r' => 0x0D,
            't' => 0x09,
            'v' => 0x0B,
            'c' => self.bump().filter(char::is_ascii_alphabetic)? as u32 % 32,
            '0' if !self.rest.starts_with(|c: char| c.is_ascii_digit()) => 0,
            'x' => self.hexadecimal(2)?,
            'u' => self.unicode_escape()?,
            c if !c.is_alphanumeric() => c as u32,
            _ => return None,
        })
    }

    fn hexadecimal(&mut self, digits: usize) -> Option<u32> {
        (0..digits).try_fold(0, |value, _| Some(value * 16 + self.bump()?.to_digit(16)?))
    }

    fn unicode_escape(&mut self) -> Option<u32> {
        if self.eat("{") {
            let digits = self.word(|c| c.is_ascii_hexdigit())?;
            self.expect("}")?;
            let digits = digits.trim_start_matches('0');
            return if digits.is_empty() {
                Some(0)
            } else {
                u32::from_str_radix(digits, 16)
                    .ok()
                    .filter(|value| *value <= 0x10_FFFF)
            };
        }
        let lead = self.hexadecimal(4)?;
        let after_lead = self.rest;
        // Two halves of a surrogate pair are one character.
        if (0xD800..0xDC00).contains(&lead) && self.eat("\\u") {
            if let Some(trail @ 0xDC00..0xE000) = self.hexadecimal(4) {
                return Some(0x10000 + ((lead - 0xD800) << 10) + (trail - 0xDC00));
            }
            self.rest = after_lead;
        }
        Some(lead)
    }

    /// `{Name}` or `{Name=Value}`
    fn property(&mut self) -> Option<()> {
        let is_part = |c: char| c.is_ascii_alphanumeric() || c == '_';
        self.expect("{")?;
        self.word(is_part)?;
        if self.eat("=") {
            self.word(is_part)?;
        }
        self.expect("}")
    }

    fn class(&mut self) -> Option<()> {
        self.eat("^");
        while !self.eat("]") {
            let from = self.class_atom()?;
            // A dash at the end stands for itself.
            if !self.rest.starts_with("-]") && self.eat("-") {
                let to = self.class_atom()?;
                if from? > to? {
                    return None;
                }
            }
        }
        Some(())
    }

    /// One character of a class. The inner `None` is a set such as `\d`, which ends no range.
    fn class_atom(&mut self) -> Option<Option<u32>> {
        let c = self.bump()?;
        if c != '\\' {
            return Some(Some(c as u32));
        }
        Some(match self.bump()? {
            'b' => Some(0x08),
            'd' | 'D' | 's' | 'S' | 'w' | 'W' => None,
            'p' | 'P' => {
                self.property()?;
                None
            }
            c => Some(self.character(c)?),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::is_pattern;

    #[test]
    fn the_grammar_is_that_of_ecma_262() {
        for good in [
            "",
            r"^\d{3}-\w+$",
            r"\u{1F600}[😀]\cA\x41\0",
            r"(?<a>x)\k<a>|(?<a>y)",
            r"(?i-s:a)(?=b)(?<!c)",
            r"[\b\-\d][^]",
            r"a{2,}?b{007}",
            r"\p{Script=Greek}\/\_",
            r"(?<a>x)\k<a>",
        ] {
            assert!(is_pattern(good), "{good}");
        }
        for bad in [
            "(",
            ")",
            "a**",
            "*a",
            "a{2,1}",
            "a{",
            "}",
            "]",
            r"\a",
            r"\1",
            r"\k<a>",
            "[b-a]",
            r"[\d-x]",
            "(?<a>x)(?<a>y)",
            "(?P<a>x)",
            "(?i)a",
            "(?ii:a)",
            "(?-:a)",
            "(?=a)*",
            "^*",
            r"\u{110000}",
            r"\p{}",
            r"\01",
            r"\u12",
        ] {
            assert!(!is_pattern(bad), "{bad}");
        }
    }
}

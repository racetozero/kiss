//! Reads TeX math.

use super::symbols::symbol;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Token {
    /// `\name`
    Command,
    /// `\` with another character.
    Control,
    /// Letters, numbers, punctuation and non-ASCII characters: shown as written.
    Text,
    /// Brackets, parentheses and braces.
    Bracket(u8),
    Super,
    Sub,
    Align,
    NextRow,
    /// White space and comments.
    Trivia,
    End,
}

/// A token and its place in the source.
#[derive(Clone, Copy)]
struct Lexeme {
    token: Token,
    start: usize,
    end: usize,
}

/// The nodes between two brackets, with the white space before them. Without nodes, it ends after
/// the first token, as in the crate.
pub struct Body {
    pub nodes: Vec<Node>,
    pub start: usize,
    pub end: usize,
}

/// A body in braces or brackets.
pub struct Group {
    pub body: Body,
}

pub struct Node {
    pub kind: Kind,
    pub start: usize,
    pub end: usize,
}

pub enum Kind {
    /// The source text of the node.
    Text,
    /// The source text without its backslash.
    Control,
    Symbol,
    Group(Group),
    Fraction {
        over: Group,
        under: Group,
    },
    Root {
        degree: Option<Group>,
        body: Group,
    },
    Accent {
        mark: char,
        body: Group,
    },
    Script {
        base: Box<Node>,
        sup: Option<Box<Node>>,
        sub: Option<Box<Node>>,
    },
    Delimited {
        open: String,
        body: Body,
        close: String,
    },
    Environment {
        name: String,
        rows: Vec<Vec<Body>>,
    },
}

/// Groups inside groups. Deeper input is refused, so hostile text cannot exhaust the stack.
const MAX_DEPTH: usize = 200;

struct Parser<'a> {
    source: &'a str,
    lexemes: Vec<Lexeme>,
    at: usize,
    depth: usize,
}

pub fn parse(source: &str) -> Option<Body> {
    let mut parser = Parser {
        source,
        lexemes: lex(source)?,
        at: 0,
        depth: 0,
    };
    parser.body(|_, _| false)
}

/// The tokens, with [`Token::End`] at the end. A character that
/// TeX math does not have makes all of it invalid.
fn lex(source: &str) -> Option<Vec<Lexeme>> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(c) = source[at..].chars().next() {
        let start = at;
        at += c.len_utf8();
        let rest = &source[at..];
        let count = |is_part: fn(char) -> bool| rest.len() - rest.trim_start_matches(is_part).len();
        let is_letter = |c: char| c.is_ascii_alphabetic();
        let is_digit = |c: char| c.is_ascii_digit();
        let token = match c {
            '\\' => match rest.chars().next()? {
                '\r' | '\n' => return None,
                '\\' => {
                    at += 1;
                    Token::NextRow
                }
                c if is_letter(c) => {
                    at += count(is_letter);
                    Token::Command
                }
                c => {
                    at += c.len_utf8();
                    Token::Control
                }
            },
            'a'..='z' | 'A'..='Z' => {
                at += count(is_letter);
                Token::Text
            }
            '0'..='9' => {
                at += count(is_digit);
                let fraction = source[at..].strip_prefix('.');
                if let Some(rest) = fraction.filter(|rest| rest.starts_with(is_digit)) {
                    at = source.len() - rest.trim_start_matches(is_digit).len();
                }
                Token::Text
            }
            '{' | '}' | '[' | ']' | '(' | ')' => Token::Bracket(c as u8),
            '^' => Token::Super,
            '_' => Token::Sub,
            '&' => Token::Align,
            '%' => {
                at += rest.find(['\r', '\n']).unwrap_or(rest.len());
                Token::Trivia
            }
            ' ' | '\t' | '\r' | '\n' => Token::Trivia,
            c if c.is_ascii_punctuation() || !c.is_ascii() => Token::Text,
            _ => return None,
        };
        out.push(Lexeme {
            token,
            start,
            end: at,
        });
    }
    out.push(Lexeme {
        token: Token::End,
        start: at,
        end: at,
    });
    Some(out)
}

impl<'a> Parser<'a> {
    /// The token after any white space and comments, which are skipped.
    fn peek(&mut self) -> Lexeme {
        while self.lexemes[self.at].token == Token::Trivia {
            self.at += 1;
        }
        self.lexemes[self.at]
    }

    fn next(&mut self) -> Lexeme {
        let lexeme = self.lexemes[self.at];
        if lexeme.token != Token::End {
            self.at += 1;
        }
        lexeme
    }

    fn text(&self, lexeme: Lexeme) -> &'a str {
        &self.source[lexeme.start..lexeme.end]
    }

    fn expect(&mut self, token: Token) -> Option<Lexeme> {
        self.peek();
        Some(self.next()).filter(|lexeme| lexeme.token == token)
    }

    /// Reads nodes up to the end, or to the token for which `stops` holds.
    fn body(&mut self, stops: fn(&Self, Lexeme) -> bool) -> Option<Body> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        let first = self.lexemes[self.at];
        let mut nodes = Vec::new();
        loop {
            let next = self.peek();
            if next.token == Token::End || stops(self, next) {
                break;
            }
            nodes.push(self.node()?);
        }

        self.depth -= 1;
        let end = nodes.last().map_or(first.end, |node: &Node| node.end);
        Some(Body {
            nodes,
            start: first.start,
            end,
        })
    }

    /// Reads one node with its scripts.
    fn node(&mut self) -> Option<Node> {
        let base = self.primary()?;
        if matches!(base.kind, Kind::Environment { .. }) {
            return Some(base);
        }
        let (start, mut end) = (base.start, base.end);
        let (mut sup, mut sub) = (None, None);
        loop {
            let script = match self.peek().token {
                Token::Super => &mut sup,
                Token::Sub => &mut sub,
                _ => break,
            };
            self.next();
            // Of the brackets only a group can be a script.
            let argument = match self.peek().token {
                Token::Text | Token::Control | Token::Bracket(b'{') => self.primary()?,
                Token::Command => {
                    let Lexeme { start, end, .. } = self.next();
                    let kind = Kind::Symbol;
                    symbol(&self.source[start + 1..end])?;
                    Node { kind, start, end }
                }
                _ => return None,
            };
            end = argument.end;
            // A second script of one kind on the same base is an error.
            if script.replace(Box::new(argument)).is_some() {
                return None;
            }
        }
        if sup.is_none() && sub.is_none() {
            return Some(base);
        }
        let base = Box::new(base);
        let kind = Kind::Script { base, sup, sub };
        Some(Node { kind, start, end })
    }

    fn primary(&mut self) -> Option<Node> {
        let Lexeme { token, start, end } = self.peek();
        let kind = match token {
            Token::Bracket(b'{') => Kind::Group(self.group()?),
            Token::Command => self.command()?,
            Token::Text | Token::Bracket(b'(' | b')' | b'[' | b']') => Kind::Text,
            Token::Control => Kind::Control,
            _ => return None,
        };
        if matches!(kind, Kind::Text | Kind::Control) {
            self.next();
            return Some(Node { kind, start, end });
        }
        let end = self.lexemes[self.at - 1].end;
        Some(Node { kind, start, end })
    }

    fn command(&mut self) -> Option<Kind> {
        let name = self.peek();
        let name = &self.text(name)[1..];
        self.next();
        let mut accent = |mark| {
            let body = self.group()?;
            Some(Kind::Accent { mark, body })
        };
        match name {
            "hat" => accent('\u{302}'),
            "bar" => accent('\u{305}'),
            "tilde" => accent('\u{303}'),
            "vec" => accent('\u{20d7}'),
            "frac" | "dfrac" | "tfrac" => Some(Kind::Fraction {
                over: self.group()?,
                under: self.group()?,
            }),
            "sqrt" => {
                let mut degree = None;
                if self.peek().token == Token::Bracket(b'[') {
                    self.next();
                    let body = self.body(|_, l| l.token == Token::Bracket(b']'))?;
                    self.expect(Token::Bracket(b']'))?;
                    degree = Some(Group { body });
                }
                let body = self.group()?;
                Some(Kind::Root { degree, body })
            }
            "left" => {
                let open = self.delimiter()?;
                let body = self.body(|parser, l| parser.text(l) == "\\right")?;
                self.expect(Token::Command)?;
                let close = self.delimiter()?;
                Some(Kind::Delimited { open, body, close })
            }
            "begin" => self.environment(),
            "quad" | "qquad" => Some(Kind::Symbol),
            name => symbol(name).map(|_| Kind::Symbol),
        }
    }

    fn group(&mut self) -> Option<Group> {
        self.expect(Token::Bracket(b'{'))?;
        let body = self.body(|_, l| l.token == Token::Bracket(b'}'))?;
        self.expect(Token::Bracket(b'}'))?;
        Some(Group { body })
    }

    /// The text that a `\left` or `\right` delimiter shows; `.` shows nothing.
    fn delimiter(&mut self) -> Option<String> {
        let lexeme = self.peek();
        self.next();
        let text = self.text(lexeme);
        let is_known = match lexeme.token {
            Token::Bracket(_) | Token::Control => true,
            // Of the text tokens only punctuation is a delimiter.
            Token::Text => text.starts_with(|c: char| c.is_ascii_punctuation()),
            _ => false,
        };
        is_known.then(|| if text == "." { "" } else { text }.to_owned())
    }

    /// The source between braces, without white space and comments around it.
    fn name(&mut self) -> Option<&'a str> {
        self.expect(Token::Bracket(b'{'))?;
        let start = self.peek().start;
        let mut end = start;
        loop {
            let lexeme = self.next();
            match lexeme.token {
                Token::Bracket(b'}') => return Some(&self.source[start..end]),
                Token::End => return None,
                _ => end = lexeme.end,
            }
        }
    }

    fn environment(&mut self) -> Option<Kind> {
        let name = self.name()?;
        match name {
            "matrix" | "pmatrix" | "bmatrix" | "Bmatrix" | "vmatrix" | "Vmatrix" | "cases"
            | "aligned" | "split" => {}
            "array" => {
                self.name()?;
            }
            _ => return None,
        }
        let mut rows = Vec::new();
        loop {
            let next = self.peek();
            if next.token == Token::End || self.text(next) == "\\end" {
                break;
            }

            let mut cells = Vec::new();
            loop {
                cells.push(self.body(|parser, l| {
                    matches!(l.token, Token::Align | Token::NextRow) || parser.text(l) == "\\end"
                })?);
                if self.peek().token != Token::Align {
                    break;
                }
                self.next();
            }
            if self.peek().token == Token::NextRow {
                self.next();
            }
            rows.push(cells);
        }
        self.expect(Token::Command)?;
        let name = (self.name()? == name).then(|| name.to_owned())?;
        Some(Kind::Environment { name, rows })
    }
}

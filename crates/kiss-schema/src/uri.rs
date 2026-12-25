//! URI references: which texts are one, and what they name beside a base (RFC 3986 and 3987).

use std::borrow::Cow;
use std::fmt;
use std::net::Ipv6Addr;

/// The base of a schema without an address of its own.
pub(crate) const DEFAULT_BASE: &str = "json-schema:///";

// The characters that a part may hold beside letters, digits and `-._~!$&'()*+,;=`.
const USER: &str = ":";
const NAME: &str = "";
const FIRST_SEGMENT: &str = "@";
const PATH: &str = ":@/";
const QUERY: &str = ":@/?";

/// Why a text is not a URI reference, or names nothing beside its base.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum UriError {
    Character(usize),
    Percent(usize),
    Address(usize),
    OpaqueBase,
}

impl fmt::Display for UriError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Character(at) => write!(f, "unexpected character at index {at}"),
            Self::Percent(at) => write!(f, "invalid percent-encoded octet at index {at}"),
            Self::Address(at) => write!(f, "invalid IPv6 address at index {at}"),
            Self::OpaqueBase => f.write_str(
                "when base has a rootless path and no authority, reference should either have \
                 scheme, be empty or start with '#'",
            ),
        }
    }
}

/// `user@host:port`. The user keeps its `@` and the port its colon.
#[derive(Clone, Copy)]
struct Authority<'a> {
    user: &'a str,
    host: &'a str,
    port: &'a str,
}

/// The parts of a URI reference, still percent-encoded.
#[derive(Clone, Copy)]
struct Uri<'a> {
    scheme: Option<&'a str>,
    authority: Option<Authority<'a>>,
    path: &'a str,
    query: Option<&'a str>,
    fragment: Option<&'a str>,
}

/// Reads a text from the left. An IRI also holds characters above ASCII.
struct Reader<'a> {
    text: &'a str,
    at: usize,
    is_iri: bool,
}

impl<'a> Reader<'a> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn eat(&mut self, mark: &str) -> bool {
        let found = self.text[self.at..].starts_with(mark);
        if found {
            self.at += mark.len();
        }
        found
    }

    fn take_while(&mut self, accepts: impl Fn(char) -> bool) -> &'a str {
        let rest = &self.text[self.at..];
        let taken = &rest[..rest.find(|c| !accepts(c)).unwrap_or(rest.len())];
        self.at += taken.len();
        taken
    }

    /// Reads up to the first character that is neither plain, nor `%XX`, nor in `more`.
    fn component(&mut self, more: &str) -> Result<&'a str, UriError> {
        self.component_with(more, |_| false)
    }

    fn component_with(
        &mut self,
        more: &str,
        is_extra: impl Fn(char) -> bool,
    ) -> Result<&'a str, UriError> {
        let (start, is_iri) = (self.at, self.is_iri);
        loop {
            self.take_while(|c| {
                c.is_ascii_alphanumeric()
                    || "-._~!$&'()*+,;=".contains(c)
                    || more.contains(c)
                    || is_iri && is_iri_char(c)
                    || is_extra(c)
            });
            if self.peek() != Some(b'%') {
                return Ok(&self.text[start..self.at]);
            }
            if percent_byte(&self.text.as_bytes()[self.at..]).is_none() {
                return Err(UriError::Percent(self.at));
            }
            self.at += 3;
        }
    }
}

/// The letters above ASCII that RFC 3987 adds.
fn is_iri_char(c: char) -> bool {
    matches!(c, '\u{A0}'..='\u{D7FF}' | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFEF}')
        || matches!(c, '\u{10000}'..='\u{DFFFF}' | '\u{E1000}'..='\u{EFFFF}')
            && c as u32 & 0xFFFF <= 0xFFFD
}

/// The characters for private use, which only the query of an IRI may hold.
fn is_private_char(c: char) -> bool {
    matches!(c, '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..) && c as u32 & 0xFFFF <= 0xFFFD
}

/// The byte that `text` starts with as `%XX`.
pub(crate) fn percent_byte(text: &[u8]) -> Option<u8> {
    let [b'%', high, low, ..] = text else {
        return None;
    };
    let digit = |c: u8| (c as char).to_digit(16);
    // Two hexadecimal digits fit in a byte.
    Some((digit(*high)? * 16 + digit(*low)?) as u8)
}

impl<'a> Uri<'a> {
    /// Reads a reference as the crate `fluent-uri` does, which decides the index in an error.
    fn parse(text: &'a str, is_iri: bool) -> Result<Self, UriError> {
        let mut reader = Reader {
            text,
            at: 0,
            is_iri,
        };
        let word = reader.take_while(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
        let mut uri = Self {
            scheme: None,
            authority: None,
            path: "",
            query: None,
            fragment: None,
        };
        if reader.eat(":") {
            if !word.starts_with(|c: char| c.is_ascii_alphabetic()) {
                return Err(UriError::Character(0));
            }
            uri.scheme = Some(word);
        } else {
            reader.at = 0;
        }
        if reader.eat("//") {
            uri.authority = Some(reader.authority()?);
            let start = reader.at;
            uri.path = reader.component(PATH)?;
            if !uri.path.is_empty() && !uri.path.starts_with('/') {
                return Err(UriError::Character(start));
            }
        } else {
            let start = reader.at;
            if uri.scheme.is_none() {
                // `a:b` would read as a scheme, so the first part of a relative path has no colon.
                reader.component(FIRST_SEGMENT)?;
                if reader.peek() == Some(b':') {
                    return Err(UriError::Character(reader.at));
                }
            }
            reader.component(PATH)?;
            uri.path = &text[start..reader.at];
        }
        if reader.eat("?") {
            uri.query = Some(reader.component_with(QUERY, |c| is_iri && is_private_char(c))?);
        }
        if reader.eat("#") {
            uri.fragment = Some(reader.component(QUERY)?);
        }
        if reader.peek().is_some() {
            return Err(UriError::Character(reader.at));
        }
        Ok(uri)
    }

    /// The text of an absolute URI, so that equal URIs have equal texts.
    fn normal(&self) -> String {
        let scheme = self.scheme.unwrap_or_default().to_ascii_lowercase();
        let mut out = format!("{scheme}:");
        if let Some(Authority { user, host, port }) = self.authority {
            out.push_str("//");
            out.push_str(&decoded(user));
            // The letters of a host have no case, but those of the `%XX` that stay are capitals.
            out.push_str(&decoded(&decoded(host).to_ascii_lowercase()));
            let default = match scheme.as_str() {
                "http" | "ws" => ":80",
                "https" | "wss" => ":443",
                "ftp" => ":21",
                _ => ":",
            };
            if port != ":" && port != default {
                out.push_str(port);
            }
        }
        let mut path = decoded(self.path);
        if path.starts_with('/') {
            path = Cow::Owned(without_dots(&path));
        }
        if self.authority.is_none() && path.starts_with("//") {
            out.push_str("/.");
        }
        out.push_str(&path);
        if let Some(query) = self.query {
            out.push('?');
            out.push_str(&decoded(query));
        }
        if let Some(fragment) = self.fragment {
            out.push('#');
            out.push_str(&decoded(fragment));
        }
        out
    }
}

impl<'a> Reader<'a> {
    fn authority(&mut self) -> Result<Authority<'a>, UriError> {
        let start = self.at;
        let whole = self.component(USER)?;
        let user = if self.eat("@") {
            &self.text[start..self.at]
        } else {
            if let Some((host, port)) = whole.split_once(':') {
                let port_at = start + host.len() + 1;
                if let Some(second) = port.rfind(':') {
                    return Err(UriError::Character(port_at + second));
                }
                if let Some(wrong) = port.find(|c: char| !c.is_ascii_digit()) {
                    return Err(UriError::Character(port_at + wrong));
                }
            }
            self.at = start;
            ""
        };
        let start = self.at;
        if self.eat("[") {
            self.address()?;
        } else {
            self.component(NAME)?;
        }
        let host = &self.text[start..self.at];
        let start = self.at;
        if self.eat(":") {
            self.take_while(|c| c.is_ascii_digit());
        }
        let port = &self.text[start..self.at];
        Ok(Authority { user, host, port })
    }

    /// The rest of `[::1]` or `[v1.x]`.
    fn address(&mut self) -> Result<(), UriError> {
        let start = self.at;
        let digits = self.take_while(|c| c.is_ascii_hexdigit() || c == ':' || c == '.');
        if digits.is_empty() || digits.starts_with('.') {
            self.at = start;
            let is_future = (self.eat("v") || self.eat("V"))
                && !self.take_while(|c| c.is_ascii_hexdigit()).is_empty()
                && self.eat(".")
                && !self
                    .take_while(|c| c.is_ascii_alphanumeric() || "-._~!$&'()*+,;=:".contains(c))
                    .is_empty();
            if !is_future {
                return Err(UriError::Character(self.at));
            }
        } else if digits.parse::<Ipv6Addr>().is_err() {
            return Err(UriError::Address(start));
        }
        if self.eat("]") {
            Ok(())
        } else {
            Err(UriError::Character(self.at))
        }
    }
}

/// Whether `text` is a URI reference that names its scheme.
pub(crate) fn is_uri(text: &str, is_iri: bool) -> bool {
    Uri::parse(text, is_iri).is_ok_and(|uri| uri.scheme.is_some())
}

pub(crate) fn is_uri_reference(text: &str, is_iri: bool) -> bool {
    Uri::parse(text, is_iri).is_ok()
}

/// What `reference` names beside `base`, in normal form. The fragment of the absolute base takes
/// no part.
pub(crate) fn resolve(base: &str, reference: &str) -> Result<String, UriError> {
    if reference.starts_with('#') && base.ends_with(reference) {
        return Ok(base.to_owned());
    }
    let mut uri = Uri::parse(reference, false)?;
    if uri.scheme.is_some() {
        return Ok(uri.normal());
    }
    let base = Uri::parse(base, false)?;
    let is_opaque = base.authority.is_none() && !base.path.starts_with('/');
    if is_opaque && !reference.is_empty() && !reference.starts_with('#') {
        return Err(UriError::OpaqueBase);
    }
    uri.scheme = base.scheme;
    let joined;
    if uri.authority.is_none() {
        uri.authority = base.authority;
        if uri.path.is_empty() {
            uri.path = base.path;
            uri.query = uri.query.or(base.query);
        } else if !uri.path.starts_with('/') {
            let folder = base.path.rfind('/').map_or("/", |at| &base.path[..=at]);
            joined = format!("{folder}{}", uri.path);
            uri.path = &joined;
        }
    }
    Ok(uri.normal())
}

/// `text` with `%41` as `A` where the character needs no encoding, and the other `%xx` in capitals.
fn decoded(text: &str) -> Cow<'_, str> {
    if !text.contains('%') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        let code = &rest[at..at + 3];
        match percent_byte(code.as_bytes()) {
            Some(byte) if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) => {
                out.push(byte as char);
            }
            _ => out.push_str(&code.to_ascii_uppercase()),
        }
        rest = &rest[at + 3..];
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// An absolute path without its `.` and `..` parts.
fn without_dots(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for part in path.split_inclusive('/') {
        match part.trim_end_matches('/') {
            ".." => {
                // The slash at the start stays.
                let parent = out[..out.len().saturating_sub(1)].rfind('/').unwrap_or(0);
                out.truncate(parent + 1);
            }
            "." => {}
            _ => out.push_str(part),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_are_read_as_rfc_3986_says() {
        for good in [
            "",
            "a",
            "a/b:c",
            "//host",
            "http://u:p@h:80/p?q#f",
            "urn:a:b",
            "#a%20b",
            "?q",
            "http://[::1]:8/",
            "//[v1.a:b]",
        ] {
            assert!(is_uri_reference(good, false), "{good}");
        }
        for (bad, error) in [
            ("a b", UriError::Character(1)),
            ("a:b c", UriError::Character(3)),
            ("1:b", UriError::Character(0)),
            (":a", UriError::Character(0)),
            ("http://h:8a/", UriError::Character(10)),
            ("%2", UriError::Percent(0)),
            ("#a#b", UriError::Character(2)),
            ("http://[::1/", UriError::Character(11)),
            ("http://[1::2::3]/", UriError::Address(8)),
            ("<a>", UriError::Character(0)),
            ("http://a@b@c/", UriError::Character(10)),
            ("é", UriError::Character(0)),
        ] {
            assert_eq!(Uri::parse(bad, false).err(), Some(error), "{bad}");
        }
        assert!(is_uri("http://é/ß", true));
        assert!(!is_uri("a", false));
    }

    #[test]
    fn references_resolve_beside_their_base() {
        for (base, reference, expected) in [
            ("http://a/b/c/d;p?q", "../g", "http://a/b/g"),
            ("http://a/b/c/d;p?q", "g?y#s", "http://a/b/c/g?y#s"),
            ("http://a/b/c/d;p?q", "", "http://a/b/c/d;p?q"),
            ("http://a/b/c/d;p?q", "../../../g", "http://a/g"),
            (DEFAULT_BASE, "item.json", "json-schema:///item.json"),
            ("http://a/b", "HTTP://A:80/%7eb/./c", "http://a/~b/c"),
            ("urn:a:b", "#x", "urn:a:b#x"),
        ] {
            assert_eq!(resolve(base, reference).as_deref(), Ok(expected));
        }
        assert_eq!(resolve("urn:a:b", "c"), Err(UriError::OpaqueBase));
    }
}

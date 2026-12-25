//! `format`, `contentEncoding` and `contentMediaType`, as strict as the crate `jsonschema`.

use crate::document::Draft;
use crate::ecma;
use crate::pattern::contains;
use crate::uri::{is_uri, is_uri_reference, percent_byte};
use regex_syntax::hir::{Class, ClassUnicode, HirKind};
use serde_json::Value;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::LazyLock;

/// Whether `draft` checks the format `name`. The rest is ignored.
pub(crate) fn is_known(name: &str, draft: Draft) -> bool {
    match name {
        "date" | "date-time" | "email" | "hostname" | "ipv4" | "ipv6" | "regex" | "time"
        | "uri" => true,
        "json-pointer" | "uri-reference" | "uri-template" => draft >= Draft::Draft6,
        "iri" | "iri-reference" | "relative-json-pointer" => draft >= Draft::Draft7,
        "duration" | "uuid" => draft >= Draft::Draft201909,
        _ => false,
    }
}

pub(crate) fn matches(text: &str, name: &str, draft: Draft) -> bool {
    match name {
        "date" => is_date(text),
        "time" => is_time(text),
        "date-time" => text
            .split_once(['T', 't'])
            .is_some_and(|(date, time)| is_date(date) && is_time(time)),
        "duration" => is_duration(text),
        "email" => is_email(text),
        // Up to draft 6 a host name can hold any label that starts with `xn--`.
        "hostname" => is_hostname(text) && (draft < Draft::Draft7 || has_sound_labels(text)),
        "ipv4" => text.parse::<Ipv4Addr>().is_ok(),
        "ipv6" => text.parse::<Ipv6Addr>().is_ok(),
        "uri" => is_uri(text, false),
        "uri-reference" => is_uri_reference(text, false),
        "iri" => is_uri(text, true),
        "iri-reference" => is_uri_reference(text, true),
        "uri-template" => is_uri_template(text),
        "json-pointer" => text.is_empty() || is_pointer(text),
        "relative-json-pointer" => is_relative_pointer(text),
        "regex" => ecma::is_pattern(text),
        "uuid" => is_uuid(text),
        _ => true,
    }
}

/// The value of `text` when it is a number of two digits.
fn two_digits(text: &str) -> Option<u32> {
    let is_number = text.len() == 2 && text.bytes().all(|c| c.is_ascii_digit());
    is_number.then(|| text.parse().ok()).flatten()
}

fn is_date(text: &str) -> bool {
    let mut parts = text.split('-');
    let (Some(year), Some(month), Some(day), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let (Some(century), Some(year), Some(month), Some(day)) = (
        year.get(..2).and_then(two_digits),
        year.get(2..).and_then(two_digits),
        two_digits(month),
        two_digits(day),
    ) else {
        return false;
    };
    let is_leap = year % 4 == 0 && (year != 0 || century % 4 == 0);
    let last = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap => 29,
        2 => 28,
        _ => 0,
    };
    (1..=last).contains(&day)
}

/// The minutes since midnight of `hh:mm`.
fn clock(text: &str) -> Option<u32> {
    let (hour, minute) = text.split_once(':')?;
    let (hour, minute) = (two_digits(hour)?, two_digits(minute)?);
    (hour < 24 && minute < 60).then_some(hour * 60 + minute)
}

fn is_time(text: &str) -> bool {
    let (Some(minutes), Some(":"), Some(second)) = (
        text.get(..5).and_then(clock),
        text.get(5..6),
        text.get(6..8).and_then(two_digits),
    ) else {
        return false;
    };
    let mut zone = &text[8..];
    if let Some(fraction) = zone.strip_prefix('.') {
        zone = fraction.trim_start_matches(|c: char| c.is_ascii_digit());
        if zone.len() == fraction.len() {
            return false;
        }
    }
    let offset = match zone.split_at_checked(1) {
        Some(("Z" | "z", "")) => Some(0),
        Some(("+", offset)) => clock(offset).map(|offset| 24 * 60 - offset),
        Some(("-", offset)) => clock(offset),
        _ => None,
    };
    // A leap second comes only at the end of a day in UTC.
    offset.is_some_and(|offset| {
        second < 60 || second == 60 && (minutes + offset) % (24 * 60) == 23 * 60 + 59
    })
}

fn is_duration(text: &str) -> bool {
    let Some(text) = text.strip_prefix('P') else {
        return false;
    };
    // Units come in their order, each at most once. Years with days leave the months out, and
    // hours with seconds the minutes, which is not allowed.
    let units = |mut text: &str, allowed: &[&str]| {
        let mut found = String::new();
        while !text.is_empty() {
            let unit = text.trim_start_matches(|c: char| c.is_ascii_digit());
            if unit.is_empty() || unit.len() == text.len() {
                return false;
            }
            let (unit, rest) = unit.split_at(unit.chars().next().map_or(0, char::len_utf8));
            found.push_str(unit);
            text = rest;
        }
        allowed.contains(&found.as_str())
    };
    let (date, time) = match text.split_once('T') {
        Some((date, time)) => (date, Some(time)),
        None => (text, None),
    };
    let is_date = units(date, &["Y", "M", "D", "YM", "MD", "YMD"]);
    match time {
        None => is_date || units(date, &["W"]),
        Some(time) => {
            (is_date || date.is_empty()) && units(time, &["H", "M", "S", "HM", "MS", "HMS"])
        }
    }
}

fn is_hostname(text: &str) -> bool {
    text.len() <= 253
        && text.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

/// Whether the labels with `--` in the third place are Punycode for text that a name can hold.
fn has_sound_labels(text: &str) -> bool {
    text.split('.')
        .filter(|label| label.get(2..4) == Some("--"))
        .all(|label| {
            label
                .strip_prefix("xn--")
                .and_then(decode_punycode)
                .is_some_and(|label| is_sound_label(&label))
        })
}

/// The characters of a Punycode label (RFC 3492).
fn decode_punycode(text: &str) -> Option<Vec<char>> {
    let (basic, encoded) = match text.rsplit_once('-') {
        Some((basic, encoded)) if !basic.is_empty() => (basic, encoded),
        _ => ("", text),
    };
    let mut out: Vec<char> = basic.chars().collect();
    let (mut code, mut index, mut bias) = (128_u32, 0_u32, 72_u32);
    let mut digits = encoded.bytes().peekable();
    while digits.peek().is_some() {
        let before = index;
        let mut weight = 1_u32;
        for step in 1_u32.. {
            let digit = match digits.next()? {
                c @ b'0'..=b'9' => u32::from(c - b'0') + 26,
                c if c.is_ascii_alphabetic() => u32::from(c.to_ascii_lowercase() - b'a'),
                _ => return None,
            };
            index = index.checked_add(digit.checked_mul(weight)?)?;
            let least = (step * 36).saturating_sub(bias).clamp(1, 26);
            if digit < least {
                break;
            }
            weight = weight.checked_mul(36 - least)?;
        }
        let count = u32::try_from(out.len()).ok()? + 1;
        let mut delta = (index - before) / if before == 0 { 700 } else { 2 };
        delta += delta / count;
        bias = 0;
        while delta > 455 {
            delta /= 35;
            bias += 36;
        }
        bias += 36 * delta / (delta + 38);
        code = code.checked_add(index / count)?;
        index %= count;
        out.insert(index as usize, char::from_u32(code)?);
        index += 1;
    }
    Some(out)
}

/// The set that a bracketed class of Unicode properties stands for.
fn class(pattern: &str) -> ClassUnicode {
    match regex_syntax::parse(pattern).map(regex_syntax::hir::Hir::into_kind) {
        Ok(HirKind::Class(Class::Unicode(class))) => class,
        _ => ClassUnicode::empty(),
    }
}

/// The rules of RFC 5892 for a label, as the crate has them.
fn is_sound_label(label: &[char]) -> bool {
    // Characters that a label can hold, and among them the marks, which start none.
    static ALLOWED: LazyLock<ClassUnicode> = LazyLock::new(|| {
        class(r"[\x00-\x7F‌‍·͵׳״۽۾་〇・぀-ヿ一-鿿\p{L}\p{Mn}\p{Mc}\p{Nd}--[ـߺ〮〯〱-〵〻]]")
    });
    static MARKS: LazyLock<ClassUnicode> = LazyLock::new(|| class(r"\p{M}"));
    if label.first().is_some_and(|c| contains(&MARKS, *c)) {
        return false;
    }
    let near = |index: usize, step: isize| {
        index
            .checked_add_signed(step)
            .and_then(|index| label.get(index).copied())
    };
    let is_sound = label.iter().enumerate().all(|(index, c)| {
        contains(&ALLOWED, *c)
            && match c {
                '\u{200D}' => near(index, -1).is_some_and(|c| VIRAMAS.contains(&(c as u32))),
                '\u{B7}' => near(index, -1) == Some('l') && near(index, 1) == Some('l'),
                '\u{375}' => matches!(near(index, 1), Some('\u{370}'..='\u{3FF}')),
                '\u{5F3}' | '\u{5F4}' => {
                    matches!(near(index, -1), Some('\u{590}'..='\u{5FF}'))
                }
                _ => true,
            }
    });
    let has = |accepts: fn(&char) -> bool| label.iter().any(accepts);
    let has_kana =
        has(|c| *c != '\u{30FB}' && matches!(c, '\u{3040}'..='\u{30FF}' | '\u{4E00}'..='\u{9FFF}'));
    is_sound
        && (has_kana || !has(|c| *c == '\u{30FB}'))
        && !(has(|c| matches!(c, '\u{660}'..='\u{669}'))
            && has(|c| matches!(c, '\u{6F0}'..='\u{6F9}')))
}

const VIRAMAS: [u32; 50] = [
    0x94D, 0x9CD, 0xA4D, 0xACD, 0xB4D, 0xBCD, 0xC4D, 0xCCD, 0xD4D, 0xDCA, 0xE3A, 0xF84, 0x1039,
    0x1714, 0x1734, 0x17D2, 0x1A60, 0x1B44, 0x1BAA, 0x1BF2, 0x1BF3, 0x2D7F, 0xA806, 0xA8C4, 0xA953,
    0xABED, 0x10A3F, 0x11046, 0x1107F, 0x110B9, 0x11133, 0x111C0, 0x11235, 0x112EA, 0x1134D,
    0x11442, 0x114C2, 0x115BF, 0x1163F, 0x116B6, 0x1172B, 0x11839, 0x119E0, 0x11A34, 0x11A47,
    0x11A99, 0x11C3F, 0x11D44, 0x11D45, 0x11D97,
];

/// The crate `email_address` with its default options, for an ASCII address on a sound host.
fn is_email(text: &str) -> bool {
    let mut address = text;
    // `Name <a@b.c>` is an address too.
    if let Some((name, right)) = text.rsplit_once(" <") {
        let Some(inner) = right.trim().strip_suffix('>') else {
            return false;
        };
        if name.trim().is_empty() && inner.starts_with('<') {
            return false;
        }
        address = inner;
    } else if address.starts_with('<') {
        return false;
    }
    let Some((local, domain)) = address.rsplit_once('@') else {
        return false;
    };
    let is_sound_local = match local.strip_prefix('"').and_then(|l| l.strip_suffix('"')) {
        // Nothing in quotes is an address only without a name before it.
        Some("") => text.starts_with("\"\"@"),
        Some(quoted) => is_quoted(quoted),
        None => local.split('.').all(|atom| {
            let is_atom = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-/=?^_`{|}~".contains(c);
            !atom.is_empty() && atom.chars().all(is_atom)
        }),
    };
    if !is_sound_local || local.len() > 64 || domain.is_empty() || domain.len() > 254 {
        return false;
    }
    match domain.strip_prefix('[').and_then(|d| d.strip_suffix(']')) {
        Some(address) => match address.split_at_checked(5) {
            Some((mark, address)) if mark.eq_ignore_ascii_case("ipv6:") => {
                address.parse::<Ipv6Addr>().is_ok()
            }
            _ => address.parse::<Ipv4Addr>().is_ok(),
        },
        None => is_hostname(domain) && has_sound_labels(domain),
    }
}

fn is_quoted(text: &str) -> bool {
    let mut bytes = text.bytes();
    while let Some(c) = bytes.next() {
        let is_fine = match c {
            b'\\' => bytes.next().is_some_and(|c| c.is_ascii_graphic()),
            b'\t' | b' ' => true,
            c => c.is_ascii_graphic() && c != b'"',
        };
        if !is_fine {
            return false;
        }
    }
    true
}

/// `/a/b`, with `~` only as `~0` and `~1`.
fn is_pointer(text: &str) -> bool {
    text.starts_with('/')
        && text
            .split('~')
            .skip(1)
            .all(|after| after.starts_with(['0', '1']))
}

fn is_relative_pointer(text: &str) -> bool {
    let rest = text.trim_start_matches(|c: char| c.is_ascii_digit());
    let digits = &text[..text.len() - rest.len()];
    !digits.is_empty()
        && (digits == "0" || !digits.starts_with('0'))
        && (rest.is_empty() || rest == "#" || is_pointer(rest))
}

fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(index, c)| match index {
            8 | 13 | 18 | 23 => c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// RFC 6570, with the slips of the crate: a name can start with a digit, and a length has four
/// digits.
fn is_uri_template(text: &str) -> bool {
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        rest = if c == '{' {
            let Some((expression, after)) = rest[1..].split_once('}') else {
                return false;
            };
            let operators = ['+', '#', '.', '/', ';', '?', '&', '=', ',', '!', '@', '|'];
            let variables = expression.strip_prefix(operators).unwrap_or(expression);
            if !variables.split(',').all(is_template_variable) {
                return false;
            }
            after
        } else if c == '%' {
            if percent_byte(rest.as_bytes()).is_none() {
                return false;
            }
            &rest[3..]
        } else if c <= ' ' || "\"<>\\^`|}\x7F".contains(c) {
            return false;
        } else {
            &rest[c.len_utf8()..]
        };
    }
    true
}

/// `a.b`, `a*` or `a:3`
fn is_template_variable(text: &str) -> bool {
    let (name, length) = match text.split_once(':') {
        Some((name, length)) => (name, Some(length)),
        None => (text, None),
    };
    let name = name.strip_suffix('*').unwrap_or(name);
    let is_part = |part: &str| {
        let mut rest = part;
        while let Some(at) = rest.find('%') {
            if percent_byte(&rest.as_bytes()[at..]).is_none() {
                return false;
            }
            rest = &rest[at + 3..];
        }
        !part.is_empty()
            && part
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'%')
    };
    name.split('.').all(is_part)
        && length.is_none_or(|length| {
            (1..=4).contains(&length.len())
                && !length.starts_with('0')
                && length.bytes().all(|c| c.is_ascii_digit())
        })
}

pub(crate) fn is_known_encoding(name: &str) -> bool {
    matches!(
        name,
        "base64" | "base64url" | "base32" | "base32hex" | "base16"
    )
}

/// Why `text` is not JSON in this encoding, or in this encoding at all when `is_json` is not set.
pub(crate) fn content_error(text: &str, encoding: Option<&str>, is_json: bool) -> Option<String> {
    let value = || Value::from(text);
    let mut content = text.as_bytes();
    let decoded;
    if let Some(encoding) = encoding {
        let Some(bytes) = decode(content, encoding) else {
            return Some(format!(
                r#"{} is not compliant with "{encoding}" content encoding"#,
                value()
            ));
        };
        decoded = bytes;
        content = &decoded;
    }
    if !is_json {
        return None;
    }
    if let Err(error) = std::str::from_utf8(content) {
        return Some(error.to_string());
    }
    serde_json::from_slice::<Value>(content).is_err().then(|| {
        format!(
            r#"{} is not compliant with "application/json" media type"#,
            value()
        )
    })
}

/// The bytes behind `text`, or `None` when it breaks the strict rules of the crate
/// `data-encoding`: full padding and no stray bits.
fn decode(text: &[u8], encoding: &str) -> Option<Vec<u8>> {
    let (letters, width, group): (&[u8], usize, usize) = match encoding {
        "base64" => (
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/",
            6,
            4,
        ),
        "base64url" => (
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_",
            6,
            4,
        ),
        "base32" => (b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567", 5, 8),
        "base32hex" => (b"0123456789ABCDEFGHIJKLMNOPQRSTUV", 5, 8),
        _ => (b"0123456789ABCDEF", 4, 2),
    };
    let mut out = Vec::with_capacity(text.len() * width / 8);
    for part in text.chunks(group) {
        let count = part.iter().position(|c| *c == b'=').unwrap_or(part.len());
        let bits = part[..count].iter().try_fold(0_u64, |bits, c| {
            let c = if width == 4 {
                c.to_ascii_uppercase()
            } else {
                *c
            };
            let value = letters.iter().position(|letter| *letter == c)?;
            Some(bits << width | value as u64)
        })?;
        // What is left over holds no whole letter and only zeros.
        let (size, spare) = (count * width, count * width % 8);
        let is_whole = part.len() == group
            && part[count..].iter().all(|c| *c == b'=')
            && (count == group || width > 4)
            && count > 0
            && spare < width
            && bits & ((1 << spare) - 1) == 0;
        if !is_whole {
            return None;
        }
        out.extend(&(bits << (64 - size)).to_be_bytes()[..size / 8]);
    }
    Some(out)
}

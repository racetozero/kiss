//! Terminal key decoding and key-spec parsing ("ctrl+x", "alt+enter").

use memchr::memmem;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Key {
    Char(char),
    Enter,
    Tab,
    BackTab,
    Backspace,
    Delete,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Escape,
    F(u8),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct KeyEvent {
    pub key: Key,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Default for Key {
    fn default() -> Self {
        Key::Char(' ')
    }
}

impl KeyEvent {
    pub fn char(c: char) -> Self {
        KeyEvent {
            key: Key::Char(c),
            ..Default::default()
        }
    }

    pub fn ctrl(c: char) -> Self {
        KeyEvent {
            key: Key::Char(c),
            ctrl: true,
            ..Default::default()
        }
    }

    /// Parse a spec like "ctrl+x", "alt+enter", "shift+tab", "escape".
    pub fn parse(spec: &str) -> Option<KeyEvent> {
        let mut event = KeyEvent::default();
        let parts: Vec<&str> = spec.split('+').collect();
        let (mods, key_part) = parts.split_at(parts.len().checked_sub(1)?);
        for m in mods {
            match m.to_lowercase().as_str() {
                "ctrl" | "control" => event.ctrl = true,
                "alt" | "meta" | "option" => event.alt = true,
                "shift" => event.shift = true,
                _ => return None,
            }
        }
        let key = key_part.first()?.to_lowercase();
        event.key = match key.as_str() {
            "enter" | "return" => Key::Enter,
            "tab" if event.shift => {
                event.shift = false;
                Key::BackTab
            }
            "tab" => Key::Tab,
            "backtab" => Key::BackTab,
            "backspace" => Key::Backspace,
            "delete" | "del" => Key::Delete,
            "up" => Key::Up,
            "down" => Key::Down,
            "left" => Key::Left,
            "right" => Key::Right,
            "home" => Key::Home,
            "end" => Key::End,
            "pageup" => Key::PageUp,
            "pagedown" => Key::PageDown,
            "escape" | "esc" => Key::Escape,
            "space" => Key::Char(' '),
            k if k.len() == 1 => Key::Char(k.chars().next()?),
            k if k.starts_with('f') => Key::F(k[1..].parse().ok()?),
            _ => return None,
        };
        Some(event)
    }
}

impl fmt::Display for KeyEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.ctrl {
            f.write_str("ctrl+")?;
        }
        if self.alt {
            f.write_str("alt+")?;
        }
        if self.shift {
            f.write_str("shift+")?;
        }
        match self.key {
            Key::Char(' ') => f.write_str("space"),
            Key::Char(c) => write!(f, "{c}"),
            Key::Enter => f.write_str("enter"),
            Key::Tab => f.write_str("tab"),
            Key::BackTab => f.write_str("backtab"),
            Key::Backspace => f.write_str("backspace"),
            Key::Delete => f.write_str("delete"),
            Key::Up => f.write_str("up"),
            Key::Down => f.write_str("down"),
            Key::Left => f.write_str("left"),
            Key::Right => f.write_str("right"),
            Key::Home => f.write_str("home"),
            Key::End => f.write_str("end"),
            Key::PageUp => f.write_str("pageup"),
            Key::PageDown => f.write_str("pagedown"),
            Key::Escape => f.write_str("escape"),
            Key::F(number) => write!(f, "f{number}"),
        }
    }
}

/// Decode raw terminal input bytes into key events (with leftover bytes kept
/// for the next read). Handles the common CSI/SS3 sequences, alt-prefix, and
/// bracketed paste.
#[derive(Debug, Default)]
pub struct InputDecoder {
    buffer: Vec<u8>,
    escape_since: Option<std::time::Instant>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum InputEvent {
    Key(KeyEvent),
    /// A held key auto-repeating (kitty keyboard protocol). Treat it as a
    /// press unless the key is being held on purpose, as Space is for voice.
    KeyRepeat(KeyEvent),
    KeyRelease(KeyEvent),
    Paste(String),
    /// Terminal focus reporting (CSI I / CSI O).
    Focus(bool),
}

const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";

/// Holds the bytes of a paste back until its end is here, so that a long paste, which a terminal
/// gives in many small parts, wakes the program once.
#[derive(Debug, Default)]
pub struct PasteCollector {
    held: Vec<u8>,
    in_paste: bool,
}

impl PasteCollector {
    /// Everything to decode now, or `None` while a paste goes on.
    pub fn push(&mut self, bytes: &[u8]) -> Option<Vec<u8>> {
        let seen = self.held.len().saturating_sub(PASTE_END.len() - 1);
        self.held.extend_from_slice(bytes);
        if self.in_paste && memmem::find(&self.held[seen..], PASTE_END).is_none() {
            return None;
        }
        self.in_paste = memmem::rfind(&self.held, PASTE_START)
            .is_some_and(|start| memmem::find(&self.held[start..], PASTE_END).is_none());
        (!self.in_paste).then(|| std::mem::take(&mut self.held))
    }
}

impl InputDecoder {
    pub fn feed(&mut self, bytes: &[u8], out: &mut Vec<InputEvent>) {
        // Only the new part of an unfinished paste, and an end that began before it, can finish it.
        let in_paste = self.buffer.starts_with(PASTE_START);
        let seen = (self.buffer.len() + 1)
            .saturating_sub(PASTE_END.len())
            .max(PASTE_START.len());
        self.buffer.extend_from_slice(bytes);
        if in_paste && memmem::find(&self.buffer[seen..], PASTE_END).is_none() {
            return;
        }
        let mut at = 0;
        while let Some((event, consumed)) = try_decode(&self.buffer[at..]) {
            at += consumed;
            out.extend(event);
        }
        self.buffer.drain(..at);
        if self.pending_escape().is_some() {
            self.escape_since
                .get_or_insert_with(std::time::Instant::now);
        } else {
            self.escape_since = None;
        }
    }

    /// The key the buffer means if no more bytes arrive: a lone ESC is
    /// Escape, and `ESC [` or `ESC O` is Alt+`[` or Alt+`O`. Longer partial
    /// sequences, such as a paste still arriving, keep waiting.
    fn pending_escape(&self) -> Option<KeyEvent> {
        match self.buffer.as_slice() {
            [0x1b] => Some(KeyEvent {
                key: Key::Escape,
                ..Default::default()
            }),
            [0x1b, next @ (b'[' | b'O')] => Some(KeyEvent {
                key: Key::Char(*next as char),
                alt: true,
                ..Default::default()
            }),
            _ => None,
        }
    }

    /// Give split escape sequences a short window before treating ESC as a key.
    pub fn escape_deadline(&self) -> Option<std::time::Instant> {
        self.escape_since
            .map(|since| since + std::time::Duration::from_millis(30))
    }

    /// Call when escape_deadline expires without receiving more bytes.
    pub fn flush_escape(&mut self, out: &mut Vec<InputEvent>) {
        if let Some(key) = self.pending_escape() {
            self.buffer.clear();
            self.escape_since = None;
            out.push(InputEvent::Key(key));
        }
    }
}

/// Try to decode one event from the buffer head. Returns (event, bytes
/// consumed). None means incomplete input, wait for more bytes.
fn try_decode(buf: &[u8]) -> Option<(Option<InputEvent>, usize)> {
    if buf.is_empty() {
        return None;
    }
    if buf[0] != 0x1b {
        return decode_plain(buf);
    }
    // A lone ESC may be the first byte of a fragmented focus/key report.
    // The input owner calls flush_escape after the disambiguation deadline.
    if buf.len() == 1 {
        return None;
    }
    match buf[1] {
        b'[' => decode_csi(buf),
        b'O' => {
            if buf.len() < 3 {
                return None;
            }
            // Some terminals put a modifier digit before the final
            // byte, such as ESC O 5 P for Ctrl+F1.
            let digits = buf[2..].iter().take_while(|b| b.is_ascii_digit()).count();
            let &final_byte = buf.get(2 + digits)?;
            let consumed = 3 + digits;
            let mut event = KeyEvent::default();
            if let Some(m) = std::str::from_utf8(&buf[2..2 + digits])
                .ok()
                .and_then(|digits| digits.parse::<u8>().ok())
            {
                let m = m.saturating_sub(1);
                event.shift = m & 1 != 0;
                event.alt = m & 2 != 0;
                event.ctrl = m & 4 != 0;
            }
            event.key = match final_byte {
                b'A' => Key::Up,
                b'B' => Key::Down,
                b'C' => Key::Right,
                b'D' => Key::Left,
                b'H' => Key::Home,
                b'F' => Key::End,
                b'P' => Key::F(1),
                b'Q' => Key::F(2),
                b'R' => Key::F(3),
                b'S' => Key::F(4),
                b'M' => Key::Enter,
                // The keypad in application keypad mode, which another
                // program can leave on.
                b'p'..=b'y' => Key::Char(char::from(b'0' + final_byte - b'p')),
                b'j' => Key::Char('*'),
                b'k' => Key::Char('+'),
                b'l' => Key::Char(','),
                b'm' => Key::Char('-'),
                b'n' => Key::Char('.'),
                b'o' => Key::Char('/'),
                b'X' => Key::Char('='),
                _ => return Some((None, consumed)),
            };
            Some((Some(InputEvent::Key(event)), consumed))
        }
        // Alt+arrow from terminals that prefix the whole sequence with ESC,
        // for example ESC ESC [D for Option+Left. Without this, `[D` would
        // reach the editor as text.
        0x1b if buf.len() > 2 && matches!(buf[2], b'[' | b'O') => {
            let (event, consumed) = try_decode(&buf[1..])?;
            let event = event.map(|e| match e {
                InputEvent::Key(mut k) => {
                    k.alt = true;
                    InputEvent::Key(k)
                }
                other => other,
            });
            Some((event, consumed + 1))
        }
        // Two Escape presses in one read. The first is Escape, and the
        // second waits in case a sequence follows it.
        0x1b => Some((
            Some(InputEvent::Key(KeyEvent {
                key: Key::Escape,
                ..Default::default()
            })),
            1,
        )),
        // Alt+key: ESC then a normal byte.
        _ => {
            let (event, consumed) = decode_plain(&buf[1..])?;
            let event = event.map(|e| match e {
                InputEvent::Key(mut k) => {
                    k.alt = true;
                    InputEvent::Key(k)
                }
                other => other,
            });
            Some((event, consumed + 1))
        }
    }
}

fn decode_plain(buf: &[u8]) -> Option<(Option<InputEvent>, usize)> {
    let byte = *buf.first()?;
    let event = match byte {
        b'\r' => Some(InputEvent::Key(KeyEvent {
            key: Key::Enter,
            ..Default::default()
        })),
        // Some terminals send Shift+Enter as line feed instead of a
        // modified Enter escape sequence. Keep carriage return as submit
        // and treat line feed as the newline shortcut.
        b'\n' => Some(InputEvent::Key(KeyEvent {
            key: Key::Enter,
            shift: true,
            ..Default::default()
        })),
        b'\t' => Some(InputEvent::Key(KeyEvent {
            key: Key::Tab,
            ..Default::default()
        })),
        0x7f | 0x08 => Some(InputEvent::Key(KeyEvent {
            key: Key::Backspace,
            ..Default::default()
        })),
        0x01..=0x1a => {
            let c = (byte - 1 + b'a') as char;
            Some(InputEvent::Key(KeyEvent {
                key: Key::Char(c),
                ctrl: true,
                ..Default::default()
            }))
        }
        // Ctrl+Space, Ctrl+\, Ctrl+], Ctrl+^, and Ctrl+_ without the
        // Kitty keyboard protocol.
        0x00 | 0x1c..=0x1f => Some(InputEvent::Key(KeyEvent {
            key: Key::Char(match byte {
                0x00 => ' ',
                _ => (byte - 0x1c + b'\\') as char,
            }),
            ctrl: true,
            ..Default::default()
        })),
        _ => {
            // UTF-8 char. A byte that cannot start one, or a sequence that
            // is not valid UTF-8, is dropped so later input still decodes.
            let Some(len) = utf8_len(byte) else {
                return Some((None, 1));
            };
            // A byte that cannot continue the character ends it now; do
            // not wait for more input behind it.
            if buf[1..buf.len().min(len)]
                .iter()
                .any(|byte| byte & 0xc0 != 0x80)
            {
                return Some((None, 1));
            }
            if buf.len() < len {
                return None;
            }
            let Some(c) = std::str::from_utf8(&buf[..len])
                .ok()
                .and_then(|s| s.chars().next())
            else {
                return Some((None, 1));
            };
            // C1 control codes, such as U+0085, are not text.
            if c.is_control() {
                return Some((None, len));
            }
            return Some((Some(InputEvent::Key(KeyEvent::char(c))), len));
        }
    };
    Some((event, 1))
}

fn decode_csi(buf: &[u8]) -> Option<(Option<InputEvent>, usize)> {
    // Find the final byte of the CSI sequence.
    let mut end = 2;
    while end < buf.len() {
        let b = buf[end];
        if (0x40..=0x7e).contains(&b) {
            break;
        }
        end += 1;
    }
    if end >= buf.len() {
        return None; // incomplete
    }
    let final_byte = buf[end];
    let params: String = buf[2..end].iter().map(|&b| b as char).collect();
    let consumed = end + 1;

    if params.is_empty() && matches!(final_byte, b'I' | b'O') {
        return Some((Some(InputEvent::Focus(final_byte == b'I')), consumed));
    }

    // Bracketed paste: ESC[200~ ... ESC[201~
    if final_byte == b'~' && params == "200" {
        let rest = &buf[consumed..];
        let pos = memmem::find(rest, PASTE_END)?;
        let text = String::from_utf8_lossy(&rest[..pos]).into_owned();
        return Some((
            Some(InputEvent::Paste(text)),
            consumed + pos + PASTE_END.len(),
        ));
    }

    let mut event = KeyEvent::default();
    let mut command = false;
    // Modifier encoding: CSI 1;<mods> X or CSI <num>;<mods> ~
    let parts: Vec<&str> = params.split(';').collect();
    let modifier_parts = parts.get(1).map(|part| part.split(':').collect::<Vec<_>>());
    let event_type = modifier_parts
        .as_ref()
        .and_then(|parts| parts.get(1))
        .and_then(|event_type| event_type.parse::<u8>().ok());
    if let Some(m) = modifier_parts
        .as_ref()
        .and_then(|parts| parts.first())
        .and_then(|modifier| modifier.parse::<u8>().ok())
    {
        let m = m.saturating_sub(1);
        event.shift = m & 1 != 0;
        event.alt = m & 2 != 0;
        event.ctrl = m & 4 != 0;
        // Kitty reports macOS Command as Super (8).
        command = m & 8 != 0;
    }
    event.key = match final_byte {
        b'A' => Key::Up,
        b'B' => Key::Down,
        // Command+Left/Right go to the line start or end, as in macOS
        // text fields.
        b'C' if command => Key::End,
        b'D' if command => Key::Home,
        b'C' => Key::Right,
        b'D' => Key::Left,
        b'H' => Key::Home,
        b'F' => Key::End,
        b'Z' => Key::BackTab,
        // F1-F4 with modifiers: CSI 1;<mods> P/Q/R/S
        b'P' => Key::F(1),
        b'Q' => Key::F(2),
        b'R' => Key::F(3),
        b'S' => Key::F(4),
        b'~' if parts.first() == Some(&"27") => {
            // xterm modifyOtherKeys: CSI 27;<mods>;<codepoint>~
            match parts
                .get(2)
                .and_then(|p| p.parse::<u32>().ok())
                .and_then(char::from_u32)
            {
                Some('\r') | Some('\n') => Key::Enter,
                Some('\t') if event.shift => {
                    event.shift = false;
                    Key::BackTab
                }
                Some('\t') => Key::Tab,
                Some('\x1b') => Key::Escape,
                // Shift+Backspace is CSI 27;2;127~.
                Some('\x7f') | Some('\x08') => Key::Backspace,
                // Other control codes (C0 and C1) are not text.
                Some(c) if c.is_control() => return Some((None, consumed)),
                Some(c) => Key::Char(c),
                None => return Some((None, consumed)),
            }
        }
        b'~' => match parts.first().and_then(|p| p.parse::<u8>().ok()) {
            Some(1) | Some(7) => Key::Home,
            Some(3) => Key::Delete,
            Some(4) | Some(8) => Key::End,
            Some(5) => Key::PageUp,
            Some(6) => Key::PageDown,
            Some(number @ 11..=15) => Key::F(number - 10),
            Some(number @ 17..=21) => Key::F(number - 11),
            Some(number @ 23..=24) => Key::F(number - 12),
            _ => return Some((None, consumed)),
        },
        b'u' => {
            // Kitty keyboard protocol: codepoint;mods u
            match parts
                .first()
                .and_then(|p| p.split(':').next())
                .and_then(|p| p.parse::<u32>().ok())
                .and_then(char::from_u32)
            {
                Some('\t') if event.shift => {
                    event.shift = false;
                    Key::BackTab
                }
                Some('\t') => Key::Tab,
                Some('\r') | Some('\u{e046}') => Key::Enter,
                Some('\x1b') => Key::Escape,
                // Command+Backspace deletes to the line start, as the
                // Ctrl+U that Ghostty and iTerm2 send for it.
                Some('\x7f') if command => {
                    event.ctrl = true;
                    Key::Char('u')
                }
                // Modified Backspace, such as Option+Backspace (CSI 127;3u).
                Some('\x7f') => Key::Backspace,
                // Kitty reports F13-F35 as private-use code points.
                Some(c @ '\u{e020}'..='\u{e036}') => Key::F((c as u32 - 0xe020 + 13) as u8),
                // Kitty reports keypad keys as private-use code points
                // from KP_0 (57399) to KP_BEGIN (57427).
                Some(c @ '\u{e037}'..='\u{e040}') => {
                    Key::Char(char::from(b'0' + (c as u32 - 0xe037) as u8))
                }
                Some('\u{e041}') => Key::Char('.'),
                Some('\u{e042}') => Key::Char('/'),
                Some('\u{e043}') => Key::Char('*'),
                Some('\u{e044}') => Key::Char('-'),
                Some('\u{e045}') => Key::Char('+'),
                Some('\u{e047}') => Key::Char('='),
                Some('\u{e048}') => Key::Char(','),
                Some('\u{e049}') => Key::Left,
                Some('\u{e04a}') => Key::Right,
                Some('\u{e04b}') => Key::Up,
                Some('\u{e04c}') => Key::Down,
                Some('\u{e04d}') => Key::PageUp,
                Some('\u{e04e}') => Key::PageDown,
                Some('\u{e04f}') => Key::Home,
                Some('\u{e050}') => Key::End,
                Some('\u{e052}') => Key::Delete,
                // Other functional keys, such as modifier keys, Insert,
                // and Begin, are private-use code points and not text.
                Some('\u{e000}'..='\u{f8ff}') => return Some((None, consumed)),
                // Other control codes (C0 and C1) are not text.
                Some(c) if c.is_control() => return Some((None, consumed)),
                Some(c) => Key::Char(c),
                None => return Some((None, consumed)),
            }
        }
        _ => return Some((None, consumed)),
    };
    let input = match event_type {
        Some(2) => InputEvent::KeyRepeat(event),
        Some(3) => InputEvent::KeyRelease(event),
        _ => InputEvent::Key(event),
    };
    Some((Some(input), consumed))
}

fn utf8_len(first: u8) -> Option<usize> {
    match first {
        0x00..=0x7f => Some(1),
        0xc0..=0xdf => Some(2),
        0xe0..=0xef => Some(3),
        0xf0..=0xf7 => Some(4),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(bytes: &[u8]) -> Vec<InputEvent> {
        let mut d = InputDecoder::default();
        let mut out = Vec::new();
        d.feed(bytes, &mut out);
        out
    }

    #[test]
    fn a_paste_may_be_cut_anywhere_and_wakes_once() {
        let text = "x\x1b[20\x1b[201".repeat(40);
        let wire = format!("a\x1b[200~{text}\x1b[201~b\x1b[200~c\x1b[201~");
        let expected = decode(wire.as_bytes());
        assert_eq!(expected.len(), 4);
        for size in 1..60 {
            let (mut decoder, mut collector) = Default::default();
            let mut events = Vec::new();
            let mut direct = Vec::new();
            let mut plain: InputDecoder = Default::default();
            for part in wire.as_bytes().chunks(size) {
                plain.feed(part, &mut direct);
                if let Some(bytes) = PasteCollector::push(&mut collector, part) {
                    InputDecoder::feed(&mut decoder, &bytes, &mut events);
                }
            }
            assert_eq!(events, expected, "parts of {size}");
            assert_eq!(direct, expected, "parts of {size}");
        }
        let mut collector = PasteCollector::default();
        assert_eq!(collector.push(b"k").as_deref(), Some(&b"k"[..]));
        assert_eq!(collector.push(b"\x1b[200~long"), None);
        assert_eq!(collector.push(b"er\x1b[20"), None);
        assert_eq!(collector.push(b"1~").map(|bytes| bytes.len()), Some(18));
    }

    #[test]
    fn focus_reports_survive_fragmentation_without_becoming_cancel_or_editor_input() {
        let wire = b"\x1b[I\x1b[O";
        for split in 0..=wire.len() {
            let mut decoder = InputDecoder::default();
            let mut events = Vec::new();
            decoder.feed(&wire[..split], &mut events);
            decoder.feed(&wire[split..], &mut events);
            assert_eq!(
                events,
                [InputEvent::Focus(true), InputEvent::Focus(false)],
                "split {split}"
            );
            assert!(decoder.escape_deadline().is_none());
        }
        let mut decoder = InputDecoder::default();
        let mut events = Vec::new();
        for byte in wire {
            decoder.feed(&[*byte], &mut events);
        }
        assert_eq!(events, [InputEvent::Focus(true), InputEvent::Focus(false)]);
        events.clear();
        decoder.feed(b"\x1b", &mut events);
        assert!(events.is_empty());
        assert!(decoder.escape_deadline().is_some());
        decoder.flush_escape(&mut events);
        decoder.flush_escape(&mut events);
        assert_eq!(
            events,
            [InputEvent::Key(KeyEvent {
                key: Key::Escape,
                ..Default::default()
            })]
        );
        assert!(decoder.escape_deadline().is_none());
        assert_eq!(
            decode(b"\x1b[200~\x1b[I\x1b[201~"),
            [InputEvent::Paste("\x1b[I".into())]
        );
    }

    #[test]
    fn function_keys_decode_and_private_use_keys_are_not_text() {
        let f = |number: u8, shift: bool| {
            InputEvent::Key(KeyEvent {
                key: Key::F(number),
                shift,
                ..Default::default()
            })
        };
        assert_eq!(decode(b"\x1bOP"), [f(1, false)]);
        assert_eq!(decode(b"\x1b[1;2P"), [f(1, true)]);
        assert_eq!(decode(b"\x1b[1;2S"), [f(4, true)]);
        assert_eq!(decode(b"\x1b[13~"), [f(3, false)]);
        assert_eq!(decode(b"\x1b[15~"), [f(5, false)]);
        assert_eq!(decode(b"\x1b[17~"), [f(6, false)]);
        assert_eq!(decode(b"\x1b[21;2~"), [f(10, true)]);
        assert_eq!(decode(b"\x1b[23~"), [f(11, false)]);
        assert_eq!(decode(b"\x1b[24~"), [f(12, false)]);
        assert_eq!(decode(b"\x1b[57376u"), [f(13, false)]);
        assert_eq!(decode(b"\x1b[57398;2u"), [f(35, true)]);
        // Left Shift and keypad Insert are private-use code points.
        assert!(decode(b"\x1b[57441u").is_empty());
        assert!(decode(b"\x1b[57425u").is_empty());
        assert_eq!(
            decode(b"\x1b[57414u"),
            [InputEvent::Key(KeyEvent {
                key: Key::Enter,
                ..Default::default()
            })]
        );
    }

    #[test]
    fn kitty_keypad_keys_type_their_characters_and_move() {
        let key = |code: u32| decode(format!("\x1b[{code}u").as_bytes());
        let typed: String = (57399..=57416)
            .filter(|code| *code != 57414)
            .flat_map(key)
            .map(|event| match event {
                InputEvent::Key(KeyEvent {
                    key: Key::Char(c), ..
                }) => c,
                other => panic!("expected a character: {other:?}"),
            })
            .collect();
        assert_eq!(typed, "0123456789./*-+=,");
        let moved: Vec<Key> = (57417..=57426)
            .filter(|code| *code != 57425)
            .flat_map(key)
            .map(|event| match event {
                InputEvent::Key(event) => event.key,
                other => panic!("expected a key: {other:?}"),
            })
            .collect();
        assert_eq!(
            moved,
            [
                Key::Left,
                Key::Right,
                Key::Up,
                Key::Down,
                Key::PageUp,
                Key::PageDown,
                Key::Home,
                Key::End,
                Key::Delete
            ]
        );
        // A key release is not typed again.
        assert!(matches!(
            decode(b"\x1b[57400;1:3u")[..],
            [InputEvent::KeyRelease(_)]
        ));
    }

    #[test]
    fn control_bytes_are_shortcuts_and_never_text() {
        let ctrl = |c: char| [InputEvent::Key(KeyEvent::ctrl(c))];
        assert_eq!(decode(b"\x00"), ctrl(' '));
        assert_eq!(decode(b"\x1c"), ctrl('\\'));
        assert_eq!(decode(b"\x1d"), ctrl(']'));
        assert_eq!(decode(b"\x1e"), ctrl('^'));
        assert_eq!(decode(b"\x1f"), ctrl('_'));
        // C1 control codes typed as UTF-8 or reported by Kitty.
        assert!(decode("\u{85}".as_bytes()).is_empty());
        assert!(decode(b"\x1b[133u").is_empty());
    }

    #[test]
    fn two_escapes_in_one_read_are_two_presses() {
        let mut decoder = InputDecoder::default();
        let mut out = Vec::new();
        decoder.feed(b"\x1b\x1b", &mut out);
        decoder.flush_escape(&mut out);
        let escape = InputEvent::Key(KeyEvent {
            key: Key::Escape,
            ..Default::default()
        });
        assert_eq!(out, [escape.clone(), escape]);
        // Alt+Left from terminals that prefix the sequence with ESC.
        assert_eq!(
            decode(b"\x1b\x1b[D"),
            [InputEvent::Key(KeyEvent {
                key: Key::Left,
                alt: true,
                ..Default::default()
            })]
        );
    }

    #[test]
    fn application_keypad_and_modified_ss3_keys_decode() {
        let typed: String = b"pqrstuvwxyjklmnoX"
            .iter()
            .flat_map(|code| decode(&[0x1b, b'O', *code]))
            .map(|event| match event {
                InputEvent::Key(KeyEvent {
                    key: Key::Char(c), ..
                }) => c,
                other => panic!("expected a character: {other:?}"),
            })
            .collect();
        assert_eq!(typed, "0123456789*+,-./=");
        assert_eq!(
            decode(b"\x1bO5P"),
            [InputEvent::Key(KeyEvent {
                key: Key::F(1),
                ctrl: true,
                ..Default::default()
            })]
        );
    }

    #[test]
    fn plain_chars_and_ctrl() {
        assert_eq!(decode(b"a"), vec![InputEvent::Key(KeyEvent::char('a'))]);
        assert_eq!(decode(&[0x03]), vec![InputEvent::Key(KeyEvent::ctrl('c'))]);
        assert_eq!(
            decode(b"\r"),
            vec![InputEvent::Key(KeyEvent {
                key: Key::Enter,
                ..Default::default()
            })]
        );
        assert_eq!(
            decode(b"\n"),
            vec![InputEvent::Key(KeyEvent {
                key: Key::Enter,
                shift: true,
                ..Default::default()
            })]
        );
    }

    #[test]
    fn arrows_and_modified() {
        assert_eq!(
            decode(b"\x1b[A"),
            vec![InputEvent::Key(KeyEvent {
                key: Key::Up,
                ..Default::default()
            })]
        );
        // Alt+Enter via ESC prefix
        assert_eq!(
            decode(b"\x1b\r"),
            vec![InputEvent::Key(KeyEvent {
                key: Key::Enter,
                alt: true,
                ..Default::default()
            })]
        );
        // Ctrl+Right: CSI 1;5C
        assert_eq!(
            decode(b"\x1b[1;5C"),
            vec![InputEvent::Key(KeyEvent {
                key: Key::Right,
                ctrl: true,
                ..Default::default()
            })]
        );
        // Enhanced keyboard protocol: Shift+Enter and Alt+Enter.
        assert_eq!(
            decode(b"\x1b[13;2u"),
            vec![InputEvent::Key(KeyEvent {
                key: Key::Enter,
                shift: true,
                ..Default::default()
            })]
        );
        assert_eq!(
            decode(b"\x1b[13;3u"),
            vec![InputEvent::Key(KeyEvent {
                key: Key::Enter,
                alt: true,
                ..Default::default()
            })]
        );
        // xterm modifyOtherKeys encoding.
        assert_eq!(
            decode(b"\x1b[27;2;13~"),
            vec![InputEvent::Key(KeyEvent {
                key: Key::Enter,
                shift: true,
                ..Default::default()
            })]
        );
        // A shifted character is text; Shift+Backspace is not.
        assert_eq!(
            decode(b"\x1b[27;2;34~"),
            vec![InputEvent::Key(KeyEvent {
                key: Key::Char('"'),
                shift: true,
                ..Default::default()
            })]
        );
        assert_eq!(
            decode(b"\x1b[27;2;127~"),
            vec![InputEvent::Key(KeyEvent {
                key: Key::Backspace,
                shift: true,
                ..Default::default()
            })]
        );
        assert_eq!(decode(b"\x1b[27;1;155~"), vec![]);
    }

    #[test]
    fn bracketed_paste() {
        let events = decode(b"\x1b[200~hello\nworld\x1b[201~");
        assert_eq!(events, vec![InputEvent::Paste("hello\nworld".into())]);
    }

    #[test]
    fn utf8_multibyte() {
        assert_eq!(
            decode("é".as_bytes()),
            vec![InputEvent::Key(KeyEvent::char('é'))]
        );
    }

    #[test]
    fn spec_parsing() {
        assert_eq!(KeyEvent::parse("ctrl+x"), Some(KeyEvent::ctrl('x')));
        assert_eq!(
            KeyEvent::parse("alt+enter"),
            Some(KeyEvent {
                key: Key::Enter,
                alt: true,
                ..Default::default()
            })
        );
        assert_eq!(
            KeyEvent::parse("shift+tab"),
            Some(KeyEvent {
                key: Key::BackTab,
                ..Default::default()
            })
        );
    }

    #[test]
    fn terminal_backtab_matches_shift_tab_spec() {
        assert_eq!(
            decode(b"\x1b[Z"),
            vec![InputEvent::Key(KeyEvent::parse("shift+tab").unwrap())]
        );
    }

    #[test]
    fn kitty_protocol_normalizes_tab_and_enter_keys() {
        assert_eq!(
            decode(b"\x1b[9;2u"),
            vec![InputEvent::Key(KeyEvent::parse("shift+tab").unwrap())]
        );
        assert_eq!(
            decode(b"\x1b[13u"),
            vec![InputEvent::Key(KeyEvent::parse("enter").unwrap())]
        );
        assert_eq!(
            decode(b"\x1b[57414u"),
            vec![InputEvent::Key(KeyEvent::parse("enter").unwrap())]
        );
        assert_eq!(
            decode(b"\x1bOM"),
            vec![InputEvent::Key(KeyEvent::parse("enter").unwrap())]
        );
    }

    #[test]
    fn kitty_protocol_reports_presses_repeats_and_releases() {
        assert_eq!(
            decode(b"\x1b[1;1:1B\x1b[1;1:2B\x1b[1;1:2B\x1b[1;1:3B"),
            vec![
                InputEvent::Key(KeyEvent::parse("down").unwrap()),
                InputEvent::KeyRepeat(KeyEvent::parse("down").unwrap()),
                InputEvent::KeyRepeat(KeyEvent::parse("down").unwrap()),
                InputEvent::KeyRelease(KeyEvent::parse("down").unwrap()),
            ]
        );
        for (bytes, spec) in [
            (b"\x1b[1;1:2A".as_slice(), "up"),
            (b"\x1b[1;1:2C".as_slice(), "right"),
            (b"\x1b[1;1:2D".as_slice(), "left"),
            (b"\x1b[1;5:2A".as_slice(), "ctrl+up"),
            (b"\x1b[97;1:2u".as_slice(), "a"),
        ] {
            assert_eq!(
                decode(bytes),
                vec![InputEvent::KeyRepeat(KeyEvent::parse(spec).unwrap())]
            );
        }
        assert_eq!(
            decode(b"\x1b[32;1:3u"),
            vec![InputEvent::KeyRelease(KeyEvent::char(' '))]
        );
        assert_eq!(
            decode(b"\x1b[32;1:2u"),
            vec![InputEvent::KeyRepeat(KeyEvent::char(' '))]
        );
        assert_eq!(
            decode(b"\x1b[9;2:1u"),
            vec![InputEvent::Key(KeyEvent::parse("shift+tab").unwrap())]
        );
    }

    #[test]
    fn an_invalid_byte_is_dropped_and_later_input_still_decodes() {
        let mut decoder = InputDecoder::default();
        let mut events = Vec::new();
        decoder.feed(&[0xe1], &mut events);
        decoder.feed(b"bc", &mut events);
        decoder.feed(&[0x03], &mut events);
        assert_eq!(
            events,
            [
                InputEvent::Key(KeyEvent::char('b')),
                InputEvent::Key(KeyEvent::char('c')),
                InputEvent::Key(KeyEvent::ctrl('c')),
            ]
        );
        assert_eq!(
            decode(&[0x80, b'x']),
            [InputEvent::Key(KeyEvent::char('x'))]
        );
        assert_eq!(
            decode(&[0xe1, 0x03]),
            [InputEvent::Key(KeyEvent::ctrl('c'))]
        );
    }

    #[test]
    fn a_partial_escape_prefix_times_out_as_an_alt_key() {
        let mut decoder = InputDecoder::default();
        let mut events = Vec::new();
        decoder.feed(b"\x1b[", &mut events);
        assert!(events.is_empty());
        assert!(decoder.escape_deadline().is_some());
        decoder.flush_escape(&mut events);
        decoder.feed(b"a", &mut events);
        assert_eq!(
            events,
            [
                InputEvent::Key(KeyEvent::parse("alt+[").unwrap()),
                InputEvent::Key(KeyEvent::char('a')),
            ]
        );
        let mut paste = InputDecoder::default();
        paste.feed(b"\x1b[200~partial", &mut events);
        assert!(paste.escape_deadline().is_none());
    }
}

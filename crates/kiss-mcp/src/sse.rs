//! An event stream with ids and retry times, read strictly: a line without a colon or with an
//! unknown field breaks the stream. The streams of model providers are read by another reader that
//! accepts more and knows no ids.

/// The most bytes of one event.
const MAX_EVENT: usize = 16 << 20;

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Event {
    pub event: Option<String>,
    pub data: Option<String>,
    pub id: Option<String>,
    /// Milliseconds.
    pub retry: Option<u64>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Broken {
    Malformed,
    TooLarge,
}

#[derive(Default)]
pub(crate) struct EventReader {
    buffer: Vec<u8>,
    /// The start of the first line that was not read.
    line: usize,
    /// How far the end of that line was searched.
    searched: usize,
    /// The last line ended with `\r`, so a line feed that comes next ends no other line.
    skips_feed: bool,
    has_started: bool,
    open: Option<Event>,
    /// The bytes of the open event so far.
    size: usize,
}

impl EventReader {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buffer.drain(..self.line);
        self.searched -= self.line;
        self.line = 0;
        self.buffer.extend_from_slice(bytes);
    }

    /// The next whole event, or `None` when it needs more bytes.
    pub fn next(&mut self) -> Result<Option<Event>, Broken> {
        loop {
            if self.skips_feed && self.line < self.buffer.len() {
                self.skips_feed = false;
                if self.buffer[self.line] == b'\n' {
                    self.line += 1;
                    self.searched = self.line;
                }
            }
            let end = self.buffer[self.searched..]
                .iter()
                .position(|byte| matches!(byte, b'\n' | b'\r'))
                .map(|at| self.searched + at);
            self.searched = end.unwrap_or(self.buffer.len());
            if self.size + (self.searched - self.line) > MAX_EVENT {
                return Err(Broken::TooLarge);
            }
            let Some(end) = end else {
                return Ok(None);
            };
            let line = &self.buffer[self.line..end];
            let line = match line.strip_prefix(b"\xef\xbb\xbf") {
                Some(rest) if !self.has_started => rest,
                _ => line,
            };
            self.has_started = true;
            if line.is_empty() {
                self.size = 0;
            } else if line[0] != b':' {
                self.size += line.len() + 1;
                read_field(line, self.open.get_or_insert_default()).ok_or(Broken::Malformed)?;
            }
            let is_over = line.is_empty();
            self.skips_feed = self.buffer[end] == b'\r';
            self.line = end + 1;
            self.searched = self.line;
            if is_over && let Some(event) = self.open.take() {
                return Ok(Some(event));
            }
        }
    }
}

/// Adds one line to an event, or answers `None` for a line that breaks the stream.
fn read_field(line: &[u8], event: &mut Event) -> Option<()> {
    let colon = line.iter().position(|byte| *byte == b':')?;
    let value = &line[colon + 1..];
    let value = std::str::from_utf8(value.strip_prefix(b" ").unwrap_or(value)).ok()?;
    let slot = match &line[..colon] {
        b"data" => {
            match &mut event.data {
                Some(data) => {
                    data.push('\n');
                    data.push_str(value);
                }
                None => event.data = Some(value.to_string()),
            }
            return Some(());
        }
        b"retry" => {
            let time = value.trim().parse().ok()?;
            return event.retry.replace(time).is_none().then_some(());
        }
        b"id" if value.contains('\0') => return Some(()),
        b"id" => &mut event.id,
        b"event" => &mut event.event,
        _ => return None,
    };
    slot.replace(value.to_string()).is_none().then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str, step: usize) -> String {
        let mut reader = EventReader::default();
        let mut shown = Vec::new();
        for piece in text.as_bytes().chunks(step) {
            reader.push(piece);
            loop {
                match reader.next() {
                    Ok(Some(event)) => shown.push(format!(
                        "{}/{}/{}/{}",
                        event.event.as_deref().unwrap_or("-"),
                        event.data.as_deref().unwrap_or("-"),
                        event.id.as_deref().unwrap_or("-"),
                        event.retry.map_or("-".into(), |time| time.to_string()),
                    )),
                    Ok(None) => break,
                    Err(broken) => {
                        shown.push(format!("{broken:?}"));
                        return shown.join(" ");
                    }
                }
            }
        }
        shown.join(" ")
    }

    #[test]
    fn an_event_stream_is_read_alike_in_pieces_of_any_size() {
        let text = "\u{feff}: hi\r\nid: 1\r\nretry: 5\r\ndata: a\r\ndata: b\r\n\r\nevent:x\rdata:\r\rdata: c\n\nbad\n";
        for step in [1, 2, 3, 7, 200] {
            assert_eq!(
                read(text, step),
                "-/a\nb/1/5 x//-/- -/c/-/- Malformed",
                "in pieces of {step}"
            );
        }
        assert_eq!(read("id: 1\nid: 2\n", 100), "Malformed");
    }

    #[test]
    fn an_event_has_a_largest_size() {
        let line = format!("data: {}\n", "x".repeat(MAX_EVENT / 4));
        assert_eq!(read(&line.repeat(5), 1 << 20), "TooLarge");
        assert_eq!(read(&"x".repeat(MAX_EVENT + 1), 1 << 20), "TooLarge");
    }
}

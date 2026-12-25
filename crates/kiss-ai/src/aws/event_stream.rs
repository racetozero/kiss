//! `application/vnd.amazon.eventstream`: messages with a length, headers, a payload and two
//! checksums.

use bytes::{Buf as _, Bytes, BytesMut};

/// One message. A header that is not a text has an empty value.
#[derive(Debug, PartialEq)]
pub(crate) struct Message {
    headers: Vec<(String, String)>,
    pub payload: Bytes,
}

impl Message {
    pub fn header(&self, name: &str) -> Option<&str> {
        let (_, value) = self.headers.iter().find(|(known, _)| known == name)?;
        Some(value)
    }
}

/// Cuts the bytes of a reply into messages.
#[derive(Default)]
pub(crate) struct Decoder {
    buffer: BytesMut,
}

impl Decoder {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    /// Whether the stream may end here. The SDK takes the 12 bytes of a prelude out of its buffer, so
    /// alone they do not count.
    pub fn is_complete(&self) -> bool {
        matches!(self.buffer.len(), 0 | PRELUDE)
    }

    /// The next message, or `None` until more bytes come. As in the SDK, nothing is checked before
    /// the whole message is there.
    pub fn next(&mut self) -> Result<Option<Message>, String> {
        if self.buffer.len() < PRELUDE {
            return Ok(None);
        }
        let number = |at: usize| (&self.buffer[at..]).get_u32();
        let total = number(0) as usize;
        if total >= PRELUDE && self.buffer.len() < total {
            return Ok(None);
        }
        if total < PRELUDE {
            return Err("invalid message length".into());
        }
        let head = number(4) as usize;
        check("prelude", number(8), &self.buffer[..8])?;
        if head == 1 {
            return Err("invalid headers length".into());
        }
        let Some(room) = total.checked_sub(PRELUDE + CHECKSUM) else {
            return Err("invalid message length".into());
        };
        if head > room {
            return Err("invalid headers length".into());
        }
        let headers = headers(&self.buffer[PRELUDE..total], head)?;
        check(
            "message",
            number(total - CHECKSUM),
            &self.buffer[..total - CHECKSUM],
        )?;
        let message = self.buffer.split_to(total).freeze();
        Ok(Some(Message {
            headers,
            payload: message.slice(PRELUDE + head..total - CHECKSUM),
        }))
    }
}

/// The length of a message, the length of its headers, and the checksum of both.
const PRELUDE: usize = 12;
const CHECKSUM: usize = 4;

fn check(part: &str, sent: u32, bytes: &[u8]) -> Result<(), String> {
    let own = crc32fast::hash(bytes);
    if own == sent {
        return Ok(());
    }
    Err(format!(
        "{part} checksum 0x{sent:02X} didn't match expected checksum 0x{own:02X}"
    ))
}

/// Reads the headers in the first `size` bytes. Only texts matter here; a value of another type is
/// skipped by its length.
fn headers(mut bytes: &[u8], size: usize) -> Result<Vec<(String, String)>, String> {
    let text = |bytes: &[u8]| match std::str::from_utf8(bytes) {
        Ok(text) => Ok(text.to_owned()),
        Err(_) => Err("encountered invalid UTF-8 string".to_owned()),
    };
    let end = bytes.len() - size;
    let mut headers = Vec::new();
    while bytes.len() > end {
        if bytes.len() < 2 {
            return Err("invalid headers length".into());
        }
        let name_length = usize::from(bytes.get_u8());
        if name_length >= bytes.len() {
            return Err("invalid header name length".into());
        }
        let name = text(&bytes[..name_length])?;
        bytes.advance(name_length);
        let kind = bytes.get_u8();
        let length = match kind {
            0 | 1 => 0,
            2 => 1,
            3 => 2,
            4 => 4,
            5 | 8 => 8,
            6 | 7 if bytes.len() > 2 => usize::from(bytes.get_u16()),
            6 | 7 => return Err("invalid header value".into()),
            9 => 16,
            _ => return Err(format!("invalid header value type: {kind}")),
        };
        if length > bytes.len() {
            return Err("invalid header value".into());
        }
        let value = if kind == 7 {
            text(&bytes[..length])?
        } else {
            String::new()
        };
        bytes.advance(length);
        if bytes.len() < end {
            return Err("invalid header value".into());
        }
        headers.push((name, value));
    }
    Ok(headers)
}

/// One message with these headers, for tests of its readers.
#[cfg(test)]
pub(crate) fn encode(headers: &[(&str, &str)], payload: &str) -> Vec<u8> {
    let mut head = Vec::new();
    for (name, value) in headers {
        head.push(name.len() as u8);
        head.extend_from_slice(name.as_bytes());
        head.push(7);
        head.extend_from_slice(&(value.len() as u16).to_be_bytes());
        head.extend_from_slice(value.as_bytes());
    }
    let total = PRELUDE + head.len() + payload.len() + CHECKSUM;
    let mut out = (total as u32).to_be_bytes().to_vec();
    out.extend_from_slice(&(head.len() as u32).to_be_bytes());
    out.extend_from_slice(&crc32fast::hash(&out).to_be_bytes());
    out.extend_from_slice(&head);
    out.extend_from_slice(payload.as_bytes());
    out.extend_from_slice(&crc32fast::hash(&out).to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_arrive_in_pieces_and_a_changed_byte_is_found() {
        let mut raw = encode(&[(":event-type", "messageStop")], "{}");
        let mut decoder = Decoder::default();
        let (last, start) = raw.split_last().unwrap();
        for byte in start {
            decoder.push(&[*byte]);
            assert_eq!(decoder.next(), Ok(None));
        }
        assert!(!decoder.is_complete());
        decoder.push(&[*last]);
        let message = decoder.next().unwrap().unwrap();
        assert_eq!(message.header(":event-type"), Some("messageStop"));
        assert_eq!(message.header(":message-type"), None);
        assert_eq!(message.payload, "{}");
        assert!(decoder.is_complete());

        raw[20] ^= 1;
        decoder.push(&raw);
        let error = decoder.next().unwrap_err();
        assert!(error.starts_with("message checksum 0x"), "{error}");
    }

    #[test]
    fn wrong_lengths_are_refused() {
        let broken = |total: u32, head: u32| {
            let mut raw = total.to_be_bytes().to_vec();
            raw.extend_from_slice(&head.to_be_bytes());
            raw.extend_from_slice(&crc32fast::hash(&raw).to_be_bytes());
            raw.resize(raw.len().max(total as usize), 0);
            let mut decoder = Decoder::default();
            decoder.push(&raw);
            decoder.next().unwrap_err()
        };
        assert_eq!(broken(3, 0), "invalid message length");
        assert_eq!(broken(14, 0), "invalid message length");
        assert_eq!(broken(20, 1), "invalid headers length");
        assert_eq!(broken(20, 5), "invalid headers length");
    }
}

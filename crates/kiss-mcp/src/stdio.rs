//! The connection to a server that is a child process: one JSON message per line in each direction.
//!
//! The server runs in a process group of its own (a job object on Windows), so that the helpers it
//! starts and the servers it wraps end with it, even when it exits on its own.

use crate::client::{Client, Event, Inbox};
use crate::config::ServerEntry;
use crate::error::{CallError, HandshakeError, TransportError};
use crate::handshake::{Handshake, Lifecycle, Step};
use crate::manager::expand_env;
use crate::message::{self, Id, Line, Message};
use bytes::{Buf as _, Bytes, BytesMut};
use process_wrap::tokio::{ChildWrapper, CommandWrap};
use serde_json::{Deserializer, Value};
use std::collections::VecDeque;
use std::io;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::timeout;

/// The name of this transport in errors.
const TRANSPORT: &str = "rmcp::transport::child_process::TokioChildProcess";
/// How long each step towards the end of a server may take.
const GRACE: Duration = Duration::from_secs(3);
/// A longer line is thrown away.
const MAX_LINE: usize = 16 << 20;
/// The part of such a line in which the id of a request is looked for.
const LINE_HEAD: usize = 8 << 10;
/// When this many bytes of answers wait for a server that does not read, its own output waits, too.
const MAX_BACKLOG: usize = 1 << 20;
const READ_SIZE: usize = 16 << 10;

/// A server that was started.
pub(crate) struct Server {
    process: Process,
    input: ChildStdin,
    output: Lines<ChildStdout>,
    queue: VecDeque<Outgoing>,
}

struct Outgoing {
    /// The request of a caller, who must learn when the line cannot be sent. Without it the line is
    /// a notice or an answer.
    id: Option<u64>,
    line: Bytes,
}

enum Turn {
    Message(Message),
    Unsent {
        id: Option<u64>,
        error: TransportError,
    },
    /// The server closed its output.
    Ended,
}

impl Server {
    pub fn start(entry: &ServerEntry) -> io::Result<Self> {
        let command = expand_env(entry.command.as_deref().unwrap_or_default());
        let cwd = entry
            .cwd
            .as_deref()
            .map(|value| kiss_ai::paths::expand_home(&expand_env(value)));
        #[cfg(windows)]
        let command = {
            let path = entry
                .env
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("PATH"))
                .map(|(_, value)| std::ffi::OsString::from(expand_env(value)))
                .or_else(|| std::env::var_os("PATH"));
            // Rust only supplies .exe automatically. Resolve .cmd launchers as well.
            let search_cwd =
                std::path::absolute(cwd.as_deref().unwrap_or(std::path::Path::new(".")))?;
            which::which_in(&command, path, search_cwd)
                .unwrap_or_else(|_| std::path::PathBuf::from(command))
        };
        let mut process = Command::from(kiss_ai::process::command(command));
        process
            .args(entry.args.iter().map(|value| expand_env(value)))
            .envs(
                entry
                    .env
                    .iter()
                    .map(|(name, value)| (name, expand_env(value))),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if let Some(cwd) = cwd {
            process.current_dir(cwd);
        }
        let mut process = CommandWrap::from(process);
        #[cfg(unix)]
        process.wrap(process_wrap::tokio::ProcessGroup::leader());
        #[cfg(windows)]
        process
            .wrap(process_wrap::tokio::KillOnDrop)
            .wrap(process_wrap::tokio::JobObject);
        let mut child = process.spawn()?;
        let input = child.stdin().take().expect("the input is a pipe");
        let output = child.stdout().take().expect("the output is a pipe");
        Ok(Self {
            process: Process(Some(child)),
            input,
            output: Lines::new(output),
            queue: VecDeque::new(),
        })
    }

    /// Does the handshake. A server that fails it is killed.
    pub async fn connect(mut self, lifecycle: Lifecycle) -> Result<Client, HandshakeError> {
        let mut handshake = Handshake::new(lifecycle);
        self.send(None, &handshake.hello());
        loop {
            let message = match self.turn().await {
                Turn::Message(message) => message,
                Turn::Unsent { error, .. } => {
                    return Err(HandshakeError::NotSent {
                        cause: error,
                        message: lifecycle.request_name(),
                    });
                }
                Turn::Ended => return Err(HandshakeError::Closed(lifecycle)),
            };
            match handshake.next(message)? {
                Step::Wait => {}
                Step::Send(message) => self.send(None, &message),
                Step::Done { agreement, last } => {
                    if let Some(message) = last {
                        self.send(None, &message);
                    }
                    return Ok(Client::start(agreement, |events, inbox| {
                        self.serve(events, inbox)
                    }));
                }
            }
        }
    }

    /// Moves messages between the callers and the server until one side ends the connection.
    async fn serve(mut self, mut events: UnboundedReceiver<Event>, mut inbox: Inbox) {
        loop {
            tokio::select! {
                event = events.recv() => match event {
                    Some(Event::Ask { id, message, reply }) => {
                        inbox.add(id, reply);
                        self.send(Some(id), &message);
                    }
                    Some(Event::Forget(id)) => {
                        if inbox.drop_reply(id) {
                            self.send(None, &message::cancelled(id));
                        }
                    }
                    Some(Event::Close) | None => break,
                },
                turn = self.turn() => match turn {
                    Turn::Message(message) => {
                        let is_related = !inbox.is_empty();
                        if let Some(answer) = inbox.deliver(message, is_related) {
                            self.send(None, &answer);
                        }
                    }
                    Turn::Unsent { id: Some(id), error } => {
                        inbox.settle(id, Err(CallError::NotSent(error)));
                    }
                    Turn::Unsent { id: None, .. } => {}
                    Turn::Ended => break,
                },
            }
        }
        // The callers need not wait until the server is gone.
        drop((events, inbox));
        let Self {
            process,
            mut input,
            queue,
            ..
        } = self;
        let _ = timeout(GRACE, async {
            for message in queue {
                input.write_all(&message.line).await?;
            }
            input.flush().await
        })
        .await;
        drop(input);
        process.finish().await;
    }

    fn send(&mut self, id: Option<u64>, message: &Value) {
        let line = Bytes::from(format!("{message}\n"));
        self.queue.push_back(Outgoing { id, line });
    }

    /// Writes and reads until something happens that the caller must know. The future can be dropped
    /// at any time without a loss.
    async fn turn(&mut self) -> Turn {
        loop {
            let front = self.queue.front().map_or(&[][..], |message| &message.line);
            let backlog: usize = self
                .queue
                .iter()
                .filter(|message| message.id.is_none())
                .map(|message| message.line.len())
                .sum();
            tokio::select! {
                read = self.output.next(), if backlog < MAX_BACKLOG => match read {
                    Some(Ok(message)) => return Turn::Message(message),
                    Some(Err(Unreadable(id))) => self.send(None, &message::invalid_request(id)),
                    None => return Turn::Ended,
                },
                sent = self.input.write(front), if !front.is_empty() => match sent {
                    Ok(count) => {
                        let line = &mut self.queue[0].line;
                        line.advance(count);
                        if line.is_empty() {
                            self.queue.pop_front();
                        }
                    }
                    Err(error) => {
                        return Turn::Unsent {
                            id: self.queue.pop_front().and_then(|message| message.id),
                            error: TransportError {
                                transport: TRANSPORT,
                                cause: error.into(),
                            },
                        };
                    }
                },
            }
        }
    }
}

/// The process of a server. Dropping it kills the server and its helpers at once.
struct Process(Option<Box<dyn ChildWrapper>>);

impl Process {
    /// Ends a server whose input is closed as the protocol asks: wait, terminate, wait, kill.
    async fn finish(mut self) {
        let Some(child) = &mut self.0 else { return };
        let has_exited = timeout(GRACE, child.wait()).await.is_ok();
        #[cfg(unix)]
        let has_exited = has_exited || {
            let _ = child.signal(libc::SIGTERM);
            timeout(GRACE, child.wait()).await.is_ok()
        };
        if has_exited {
            // Whatever the server started gets the signal, too.
            #[cfg(unix)]
            let _ = child.signal(libc::SIGTERM);
            self.0 = None;
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let Some(child) = &mut self.0 else { return };
        let _ = child.start_kill();
        // A process that the group starts in this moment misses the signal, so repeat it until the
        // group is gone, which takes about a millisecond.
        #[cfg(unix)]
        for _ in 0..20 {
            std::thread::sleep(Duration::from_micros(500));
            let _ = child.try_wait();
            if child.start_kill().is_err() {
                break;
            }
        }
    }
}

/// Something that is not a message, with the id of the request that it seems to be.
#[derive(Debug, PartialEq)]
struct Unreadable(Option<Id>);

/// Splits the output of a server into messages. Lines that are not JSON are the log of a careless
/// server, and are skipped.
struct Lines<R> {
    source: R,
    buffer: BytesMut,
    /// How far the buffer was searched for the end of a line.
    searched: usize,
    /// The start of a line that is too long, while its rest is thrown away.
    oversized: Option<Vec<u8>>,
}

impl<R: AsyncRead + Unpin> Lines<R> {
    fn new(source: R) -> Self {
        Self {
            source,
            buffer: BytesMut::new(),
            searched: 0,
            oversized: None,
        }
    }

    /// The next message, or `None` at the end. A dropped future loses nothing.
    async fn next(&mut self) -> Option<Result<Message, Unreadable>> {
        loop {
            let end = self.buffer[self.searched..]
                .iter()
                .position(|byte| *byte == b'\n')
                .map(|at| self.searched + at + 1);
            if self.oversized.is_none() && end.unwrap_or(self.buffer.len()) > MAX_LINE {
                self.oversized = Some(self.buffer[..LINE_HEAD].to_vec());
            }
            let Some(end) = end else {
                if self.oversized.is_some() {
                    self.buffer = BytesMut::new();
                }
                self.searched = self.buffer.len();
                self.buffer.reserve(READ_SIZE);
                match self.source.read_buf(&mut self.buffer).await {
                    Ok(0) | Err(_) => return None,
                    Ok(_) => continue,
                }
            };
            let line = self.buffer.split_to(end);
            self.searched = 0;
            if self.buffer.is_empty() && end > READ_SIZE {
                // Give back the memory of a long line.
                self.buffer = BytesMut::new();
            }
            if let Some(head) = self.oversized.take() {
                if let Some(id) = request_id(&head) {
                    return Some(Err(Unreadable(Some(id))));
                }
                continue;
            }
            let line = line.strip_suffix(b"\n").unwrap_or(&line);
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            match Message::read_line(line) {
                Line::Message(message) => return Some(Ok(message)),
                Line::Invalid => return Some(Err(Unreadable(None))),
                Line::Noise => {}
            }
        }
    }
}

/// The id of a request from the first bytes of its line, when both its id and its method are there.
fn request_id(head: &[u8]) -> Option<Id> {
    let mut rest = head.trim_ascii_start().strip_prefix(b"{")?;
    let (mut id, mut has_method) = (None, false);
    while let Some((name, value, after)) = first_member(rest) {
        match name.as_str() {
            "result" | "error" => return None,
            "id" => id = Id::from_value(&value),
            "method" => has_method = value.is_string(),
            _ => {}
        }
        rest = after;
    }
    id.filter(|_| has_method)
}

/// The first member of an object whose brace is gone, and what follows its comma. Without a comma
/// the value may be cut off.
fn first_member(text: &[u8]) -> Option<(String, Value, &[u8])> {
    let mut names = Deserializer::from_slice(text).into_iter::<String>();
    let name = names.next()?.ok()?;
    let text = text[names.byte_offset()..]
        .trim_ascii_start()
        .strip_prefix(b":")?;
    let mut values = Deserializer::from_slice(text).into_iter::<Value>();
    let value = values.next()?.ok()?;
    let text = text[values.byte_offset()..]
        .trim_ascii_start()
        .strip_prefix(b",")?;
    Some((name, value, text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn lines_become_messages_and_a_line_that_is_too_long_costs_no_memory() {
        let long = format!(
            r#"{{"jsonrpc":"2.0","id":7,"method":"ping","params":{{"x":"{}"}}}}"#,
            "x".repeat(MAX_LINE)
        );
        let text = format!(
            "Starting up...\r\n\n[1]\n{long}\n{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{}}}}\r\nrest"
        );
        let mut lines = Lines::new(text.as_bytes());
        assert_eq!(lines.next().await, Some(Err(Unreadable(None))));
        assert_eq!(
            lines.next().await,
            Some(Err(Unreadable(Some(Id::Number(7)))))
        );
        assert!(lines.buffer.capacity() < MAX_LINE);
        assert_eq!(
            lines.next().await,
            Some(Ok(Message::Response {
                id: Id::Number(1),
                result: json!({}),
            }))
        );
        assert_eq!(lines.next().await, None);
    }

    #[test]
    fn the_id_of_a_long_request_is_read_only_when_it_is_whole() {
        let id = |head: &str| request_id(head.as_bytes());
        assert_eq!(
            id(r#"{"id": "a", "method": "ping", "params": {"x"#),
            Some(Id::Text("a".into()))
        );
        assert_eq!(id(r#"{"method": "ping", "id": 12"#), None);
        assert_eq!(id(r#"{"id": 12, "params": [1, 2"#), None);
        assert_eq!(id(r#"{"id": 12, "result": 1, "method": "x","#), None);
    }
}

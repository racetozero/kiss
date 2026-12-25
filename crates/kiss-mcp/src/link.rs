//! The connection to a server over HTTP.
//!
//! One task decides which message goes out when, and only it changes the session. Each POST and each
//! stream runs in a task of its own, because a slow answer must not hold up the others. At most 16
//! requests wait for the head of their answer. Notices and answers to the server go out one at a time
//! beside them. When the server forgets the session, the connection begins a new one, once, and the
//! refused messages go out again.

use crate::client::{Client, Event, Inbox};
use crate::error::{CallError, HandshakeError, HttpError, TransportError};
use crate::handshake::{Handshake, Lifecycle, Step};
use crate::headers::{add_message_headers, are_annotations_valid};
use crate::http::{Call, Endpoint, Reply, drain};
use crate::message::{self, INTERNAL_ERROR, Message, RpcError, STATELESS_VERSION};
use crate::results::{self, ResultKind};
use crate::sse::{Broken, EventReader};
use kiss_net::{HeaderMap, Method, Response};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::{Receiver, Sender, UnboundedReceiver, channel};
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::{Instant, sleep, sleep_until, timeout};

const MAX_POSTS: usize = 16;
/// How many answers may wait for a server that asks more than it takes.
const MAX_CONTROLS: usize = 64;
/// The limit for a notice or an answer.
const CONTROL_LIMIT: Duration = Duration::from_secs(5);
/// The limit for the messages of a lost session to finish, and for a new session to begin.
const RECOVERY_LIMIT: Duration = Duration::from_secs(5);
/// How long a connection that ends still sends notices.
const CLOSE_LIMIT: Duration = Duration::from_secs(2);
/// The wait before a stream that ended is opened again, when the server names no time.
const RETRY_MS: u64 = 1000;
const MAX_RETRY_MS: u64 = 24 * 60 * 60 * 1000;

struct Link {
    endpoint: Arc<Endpoint>,
    /// The connection began with `initialize`, so it may have a session and cancels by notice.
    is_legacy: bool,
    session: Session,
    /// The inputs of the listed tools, for the headers of a call.
    schemas: HashMap<String, Value>,
    inbox: Inbox,

    /// Requests that wait for a free place, oldest first.
    waiting: VecDeque<Job>,
    /// Notices and answers.
    controls: VecDeque<Job>,
    /// Requests that an expired session refused.
    refused: VecDeque<Job>,
    /// The session is gone, and a new one begins as soon as no message of the old one is under way.
    is_expired: bool,
    /// When the messages that are still under way in the old session are given up.
    drain_until: Option<Instant>,
    /// The refused requests go out in the new session, before the waiting ones.
    is_retrying: bool,
    /// When a stream last found that the session is gone.
    last_loss: Option<Instant>,

    workers: JoinSet<Done>,
    running: Vec<Worker>,
    /// What the streams bring, each with the request whose stream it is.
    arrivals: Receiver<(Option<u64>, Message)>,
    arrive: Sender<(Option<u64>, Message)>,
}

/// The session of a server, or just its version when it gives no session.
#[derive(Default)]
struct Session {
    id: Option<String>,
    version: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Work {
    /// A request of a caller.
    Ask,
    /// A notice or an answer.
    Control,
    /// The stream that a session offers.
    Listen,
}

struct Job {
    id: Option<u64>,
    message: Arc<Value>,
}

/// A task that sends a message or reads a stream.
struct Worker {
    task: AbortHandle,
    work: Work,
    job: Job,
    is_streaming: bool,
}

#[expect(
    clippy::large_enum_variant,
    reason = "it only goes from a task to the loop"
)]
enum Done {
    Sent(Result<Reply, HttpError>),
    /// A stream is over.
    Read {
        is_expired: bool,
    },
}

/// Connects to a server and starts the task that serves the connection.
pub(crate) async fn connect(
    endpoint: Endpoint,
    lifecycle: Lifecycle,
) -> Result<Client, HandshakeError> {
    let is_legacy = lifecycle == Lifecycle::Initialize;
    let mut handshake = Handshake::new(lifecycle);
    let mut session = Session::default();
    if !is_legacy {
        session.version = STATELESS_VERSION.to_string();
    }
    let not_sent = |cause: HttpError, message| HandshakeError::NotSent {
        cause: TransportError {
            transport: endpoint.transport(),
            cause: cause.into(),
        },
        message,
    };
    let mut hello = handshake.hello();
    let (agreement, last) = loop {
        let reply = endpoint
            .send(&session.post(&endpoint, Arc::new(hello), None))
            .await
            .map_err(|error| not_sent(error, lifecycle.request_name()))?;
        let Ok((answer, id)) = first_answer(reply).await else {
            return Err(HandshakeError::Closed(lifecycle));
        };
        match handshake.next(answer)? {
            Step::Wait => return Err(HandshakeError::Closed(lifecycle)),
            Step::Send(message) => hello = message,
            Step::Done { agreement, last } => {
                session.version = agreement.version.clone();
                session.id = id.filter(|_| is_legacy);
                break (agreement, last);
            }
        }
    };
    if let Some(notice) = last {
        // The transport of old said no more than this about any failure here.
        send_notice(&endpoint, &session, notice)
            .await
            .map_err(|_| not_sent(HttpError::Closed, "initialized notification"))?;
    }
    Ok(Client::start(agreement, |events, inbox| {
        let (arrive, arrivals) = channel(MAX_POSTS);
        let link = Link {
            endpoint: Arc::new(endpoint),
            is_legacy,
            session,
            schemas: HashMap::new(),
            inbox,
            waiting: VecDeque::new(),
            controls: VecDeque::new(),
            refused: VecDeque::new(),
            is_expired: false,
            drain_until: None,
            is_retrying: false,
            last_loss: None,
            workers: JoinSet::new(),
            running: Vec::new(),
            arrivals,
            arrive,
        };
        link.serve(events)
    }))
}

impl Session {
    fn headers(&self, endpoint: &Endpoint, message: &Value, schema: Option<&Value>) -> HeaderMap {
        let mut headers = endpoint.headers.clone();
        if !self.version.is_empty() {
            add_message_headers(&mut headers, message, &self.version, schema);
        }
        headers
    }

    fn post(&self, endpoint: &Endpoint, message: Arc<Value>, schema: Option<&Value>) -> Call {
        Call {
            method: Method::POST,
            session: self.id.clone(),
            last_event: None,
            headers: self.headers(endpoint, &message, schema),
            message,
            limit: None,
        }
    }

    /// A GET, which opens a stream, or a DELETE, which ends the session.
    fn bare(&self, endpoint: &Endpoint, method: Method) -> Call {
        Call {
            method,
            message: Arc::default(),
            session: self.id.clone(),
            last_event: None,
            headers: self.headers(endpoint, &Value::Null, None),
            limit: None,
        }
    }
}

/// Reads a reply to its first response or error, with the session that it names.
async fn first_answer(reply: Reply) -> Result<(Message, Option<String>), HttpError> {
    let (mut response, session) = match reply {
        Reply::Message { message, session } => return Ok((message, session)),
        Reply::Stream { response, session } => (response, session),
        Reply::Accepted => {
            return Err(HttpError::Unexpected("expect initialized, accepted".into()));
        }
    };
    let unexpected = |what: &str| Err(HttpError::Unexpected(what.to_string()));
    let mut events = EventReader::default();
    loop {
        let event = match events.next() {
            Ok(Some(event)) => event,
            Ok(None) => match response.chunk().await.map_err(HttpError::Client)? {
                Some(chunk) => {
                    events.push(&chunk);
                    continue;
                }
                None => return unexpected("empty sse stream"),
            },
            Err(_) => return unexpected("broken sse stream"),
        };
        let data = event.data.unwrap_or_default();
        if data.trim().is_empty() {
            continue;
        }
        match read_message(&data) {
            Some(message @ (Message::Response { .. } | Message::Error { .. })) => {
                drain(response).await;
                return Ok((message, session));
            }
            Some(_) => {}
            None => return unexpected("invalid message"),
        }
    }
}

fn read_message(data: &str) -> Option<Message> {
    Message::from_value(serde_json::from_str(data).ok()?)
}

/// Sends a message that gets no reply.
async fn send_notice(
    endpoint: &Endpoint,
    session: &Session,
    notice: Value,
) -> Result<(), HttpError> {
    let call = session.post(endpoint, Arc::new(notice), None);
    match endpoint.send(&call).await? {
        Reply::Accepted | Reply::Message { .. } => Ok(()),
        Reply::Stream { session, .. } => Err(HttpError::Unexpected(format!(
            "expect accepted or json, got Sse({session:?})"
        ))),
    }
}

impl Link {
    async fn serve(mut self, events: UnboundedReceiver<Event>) {
        // Gone when the connection closes, so that callers learn it at once.
        let mut events = Some(events);
        let mut close_by = None;
        self.listen();
        // The stream goes out before the first request, because a server may use it for messages
        // that belong to that request.
        tokio::task::yield_now().await;
        loop {
            if self.must_renew() && events.is_some() {
                self.renew().await;
                continue;
            }
            self.start_jobs();
            let now = Instant::now();
            if let Some(at) = close_by
                && (now >= at || !self.is_controlling() && self.controls.is_empty())
            {
                break;
            }
            if self.drain_until.is_some_and(|at| now >= at) {
                self.give_up_posts();
                continue;
            }
            let wake_at = [close_by, self.drain_until].into_iter().flatten().min();
            tokio::select! {
                event = async { events.as_mut()?.recv().await }, if events.is_some() => match event {
                    Some(Event::Ask { id, message, reply }) => {
                        self.inbox.add(id, reply);
                        self.waiting.push_back(Job { id: Some(id), message: Arc::new(message) });
                    }
                    Some(Event::Forget(id)) => self.forget(id),
                    Some(Event::Close) | None => {
                        events = None;
                        self.inbox.clear();
                        close_by = Some(now + CLOSE_LIMIT);
                    }
                },
                Some((asked_by, message)) = self.arrivals.recv(), if self.controls.len() < MAX_CONTROLS => {
                    self.deliver(message, asked_by);
                }
                Some(done) = self.workers.join_next_with_id() => {
                    let (task, done) = match done {
                        Ok((task, done)) => (task, done),
                        Err(error) => (error.id(), Done::Read { is_expired: false }),
                    };
                    // What a stream brought last comes before its end.
                    while let Ok((asked_by, message)) = self.arrivals.try_recv() {
                        self.deliver(message, asked_by);
                    }
                    self.finish(task, done);
                }
                () = sleep_until(wake_at.unwrap_or(now)), if wake_at.is_some() => {}
            }
        }
        if self.session.id.is_some() {
            let call = Call {
                limit: Some(CONTROL_LIMIT),
                ..self.session.bare(&self.endpoint, Method::DELETE)
            };
            // A server that cannot end a session forgets it in time.
            let _ = self.endpoint.send(&call).await;
        }
    }

    /// How many requests wait for the head of their answer.
    fn posting(&self) -> usize {
        self.running
            .iter()
            .filter(|worker| worker.work == Work::Ask && !worker.is_streaming)
            .count()
    }

    fn is_controlling(&self) -> bool {
        self.running
            .iter()
            .any(|worker| worker.work == Work::Control)
    }

    fn must_renew(&self) -> bool {
        self.is_expired && !self.is_retrying && self.posting() == 0 && !self.is_controlling()
    }

    /// Chooses what goes out next.
    fn start_jobs(&mut self) {
        if !self.is_controlling()
            && !(self.is_retrying && !self.refused.is_empty())
            && let Some(job) = self.controls.pop_front()
        {
            self.post(Work::Control, job);
        }
        let mut room = MAX_POSTS - self.posting();
        if self.refused.is_empty() && room == MAX_POSTS {
            self.is_retrying = false;
        }
        while room > 0 {
            let job = if self.is_retrying {
                self.refused.pop_front()
            } else if !self.is_expired {
                self.waiting.pop_front()
            } else {
                None
            };
            let Some(job) = job else { break };
            // Its reply may have come on another stream meanwhile.
            if job.id.is_some_and(|id| self.inbox.waits_for(id)) {
                self.post(Work::Ask, job);
                room -= 1;
            }
        }
    }

    fn post(&mut self, work: Work, job: Job) {
        let schema = job.message["params"]["name"]
            .as_str()
            .and_then(|tool| self.schemas.get(tool));
        let call = Call {
            limit: (work == Work::Control).then_some(CONTROL_LIMIT),
            ..self
                .session
                .post(&self.endpoint, job.message.clone(), schema)
        };
        self.start(work, job, call);
    }

    /// Opens the stream that the session offers.
    fn listen(&mut self) {
        if self.session.id.is_some() {
            let call = self.session.bare(&self.endpoint, Method::GET);
            let job = Job {
                id: None,
                message: Arc::default(),
            };
            self.start(Work::Listen, job, call);
        }
    }

    fn start(&mut self, work: Work, job: Job, call: Call) {
        let endpoint = self.endpoint.clone();
        let task = self
            .workers
            .spawn(async move { Done::Sent(endpoint.send(&call).await) });
        self.running.push(Worker {
            task,
            work,
            job,
            is_streaming: false,
        });
    }

    fn stop(&mut self, at: usize) -> Worker {
        let worker = self.running.swap_remove(at);
        worker.task.abort();
        worker
    }

    /// The caller of a request is gone.
    fn forget(&mut self, id: u64) {
        if !self.inbox.drop_reply(id) {
            return;
        }
        self.waiting.retain(|job| job.id != Some(id));
        self.refused.retain(|job| job.id != Some(id));
        // A stream stays open until the server has the notice.
        let at = self.running.iter().position(|worker| {
            worker.job.id == Some(id)
                && worker.work == Work::Ask
                && !(self.is_legacy && worker.is_streaming)
        });
        if let Some(at) = at {
            self.stop(at);
        }
        // To the stateless version, a closed connection says it all.
        if self.is_legacy {
            self.controls.push_back(Job {
                id: Some(id),
                message: Arc::new(message::cancelled(id)),
            });
        }
    }

    fn finish(&mut self, task: tokio::task::Id, done: Done) {
        let Some(at) = self
            .running
            .iter()
            .position(|worker| worker.task.id() == task)
        else {
            return; // It was stopped.
        };
        if let Done::Sent(Ok(Reply::Stream { response, .. })) = done {
            let worker = &mut self.running[at];
            worker.is_streaming = true;
            worker.task = self.workers.spawn(follow(
                self.endpoint.clone(),
                response,
                self.session.bare(&self.endpoint, Method::GET),
                self.arrive.clone(),
                worker.job.id,
                worker.work != Work::Listen,
            ));
            return;
        }
        let Worker { work, job, .. } = self.running.swap_remove(at);
        let id = job.id;
        match done {
            Done::Sent(Ok(Reply::Message { message, .. })) => self.deliver(message, id),
            // The reply may still come on another stream.
            Done::Sent(Ok(_)) => {}
            Done::Sent(Err(error)) if work == Work::Listen => {
                if matches!(error, HttpError::SessionExpired) {
                    self.lose_session();
                }
            }
            Done::Sent(Err(HttpError::SessionExpired))
                if work == Work::Ask && self.is_legacy && !self.is_retrying =>
            {
                self.is_expired = true;
                self.drain_until
                    .get_or_insert(Instant::now() + RECOVERY_LIMIT);
                self.refused.push_back(job);
            }
            Done::Sent(Err(error)) if work == Work::Ask => self.fail(id, error),
            Done::Sent(Err(_)) => {}
            Done::Read { is_expired } => {
                if let Some(id) = id.filter(|_| work == Work::Ask) {
                    if is_expired {
                        let error = RpcError::new(INTERNAL_ERROR, "Session expired (HTTP 404)");
                        self.inbox.settle(id, Err(CallError::Refused(error)));
                    } else {
                        self.inbox.drop_reply(id);
                    }
                }
                if is_expired {
                    self.lose_session();
                }
            }
        }
        // The server knows now that nobody reads the stream of this request.
        if work == Work::Control
            && let Some(id) = id
            && let Some(at) = self
                .running
                .iter()
                .position(|worker| worker.job.id == Some(id) && worker.work == Work::Ask)
        {
            self.stop(at);
        }
    }

    /// A stream found that the session is gone. A server that forgets each session at once gets a
    /// new one only from time to time.
    fn lose_session(&mut self) {
        let now = Instant::now();
        if self.is_legacy
            && self
                .last_loss
                .is_none_or(|last| now - last >= RECOVERY_LIMIT)
        {
            self.last_loss = Some(now);
            self.is_expired = true;
            self.drain_until.get_or_insert(now + RECOVERY_LIMIT);
        }
    }

    /// Tells a caller that the message did not reach the server.
    fn fail(&mut self, id: Option<u64>, error: HttpError) {
        if let Some(id) = id {
            let error = TransportError {
                transport: self.endpoint.transport(),
                cause: error.into(),
            };
            self.inbox.settle(id, Err(CallError::NotSent(error)));
        }
    }

    fn deliver(&mut self, mut message: Message, asked_by: Option<u64>) {
        if self.session.version.as_str() >= STATELESS_VERSION
            && let Message::Response { result, .. } = &mut message
            && let Some(Value::Array(tools)) = result.get_mut("tools")
        {
            tools.retain(|tool| {
                let schema = &tool["inputSchema"];
                let is_valid = are_annotations_valid(schema);
                if is_valid && let Some(name) = tool["name"].as_str() {
                    self.schemas.insert(name.to_string(), schema.clone());
                }
                is_valid
            });
        }
        let is_related = asked_by.is_some_and(|id| self.inbox.waits_for(id));
        if let Some(answer) = self.inbox.deliver(message, is_related) {
            self.controls.push_back(Job {
                id: None,
                message: Arc::new(answer),
            });
        }
    }

    /// The messages of the lost session did not finish in time.
    fn give_up_posts(&mut self) {
        self.drain_until = None;
        while let Some(at) = self.running.iter().position(|worker| match worker.work {
            Work::Ask => !worker.is_streaming,
            Work::Control => true,
            Work::Listen => false,
        }) {
            let worker = self.stop(at);
            if worker.work == Work::Ask {
                self.fail(worker.job.id, HttpError::RecoveryTimeout);
            }
        }
    }

    /// Begins a new session in place of the lost one.
    async fn renew(&mut self) {
        self.is_expired = false;
        self.drain_until = None;
        let renewed = timeout(RECOVERY_LIMIT, self.new_session())
            .await
            .unwrap_or(Err(HttpError::RecoveryTimeout));
        let session = match renewed {
            Ok(session) => session,
            Err(error) => {
                // Only the first request learns why. For the others the session is just gone.
                let mut error = Some(error);
                for job in std::mem::take(&mut self.refused) {
                    self.fail(job.id, error.take().unwrap_or(HttpError::SessionExpired));
                }
                return;
            }
        };
        // Nothing of the old session can arrive any more.
        self.workers = JoinSet::new();
        self.running.clear();
        (self.arrive, self.arrivals) = channel(MAX_POSTS);
        self.controls.clear();
        for id in self.inbox.ids() {
            let is_kept = |job: &Job| job.id == Some(id);
            if !self.refused.iter().any(is_kept) && !self.waiting.iter().any(is_kept) {
                let error = RpcError::new(
                    INTERNAL_ERROR,
                    "streamable HTTP session was re-initialized before the response arrived",
                );
                self.inbox.settle(id, Err(CallError::Refused(error)));
            }
        }
        self.is_retrying = !self.refused.is_empty();
        self.session = session;
        self.listen();
    }

    async fn new_session(&self) -> Result<Session, HttpError> {
        let mut session = Session::default();
        let hello = Arc::new(message::initialize(0));
        let reply = self
            .endpoint
            .send(&session.post(&self.endpoint, hello, None))
            .await?;
        let result = match first_answer(reply).await? {
            (Message::Error { error, .. }, _) => return Err(HttpError::RecoveryRefused(error)),
            (Message::Response { result, .. }, id) => {
                session.id = id;
                result
            }
            _ => return Err(HttpError::Unexpected("expect initialized, accepted".into())),
        };
        session.version = match results::read(result) {
            (ResultKind::Initialization, result) => result["protocolVersion"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            _ => STATELESS_VERSION.to_string(),
        };
        send_notice(&self.endpoint, &session, message::initialized()).await?;
        Ok(session)
    }
}

/// Reads a stream to its end, and opens it again with `resume` after the last event id when it
/// breaks. The stream of a request ends with the reply, and starts again only when the server gave
/// an event id.
async fn follow(
    endpoint: Arc<Endpoint>,
    mut response: Response,
    mut resume: Call,
    arrive: Sender<(Option<u64>, Message)>,
    asked_by: Option<u64>,
    is_reply: bool,
) -> Done {
    const OVER: Done = Done::Read { is_expired: false };
    let mut server_retry = None;
    loop {
        let mut events = EventReader::default();
        let is_broken = loop {
            let event = match events.next() {
                Ok(Some(event)) => event,
                Ok(None) => match response.chunk().await {
                    Ok(Some(chunk)) => {
                        events.push(&chunk);
                        continue;
                    }
                    Ok(None) => break false,
                    Err(_) => break true,
                },
                Err(Broken::Malformed) => break true,
                Err(Broken::TooLarge) => return OVER,
            };
            server_retry = event.retry.or(server_retry);
            resume.last_event = event.id.or(resume.last_event);
            if !matches!(event.event.as_deref(), None | Some("" | "message")) {
                continue;
            }
            let Some(message) = event.data.and_then(|data| read_message(&data)) else {
                continue;
            };
            let is_last =
                is_reply && matches!(message, Message::Response { .. } | Message::Error { .. });
            if arrive.send((asked_by, message)).await.is_err() {
                return OVER;
            }
            if is_last {
                drain(response).await;
                return OVER;
            }
        };
        if is_reply && resume.last_event.is_none() {
            return OVER;
        }
        // A broken stream is opened again at once. After a clean end the time of the server counts.
        // Each failure doubles the wait.
        let mut wait = if is_broken {
            0
        } else {
            server_retry.unwrap_or(RETRY_MS)
        };
        let mut failures = 0;
        response = loop {
            sleep(Duration::from_millis(wait.min(MAX_RETRY_MS))).await;
            match endpoint.send(&resume).await {
                Ok(Reply::Stream { response, .. }) => break response,
                Err(HttpError::SessionExpired) => return Done::Read { is_expired: true },
                Ok(_) | Err(HttpError::NoStream | HttpError::SignIn(_)) => return OVER,
                Err(_) => {
                    failures = (failures + 1).min(20);
                    wait = server_retry.unwrap_or(0).max(RETRY_MS << failures);
                }
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ServerEntry;
    use serde_json::{Map, json};
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    type Seen = Arc<Mutex<Vec<(String, Value)>>>;

    /// Serves HTTP and records the head and the message of each request. `answer` gives the reply. A
    /// reply without `Connection: close` stays open until the client leaves.
    async fn serve(
        answer: impl Fn(&str, &Value) -> String + Send + Sync + 'static,
    ) -> (Endpoint, Seen) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let seen = Seen::default();
        let (record, answer) = (seen.clone(), Arc::new(answer));
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (record, answer) = (record.clone(), answer.clone());
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let (head, body) = loop {
                        if socket.read_buf(&mut request).await.unwrap_or(0) == 0 {
                            return;
                        }
                        let text = String::from_utf8_lossy(&request).to_ascii_lowercase();
                        let Some(end) = text.find("\r\n\r\n").map(|end| end + 4) else {
                            continue;
                        };
                        let length = text[..end]
                            .split_once("content-length: ")
                            .and_then(|(_, rest)| rest.lines().next()?.parse().ok())
                            .unwrap_or(0);
                        if request.len() >= end + length {
                            break (text[..end].to_string(), request.split_off(end));
                        }
                    };
                    let message = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    record.lock().unwrap().push((head.clone(), message.clone()));
                    let reply = answer(&head, &message);
                    let _ = socket.write_all(reply.as_bytes()).await;
                    if !reply.contains("Connection: close") {
                        let _ = socket.read_buf(&mut request).await;
                    }
                });
            }
        });
        let entry = ServerEntry {
            url: Some(url),
            ..Default::default()
        };
        (Endpoint::new(&entry).unwrap(), seen)
    }

    fn reply(status: &str, content_type: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn result(message: &Value, result: Value) -> String {
        let body = json!({"jsonrpc": "2.0", "id": message["id"], "result": result});
        reply("200 OK", "application/json", &body.to_string())
    }

    /// What a server without sessions answers. The tool `endless` opens a stream that says nothing.
    fn usual(message: &Value) -> String {
        match message["method"].as_str() {
            Some("initialize") => result(
                message,
                json!({"protocolVersion": "2025-11-25", "capabilities": {}, "serverInfo": {"name": "s", "version": "1"}}),
            ),
            Some("tools/call") if message["params"]["name"] == "endless" => {
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n".to_string()
            }
            Some("tools/call") => result(
                message,
                json!({"content": [{"type": "text", "text": "hello"}]}),
            ),
            _ => reply("202 Accepted", "text/plain", ""),
        }
    }

    async fn call(client: &Client, tool: &str) -> String {
        let params = Map::from_iter([("name".to_string(), tool.into())]);
        match client.peer().call_tool(params).await {
            Ok((_, result)) => result["content"][0]["text"].as_str().unwrap().to_string(),
            Err(error) => error.to_string(),
        }
    }

    fn methods(seen: &Seen) -> Vec<String> {
        seen.lock()
            .unwrap()
            .iter()
            .filter_map(|(_, message)| Some(message["method"].as_str()?.to_string()))
            .collect()
    }

    #[tokio::test]
    async fn a_stopped_call_leaves_the_connection_in_place_and_tells_the_server() {
        let (endpoint, seen) = serve(|_, message| usual(message)).await;
        let client = connect(endpoint, Lifecycle::Initialize).await.unwrap();
        let stopped = timeout(Duration::from_millis(50), call(&client, "endless")).await;
        assert!(stopped.is_err());
        assert_eq!(call(&client, "echo").await, "hello");
        let told = async {
            while !methods(&seen).contains(&"notifications/cancelled".to_string()) {
                sleep(Duration::from_millis(2)).await;
            }
        };
        timeout(Duration::from_secs(5), told).await.unwrap();
        client.cancel().await;
    }

    #[tokio::test]
    async fn an_expired_session_is_replaced_and_a_broken_stream_goes_on_after_its_last_event() {
        let sessions = Mutex::new(0);
        let (endpoint, seen) = serve(move |head, message| {
            let mut sessions = sessions.lock().unwrap();
            let tool = &message["params"]["name"];
            if message["method"] == "initialize" {
                *sessions += 1;
                let header = format!("\r\nMcp-Session-Id: s{sessions}\r\nContent-Type:");
                return usual(message).replacen("\r\nContent-Type:", &header, 1);
            }
            if head.starts_with("get") && head.contains("last-event-id: e7") {
                let late = json!({"jsonrpc": "2.0", "id": 2, "result": {"content": [{"type": "text", "text": "after the break"}]}});
                return reply("200 OK", "text/event-stream", &format!("data: {late}\n\n"));
            }
            if head.starts_with("get") {
                return reply("405 Method Not Allowed", "text/plain", "");
            }
            if !head.contains(&format!("mcp-session-id: s{sessions}"))
                || tool == "gone" && *sessions == 1
            {
                return reply("404 Not Found", "text/plain", "no session");
            }
            if tool == "resume" {
                return reply("200 OK", "text/event-stream", "id: e7\nretry: 10\ndata:\n\n");
            }
            usual(message)
        })
        .await;
        let client = connect(endpoint, Lifecycle::Initialize).await.unwrap();
        assert_eq!(call(&client, "echo").await, "hello");
        assert_eq!(call(&client, "resume").await, "after the break");
        assert_eq!(call(&client, "gone").await, "hello");
        client.cancel().await;
        assert_eq!(
            methods(&seen),
            [
                "initialize",
                "notifications/initialized",
                "tools/call",
                "tools/call",
                "tools/call",
                "initialize",
                "notifications/initialized",
                "tools/call",
            ]
        );
        let ends_session = |(head, _): &(String, Value)| {
            head.starts_with("delete") && head.contains("mcp-session-id: s2")
        };
        assert!(seen.lock().unwrap().iter().any(ends_session));
    }

    #[tokio::test]
    async fn a_server_that_forgets_every_session_does_not_hold_up_its_callers() {
        let (endpoint, _) = serve(|_, message| {
            if message["method"] == "tools/call" {
                return reply("404 Not Found", "text/plain", "gone");
            }
            usual(message).replacen("\r\n", "\r\nMcp-Session-Id: s\r\n", 1)
        })
        .await;
        let client = connect(endpoint, Lifecycle::Initialize).await.unwrap();
        for error in [call(&client, "echo").await, call(&client, "echo").await] {
            assert!(error.ends_with("Session expired (HTTP 404)"), "{error}");
        }
        client.cancel().await;
    }
}

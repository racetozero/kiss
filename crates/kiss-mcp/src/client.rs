//! A connection as its callers see it.
//!
//! One task owns the transport and never waits for a caller. A caller sends it an [`Event`] and waits
//! on a channel of its own for the reply, so a caller that gives up does not disturb the others.
//! The transports are in `stdio` and `link`.

use crate::error::CallError;
use crate::handshake::Agreement;
use crate::message::{self, Message};
use crate::page_cache::{PageCache, key};
use crate::results::{self, ResultKind};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// How many pages a list may have, so that a server cannot keep a caller busy without end.
const MAX_PAGES: usize = 64;

/// Work for the task of a connection.
pub(crate) enum Event {
    Ask {
        id: u64,
        message: Value,
        reply: Reply,
    },
    /// Nobody waits for the reply to this request any more.
    Forget(u64),
    Close,
}

pub(crate) type Reply = oneshot::Sender<Result<Value, CallError>>;

/// An open connection. It ends with [`cancel`](Self::cancel), or when the last [`Peer`] is gone.
pub(crate) struct Client {
    peer: Peer,
    task: JoinHandle<()>,
}

impl Client {
    /// Starts the task that serves a connection.
    pub fn start<F>(
        agreement: Agreement,
        serve: impl FnOnce(UnboundedReceiver<Event>, Inbox) -> F,
    ) -> Self
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let (events, received) = unbounded_channel();
        let cache = Arc::new(Mutex::new(PageCache::default()));
        let inbox = Inbox {
            replies: HashMap::new(),
            cache: cache.clone(),
            is_stateless: agreement.is_stateless(),
        };
        Self {
            task: tokio::spawn(serve(received, inbox)),
            peer: Peer(Arc::new(Shared {
                events,
                agreement,
                requests: AtomicU64::new(0),
                cache,
            })),
        }
    }

    pub fn peer(&self) -> &Peer {
        &self.peer
    }

    /// Ends the connection and waits until the server is gone. Requests in flight fail.
    pub async fn cancel(self) {
        let _ = self.peer.0.events.send(Event::Close);
        let _ = self.task.await;
    }
}

/// Sends requests on a connection.
#[derive(Clone)]
pub(crate) struct Peer(Arc<Shared>);

struct Shared {
    events: UnboundedSender<Event>,
    agreement: Agreement,
    /// How many requests callers have sent.
    requests: AtomicU64,
    cache: Arc<Mutex<PageCache>>,
}

impl Peer {
    pub fn is_transport_closed(&self) -> bool {
        self.0.events.is_closed()
    }

    /// Every item of a list, page by page.
    pub async fn list(
        &self,
        method: &str,
        items: &str,
        kind: ResultKind,
    ) -> Result<Vec<Value>, CallError> {
        let mut all = Vec::new();
        let mut params = Map::new();
        for _ in 0..MAX_PAGES {
            let cursor = params.get("cursor").unwrap_or(&Value::Null);
            let key = key(method, cursor);
            let mut page = self.fetch(method, params, kind, key).await?;
            if let Value::Array(items) = page[items].take() {
                all.extend(items);
            }
            let next = page["nextCursor"].take();
            if next.is_null() {
                return Ok(all);
            }
            params = Map::from_iter([("cursor".to_string(), next)]);
        }
        Err(CallError::TooManyPages(MAX_PAGES))
    }

    pub async fn read_resource(&self, uri: &str) -> Result<Value, CallError> {
        let uri = Value::from(uri);
        let key = key("resources/read", &uri);
        let params = Map::from_iter([("uri".to_string(), uri)]);
        self.fetch("resources/read", params, ResultKind::Resource, key)
            .await
    }

    pub async fn get_prompt(&self, params: Map<String, Value>) -> Result<Value, CallError> {
        match results::read(self.ask("prompts/get", params).await?) {
            (ResultKind::Prompt, result) => Ok(result),
            _ => Err(CallError::UnexpectedResult),
        }
    }

    /// Calls a tool. The result is of the kind `Call`, `InputRequired` or `NewTask`.
    pub async fn call_tool(
        &self,
        params: Map<String, Value>,
    ) -> Result<(ResultKind, Value), CallError> {
        let (kind, result) = results::read(self.ask("tools/call", params).await?);
        let has_only_meta = || {
            result
                .as_object()
                .is_some_and(|result| result.len() == 1 && result.contains_key("_meta"))
                && result["_meta"].is_object()
        };
        match kind {
            ResultKind::Call | ResultKind::InputRequired | ResultKind::NewTask => {
                Ok((kind, result))
            }
            // Some servers answer a call that has nothing to say without any content.
            ResultKind::Empty | ResultKind::Acknowledgement => Ok((ResultKind::Call, result)),
            ResultKind::Custom if has_only_meta() => Ok((ResultKind::Call, result)),
            _ => Err(CallError::UnexpectedResult),
        }
    }

    /// Sends one request whose result must be of `kind`, unless the cache has the result.
    async fn fetch(
        &self,
        method: &str,
        params: Map<String, Value>,
        kind: ResultKind,
        key: String,
    ) -> Result<Value, CallError> {
        let cache = || self.0.cache.lock().unwrap();
        if let Some(result) = cache().fresh(&key) {
            return Ok(result);
        }
        let generation = cache().generation();
        let is_later_page = params.contains_key("cursor");
        let result = match self.ask(method, params).await {
            Ok(result) => result,
            // A later page belongs to the pages before it, so without it the whole list is void.
            Err(error) if is_later_page => {
                cache().invalidate(&format!("{method}:"));
                return Err(error);
            }
            Err(error) => {
                let is_unreachable = match &error {
                    CallError::Closed => true,
                    CallError::NotSent(cause) => cause.challenge().is_none(),
                    _ => false,
                };
                if is_unreachable {
                    return cache().any(&key).ok_or(error);
                }
                cache().forget(&key);
                return Err(error);
            }
        };
        let (found, result) = results::read(result);
        if found != kind {
            return Err(CallError::UnexpectedResult);
        }
        cache().keep(key, &result, generation);
        Ok(result)
    }

    /// Sends one request and waits for its result. A caller that stops waiting tells the server so.
    async fn ask(&self, method: &str, params: Map<String, Value>) -> Result<Value, CallError> {
        struct Waiting<'a> {
            id: Option<u64>,
            events: &'a UnboundedSender<Event>,
        }
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                if let Some(id) = self.id {
                    let _ = self.events.send(Event::Forget(id));
                }
            }
        }

        let Shared {
            events,
            agreement,
            requests,
            ..
        } = &*self.0;
        let count = requests.fetch_add(1, Ordering::Relaxed);
        let id = agreement.next_id + count;
        let version = agreement
            .is_stateless()
            .then_some(agreement.version.as_str());
        let (reply, answer) = oneshot::channel();
        events
            .send(Event::Ask {
                id,
                message: message::request(id, count, method, params, version),
                reply,
            })
            .map_err(|_| CallError::Closed)?;
        let mut waiting = Waiting {
            id: Some(id),
            events,
        };
        let answer = answer.await;
        waiting.id = None;
        answer.unwrap_or(Err(CallError::Closed))
    }
}

/// The requests that wait for a reply. The task of the connection owns it, so when the task ends,
/// every caller learns that the transport is closed.
pub(crate) struct Inbox {
    replies: HashMap<u64, Reply>,
    cache: Arc<Mutex<PageCache>>,
    is_stateless: bool,
}

impl Inbox {
    pub fn add(&mut self, id: u64, reply: Reply) {
        self.replies.insert(id, reply);
    }

    pub fn waits_for(&self, id: u64) -> bool {
        self.replies.contains_key(&id)
    }

    pub fn is_empty(&self) -> bool {
        self.replies.is_empty()
    }

    pub fn ids(&self) -> Vec<u64> {
        self.replies.keys().copied().collect()
    }

    /// Lets one caller see a closed transport, and answers whether it still waited.
    pub fn drop_reply(&mut self, id: u64) -> bool {
        self.replies.remove(&id).is_some()
    }

    pub fn clear(&mut self) {
        self.replies.clear();
    }

    /// Ends the wait for the request `id`, if a caller still waits.
    pub fn settle(&mut self, id: u64, result: Result<Value, CallError>) {
        if let Some(reply) = self.replies.remove(&id) {
            let _ = reply.send(result);
        }
    }

    /// Hands a message of the server to whom it concerns, and answers what goes back. `is_related`
    /// says whether it can belong to a request of ours.
    pub fn deliver(&mut self, message: Message, is_related: bool) -> Option<Value> {
        match message {
            Message::Response { id, result } => {
                if let Some(id) = id.own() {
                    self.settle(id, Ok(result));
                }
            }
            Message::Error { id, error } => {
                if let Some(id) = id.and_then(|id| id.own()) {
                    self.settle(id, Err(CallError::Refused(error)));
                }
            }
            Message::Notification { method, params } => {
                self.cache.lock().unwrap().notice(&method, &params);
            }
            Message::Request { id, method, params } => {
                let is_unrelated = self.is_stateless && !is_related;
                return Some(message::answer(id, &method, &params, is_unrelated));
            }
        }
        None
    }
}

//! Getting messages to servers and back.
//!
//! One thread does all of this, however many requests there are. Everything
//! here is shared only by requests that may know about each other: see
//! [`Group`].

mod body;
mod connect;
mod decode;
mod names;
mod pool;
mod quic;
mod surroundings;

pub use body::Body;
pub use connect::{Wire, encryption, trust_only};
pub use pool::{Group, Key};
pub use surroundings::own_addresses;

use crate::{Contents, Error, Upload};
use body::Once;
use hyper::header::{
    ALT_SVC, CONTENT_LENGTH, HOST, HeaderMap, HeaderName, HeaderValue, IF_MODIFIED_SINCE, IF_NONE_MATCH,
    TRANSFER_ENCODING,
};
use hyper::{Method, StatusCode, Uri, Version};
use hyper_util::rt::TokioIo;
use pool::{Arriving, Connection, Pool};
use spook_policy::Space;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;
use url::Url;

/// How long a server may say nothing, before its answer and within it. Some wait
/// on purpose, and others think for minutes, so this is as long as in other
/// browsers. Connections that are gone are noticed earlier.
const PATIENCE: Duration = Duration::from_secs(300);
/// How often a request is sent again if the connection was gone.
const ATTEMPTS: usize = 3;

/// Where everything here runs.
pub fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        let mut builder = tokio::runtime::Builder::new_multi_thread();
        builder.worker_threads(1).thread_name("network").enable_all();
        builder.build().expect("a program without threads or sockets cannot load anything")
    })
}

/// What is sent.
pub struct Message {
    pub method: Method,
    pub url: Url,
    pub headers: HeaderMap,
    pub body: Option<Contents>,
    /// Hears how much of the body was sent.
    pub upload: Option<Upload>,
    /// From 0 for what is needed first to 7.
    pub urgency: u8,
}

/// The start of an answer. The body follows.
pub struct Answer {
    pub status: StatusCode,
    /// What came with the status, which only old servers say.
    pub reason: String,
    pub headers: HeaderMap,
    /// By its name in ALPN.
    pub protocol: &'static str,
    /// When something came before it.
    pub hinted: Option<Instant>,
    /// Where the server is.
    pub space: Space,
    pub body: Body,
}

#[derive(Clone, Default)]
pub struct Transport {
    pool: Arc<Pool>,
    /// Which servers a WebSocket is connecting to.
    turns: Arc<Mutex<Turns>>,
}

/// By host and port.
type Turns = HashMap<(String, u16), Weak<tokio::sync::Mutex<()>>>;

impl Transport {
    /// Opens a connection that a request will likely need, within `reach`.
    pub fn preconnect(&self, mut key: Key, reach: Space) {
        let pool = self.pool.clone();
        runtime().spawn(async move {
            if pool.names.locate(&mut key, reach).await.is_ok() {
                pool.open_early(key);
            }
        });
    }

    /// What a WebSocket has to hold while it connects to a server.
    /// <https://www.rfc-editor.org/rfc/rfc6455#section-4.1>
    pub fn turn(&self, url: &Url) -> Arc<tokio::sync::Mutex<()>> {
        let host = url.host_str().unwrap_or_default().to_owned();
        let server = (host, url.port_or_known_default().unwrap_or_default());
        let mut turns = self.turns.lock().unwrap_or_else(PoisonError::into_inner);
        turns.retain(|_, turn| turn.strong_count() > 0);
        turns.get(&server).and_then(Weak::upgrade).unwrap_or_else(|| {
            let turn = Arc::default();
            turns.insert(server, Arc::downgrade(&turn));
            turn
        })
    }

    /// Fails unless a server is in this part of the network.
    pub async fn expect(&self, url: &Url, group: &Group, reach: Space, space: Space) -> Result<(), Error> {
        let mut key = Key::new(url, group.clone())?;
        self.pool.names.locate(&mut key, reach).await?;
        if key.space == space {
            Ok(())
        } else {
            Err(Error::Network("the server is in another part of the network".into()))
        }
    }

    /// Opens a connection for something else than requests.
    pub async fn dial(&self, url: &Url, group: Group, reach: Space) -> Result<Wire, Error> {
        let mut key = Key::new(url, group)?;
        self.pool.names.locate(&mut key, reach).await?;
        let addresses = self.pool.names.find(&key).await?;
        let encryption = self.pool.encryption(&key.group).simple;
        Ok(connect::dial(&self.pool.names, &key, &addresses, encryption).await?.0)
    }

    /// Opens a stream for a WebSocket within a connection that is there already, if
    /// the server can do that: <https://www.rfc-editor.org/rfc/rfc8441>. Returns the
    /// status and headers of the answer with it.
    pub async fn tunnel(
        &self,
        url: &Url,
        group: &Group,
        reach: Space,
        headers: &[(&str, &str)],
    ) -> Result<Option<(u16, Vec<(String, String)>, Wire)>, Error> {
        let mut key = Key::new(url, group.clone())?;
        self.pool.names.locate(&mut key, reach).await?;
        let Some(mut sender) = self.pool.tunnels(&key) else { return Ok(None) };
        let mut message = Message {
            method: Method::CONNECT,
            url: url.clone(),
            headers: HeaderMap::new(),
            body: None,
            upload: None,
            urgency: 3,
        };
        for (name, value) in headers {
            let name = HeaderName::try_from(*name).map_err(network)?;
            message.headers.append(name, HeaderValue::try_from(*value).map_err(network)?);
        }
        let mut request = message.build(true)?;
        request.extensions_mut().insert(hyper::ext::Protocol::from_static("websocket"));
        let answer = match sender.try_send_request(request).await {
            Ok(answer) => answer,
            Err(mut failure) => {
                let was_not_sent = failure.take_message().is_some();
                // It was about to close, so another one will do.
                return if was_not_sent { Ok(None) } else { Err(network(failure.into_error())) };
            }
        };
        let status = answer.status().as_u16();
        let text = |value: &HeaderValue| String::from_utf8_lossy(value.as_bytes()).trim().to_owned();
        let headers = answer.headers().iter().map(|(name, value)| (name.to_string(), text(value))).collect();
        if !answer.status().is_success() {
            return Err(Error::Network(format!("the server answered with status {status}")));
        }
        let stream = hyper::upgrade::on(answer).await.map_err(network)?;
        Ok(Some((status, headers, Wire::Within(Box::new(TokioIo::new(stream))))))
    }

    /// Finds out where a server is that a request will likely need.
    pub fn prepare_name(&self, key: Key) {
        let pool = self.pool.clone();
        runtime().spawn(async move { drop(pool.names.look_up(&key, names::LIFETIME).await) });
    }

    /// Sends a message, and returns once the answer begins. The server must not
    /// be further into the network than `reach`.
    pub async fn send(&self, message: &Message, group: &Group, reach: Space) -> Result<Answer, Error> {
        let mut key = Key::new(&message.url, group.clone())?;
        self.pool.names.locate(&mut key, reach).await?;
        // Sending twice what was meant once could do harm.
        let is_repeatable = matches!(message.method, Method::GET | Method::HEAD | Method::OPTIONS);
        // Servers that close one connection without a word do that with others.
        let mut wants_new = false;
        let mut was_misdirected = false;
        for attempt in 1.. {
            let mut connection = match self.pool.acquire(&key, message.urgency, wants_new).await {
                Ok(connection) => connection,
                Err(error) => {
                    // It may have moved to another part of the network.
                    let before = key.space;
                    self.pool.names.locate(&mut key, reach).await?;
                    if key.space == before || attempt >= ATTEMPTS {
                        return Err(error);
                    }
                    continue;
                }
            };
            let is_reused = connection.is_reused;
            let mut request = message.build(connection.is_multiplexed())?;
            let hinted = Arc::new(OnceLock::new());
            let hint = hinted.clone();
            hyper::ext::on_informational(&mut request, move |_| _ = hint.set(Instant::now()));
            let sent = tokio::time::timeout(PATIENCE, connection.send(request)).await;
            let failure = match sent.map_err(|_| Error::Network("the server does not answer".into()))? {
                Ok(answer) if answer.status() == StatusCode::MISDIRECTED_REQUEST && !was_misdirected => {
                    // The server did nothing with it, but may on another connection:
                    // <https://www.rfc-editor.org/rfc/rfc9110#section-15.5.20>
                    was_misdirected = true;
                    self.pool.keep_apart(&key);
                    drop(answer);
                    connection.discard();
                    self.pool.renew(&key);
                    wants_new = true;
                    continue;
                }
                Ok(answer) => {
                    // Some send a body with these, which nobody expects.
                    let is_conditional = [IF_NONE_MATCH, IF_MODIFIED_SINCE];
                    let is_conditional = is_conditional.iter().any(|name| message.headers.contains_key(name));
                    let headers = answer.headers();
                    let has_body = headers.contains_key(TRANSFER_ENCODING)
                        || headers.get(CONTENT_LENGTH).is_some_and(|length| length != "0");
                    connection.is_spoiled = match answer.status() {
                        StatusCode::NOT_MODIFIED => !is_conditional,
                        StatusCode::NO_CONTENT => has_body,
                        _ => false,
                    };
                    let offer = answer.headers().get(ALT_SVC).and_then(|offer| offer.to_str().ok());
                    if let Some(offer) = offer.filter(|_| key.is_secure) {
                        self.pool.offered(&key, offer);
                    }
                    return Ok(Answer { hinted: hinted.get().copied(), ..Answer::new(answer, connection) });
                }
                Err(failure) => failure,
            };
            // The server may have closed the connection while this was on its
            // way. Others also repeat what is not harmless then, as nothing
            // works with servers that close without a word otherwise.
            let can_repeat = failure.was_not_sent || failure.was_closed || (is_repeatable && is_reused);
            connection.discard();
            if can_repeat && is_reused {
                self.pool.renew(&key);
                wants_new = true;
            }
            if !can_repeat || attempt >= ATTEMPTS {
                return Err(failure.error);
            }
        }
        unreachable!("the last attempt returns")
    }
}

impl Message {
    fn build(&self, is_multiplexed: bool) -> Result<hyper::Request<Once>, Error> {
        let invalid = |e: hyper::http::Error| Error::Network(e.to_string());
        let target = match self.url.query() {
            Some(query) => format!("{}?{}", self.url.path(), query.replace('`', "%60")),
            None => self.url.path().to_owned(),
        };
        let authority = match self.url.port() {
            Some(port) => format!("{}:{port}", self.url.host_str().unwrap_or("")),
            None => self.url.host_str().unwrap_or("").to_owned(),
        };
        let mut request = hyper::Request::new(Once::new(self.body.as_ref(), self.upload.clone()));
        *request.method_mut() = self.method.clone();
        *request.headers_mut() = self.headers.clone();
        if is_multiplexed {
            let uri = Uri::builder().scheme(self.url.scheme()).authority(authority).path_and_query(target);
            *request.uri_mut() = uri.build().map_err(invalid)?;
            *request.version_mut() = Version::HTTP_2;
            // Who shares a connection has to agree on an order. Pictures show
            // before they are complete, so they may take turns.
            let order = format!("u={}{}", self.urgency, if self.urgency > 3 { ", i" } else { "" });
            let order = HeaderValue::try_from(order).map_err(|e| invalid(e.into()))?;
            request.headers_mut().entry("priority").or_insert(order);
        } else {
            *request.uri_mut() = Uri::builder().path_and_query(target).build().map_err(invalid)?;
            let host = HeaderValue::try_from(authority).map_err(|e| invalid(e.into()))?;
            request.headers_mut().insert(HOST, host);
        }
        // Without a body, these say that it is empty.
        let is_expected = matches!(self.method, Method::POST | Method::PUT);
        let length = self.body.as_ref().map(Contents::len).or(is_expected.then_some(0));
        if let Some(length) = length {
            request.headers_mut().insert(CONTENT_LENGTH, length.into());
        }
        Ok(request)
    }
}

impl Answer {
    fn new(answer: hyper::Response<Arriving>, connection: Connection) -> Self {
        let (parts, incoming) = answer.into_parts();
        let reason = match parts.extensions.get::<hyper::ext::ReasonPhrase>() {
            Some(reason) => reason.as_bytes().iter().map(|b| char::from(*b)).collect(),
            None if parts.version >= Version::HTTP_2 => String::new(),
            None => parts.status.canonical_reason().unwrap_or("").to_owned(),
        };
        let has = |name| parts.headers.contains_key(name);
        let ends_with_connection =
            parts.version < Version::HTTP_2 && !has(CONTENT_LENGTH) && !has(TRANSFER_ENCODING);
        let space = connection.key.space;
        let body = Body::new(incoming, connection, ends_with_connection);
        let protocol = match parts.version {
            Version::HTTP_3 => "h3",
            Version::HTTP_2 => "h2",
            Version::HTTP_10 => "http/1.0",
            _ => "http/1.1",
        };
        Self { status: parts.status, reason, headers: parts.headers, protocol, hinted: None, space, body }
    }
}

/// The whole story, as the outermost error says little.
fn network(error: impl std::error::Error) -> Error {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(error) = source {
        let inner = error.to_string();
        if !text.contains(&inner) {
            text = format!("{text}: {inner}");
        }
        source = error.source();
    }
    Error::Network(text)
}

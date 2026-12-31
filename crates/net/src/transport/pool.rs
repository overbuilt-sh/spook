//! Connections that are open, and who waits for one:
//! <https://fetch.spec.whatwg.org/#connections>

use super::body::Once;
use super::connect::{self, Encryption, Opened};
use super::names::Names;
use super::quic::{self, Offers};
use super::surroundings::Surroundings;
use super::{network, runtime};
use crate::Error;
use hyper::body::Incoming;
use hyper::client::conn::{http1, http2};
use rustls::pki_types::CertificateDer;
use spook_policy::Space;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;
use url::{Host, Url};

/// Connections to one server that can only do one thing at a time, as in
/// other browsers.
const MAX_PER_SERVER: usize = 6;
/// How long connections stay open that nobody uses.
const IDLE: Duration = Duration::from_secs(90);

/// Requests that may share connections. Those for pages of different sites do
/// not, and those with cookies are apart from those without, as a server could
/// tell otherwise that they come from the same user:
/// <https://fetch.spec.whatwg.org/#network-partition-keys>
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Group {
    pub partition: Option<String>,
    pub with_credentials: bool,
}

/// A server, for one group of requests.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub is_secure: bool,
    pub host: String,
    pub port: u16,
    /// The part of the network that its connections lead to. A name that leads
    /// somewhere else later does not help to get there, as those are others.
    pub space: Space,
    pub group: Group,
}

impl Key {
    /// [`Names::locate`] finds out where it is.
    pub fn new(url: &Url, group: Group) -> Result<Self, Error> {
        let host = match url.host() {
            Some(Host::Domain(name)) => name.to_owned(),
            Some(Host::Ipv4(address)) => address.to_string(),
            Some(Host::Ipv6(address)) => address.to_string(),
            None => return Err(Error::Network("the address has no server".into())),
        };
        let is_secure = matches!(url.scheme(), "https" | "wss");
        let port = url.port_or_known_default().unwrap_or(if is_secure { 443 } else { 80 });
        Ok(Self { is_secure, host, port, space: Space::Public, group })
    }
}

#[derive(Clone)]
pub enum Multiplexed {
    Http2(http2::SendRequest<Once>),
    Http3(quic::Sender),
}

impl From<http2::SendRequest<Once>> for Multiplexed {
    fn from(sender: http2::SendRequest<Once>) -> Self {
        Self::Http2(sender)
    }
}

impl From<quic::Sender> for Multiplexed {
    fn from(sender: quic::Sender) -> Self {
        Self::Http3(sender)
    }
}

impl Multiplexed {
    fn is_closed(&self) -> bool {
        match self {
            Self::Http2(sender) => sender.is_closed(),
            Self::Http3(sender) => sender.is_closed(),
        }
    }
}

/// What a connection gives as the body of an answer.
pub enum Arriving {
    Stream(Incoming),
    Packets(Box<quic::Incoming>),
}

/// Why a request got no answer.
pub struct Failure {
    /// Whether the server cannot have seen it.
    pub was_not_sent: bool,
    /// Whether a connection that was fine before closed without any answer.
    pub was_closed: bool,
    pub error: Error,
}

/// A connection for any number of requests at once.
#[derive(Clone)]
pub struct Shareable {
    sender: Multiplexed,
    address: IpAddr,
    certificate: Option<CertificateDer<'static>>,
    /// Each user has one of these. It says whether there was one before.
    users: Arc<AtomicBool>,
    /// Whether the server lets requests open streams for something else.
    pub has_tunnels: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl Shareable {
    pub fn new(sender: Multiplexed, address: IpAddr, certificate: Option<CertificateDer<'static>>) -> Self {
        Self { sender, address, certificate, users: Arc::default(), has_tunnels: Arc::new(|| false) }
    }

    /// Whether requests to another server can go here, too:
    /// <https://www.rfc-editor.org/rfc/rfc9113#section-9.1.1>
    fn also_serves(&self, host: &str, addresses: &[SocketAddr]) -> bool {
        !self.sender.is_closed()
            && addresses.iter().any(|address| address.ip() == self.address)
            && self.certificate.as_ref().is_some_and(|known| connect::is_certified(known, host))
    }
}

struct Waiter {
    urgency: u8,
    /// Whether a connection that was used before will not do.
    wants_new: bool,
    sender: oneshot::Sender<Result<Connection, Error>>,
}

struct Idle {
    sender: http1::SendRequest<Once>,
    since: Instant,
    was_used: bool,
}

impl Idle {
    fn new(sender: http1::SendRequest<Once>, was_used: bool) -> Self {
        Self { sender, since: Instant::now(), was_used }
    }

    fn is_usable(&self) -> bool {
        self.sender.is_ready() && self.since.elapsed() < IDLE
    }
}

/// What there is for one server.
#[derive(Default)]
struct Server {
    shareable: Option<Shareable>,
    /// Whether the server does not want that.
    stays_apart: bool,
    idle: Vec<Idle>,
    /// Those that can only do one thing at a time, busy ones and those that
    /// are not open yet included.
    count: usize,
    connecting: usize,
    /// Whether it cannot do several things at once, once that is known.
    is_simple: bool,
    waiting: Vec<Waiter>,
    used: Option<Instant>,
}

#[derive(Default)]
struct State {
    servers: HashMap<Key, Server>,
    encryption: HashMap<Group, Encryption>,
    offers: Offers,
    surroundings: Surroundings,
}

#[derive(Default)]
pub struct Pool {
    state: Mutex<State>,
    pub names: Names,
}

enum Sender {
    One(http1::SendRequest<Once>),
    Many(Shareable),
}

/// A connection that a request may use now. It goes back once dropped.
pub struct Connection {
    sender: Option<Sender>,
    pub is_reused: bool,
    /// Whether nobody may have it afterwards.
    pub is_spoiled: bool,
    pub key: Key,
    pool: Arc<Pool>,
}

impl Connection {
    pub fn is_multiplexed(&self) -> bool {
        matches!(self.sender, Some(Sender::Many(_)))
    }

    pub async fn send(
        &mut self,
        request: hyper::Request<Once>,
    ) -> Result<hyper::Response<Arriving>, Failure> {
        let is_single = self.is_reused && !self.is_multiplexed();
        let sent = match &mut self.sender {
            Some(Sender::One(sender)) => sender.try_send_request(request).await,
            Some(Sender::Many(shareable)) => match &mut shareable.sender {
                Multiplexed::Http2(sender) => sender.try_send_request(request).await,
                Multiplexed::Http3(sender) => {
                    let sent = sender.send(request).await;
                    return sent
                        .map(|answer| answer.map(|body| Arriving::Packets(body.into())))
                        .map_err(|(was_not_sent, error)| Failure { was_not_sent, was_closed: false, error });
                }
            },
            None => unreachable!("only dropping takes it"),
        };
        sent.map(|answer| answer.map(Arriving::Stream)).map_err(|mut failure| Failure {
            was_not_sent: failure.take_message().is_some(),
            was_closed: is_single && is_closed(failure.error()),
            error: network(failure.into_error()),
        })
    }

    /// Makes sure that nobody else gets this after it failed.
    pub fn discard(mut self) {
        match self.sender.take() {
            Some(Sender::One(_)) => self.pool.give_back(&self.key, None),
            Some(Sender::Many(shareable)) if shareable.sender.is_closed() => self.pool.forget(&self.key),
            _ => {}
        }
    }
}

fn is_closed(error: &hyper::Error) -> bool {
    use std::io::ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionReset};
    let mut sources = std::iter::successors(std::error::Error::source(error), |error| error.source());
    error.is_incomplete_message()
        || sources.any(|error| {
            let kind = error.downcast_ref::<std::io::Error>().map(std::io::Error::kind);
            matches!(kind, Some(BrokenPipe | ConnectionAborted | ConnectionReset))
        })
}

impl Drop for Connection {
    fn drop(&mut self) {
        let Some(Sender::One(mut sender)) = self.sender.take() else { return };
        if self.is_spoiled {
            return self.pool.give_back(&self.key, None);
        }
        let (pool, key) = (self.pool.clone(), self.key.clone());
        // It is ready once all of the last answer was read, and closes if that
        // will not happen.
        runtime().spawn(async move {
            let is_ready = sender.ready().await.is_ok();
            pool.give_back(&key, is_ready.then_some(sender));
        });
    }
}

impl Pool {
    pub fn encryption(&self, group: &Group) -> Encryption {
        self.lock().encryption(group)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The same, without connections that this device had elsewhere or before it
    /// slept.
    fn look_around(&self) -> MutexGuard<'_, State> {
        let mut state = self.lock();
        if state.surroundings.have_changed() {
            state.leave_all();
            self.names.clear();
        }
        state
    }

    pub async fn acquire(
        self: &Arc<Self>,
        key: &Key,
        urgency: u8,
        wants_new: bool,
    ) -> Result<Connection, Error> {
        let waiting = {
            let mut state = self.look_around();
            state.clean();
            let server = state.servers.entry(key.clone()).or_default();
            server.used = Some(Instant::now());
            // Never encrypted means never asked what else it can do.
            server.is_simple |= !key.is_secure;
            if let Some(connection) = self.available(key, server, wants_new) {
                return Ok(connection);
            }
            let (sender, waiting) = oneshot::channel();
            server.waiting.push(Waiter { urgency, wants_new, sender });
            self.serve(key, &mut state);
            waiting
        };
        waiting.await.unwrap_or_else(|_| Err(Error::Network("the connection failed".into())))
    }

    /// A connection where a stream for something else than HTTP can be opened.
    pub fn tunnels(&self, key: &Key) -> Option<http2::SendRequest<Once>> {
        let mut state = self.look_around();
        let server = state.servers.get_mut(key)?;
        let shareable = server.shareable.as_ref()?;
        let Multiplexed::Http2(sender) = &shareable.sender else { return None };
        server.used = Some(Instant::now());
        (!sender.is_closed() && (shareable.has_tunnels)()).then(|| sender.clone())
    }

    /// Opens a connection unless there is one.
    pub fn open_early(self: &Arc<Self>, key: Key) {
        let mut state = self.look_around();
        let server = state.servers.entry(key.clone()).or_default();
        server.used = Some(Instant::now());
        server.is_simple |= !key.is_secure;
        if server.count == 0 && server.shareable.as_ref().is_none_or(|known| known.sender.is_closed()) {
            self.open(&key, &mut state);
        }
    }

    /// Stops using connections of other servers for one that refused that.
    pub fn keep_apart(&self, key: &Key) {
        let mut state = self.lock();
        let server = state.servers.entry(key.clone()).or_default();
        if !server.stays_apart {
            (server.stays_apart, server.shareable) = (true, None);
        }
    }

    /// Notes that a server can also be reached in another way.
    pub fn offered(&self, key: &Key, header: &str) {
        self.lock().offers.read(key, header);
    }

    /// Closes what nobody uses, as one of those turned out to be gone.
    pub fn renew(&self, key: &Key) {
        if let Some(server) = self.lock().servers.get_mut(key) {
            server.count -= server.idle.len();
            server.idle.clear();
        }
    }

    fn forget(&self, key: &Key) {
        if let Some(server) = self.lock().servers.get_mut(key) {
            server.shareable.take_if(|known| known.sender.is_closed());
        }
    }

    fn available(self: &Arc<Self>, key: &Key, server: &mut Server, wants_new: bool) -> Option<Connection> {
        server.shareable.take_if(|known| known.sender.is_closed());
        let connection = |sender, is_reused| Connection {
            sender: Some(sender),
            is_reused,
            is_spoiled: false,
            key: key.clone(),
            pool: self.clone(),
        };
        if let Some(shareable) = &server.shareable {
            let is_reused = shareable.users.swap(true, Ordering::Relaxed);
            return Some(connection(Sender::Many(shareable.clone()), is_reused));
        }
        // The one that was used last is the least likely to be closed soon.
        while let Some(idle) = server.idle.pop() {
            if idle.is_usable() && !(wants_new && idle.was_used) {
                return Some(connection(Sender::One(idle.sender), idle.was_used));
            }
            server.count -= 1;
        }
        None
    }

    /// Gives those who wait what there is, and opens what is missing.
    fn serve(self: &Arc<Self>, key: &Key, state: &mut State) {
        loop {
            let Some(server) = state.servers.get_mut(key) else { return };
            server.waiting.retain(|waiter| !waiter.sender.is_closed());
            // The most urgent goes first, and of those the one that came first.
            let first = server.waiting.iter().enumerate().min_by_key(|(_, waiter)| waiter.urgency);
            let Some((first, waiter)) = first else { return };
            let wants_new = waiter.wants_new;
            if let Some(connection) = self.available(key, server, wants_new) {
                let waiter = server.waiting.remove(first);
                if let Err(Ok(mut unused)) = waiter.sender.send(Ok(connection)) {
                    // Dropping it would come back here.
                    if let Some(Sender::One(sender)) = unused.sender.take() {
                        server.idle.push(Idle::new(sender, unused.is_reused));
                    }
                }
                continue;
            }
            let is_enough = match server.is_simple {
                true => server.connecting >= server.waiting.len() || server.count >= MAX_PER_SERVER,
                // One may do for all.
                false => server.connecting > 0,
            };
            if is_enough {
                return;
            }
            self.open(key, state);
        }
    }

    fn open(self: &Arc<Self>, key: &Key, state: &mut State) {
        let Some(server) = state.servers.get_mut(key) else { return };
        server.count += 1;
        server.connecting += 1;
        let can_share = key.is_secure && !server.stays_apart;
        let encryption = state.encryption(&key.group);
        let offered = state.offers.port(key);
        let (pool, key) = (self.clone(), key.clone());
        runtime().spawn(async move {
            let find = |addresses: &[SocketAddr]| {
                can_share.then(|| pool.lock().shareable_for(&key, addresses)).flatten()
            };
            let opened = connect::connect(&pool.names, &key, encryption, offered, find).await;
            if let Ok((_, true)) = opened {
                pool.lock().offers.is_broken(&key);
            }
            pool.opened(&key, opened.map(|(opened, _)| opened));
        });
    }

    fn opened(self: &Arc<Self>, key: &Key, opened: Result<Opened, Error>) {
        let mut state = self.lock();
        let Some(server) = state.servers.get_mut(key) else { return };
        server.connecting -= 1;
        match opened {
            Ok(Opened::Http1(sender)) => {
                server.is_simple = true;
                server.idle.push(Idle::new(sender, false));
            }
            Ok(Opened::Many(shareable)) => {
                server.count -= 1;
                server.shareable = Some(shareable);
            }
            Err(error) => {
                server.count -= 1;
                // Otherwise those that are open will do.
                if server.count == 0 {
                    for waiter in server.waiting.drain(..) {
                        let _ = waiter.sender.send(Err(match &error {
                            Error::Insecure(why, text) => Error::Insecure(*why, text.clone()),
                            error => Error::Network(error.to_string()),
                        }));
                    }
                }
                return;
            }
        }
        self.serve(key, &mut state);
    }

    /// Takes a connection back, or notes that it is gone.
    fn give_back(self: &Arc<Self>, key: &Key, sender: Option<http1::SendRequest<Once>>) {
        let mut state = self.lock();
        let Some(server) = state.servers.get_mut(key) else { return };
        match sender {
            Some(sender) => server.idle.push(Idle::new(sender, true)),
            None => server.count -= 1,
        }
        self.serve(key, &mut state);
    }
}

impl State {
    fn encryption(&mut self, group: &Group) -> Encryption {
        self.encryption.entry(group.clone()).or_insert_with(connect::encryption).clone()
    }

    /// A connection to another server that also leads to this one.
    fn shareable_for(&self, key: &Key, addresses: &[SocketAddr]) -> Option<Shareable> {
        let others = self.servers.iter().filter(|(other, _)| {
            other.group == key.group && other.port == key.port && other.is_secure && other.host != key.host
        });
        let mut known = others.filter_map(|(_, server)| server.shareable.as_ref());
        known.find(|known| known.also_serves(&key.host, addresses)).cloned()
    }

    /// Uses none of the connections any more that are open. What still arrives on
    /// them may do so.
    fn leave_all(&mut self) {
        for server in self.servers.values_mut() {
            server.shareable = None;
            server.count -= server.idle.len();
            server.idle.clear();
        }
    }

    /// Closes what nobody used for long.
    fn clean(&mut self) {
        self.servers.retain(|_, server| {
            let is_old = server.used.is_none_or(|used| used.elapsed() > IDLE);
            let is_unused = |known: &Shareable| Arc::strong_count(&known.users) == 1;
            if is_old && server.shareable.as_ref().is_some_and(is_unused) {
                server.shareable = None;
            }
            let gone = server.idle.extract_if(.., |idle| !idle.is_usable());
            server.count -= gone.count();
            // What is known about it is worth keeping for a while.
            !is_old || server.count > 0 || server.shareable.is_some() || !server.waiting.is_empty()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Message, Transport};
    use super::*;
    use hyper::{HeaderMap, Method};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn connections_from_elsewhere_are_not_used() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        let counted = count.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                counted.fetch_add(1, Ordering::SeqCst);
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.unwrap());
                    loop {
                        let mut head = String::new();
                        while !head.ends_with("\r\n\r\n") {
                            if reader.read_line(&mut head).unwrap_or(0) == 0 {
                                return;
                            }
                        }
                        reader.get_mut().write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").unwrap();
                    }
                });
            }
        });
        let transport = Transport::default();
        let get = || {
            let (method, headers) = (Method::GET, HeaderMap::new());
            let message = Message { method, url: url.clone(), headers, body: None, urgency: 3 };
            runtime().block_on(async {
                let group = Group::default();
                let mut answer = transport.send(&message, &group, Space::Loopback).await.unwrap();
                while answer.body.next().await.unwrap().is_some() {}
            });
            // It goes back a moment later.
            std::thread::sleep(Duration::from_millis(50));
            count.load(Ordering::SeqCst)
        };
        assert_eq!([get(), get()], [1, 1]);
        transport.pool.lock().leave_all();
        assert_eq!([get(), get()], [2, 2]);
    }
}

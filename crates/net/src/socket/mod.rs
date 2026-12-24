//! WebSockets: <https://websockets.spec.whatwg.org/>

mod frame;
mod handshake;

pub use frame::{Message, Reason};

use crate::metadata::{self, Distance};
use crate::policies::Space;
use crate::transport::{Group, Wire};
use crate::{Access, Client, Error, Place, Request, http, policy};
use frame::{Frame, Reader, Writer};
use handshake::Accepted;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::time::{Instant, sleep_until, timeout};

/// How long a server may take to agree.
const PATIENCE: Duration = Duration::from_secs(120);
/// How long it may take to say goodbye as well, and then to close the
/// connection, which is up to servers.
const GOODBYE: Duration = Duration::from_secs(10);
const CLOSING: Duration = Duration::from_secs(2);
/// The largest answer to a handshake.
const MAX_HEAD: usize = 256 << 10;
/// How much may wait for a page that is busy, before the server has to.
const MAX_UNREAD: usize = 16 << 20;
/// How many answers to pings may wait for a server that does not read.
const MAX_PONGS: usize = 64 << 10;

/// What happens to a socket, in this order.
#[derive(Debug)]
pub enum News {
    /// Comes before it is known whether the server agrees.
    Cookies(Received),
    Open {
        protocol: String,
        extensions: String,
    },
    Message(Message),
    /// This many bytes of messages are on their way.
    Sent(usize),
    /// The server wants to end it.
    Closing,
    /// Nothing comes after this.
    Closed(End),
}

/// Cookies that a server set while connecting. Scripts must not see them before
/// the event that says so, so whoever fires that has to keep them.
pub struct Received(Box<dyn Fn() + Send + Sync>);

impl std::fmt::Debug for Received {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Received")
    }
}

impl Received {
    pub fn new(keep: impl Fn() + Send + Sync + 'static) -> Self {
        Self(Box::new(keep))
    }

    pub fn keep(&self) {
        (self.0)();
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct End {
    pub code: u16,
    pub reason: String,
    /// Whether both sides wanted this.
    pub is_clean: bool,
    /// Whether something went wrong.
    pub has_failed: bool,
}

impl End {
    fn failed() -> Self {
        Self { code: 1006, reason: String::new(), is_clean: false, has_failed: true }
    }
}

/// What a page wants from a socket.
#[derive(Debug)]
pub enum Order {
    Send(Message),
    /// To say goodbye after everything that was sent.
    Close(Option<Reason>),
    /// The page looked at messages of this many bytes.
    Taken(usize),
}

/// What a page asks of a connection.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Limits {
    /// When messages of this many bytes wait for the page, the server has to wait
    /// as well.
    pub max_unread: usize,
    /// The part of the network where the server has to be.
    pub space: Option<Space>,
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_unread: MAX_UNREAD, space: None }
    }
}

/// One end of a connection. Dropping this ends it.
pub struct Socket(Box<dyn Fn(Order) + Send + Sync>);

impl Socket {
    /// Connects to the address of a request, whose scheme is `ws` or `wss`.
    /// `origin` is that of whoever asks.
    pub fn open(
        request: Request,
        origin: String,
        protocols: Vec<String>,
        client: Client,
        limits: Limits,
        tell: impl Fn(News) + Send + Sync + 'static,
    ) -> Self {
        let (sender, orders) = unbounded_channel();
        crate::transport::runtime().spawn(async move {
            let end = run(request, &origin, &protocols, client, limits, orders, &tell).await;
            tell(News::Closed(end));
        });
        // Once the connection is over, orders go nowhere.
        Self::new(move |order| _ = sender.send(order))
    }

    /// One that is elsewhere. `follow` is dropped with it.
    pub fn new(follow: impl Fn(Order) + Send + Sync + 'static) -> Self {
        Self(Box::new(follow))
    }

    /// Passes an order on.
    pub fn follow(&self, order: Order) {
        (self.0)(order);
    }

    pub fn send(&self, message: Message) {
        self.follow(Order::Send(message));
    }

    /// Says goodbye after everything that was sent.
    pub fn close(&self, reason: Option<Reason>) {
        self.follow(Order::Close(reason));
    }

    /// Says that a page looked at messages of this many bytes.
    pub fn taken(&self, bytes: usize) {
        self.follow(Order::Taken(bytes));
    }
}

async fn run(
    request: Request,
    origin: &str,
    protocols: &[String],
    client: Client,
    limits: Limits,
    mut orders: UnboundedReceiver<Order>,
    tell: &(impl Fn(News) + Sync),
) -> End {
    let opened = tokio::select! {
        opened = open_in_turn(request, origin, protocols, client, limits.space, tell) => opened,
        // Nothing can be sent yet, so this is about closing it.
        _ = orders.recv() => return End::failed(),
    };
    let Ok((stream, rest, accepted)) = opened else { return End::failed() };
    let Accepted { protocol, extensions, deflate } = accepted;
    tell(News::Open { protocol, extensions });
    let (reader, writer) = (Reader::new(rest, deflate), Writer::new(deflate));
    let talk = Talk {
        reader,
        writer,
        out: Vec::new(),
        marks: VecDeque::new(),
        unread: 0,
        max_unread: limits.max_unread,
        ours: false,
        theirs: None,
    };
    talk.run(stream, orders, tell).await
}

type Opened = (Wire, Vec<u8>, Accepted);

/// Waits until nobody else is connecting to the same server.
/// <https://www.rfc-editor.org/rfc/rfc6455#section-4.1>
async fn open_in_turn(
    request: Request,
    origin: &str,
    protocols: &[String],
    client: Client,
    space: Option<Space>,
    tell: &(impl Fn(News) + Sync),
) -> Result<Opened, Error> {
    type Turns = Mutex<HashMap<(String, u16), Weak<tokio::sync::Mutex<()>>>>;
    static TURNS: LazyLock<Turns> = LazyLock::new(Turns::default);
    let server = (
        request.url.host_str().unwrap_or_default().to_owned(),
        request.url.port_or_known_default().unwrap_or_default(),
    );
    let turn = {
        let mut turns = TURNS.lock().unwrap_or_else(PoisonError::into_inner);
        turns.retain(|_, turn| turn.strong_count() > 0);
        turns.get(&server).and_then(Weak::upgrade).unwrap_or_else(|| {
            let turn = Arc::default();
            turns.insert(server, Arc::downgrade(&turn));
            turn
        })
    };
    let _turn = turn.lock().await;
    let late = |_| Error::Network("the server took too long".to_owned());
    timeout(PATIENCE, open(request, origin, protocols, client, space, tell)).await.map_err(late)?
}

/// <https://websockets.spec.whatwg.org/#concept-websocket-establish>
async fn open(
    mut request: Request,
    origin: &str,
    protocols: &[String],
    client: Client,
    space: Option<Space>,
    tell: &(impl Fn(News) + Sync),
) -> Result<Opened, Error> {
    let first_url = request.url.clone();
    policy::prepare(&mut request, &first_url, false)?;
    // The rest is the same as for a request over HTTP.
    let is_secure = request.url.scheme() == "wss";
    let _ = request.url.set_scheme(if is_secure { "https" } else { "http" });
    let url = &request.url;
    let access = Access::request(&request, false);
    let cookies = &client.cookies;
    let cookie = cookies.get(url, &access);
    let protocol = protocols.join(", ");
    let login = (!url.username().is_empty() || url.password().is_some()).then(|| login(url));
    let distance = request.client.as_ref().map(|client| Distance::between(client, url));
    let login = login.or_else(|| cookies.login(url));
    let mut headers = vec![("Origin", origin), ("User-Agent", crate::USER_AGENT)];
    headers.extend(metadata::headers(&request, "websocket", distance.unwrap_or_default()));
    headers.extend(request.headers.iter().map(|(name, value)| (name.as_str(), value.as_str())));
    headers.extend(login.as_deref().map(|login| ("Authorization", login)));
    headers.extend((!cookie.is_empty()).then_some(("Cookie", cookie.as_str())));
    headers.extend((!protocol.is_empty()).then_some(("Sec-WebSocket-Protocol", protocol.as_str())));

    let network = |error: std::io::Error| Error::Network(error.to_string());
    let partition = http::partition_of(&request.place.clone().unwrap_or_else(|| Place::top(url)));
    let group = Group { partition, with_credentials: true };
    let reach = policy::reach(&request);
    let hear = |headers: &[(String, String)]| {
        let own = headers.iter().filter(|(name, _)| name == "set-cookie");
        let lines: Vec<String> = own.map(|(_, line)| line.clone()).collect();
        if !lines.is_empty() {
            let (cookies, access) = (client.cookies.clone(), Access::request(&request, false));
            let url = url.clone();
            let keep = move || lines.iter().for_each(|line| _ = cookies.set(&url, line, &access));
            tell(News::Cookies(Received::new(keep)));
        }
    };
    if let Some(space) = space {
        client.transport.expect(url, &group, reach, space).await?;
    }
    headers.extend(handshake::COMMON);
    // There may be a connection that has room for this.
    if let Some((status, headers, stream)) = client.transport.tunnel(url, &group, reach, &headers).await? {
        hear(&headers);
        let accepted = handshake::check_tunnel(status, &headers, protocols).map_err(Error::Network)?;
        return Ok((stream, Vec::new(), accepted));
    }
    let key = handshake::new_key();
    headers.push(("Sec-WebSocket-Key", &key));
    let mut stream = client.transport.dial(url, group, reach).await?;
    stream.write_all(&handshake::request(url, &headers)).await.map_err(network)?;
    stream.flush().await.map_err(network)?;
    let mut answer = Vec::new();
    let end = loop {
        if let Some(end) = handshake::end(&answer) {
            break end;
        }
        if answer.len() > MAX_HEAD {
            return Err(Error::TooLarge);
        }
        if stream.read_buf(&mut answer).await.map_err(network)? == 0 {
            return Err(Error::Network("the server closed the connection".to_owned()));
        }
    };
    let (status, headers) = handshake::parse(&answer[..end]).map_err(Error::Network)?;
    hear(&headers);
    let accepted = handshake::check(status, &headers, &key, protocols).map_err(Error::Network)?;
    Ok((stream, answer.split_off(end), accepted))
}

fn login(url: &url::Url) -> String {
    let decode = |text| percent_encoding::percent_decode_str(text).collect::<Vec<u8>>();
    let mut pair = decode(url.username());
    pair.push(b':');
    pair.extend(decode(url.password().unwrap_or_default()));
    format!("Basic {}", spook_policy::base64::encode(&pair))
}

/// Writes a part, or makes sure that everything goes out if nothing is left.
async fn write(to: &mut (impl AsyncWriteExt + Unpin), bytes: &[u8]) -> std::io::Result<usize> {
    if bytes.is_empty() { to.flush().await.map(|()| 0) } else { to.write(bytes).await }
}

/// A connection that is open.
struct Talk {
    reader: Reader,
    writer: Writer,
    /// What has to be written.
    out: Vec<u8>,
    /// Where messages end in that, and how many bytes they have for the page.
    marks: VecDeque<(usize, usize)>,
    /// How many bytes the page did not look at.
    unread: usize,
    max_unread: usize,
    /// Whether we said goodbye.
    ours: bool,
    /// What the server said for that.
    theirs: Option<Option<Reason>>,
}

impl Talk {
    async fn run(
        mut self,
        stream: Wire,
        mut orders: UnboundedReceiver<Order>,
        tell: &(impl Fn(News) + Sync),
    ) -> End {
        let (mut from, mut to) = tokio::io::split(stream);
        let mut deadline = None;
        let mut is_heard = true;
        let mut needs_flush = false;
        loop {
            if let Err(code) = self.read(tell) {
                self.say_goodbye(Some(&(code, String::new())));
                let _ = timeout(CLOSING, async {
                    to.write_all(&self.out).await?;
                    to.shutdown().await
                })
                .await;
                return End::failed();
            }
            if self.ours && self.out.is_empty() && !needs_flush && deadline.is_none() {
                deadline = Some(Instant::now() + if self.theirs.is_some() { CLOSING } else { GOODBYE });
            }
            let wait = deadline.unwrap_or_else(Instant::now);
            tokio::select! {
                read = from.read_buf(self.reader.input()), if self.unread < self.max_unread => {
                    if !matches!(read, Ok(1..)) {
                        return self.end();
                    }
                }
                written = write(&mut to, &self.out), if needs_flush || !self.out.is_empty() => {
                    needs_flush = !self.out.is_empty();
                    match written {
                        Ok(count) if count > 0 || self.out.is_empty() => self.written(count, tell),
                        // What the server said before may still be there.
                        _ => self.out.clear(),
                    }
                }
                order = orders.recv(), if is_heard => match order {
                    Some(Order::Send(message)) => self.send(&message),
                    Some(Order::Close(reason)) => self.say_goodbye(reason.as_ref()),
                    Some(Order::Taken(bytes)) => self.unread = self.unread.saturating_sub(bytes),
                    None => {
                        // The page is gone, and nobody will take anything.
                        is_heard = false;
                        self.unread = 0;
                        self.say_goodbye(Some(&(1001, String::new())));
                    }
                },
                () = sleep_until(wait), if deadline.is_some() => return self.end(),
            }
            if !is_heard {
                self.unread = 0;
            }
        }
    }

    /// Tells about everything that is complete.
    fn read(&mut self, tell: &impl Fn(News)) -> Result<(), u16> {
        while self.theirs.is_none()
            && let Some(frame) = self.reader.next()?
        {
            match frame {
                Frame::Message(message) => {
                    self.unread += message.size();
                    tell(News::Message(message));
                }
                Frame::Ping(payload) if !self.ours && self.out.len() < MAX_PONGS => {
                    frame::pong(&payload, &mut self.out);
                }
                Frame::Ping(_) | Frame::Pong => {}
                Frame::Close(reason) => {
                    if !self.ours {
                        tell(News::Closing);
                    }
                    let code = reason.as_ref().map(|(code, _)| (*code, String::new()));
                    self.theirs = Some(reason);
                    self.say_goodbye(code.as_ref());
                }
            }
        }
        Ok(())
    }

    fn send(&mut self, message: &Message) {
        if !self.ours {
            self.writer.message(message, &mut self.out);
            self.marks.push_back((self.out.len(), message.size()));
        }
    }

    fn say_goodbye(&mut self, reason: Option<&Reason>) {
        if !self.ours {
            self.ours = true;
            frame::close(reason, &mut self.out);
        }
    }

    fn written(&mut self, count: usize, tell: &impl Fn(News)) {
        self.out.drain(..count);
        let mut sent = 0;
        self.marks.retain_mut(|(end, size)| {
            let is_out = *end <= count;
            *end = end.saturating_sub(count);
            sent += if is_out { *size } else { 0 };
            !is_out
        });
        if sent > 0 {
            tell(News::Sent(sent));
        }
    }

    /// The connection is over.
    fn end(self) -> End {
        let is_clean = self.ours && self.theirs.is_some();
        match self.theirs {
            Some(reason) => {
                let (code, reason) = reason.unwrap_or((1005, String::new()));
                End { code, reason, is_clean, has_failed: false }
            }
            // Nobody misses a server that only forgot to say goodbye.
            None => End { has_failed: !self.ours, ..End::failed() },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Url;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::channel;

    /// Talks to a server that says `after` once it agreed, and returns what
    /// happened and what the server got.
    fn talk(after: &'static [u8], act: impl Fn(&Socket, &News) + Send + 'static) -> (Vec<News>, Vec<u8>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("ws://{}/a", listener.local_addr().unwrap())).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            while handshake::end(&head).is_none() {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            let head = String::from_utf8(head).unwrap();
            let key = head.lines().find_map(|line| line.strip_prefix("Sec-WebSocket-Key: ")).unwrap();
            let accept = handshake::accept(key);
            let answer =
                "HTTP/1.1 101 Yes\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSet-Cookie: a=b\r\n";
            write!(stream, "{answer}Sec-WebSocket-Accept: {accept}\r\n\r\n").unwrap();
            stream.write_all(after).unwrap();
            // Until the goodbye, which has no mask that can be known.
            let mut got = Vec::new();
            let mut piece = [0; 1000];
            while !got.contains(&0x88) {
                let count = stream.read(&mut piece).unwrap();
                assert!(count > 0);
                got.extend(&piece[..count]);
            }
            got
        });
        let (client, (sender, news)) = (Client::default(), channel());
        let request = Request::get(url.clone(), None);
        let tell = move |news| sender.send(news).unwrap();
        let socket =
            Socket::open(request, "null".to_owned(), Vec::new(), client.clone(), Limits::default(), tell);
        let mut all = Vec::new();
        for news in news {
            act(&socket, &news);
            if let News::Cookies(received) = &news {
                received.keep();
            }
            all.push(news);
        }
        assert_eq!(client.cookies.all().len(), 1);
        (all, server.join().unwrap())
    }

    #[test]
    fn servers_can_say_goodbye() {
        let (news, got) = talk(b"\x81\x02hi\x88\x05\x03\xe8bye", |socket, news| {
            if matches!(news, News::Open { .. }) {
                socket.send(Message::Binary(vec![1; 10]));
            }
        });
        let told: Vec<String> = news.iter().map(|news| format!("{news:?}")).collect();
        let told = told.join("\n");
        assert!(told.contains("Message(Text(\"hi\"))\nClosing"), "{told}");
        let End { code, reason, is_clean, has_failed } = match news.last() {
            Some(News::Closed(end)) => end.clone(),
            other => panic!("{other:?}"),
        };
        assert_eq!((code, reason.as_str(), is_clean, has_failed), (1000, "bye", true, false));
        assert!(got.contains(&0x88));
    }

    #[test]
    fn what_makes_no_sense_ends_the_connection() {
        let (news, _) = talk(b"\x83\x00", |_, _| {});
        assert!(
            matches!(news.as_slice(), [News::Cookies(_), News::Open { .. }, News::Closed(end)] if *end == End::failed())
        );
    }

    #[test]
    fn nobody_waits_for_a_closed_port() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("ws://{}/", listener.local_addr().unwrap())).unwrap();
        drop(listener);
        let (sender, news) = channel();
        let tell = move |news| sender.send(news).unwrap();
        let _socket = Socket::open(
            Request::get(url, None),
            String::new(),
            Vec::new(),
            Client::default(),
            Limits::default(),
            tell,
        );
        assert!(matches!(news.recv().unwrap(), News::Closed(end) if end == End::failed()));
    }
}

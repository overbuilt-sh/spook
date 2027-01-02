//! Ports for calls between pages. Pages decide what is sent to whom, so all rules
//! about that are here. See `docs/decisions/0025-calls.md`.
//!
//! Known gap: names of local addresses are only known within this browser.

mod addresses;
mod guard;
mod stream;
mod stun;
mod turn;

use crate::policies::Space;
use crate::policy::BAD_PORTS;
use crate::transport::{own_addresses, runtime};
use addresses::{Hidden, Name};
use guard::Guard;
use serde::{Deserialize, Serialize};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use stun::Transaction;
use tokio::net::UdpSocket;
use tokio::sync::mpsc::{Receiver, Sender, UnboundedReceiver, channel, unbounded_channel};
use turn::Relay;

/// How many servers are asked at most.
pub const MAX_SERVERS: usize = 16;
/// How much may wait for a page that is busy, or for us. More is lost, as packets may
/// be.
const MAX_UNREAD: usize = 1 << 20;
const MAX_UNSENT: usize = 4 << 20;
/// When to ask a server again, and then to give up.
const PAUSES: [Duration; 5] = [
    Duration::from_millis(500),
    Duration::from_millis(1000),
    Duration::from_millis(2000),
    Duration::from_millis(2000),
    Duration::from_millis(2500),
];

/// How long to wait for an answer where nothing gets lost.
const ONCE: [Duration; 1] = [Duration::from_secs(8)];
/// How many messages may wait for a connection to a server, and from all of them.
const MAX_WAITING: usize = 256;

/// A server that tells how others see this computer, or that passes packets on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    /// As the page wrote it.
    pub url: String,
    pub host: String,
    pub port: u16,
    /// What it takes to have packets passed on.
    pub turn: Option<Turn>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    pub protocol: Protocol,
    pub username: String,
    pub password: String,
}

/// How to talk to a server that passes packets on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Protocol {
    Udp,
    Tcp,
    Tls,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Settings {
    /// Where the page is from.
    pub space: Space,
    /// Whether the page may know local addresses, as it may use a camera or microphone.
    pub shows_addresses: bool,
    /// Whether only servers in between may be used.
    pub is_relayed: bool,
    pub servers: Vec<Server>,
}

/// An own address that others may try.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Own {
    /// Whether a server saw it, and which one.
    pub server: Option<String>,
    /// Whether it is at that server, and how this computer talks to it.
    pub relay: Option<Protocol>,
    /// What others are told, which may be a name.
    pub shown: String,
    /// What the page calls it.
    pub address: SocketAddr,
    /// What the page calls the port that is behind it.
    pub base: SocketAddr,
}

/// A packet that came. While it is there, it counts as unread.
pub struct Arrived {
    pub from: SocketAddr,
    pub to: SocketAddr,
    pub bytes: Vec<u8>,
    read: Arc<dyn Fn(usize) + Send + Sync>,
}

impl Arrived {
    /// `read` hears how long it was once it is gone.
    pub fn new([from, to]: [SocketAddr; 2], bytes: Vec<u8>, read: Arc<dyn Fn(usize) + Send + Sync>) -> Self {
        Self { from, to, bytes, read }
    }
}

impl Drop for Arrived {
    fn drop(&mut self) {
        (self.read)(self.bytes.len());
    }
}

pub enum News {
    Own(Own),
    /// A server cannot be asked.
    Problem {
        url: String,
        code: u16,
        text: String,
    },
    /// There are no more own addresses.
    Gathered,
    /// What the page has to use for an address of the other side.
    Found {
        number: u64,
        address: SocketAddr,
    },
    Packet(Arrived),
}

pub enum Order {
    /// Asks for what an address or name of the other side stands for. There is no
    /// answer if it may not be used, as that says something about it.
    Find {
        number: u64,
        host: String,
        port: u16,
    },
    Send {
        from: SocketAddr,
        to: SocketAddr,
        bytes: Vec<u8>,
    },
}

impl Order {
    /// About how much memory it takes.
    fn size(&self) -> usize {
        size_of::<Self>()
            + match self {
                Self::Find { host, .. } => host.len(),
                Self::Send { bytes, .. } => bytes.len(),
            }
    }
}

pub type Tell = Box<dyn Fn(News) + Send + Sync>;

/// The ports of one connection. They close with this.
pub struct Ports(Box<dyn Fn(Order) + Send + Sync>);

impl Ports {
    /// Opens ports and looks for own addresses. Calls `tell` on any thread.
    pub fn open(settings: Settings, tell: impl Fn(News) + Send + Sync + 'static) -> Self {
        let (sender, orders) = unbounded_channel();
        let unsent = Arc::<AtomicUsize>::default();
        runtime().spawn(run(settings, (orders, unsent.clone()), tell));
        Self::new(move |order| {
            let size = order.size();
            if unsent.fetch_add(size, Ordering::Relaxed) > MAX_UNSENT || sender.send(order).is_err() {
                unsent.fetch_sub(size, Ordering::Relaxed);
            }
        })
    }

    /// Ports that are elsewhere. `follow` is dropped with them.
    pub fn new(follow: impl Fn(Order) + Send + Sync + 'static) -> Self {
        Self(Box::new(follow))
    }

    pub fn follow(&self, order: Order) {
        (self.0)(order);
    }
}

/// One own port.
struct Port {
    socket: UdpSocket,
    address: SocketAddr,
    /// What the page calls it.
    shown: SocketAddr,
    /// Others find the port by this as long as it is open.
    _name: Option<Name>,
}

/// A question to a server that has no answer yet.
struct Question {
    url: String,
    port: usize,
    to: SocketAddr,
    transaction: Transaction,
    tries: usize,
    next: Instant,
}

/// An address at a server that passes packets on.
struct Relayed {
    url: String,
    protocol: Protocol,
    way: Way,
    relay: Relay,
    /// What the page calls the address. Until then, the server has not answered.
    shown: Option<SocketAddr>,
    is_over: bool,
}

/// How messages get to a server.
enum Way {
    Packets { port: usize, to: SocketAddr },
    Stream(Sender<Vec<u8>>),
}

struct Work<T> {
    settings: Settings,
    tell: T,
    ports: Vec<Port>,
    hidden: Hidden,
    /// Ports of this browser that the page knows a name of.
    named: Vec<SocketAddr>,
    guard: Guard,
    questions: Vec<Question>,
    relays: Vec<Relayed>,
    /// What comes from servers over TCP goes here.
    streams: Sender<stream::Came>,
    /// Addresses that the page knows already.
    told: Vec<SocketAddr>,
    unread: Arc<AtomicUsize>,
    /// Hears how much of that was read.
    read: Arc<dyn Fn(usize) + Send + Sync>,
    was_gathered: bool,
}

async fn run(
    settings: Settings,
    (mut orders, unsent): (UnboundedReceiver<Order>, Arc<AtomicUsize>),
    tell: impl Fn(News) + Send + Sync,
) {
    let guard = Guard::new(settings.space, Instant::now());
    let (streams, mut came_over): (_, Receiver<stream::Came>) = channel(MAX_WAITING);
    let unread = Arc::<AtomicUsize>::default();
    let own = unread.clone();
    let mut work = Work {
        settings,
        tell,
        ports: Vec::new(),
        hidden: Hidden::default(),
        named: Vec::new(),
        guard,
        questions: Vec::new(),
        relays: Vec::new(),
        streams,
        told: Vec::new(),
        unread,
        read: Arc::new(move |length| _ = own.fetch_sub(length, Ordering::Relaxed)),
        was_gathered: false,
    };
    work.open().await;
    // Names of servers take their time, and the other side may answer before.
    let mut servers = work.settings.servers.clone();
    servers.truncate(MAX_SERVERS);
    let space = work.settings.space;
    let is_relayed = work.settings.is_relayed;
    let (over, asked): (Vec<_>, Vec<_>) =
        servers.into_iter().filter(|it| !is_relayed || it.turn.is_some()).partition(Server::is_stream);
    over.into_iter().for_each(|server| work.call(server));
    let mut search = tokio::spawn(async move {
        let mut found = Vec::new();
        for server in asked {
            let addresses = look_up(&server, space).await;
            found.push((server, addresses));
        }
        found
    });
    let mut is_searching = true;
    let mut buffers = [vec![0; 1 << 16], vec![0; 1 << 16]];
    loop {
        let relays = work.relays.iter().filter_map(|it| it.relay.next());
        let next = work.questions.iter().map(|question| question.next).chain(relays).min();
        let [first, second] = &mut buffers;
        tokio::select! {
            order = orders.recv() => match order {
                Some(order) => {
                    unsent.fetch_sub(order.size(), Ordering::Relaxed);
                    work.follow(order);
                }
                None => break,
            },
            found = &mut search, if is_searching => {
                is_searching = false;
                work.ask(found.unwrap_or_default());
            }
            came = receive(work.ports.first(), first) => if let Ok((length, from)) = came {
                work.came(0, from, &first[..length]);
            },
            came = receive(work.ports.get(1), second) => if let Ok((length, from)) = came {
                work.came(1, from, &second[..length]);
            },
            // There is always one sender left.
            Some((number, bytes)) = came_over.recv() => work.came_over(number, bytes.as_deref()),
            () = sleep_until(next) => {
                work.ask_again();
                work.tick();
            }
        }
        work.flush();
        let is_waiting = work.relays.iter().any(|it| it.shown.is_none() && !it.is_over);
        if !is_searching && !is_waiting && work.questions.is_empty() && !work.was_gathered {
            work.was_gathered = true;
            (work.tell)(News::Gathered);
        }
    }
    search.abort();
    // Servers do not have to keep what nobody needs.
    work.relays.iter_mut().for_each(|it| it.relay.end());
    work.flush();
}

async fn receive(port: Option<&Port>, buffer: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
    match port {
        Some(port) => port.socket.recv_from(buffer).await,
        None => std::future::pending().await,
    }
}

async fn sleep_until(time: Option<Instant>) {
    match time {
        Some(time) => tokio::time::sleep_until(time.into()).await,
        None => std::future::pending().await,
    }
}

impl Server {
    fn is_stream(&self) -> bool {
        self.turn.as_ref().is_some_and(|turn| turn.protocol != Protocol::Udp)
    }
}

/// The first address of a server for each version of the protocol.
async fn look_up(server: &Server, space: Space) -> Vec<SocketAddr> {
    if BAD_PORTS.contains(&server.port) {
        return Vec::new();
    }
    let found = tokio::net::lookup_host((server.host.as_str(), server.port)).await;
    let found: Vec<_> = found.into_iter().flatten().filter(|it| Space::of(it.ip()) <= space).collect();
    let first = |is_old| found.iter().find(|it| it.is_ipv4() == is_old).copied();
    [first(true), first(false)].into_iter().flatten().collect()
}

impl<T: Fn(News)> Work<T> {
    async fn open(&mut self) {
        let mut addresses: Vec<IpAddr> = own_addresses().into_iter().flatten().collect();
        if addresses.is_empty() && self.settings.space == Space::Loopback {
            // Pages on this computer can talk to each other without a network.
            addresses.push(Ipv4Addr::LOCALHOST.into());
        }
        for ip in addresses {
            let Ok(socket) = UdpSocket::bind((ip, 0)).await else { continue };
            let Ok(address) = socket.local_addr() else { continue };
            // Until this is known, packets would be taken for ones that do not fit.
            let _ = socket.writable().await;
            let shows = self.settings.shows_addresses;
            let Some(shown) = (if shows { Some(address) } else { self.hidden.hide(address) }) else {
                continue;
            };
            let name = (!shows).then(|| Name::new(address));
            if !self.settings.is_relayed {
                let text = name.as_ref().map_or_else(|| ip.to_string(), |name| name.0.clone());
                (self.tell)(News::Own(Own {
                    server: None,
                    relay: None,
                    shown: text,
                    address: shown,
                    base: shown,
                }));
                self.told.push(address);
            }
            self.ports.push(Port { socket, address, shown, _name: name });
        }
    }

    fn ask(&mut self, servers: Vec<(Server, Vec<SocketAddr>)>) {
        let now = Instant::now();
        for (Server { url, turn, .. }, addresses) in servers {
            let mut is_asked = false;
            for to in addresses {
                let Some(port) = self.ports.iter().position(|it| it.address.is_ipv4() == to.is_ipv4()) else {
                    continue;
                };
                if let Some(turn) = &turn {
                    // One address there is enough, and it reaches most others if it is an old one.
                    self.relays.push(Relayed::new(url.clone(), turn, Way::Packets { port, to }));
                    is_asked = true;
                    break;
                }
                let mut transaction = [0; 12];
                getrandom::fill(&mut transaction)
                    .expect("a system without random numbers has no encryption either");
                self.questions.push(Question {
                    url: url.clone(),
                    port,
                    to,
                    transaction,
                    tries: 0,
                    next: now,
                });
                is_asked = true;
            }
            if !is_asked {
                self.problem(url);
            }
        }
        self.ask_again();
    }

    /// Connects to a server over TCP.
    fn call(&mut self, server: Server) {
        let Some(turn) = &server.turn else { return };
        let (sender, out) = channel(MAX_WAITING);
        let (number, into, space) = (self.relays.len(), self.streams.clone(), self.settings.space);
        self.relays.push(Relayed::new(server.url.clone(), turn, Way::Stream(sender)));
        let is_secret = turn.protocol == Protocol::Tls;
        tokio::spawn(stream::run(server, space, is_secret, number, out, into));
        self.flush();
    }

    /// Sends what is for servers that pass packets on.
    fn flush(&mut self) {
        for relayed in &mut self.relays {
            while let Some(bytes) = relayed.relay.take() {
                // What does not fit now is lost, as packets may be.
                match &relayed.way {
                    Way::Packets { port, to } => {
                        if let Some(port) = self.ports.get(*port) {
                            let _ = port.socket.try_send_to(&bytes, *to);
                        }
                    }
                    Way::Stream(stream) => _ = stream.try_send(bytes),
                }
            }
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        for number in 0..self.relays.len() {
            if let Some(said) = self.relays[number].relay.tick(now) {
                self.hear(number, said);
            }
        }
    }

    /// Something came from a server over TCP, or it is gone.
    fn came_over(&mut self, number: usize, bytes: Option<&[u8]>) {
        let said = match bytes {
            Some(bytes) => self.relays[number].relay.came(Instant::now(), bytes),
            None if self.relays[number].shown.is_some() => Some(turn::Said::Over),
            None => Some(turn::Said::Silent),
        };
        if let Some(said) = said {
            self.hear(number, said);
        }
    }

    fn hear(&mut self, number: usize, said: turn::Said) {
        let relayed = &mut self.relays[number];
        if relayed.is_over {
            return;
        }
        let url = relayed.url.clone();
        match said {
            turn::Said::Ready { relayed: address, seen } => {
                // Some servers give away addresses in their own network.
                let Some(shown) = self.hidden.show(address, self.settings.shows_addresses) else {
                    relayed.is_over = true;
                    return;
                };
                relayed.shown = Some(shown);
                let relay = Some(relayed.protocol);
                let port =
                    if let Way::Packets { port, .. } = relayed.way { self.ports.get(port) } else { None };
                let base = port.map(|port| port.shown);
                if let (Some(seen), Some(base), false) = (seen, base, self.settings.is_relayed) {
                    self.seen(seen, base, url.clone());
                }
                let text = shown.ip().to_string();
                (self.tell)(News::Own(Own {
                    server: Some(url),
                    relay,
                    shown: text,
                    address: shown,
                    base: shown,
                }));
            }
            turn::Said::Refused { code, text } => {
                relayed.is_over = true;
                (self.tell)(News::Problem { url, code, text });
            }
            turn::Said::Silent => {
                relayed.is_over = true;
                self.problem(url);
            }
            turn::Said::Over => relayed.is_over = true,
            turn::Said::Packet { from, bytes } => {
                if let (Some(shown), Some(own)) = (relayed.shown, relayed.relay.relayed()) {
                    self.arrived(from, own, shown, bytes);
                }
            }
        }
    }

    fn problem(&self, url: String) {
        // Says the same for all reasons, so that a page learns nothing about the network.
        (self.tell)(News::Problem { url, code: 701, text: "The server does not answer".to_owned() });
    }

    fn ask_again(&mut self) {
        let now = Instant::now();
        for question in self.questions.iter_mut().filter(|it| it.next <= now && it.tries < PAUSES.len()) {
            if let Some(port) = self.ports.get(question.port) {
                let _ = port.socket.try_send_to(&stun::question(&question.transaction), question.to);
            }
            question.next = now + PAUSES[question.tries];
            question.tries += 1;
        }
        let over: Vec<_> = self.questions.extract_if(.., |it| it.next <= now).collect();
        for question in over {
            // The other version of the protocol may still do.
            if self.questions.iter().all(|it| it.url != question.url) {
                self.problem(question.url);
            }
        }
    }

    fn follow(&mut self, order: Order) {
        match order {
            Order::Find { number, host, port } => {
                if let Some(address) = self.find(&host, port) {
                    (self.tell)(News::Found { number, address });
                }
            }
            Order::Send { from, to, bytes } => self.send(from, to, &bytes),
        }
    }

    /// What the page has to call an address of the other side.
    fn find(&mut self, host: &str, port: u16) -> Option<SocketAddr> {
        if let Ok(ip) = host.parse::<IpAddr>() {
            let address = SocketAddr::new(ip, port);
            // One that stands for another is only for packets.
            let is_real = matches!(self.hidden.find(address), Some((_, false)));
            return (is_real && self.guard.is_reachable(address)).then_some(address);
        }
        let found = Name::find(host, port)?;
        if !self.named.contains(&found) {
            self.named.push(found);
        }
        self.hidden.show(found, self.settings.shows_addresses)
    }

    fn send(&mut self, from: SocketAddr, to: SocketAddr, bytes: &[u8]) {
        let now = Instant::now();
        let Some((to, was_hidden)) = self.hidden.find(to) else { return };
        if let Some(port) = self.ports.iter().find(|it| it.shown == from) {
            let is_allowed = self.guard.is_reachable(to)
                || self.named.contains(&to)
                || self.guard.was_asked(port.address, to);
            if is_allowed && self.guard.may_send(now, port.address, to, bytes) {
                // A packet that does not fit now is lost, as on the way.
                let _ = port.socket.try_send_to(bytes, to);
            }
            return;
        }
        let Some(relayed) = self.relays.iter_mut().find(|it| it.shown == Some(from) && !it.is_over) else {
            return;
        };
        let Some(own) = relayed.relay.relayed() else { return };
        // The server must not hear of local addresses that the page does not know.
        let is_allowed = self.guard.was_asked(own, to) || (self.guard.is_reachable(to) && !was_hidden);
        if is_allowed && self.guard.may_send(now, own, to, bytes) {
            relayed.relay.send(now, to, bytes);
        }
    }

    fn came(&mut self, port: usize, from: SocketAddr, bytes: &[u8]) {
        let Some(own) = self.ports.get(port) else { return };
        let (address, shown) = (own.address, own.shown);
        if let Some((transaction, answer)) = stun::answer(bytes)
            && let Some(at) = self
                .questions
                .iter()
                .position(|it| it.transaction == transaction && it.to == from && it.port == port)
        {
            let question = self.questions.remove(at);
            match answer {
                stun::Answer::Address(seen) => self.seen(seen, shown, question.url),
                stun::Answer::Problem { code, text } => {
                    (self.tell)(News::Problem { url: question.url, code, text });
                }
            }
            return;
        }
        let is_server =
            |it: &Relayed| matches!(it.way, Way::Packets { port: own, to } if own == port && to == from);
        let mut is_from_server = false;
        for number in 0..self.relays.len() {
            if !is_server(&self.relays[number]) {
                continue;
            }
            is_from_server = true;
            if let Some(said) = self.relays[number].relay.came(Instant::now(), bytes) {
                return self.hear(number, said);
            }
        }
        // Everything else it says is not for the page.
        if is_from_server {
            return;
        }
        self.arrived(from, address, shown, bytes);
    }

    /// Passes on what somebody sent to an own address.
    fn arrived(&mut self, from: SocketAddr, own: SocketAddr, shown: SocketAddr, bytes: &[u8]) {
        self.guard.came(Instant::now(), from, own, bytes);
        // They say nothing, and would not count as unread.
        if bytes.is_empty() {
            return;
        }
        let Some(from) = self.hidden.show(from, self.settings.shows_addresses) else { return };
        if self.unread.fetch_add(bytes.len(), Ordering::Relaxed) > MAX_UNREAD {
            self.unread.fetch_sub(bytes.len(), Ordering::Relaxed);
            return;
        }
        let arrived = Arrived::new([from, shown], bytes.to_vec(), self.read.clone());
        (self.tell)(News::Packet(arrived));
    }

    /// A server saw this computer at an address.
    fn seen(&mut self, seen: SocketAddr, base: SocketAddr, url: String) {
        // One in the same network sees an address that the page must not know.
        let is_secret = Space::of(seen.ip()) != Space::Public && !self.settings.shows_addresses;
        if is_secret || self.told.contains(&seen) {
            return;
        }
        self.told.push(seen);
        let shown = seen.ip().to_string();
        (self.tell)(News::Own(Own { server: Some(url), relay: None, shown, address: seen, base }));
    }
}

impl Relayed {
    fn new(url: String, turn: &Turn, way: Way) -> Self {
        let is_stream = matches!(way, Way::Stream(_));
        let relay = Relay::new(turn.username.clone(), turn.password.clone(), is_stream, Instant::now());
        Self { url, protocol: turn.protocol, way, relay, shown: None, is_over: false }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};

    const LONG: Duration = Duration::from_secs(10);
    const SHORT: Duration = Duration::from_millis(300);

    fn open(space: Space, servers: Vec<Server>) -> (Ports, Receiver<News>) {
        let (sender, news) = channel();
        let settings = Settings { space, shows_addresses: false, is_relayed: false, servers };
        (Ports::open(settings, move |it| _ = sender.send(it)), news)
    }

    fn until<R>(news: &Receiver<News>, mut pick: impl FnMut(News) -> Option<R>) -> R {
        loop {
            if let Some(found) = pick(news.recv_timeout(LONG).expect("news")) {
                return found;
            }
        }
    }

    /// The first own address, of the older protocol if there is one.
    fn own(news: &Receiver<News>) -> Own {
        until(news, |it| if let News::Own(own) = it { Some(own) } else { None })
    }

    fn found(ports: &Ports, news: &Receiver<News>, host: &str, port: u16) -> SocketAddr {
        ports.follow(Order::Find { number: 5, host: host.to_owned(), port });
        until(news, |it| match it {
            News::Found { number: 5, address } => Some(address),
            _ => None,
        })
    }

    fn packet(news: &Receiver<News>) -> (SocketAddr, Vec<u8>) {
        until(news, |it| if let News::Packet(it) = it { Some((it.from, it.bytes.clone())) } else { None })
    }

    #[test]
    fn two_pages_find_each_other_without_knowing_addresses() {
        let ((one, first), (other, second)) =
            (open(Space::Public, Vec::new()), open(Space::Public, Vec::new()));
        let (here, there) = (own(&first), own(&second));
        let real: Vec<String> = own_addresses().into_iter().flatten().map(|it| it.to_string()).collect();
        assert!(here.shown.ends_with(".local") && !real.contains(&here.address.ip().to_string()));

        let to = found(&one, &first, &there.shown, there.address.port());
        let send = |ports: &Ports, from: &Own, to, bytes: &[u8]| {
            ports.follow(Order::Send { from: from.address, to, bytes: bytes.to_vec() });
        };
        // Nothing but a question arrives before there is an answer.
        send(&one, &here, to, b"too early");
        let number = [7; 12];
        send(&one, &here, to, &stun::question(&number));
        let (from, bytes) = packet(&second);
        assert_eq!(bytes, stun::question(&number));
        assert!(!real.contains(&from.ip().to_string()));
        send(&other, &there, from, b"not asked for");
        send(&other, &there, from, &stun::reply(&number, "203.0.113.1:1".parse().unwrap()));
        let (back, _) = packet(&first);
        assert_eq!(back, to);
        send(&one, &here, to, b"now");
        assert_eq!(packet(&second).1, b"now");
    }

    #[test]
    fn what_is_near_is_neither_reached_nor_told() {
        let (ports, news) = open(Space::Public, Vec::new());
        let own = own(&news);
        let listener = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        listener.set_read_timeout(Some(SHORT)).unwrap();
        let near = listener.local_addr().unwrap();
        for host in ["127.0.0.1", "printer.local", "localhost", "240.0.0.1", "192.168.0.1"] {
            ports.follow(Order::Find { number: 1, host: host.to_owned(), port: near.port() });
        }
        ports.follow(Order::Send { from: own.address, to: near, bytes: stun::question(&[1; 12]) });
        assert!(listener.recv(&mut [0; 100]).is_err());
        let heard =
            std::iter::from_fn(|| news.recv_timeout(SHORT).ok()).any(|it| matches!(it, News::Found { .. }));
        assert!(!heard);
    }

    #[test]
    fn servers_tell_the_own_address() {
        let server = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let seen: SocketAddr = "203.0.113.77:4000".parse().unwrap();
        std::thread::spawn(move || {
            let mut bytes = [0; 100];
            // The first question is lost.
            server.recv_from(&mut bytes).unwrap();
            let (_, from) = server.recv_from(&mut bytes).unwrap();
            server.send_to(&stun::reply(bytes[8..20].try_into().unwrap(), seen), from).unwrap();
        });
        let url = "stun:localhost".to_owned();
        let server = Server { url: url.clone(), host: "127.0.0.1".to_owned(), port, turn: None };
        let bad = Server { url: "stun:bad".to_owned(), port: 25, ..server.clone() };
        let (_ports, news) = open(Space::Loopback, vec![bad, server]);
        let (mut problems, mut owns) = (Vec::new(), Vec::new());
        until(&news, |it| {
            match it {
                News::Gathered => return Some(()),
                News::Problem { url, code, .. } => problems.push((url, code)),
                News::Own(own) => owns.push(own),
                _ => {}
            }
            None
        });
        assert_eq!(problems, [("stun:bad".to_owned(), 701)]);
        let last = owns.last().unwrap();
        assert_eq!(
            (last.server.as_ref(), last.address, last.shown.as_str()),
            (Some(&url), seen, "203.0.113.77")
        );
    }

    #[test]
    fn ports_close_when_nobody_needs_them() {
        let (ports, news) = open(Space::Public, Vec::new());
        own(&news);
        drop(ports);
        let end = std::iter::repeat_with(|| news.recv_timeout(LONG)).find_map(Result::err);
        assert_eq!(end, Some(RecvTimeoutError::Disconnected));
    }

    fn turn_server(protocol: Protocol, port: u16) -> Server {
        let turn = Turn { protocol, username: "me".to_owned(), password: "secret".to_owned() };
        Server { url: "turn:x".to_owned(), host: "127.0.0.1".to_owned(), port, turn: Some(turn) }
    }

    /// Asks somebody through a server, and has packets go both ways.
    fn talk_through(ports: &Ports, news: &Receiver<News>, protocol: Protocol) {
        let own = own(news);
        assert_eq!((own.relay, own.shown.as_str()), (Some(protocol), "203.0.113.5"));
        until(news, |it| matches!(it, News::Gathered).then_some(()));
        let to: SocketAddr = "192.0.2.9:77".parse().unwrap();
        let send = |to, bytes: &[u8]| {
            ports.follow(Order::Send { from: own.address, to, bytes: bytes.to_vec() });
        };
        send(to, b"too early");
        send(to, &stun::question(&[3; 12]));
        assert_eq!(packet(news), (to, stun::reply(&[3; 12], own.address)));
        send(to, b"now");
        assert_eq!(packet(news), (to, b"echo".to_vec()));
    }

    /// Plays both the server and who is behind it. Returns all that was sent.
    fn serve(server: &mut turn::server::Server, bytes: &[u8], from: SocketAddr) -> Vec<Vec<u8>> {
        let count = server.sent.len();
        let mut answers: Vec<_> = server.answer(bytes, from).into_iter().collect();
        for (other, bytes) in &server.sent[count..] {
            let back = match bytes.get(8..20) {
                Some(number) => stun::reply(number.try_into().unwrap(), server.relayed),
                None => b"echo".to_vec(),
            };
            answers.push(turn::server::Server::packet(*other, &back));
        }
        answers
    }

    #[test]
    fn servers_pass_packets_on() {
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        let thread = std::thread::spawn(move || {
            let mut server = turn::server::Server::new("203.0.113.5:4000".parse().unwrap());
            let mut bytes = [0; 2000];
            while !server.is_over {
                let (length, from) = socket.recv_from(&mut bytes).unwrap();
                for answer in serve(&mut server, &bytes[..length], from) {
                    socket.send_to(&answer, from).unwrap();
                }
            }
            server.sent
        });
        let (sender, news) = channel();
        let servers = vec![turn_server(Protocol::Udp, port)];
        let settings = Settings { space: Space::Loopback, shows_addresses: false, is_relayed: true, servers };
        let ports = Ports::open(settings, move |it| _ = sender.send(it));
        talk_through(&ports, &news, Protocol::Udp);
        // The server is told when nobody needs it anymore.
        drop(ports);
        assert_eq!(thread.join().unwrap().len(), 2);
    }

    #[test]
    fn servers_pass_packets_on_over_tcp() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let thread = std::thread::spawn(move || {
            let mut server = turn::server::Server::new("203.0.113.5:4000".parse().unwrap());
            let (mut stream, from) = listener.accept().unwrap();
            let (mut bytes, mut part) = (Vec::new(), [0; 7]);
            loop {
                let length = stream.read(&mut part).unwrap_or(0);
                if length == 0 {
                    return;
                }
                bytes.extend(&part[..length]);
                while let Ok(Some(length)) = turn::whole(&bytes) {
                    let message: Vec<u8> = bytes.drain(..length).collect();
                    for answer in serve(&mut server, &message, from) {
                        stream.write_all(&answer).unwrap();
                    }
                }
            }
        });
        let (sender, news) = channel();
        // Nobody there speaks with encryption.
        let servers = vec![turn_server(Protocol::Tcp, port)];
        let settings = Settings { space: Space::Loopback, shows_addresses: false, is_relayed: true, servers };
        let ports = Ports::open(settings, move |it| _ = sender.send(it));
        talk_through(&ports, &news, Protocol::Tcp);
        drop(ports);
        thread.join().unwrap();
    }

    #[test]
    fn servers_without_a_good_certificate_are_not_used() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let thread = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = listener.accept().unwrap();
            let mut first = [0; 5];
            stream.read_exact(&mut first).unwrap();
            stream.write_all(b"no encryption here").unwrap();
            first[0]
        });
        let (_ports, news) = open(Space::Loopback, vec![turn_server(Protocol::Tls, port)]);
        let code = until(&news, |it| if let News::Problem { code, .. } = it { Some(code) } else { None });
        // The username stays secret.
        assert_eq!((code, thread.join().unwrap()), (701, 22));
    }
}

//! Ports for calls between pages. Pages decide what is sent to whom, so all rules
//! about that are here. See `docs/decisions/0025-calls.md`.
//!
//! Known gap: names of local addresses are only known within this browser.

mod addresses;
mod guard;
mod stun;

use crate::policies::Space;
use crate::policy::BAD_PORTS;
use crate::transport::{own_addresses, runtime};
use addresses::{Hidden, Name};
use guard::Guard;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use stun::Transaction;
use tokio::net::UdpSocket;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

/// How many servers are asked at most.
pub const MAX_SERVERS: usize = 16;
/// How much may wait for a page that is busy. More is lost, as packets may be.
const MAX_UNREAD: usize = 1 << 20;
/// When to ask a server again, and then to give up.
const PAUSES: [Duration; 5] = [
    Duration::from_millis(500),
    Duration::from_millis(1000),
    Duration::from_millis(2000),
    Duration::from_millis(2000),
    Duration::from_millis(2500),
];

/// A server that tells how others see this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
    /// As the page wrote it.
    pub url: String,
    pub host: String,
    pub port: u16,
}

#[derive(Clone, Debug)]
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Own {
    /// Whether a server saw it, and which one.
    pub server: Option<String>,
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
    unread: Arc<AtomicUsize>,
}

impl Drop for Arrived {
    fn drop(&mut self) {
        self.unread.fetch_sub(self.bytes.len(), Ordering::Relaxed);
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

pub type Tell = Box<dyn Fn(News) + Send + Sync>;

/// The ports of one connection. They close with this.
pub struct Ports(Box<dyn Fn(Order) + Send + Sync>);

impl Ports {
    /// Opens ports and looks for own addresses. Calls `tell` on any thread.
    pub fn open(settings: Settings, tell: impl Fn(News) + Send + Sync + 'static) -> Self {
        let (sender, orders) = unbounded_channel();
        runtime().spawn(run(settings, orders, tell));
        Self::new(move |order| _ = sender.send(order))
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

struct Work<T> {
    settings: Settings,
    tell: T,
    ports: Vec<Port>,
    hidden: Hidden,
    /// Ports of this browser that the page knows a name of.
    named: Vec<SocketAddr>,
    guard: Guard,
    questions: Vec<Question>,
    /// Addresses that the page knows already.
    told: Vec<SocketAddr>,
    unread: Arc<AtomicUsize>,
    was_gathered: bool,
}

async fn run(settings: Settings, mut orders: UnboundedReceiver<Order>, tell: impl Fn(News) + Send + Sync) {
    let guard = Guard::new(settings.space, Instant::now());
    let mut work = Work {
        settings,
        tell,
        ports: Vec::new(),
        hidden: Hidden::default(),
        named: Vec::new(),
        guard,
        questions: Vec::new(),
        told: Vec::new(),
        unread: Arc::default(),
        was_gathered: false,
    };
    work.open().await;
    // Names of servers take their time, and the other side may answer before.
    let servers = if work.settings.is_relayed { Vec::new() } else { work.settings.servers.clone() };
    let space = work.settings.space;
    let mut search = tokio::spawn(async move {
        let mut found = Vec::new();
        for server in servers.into_iter().take(MAX_SERVERS) {
            let addresses = look_up(&server, space).await;
            found.push((server.url, addresses));
        }
        found
    });
    let mut is_searching = true;
    let mut buffers = [vec![0; 1 << 16], vec![0; 1 << 16]];
    loop {
        let next = work.questions.iter().map(|question| question.next).min();
        let [first, second] = &mut buffers;
        tokio::select! {
            order = orders.recv() => match order {
                Some(order) => work.follow(order),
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
            () = sleep_until(next) => work.ask_again(),
        }
        if !is_searching && work.questions.is_empty() && !work.was_gathered {
            work.was_gathered = true;
            (work.tell)(News::Gathered);
        }
    }
    search.abort();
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
            let shows = self.settings.shows_addresses;
            let Some(shown) = (if shows { Some(address) } else { self.hidden.hide(address) }) else {
                continue;
            };
            let name = (!shows).then(|| Name::new(address));
            if !self.settings.is_relayed {
                let text = name.as_ref().map_or_else(|| ip.to_string(), |name| name.0.clone());
                (self.tell)(News::Own(Own { server: None, shown: text, address: shown, base: shown }));
                self.told.push(address);
            }
            self.ports.push(Port { socket, address, shown, _name: name });
        }
    }

    fn ask(&mut self, servers: Vec<(String, Vec<SocketAddr>)>) {
        let now = Instant::now();
        for (url, addresses) in servers {
            let mut is_asked = false;
            for to in addresses {
                let Some(port) = self.ports.iter().position(|it| it.address.is_ipv4() == to.is_ipv4()) else {
                    continue;
                };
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
        let Some(port) = self.ports.iter().find(|it| it.shown == from) else { return };
        let Some((to, _)) = self.hidden.find(to) else { return };
        let is_allowed =
            self.guard.is_reachable(to) || self.named.contains(&to) || self.guard.was_asked(port.address, to);
        if is_allowed && self.guard.may_send(Instant::now(), port.address, to, bytes) {
            // A packet that does not fit now is lost, as on the way.
            let _ = port.socket.try_send_to(bytes, to);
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
        self.guard.came(Instant::now(), from, address, bytes);
        let Some(from) = self.hidden.show(from, self.settings.shows_addresses) else { return };
        if self.unread.fetch_add(bytes.len(), Ordering::Relaxed) > MAX_UNREAD {
            self.unread.fetch_sub(bytes.len(), Ordering::Relaxed);
            return;
        }
        let arrived = Arrived { from, to: shown, bytes: bytes.to_vec(), unread: self.unread.clone() };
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
        (self.tell)(News::Own(Own { server: Some(url), shown: seen.ip().to_string(), address: seen, base }));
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
        let server = Server { url: url.clone(), host: "127.0.0.1".to_owned(), port };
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
}

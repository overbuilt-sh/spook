//! What keeps connections going while scripts do something else. One thread does this
//! for all connections of a process. It sleeps unless there is something to do.

use super::sight::Sight;
use super::voice::{Voice, Wanted, lock};
use crate::embedder::Loader;
use spook_calls::candidate::{Candidate, Kind};
use spook_calls::link::{Certificate, ChannelKind, Flow, Link, News, Packet, Start, Ways};
use spook_calls::picture::Frame;
use spook_calls::sdp::{Codec, Extension, Fingerprint};
use spook_calls::session::Credentials;
use spook_media::Moment;
use spook_net::ports::{self, Own, Ports, Settings};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// How many addresses of the other side are tried.
const MAX_OTHERS: usize = 100;
/// How much may wait for a page that is busy. What comes then is left out, and the
/// other side sends it again later.
const MAX_UNREAD: usize = 1 << 24;
/// How long to look for a way, and to wait for one to come back.
const PATIENCE: Duration = Duration::from_secs(20);
/// How long both sides may take to prove who they are, once there is a way.
const HANDSHAKE: Duration = Duration::from_secs(15);
/// How long one that ended only counts as disconnected.
const GOODBYE: Duration = Duration::from_secs(5);
/// Channels of the other side have numbers from here on.
const THEIRS: u64 = 1 << 32;
/// How many bits a second a connection is thought to carry until that is known, and
/// how many of them each sound takes.
const FIRST_ROOM: u64 = 500_000;
const SOUND_ROOM: u64 = 50_000;

/// How a connection begins, once both sides know of each other.
pub struct Connect {
    pub certificate: Certificate,
    pub own: Credentials,
    pub other: Credentials,
    pub fingerprints: Vec<Fingerprint>,
    /// Whether this side made the first offer.
    pub decides: bool,
    /// Whether this side begins with DTLS.
    pub begins: bool,
    pub max_message: u32,
    /// What numbers in packets mean.
    pub codecs: Vec<Codec>,
    pub extensions: Vec<Extension>,
}

/// What a page wants of its connection.
pub enum Order {
    /// To look for own addresses, or to say them again.
    Gather(Settings),
    Connect(Box<Connect>),
    /// To have data channels.
    StartData,
    Restart {
        own: Credentials,
        other: Credentials,
    },
    /// An address of the other side.
    Other(Candidate),
    /// Channels have numbers that the page gives, below `THEIRS`.
    Open {
        channel: u64,
        kind: ChannelKind,
    },
    Send {
        channel: u64,
        is_binary: bool,
        bytes: Vec<u8>,
    },
    Close {
        channel: u64,
    },
    /// What goes through each transceiver. Those that are left out end.
    Voices(Vec<Wanted>),
    /// Sound that is to be sent.
    Speak {
        key: u32,
        moments: Arc<[Moment]>,
    },
    /// A picture that is to be sent.
    Show {
        key: u32,
        frame: Frame,
    },
    /// A picture that came could not be decoded.
    Tear {
        key: u32,
    },
}

/// What a page hears of its connection.
#[derive(Debug)]
pub enum Said {
    Own(Own),
    Problem {
        url: String,
        code: u16,
        text: String,
    },
    Gathered,
    Ways(Ways),
    /// Another pair of candidates is used.
    Chosen,
    /// No way was found for a long time.
    Lost,
    Secured,
    Stream {
        channel: u64,
        stream: u16,
    },
    /// The kind is only given for channels of the other side.
    Opened {
        channel: u64,
        stream: Option<u16>,
        kind: Option<ChannelKind>,
    },
    Message {
        channel: u64,
        is_binary: bool,
        bytes: Vec<u8>,
        unread: Unread,
    },
    /// How many bytes arrived of all that were sent in this channel.
    Arrived {
        channel: u64,
        bytes: u64,
    },
    Closed {
        channel: u64,
    },
    /// Something comes through a transceiver.
    Heard {
        key: u32,
    },
    /// The other side said goodbye.
    Ended,
    Failed(String),
}

/// Counts a message as unread as long as it is there.
#[derive(Debug)]
pub struct Unread {
    all: Arc<AtomicUsize>,
    bytes: usize,
}

impl Drop for Unread {
    fn drop(&mut self) {
        self.all.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

enum Event {
    New(Box<Work>),
    Order(Order),
    Ports(ports::News),
    End,
}

static LAST: AtomicU64 = AtomicU64::new(0);

static THREAD: LazyLock<Sender<(u64, Event)>> = LazyLock::new(|| {
    let (sender, events) = channel();
    let started = std::thread::Builder::new().name("calls".to_owned()).spawn(move || run(&events));
    // Without a thread, nothing ever connects, which pages have to expect anyway.
    drop(started);
    sender
});

/// What a connection sent and received, and through which way.
#[derive(Clone, Debug, Default)]
pub struct Traffic {
    pub sent: [u64; 2],
    pub received: [u64; 2],
    /// The place of the own candidate among all, and that of the other side.
    pub way: Option<(usize, Candidate)>,
    /// The addresses of this way.
    ends: Option<(SocketAddr, SocketAddr)>,
}

/// Gives a connection what is to be sent, from any thread.
#[derive(Clone)]
pub struct Mouth {
    number: u64,
    events: Sender<(u64, Event)>,
}

impl Mouth {
    pub fn speak(&self, key: u32, moments: Arc<[Moment]>) {
        let _ = self.events.send((self.number, Event::Order(Order::Speak { key, moments })));
    }

    pub fn show(&self, key: u32, frame: Frame) {
        let _ = self.events.send((self.number, Event::Order(Order::Show { key, frame })));
    }

    pub fn tear(&self, key: u32) {
        let _ = self.events.send((self.number, Event::Order(Order::Tear { key })));
    }
}

/// One connection. It ends with this.
pub struct Line {
    number: u64,
    events: Sender<(u64, Event)>,
    traffic: Arc<Mutex<Traffic>>,
}

impl Line {
    /// Calls `tell` on another thread.
    pub fn new(loader: Arc<dyn Loader>, tell: impl Fn(Said) + Send + 'static) -> Self {
        let number = LAST.fetch_add(1, Ordering::Relaxed);
        let line = Self { number, events: THREAD.clone(), traffic: Arc::default() };
        let work = Work {
            number,
            loader,
            tell: Box::new(tell),
            ports: None,
            owns: Vec::new(),
            is_gathered: false,
            link: None,
            begins: false,
            is_secured: false,
            has_way: false,
            last: None,
            waits_for_data: false,
            others: Vec::new(),
            last_other: 0,
            fragment: String::new(),
            unread: Arc::default(),
            traffic: line.traffic.clone(),
            channels: Vec::new(),
            early: Vec::new(),
            voices: Vec::new(),
            sights: Vec::new(),
            room: FIRST_ROOM,
            wish: 0,
            next: None,
            deadline: None,
        };
        line.tell(Event::New(Box::new(work)));
        line
    }

    pub fn traffic(&self) -> Traffic {
        lock(&self.traffic).clone()
    }

    pub fn mouth(&self) -> Mouth {
        Mouth { number: self.number, events: self.events.clone() }
    }

    pub fn follow(&self, order: Order) {
        self.tell(Event::Order(order));
    }

    fn tell(&self, event: Event) {
        let _ = self.events.send((self.number, event));
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        self.tell(Event::End);
    }
}

fn run(events: &Receiver<(u64, Event)>) {
    let mut all: HashMap<u64, Box<Work>> = HashMap::new();
    loop {
        let next = all.values().filter_map(|work| work.next).min();
        let event = match next {
            Some(next) => events.recv_timeout(next.saturating_duration_since(Instant::now())),
            None => events.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match event {
            Ok((number, Event::New(work))) => _ = all.insert(number, work),
            Ok((number, Event::End)) => {
                if let Some(mut work) = all.remove(&number) {
                    work.end();
                }
            }
            Ok((number, event)) => {
                if let Some(work) = all.get_mut(&number) {
                    work.hear(event);
                    work.go_on();
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                let now = Instant::now();
                let is_due = |work: &&mut Box<Work>| work.next.is_some_and(|next| next <= now);
                all.values_mut().filter(is_due).for_each(|work| work.go_on());
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// An address of the other side, and what it stands for once that is known.
struct Other {
    number: u64,
    candidate: Candidate,
    address: Option<SocketAddr>,
    is_asked: bool,
}

/// The state of one connection on its thread.
struct Work {
    number: u64,
    loader: Arc<dyn Loader>,
    tell: Box<dyn Fn(Said) + Send>,
    ports: Option<Ports>,
    owns: Vec<Own>,
    is_gathered: bool,
    link: Option<Link>,
    begins: bool,
    is_secured: bool,
    has_way: bool,
    /// Where the last packet came to, and from.
    last: Option<(SocketAddr, SocketAddr)>,
    waits_for_data: bool,
    others: Vec<Other>,
    last_other: u64,
    /// The name of the other side for ICE. Candidates with another one are for later.
    fragment: String,
    unread: Arc<AtomicUsize>,
    traffic: Arc<Mutex<Traffic>>,
    channels: Vec<Channel>,
    /// What the page wanted of channels before there was a link.
    early: Vec<Order>,
    voices: Vec<Voice>,
    sights: Vec<Sight>,
    /// How many bits a second there is room for, and how many would be of use.
    room: u64,
    wish: u64,
    next: Option<Instant>,
    /// When it is lost, if no way is found until then.
    deadline: Option<Instant>,
}

struct Channel {
    /// The number that the page has for it, and that of the link.
    outer: u64,
    inner: u32,
    /// How many bytes were ever given to the link.
    given: u64,
}

impl Work {
    fn hear(&mut self, event: Event) {
        match event {
            Event::Order(order) => self.follow(order),
            Event::Ports(news) => self.hear_ports(news),
            Event::New(_) | Event::End => {}
        }
    }

    fn follow(&mut self, order: Order) {
        match order {
            Order::Gather(settings) => self.gather(settings),
            Order::Connect(connect) => self.connect(&connect),
            Order::StartData => match &mut self.link {
                Some(link) => link.start_data(self.begins),
                None => self.waits_for_data = true,
            },
            Order::Restart { own, other } => {
                // Old addresses of the other side are of no use anymore.
                self.fragment.clone_from(&other.fragment);
                self.others.retain(|it| it.candidate.fragment.as_ref() == Some(&other.fragment));
                if let Some(link) = &mut self.link {
                    link.restart(&own, &other);
                    self.owns.iter().for_each(|own| add_own(link, own));
                    self.deadline = Some(Instant::now() + PATIENCE);
                }
                self.add_others();
            }
            Order::Other(candidate) => {
                if self.others.len() < MAX_OTHERS {
                    self.last_other += 1;
                    let number = self.last_other;
                    self.others.push(Other { number, candidate, address: None, is_asked: false });
                    self.find();
                }
            }
            Order::Voices(wanted) => {
                let mut before = std::mem::take(&mut self.voices);
                let mut seen = std::mem::take(&mut self.sights);
                let (pictures, sounds): (Vec<_>, Vec<_>) =
                    wanted.into_iter().partition(|it| it.flow.repeats.is_some());
                for wanted in pictures {
                    let known = seen.iter().position(|it| it.key() == wanted.key);
                    let known = known.map(|at| seen.swap_remove(at));
                    self.sights.push(Sight::new(wanted, known, self.is_secured));
                }
                for wanted in sounds {
                    let known = before.iter().position(|it| it.key() == wanted.key);
                    let known = known.map(|at| before.swap_remove(at));
                    self.voices.push(Voice::new(wanted, known));
                }
                self.set_flows();
                self.share();
            }
            Order::Show { key, frame } => {
                let sight = self.sights.iter().find(|it| it.key() == key);
                if let (Some(sight), Some(link)) = (sight, &mut self.link) {
                    sight.show(link, &frame, Instant::now());
                }
                self.share();
            }
            Order::Tear { key } => {
                if let Some(sight) = self.sights.iter_mut().find(|it| it.key() == key) {
                    sight.tear();
                }
            }
            Order::Speak { key, moments } => {
                let voice = self.voices.iter_mut().find(|it| it.key() == key);
                if let (Some(voice), Some(link), true) = (voice, &mut self.link, self.is_secured) {
                    voice.speak(link, &moments, Instant::now());
                }
            }
            order if self.link.is_none() => self.early.push(order),
            Order::Open { channel, kind } => {
                let opened = self.link.as_mut().and_then(|link| link.open(&kind));
                match opened {
                    Some(inner) => self.channels.push(Channel { outer: channel, inner, given: 0 }),
                    None => (self.tell)(Said::Closed { channel }),
                }
            }
            Order::Send { channel, is_binary, bytes } => {
                let channel = self.channels.iter_mut().find(|it| it.outer == channel);
                if let (Some(channel), Some(link)) = (channel, &mut self.link) {
                    channel.given += bytes.len() as u64;
                    link.send(channel.inner, is_binary, bytes);
                }
            }
            Order::Close { channel } => {
                let channel = self.channels.iter().find(|it| it.outer == channel);
                if let (Some(channel), Some(link)) = (channel, &mut self.link) {
                    link.close(channel.inner);
                }
            }
        }
    }

    fn set_flows(&mut self) {
        if let Some(link) = &mut self.link {
            let flows = self.voices.iter().map(Voice::flow).chain(self.sights.iter().map(Sight::flow));
            let flows: Vec<Flow> = flows.cloned().collect();
            link.set_flows(&flows);
        }
    }

    /// Divides what the connection carries between all pictures, after sound.
    fn share(&mut self) {
        let sounds = self.voices.iter().filter(|it| it.flow().sends.is_some()).count() as u64 * SOUND_ROOM;
        let count = self.sights.iter().filter(|it| it.is_sending()).count() as u64;
        if let Some(room) = self.room.saturating_sub(sounds).checked_div(count) {
            self.sights.iter().for_each(|it| it.set_room(room));
        }
        let wish = self.sights.iter().map(Sight::wish).sum::<u64>() + sounds;
        if let Some(link) = self.link.as_mut().filter(|_| wish != self.wish) {
            link.set_wish(wish);
            self.wish = wish;
        }
    }

    /// The number that the page has for a channel. One of the other side gets a new one.
    fn outer(&mut self, number: u32) -> u64 {
        if let Some(channel) = self.channels.iter().find(|it| it.inner == number) {
            return channel.outer;
        }
        let outer = THEIRS + u64::from(number);
        self.channels.push(Channel { outer, inner: number, given: 0 });
        outer
    }

    fn gather(&mut self, settings: Settings) {
        if self.ports.is_some() {
            self.owns.iter().for_each(|own| (self.tell)(Said::Own(own.clone())));
            if self.is_gathered {
                (self.tell)(Said::Gathered);
            }
            return;
        }
        let (number, events) = (self.number, THREAD.clone());
        let tell = move |news| _ = events.send((number, Event::Ports(news)));
        self.ports = Some(self.loader.open_ports(settings, Box::new(tell)));
        self.find();
    }

    /// Asks the ports what the addresses of the other side stand for.
    fn find(&mut self) {
        let Some(ports) = &self.ports else { return };
        for other in self.others.iter_mut().filter(|other| !other.is_asked) {
            other.is_asked = true;
            let Candidate { address, port, .. } = &other.candidate;
            ports.follow(ports::Order::Find { number: other.number, host: address.clone(), port: *port });
        }
    }

    fn connect(&mut self, connect: &Connect) {
        if self.link.is_some() {
            return;
        }
        let start = Start {
            certificate: &connect.certificate,
            own: &connect.own,
            other: &connect.other,
            fingerprints: &connect.fingerprints,
            decides: connect.decides,
            begins: connect.begins,
            max_message: connect.max_message,
            codecs: &connect.codecs,
            extensions: &connect.extensions,
        };
        let Some(mut link) = Link::new(&start, Instant::now()) else {
            return (self.tell)(Said::Failed("The other side cannot prove who it is".to_owned()));
        };
        self.begins = connect.begins;
        if self.waits_for_data {
            link.start_data(self.begins);
        }
        self.owns.iter().for_each(|own| add_own(&mut link, own));
        self.link = Some(link);
        self.set_flows();
        self.fragment.clone_from(&connect.other.fragment);
        self.deadline = Some(Instant::now() + PATIENCE);
        self.add_others();
        std::mem::take(&mut self.early).into_iter().for_each(|order| self.follow(order));
    }

    fn add_others(&mut self) {
        let Some(link) = &mut self.link else { return };
        let is_current = |it: &&Other| it.candidate.fragment.as_ref().is_none_or(|it| *it == self.fragment);
        for other in self.others.iter().filter(is_current) {
            if let Some(address) = other.address {
                link.add_other(&other.candidate, address);
            }
        }
    }

    fn hear_ports(&mut self, news: ports::News) {
        match news {
            ports::News::Own(own) => {
                if let Some(link) = &mut self.link {
                    add_own(link, &own);
                }
                self.owns.push(own.clone());
                (self.tell)(Said::Own(own));
            }
            ports::News::Problem { url, code, text } => (self.tell)(Said::Problem { url, code, text }),
            ports::News::Gathered => {
                self.is_gathered = true;
                (self.tell)(Said::Gathered);
            }
            ports::News::Found { number, address } => {
                if let Some(other) = self.others.iter_mut().find(|it| it.number == number) {
                    other.address = Some(address);
                    // Those that are there already do not count twice.
                    self.add_others();
                }
            }
            ports::News::Packet(packet) => {
                {
                    let mut traffic = lock(&self.traffic);
                    traffic.received[0] += 1;
                    traffic.received[1] += packet.bytes.len() as u64;
                }
                self.last = Some((packet.to, packet.from));
                // What keeps the connection is read all the same.
                let is_encrypted = packet.bytes.first().is_some_and(|first| (20..64).contains(first));
                if is_encrypted && self.unread.load(Ordering::Relaxed) > MAX_UNREAD {
                    return;
                }
                if let Some(link) = &mut self.link {
                    link.receive(Instant::now(), packet.from, packet.to, &packet.bytes);
                }
            }
        }
    }

    fn go_on(&mut self) {
        let Some(link) = &mut self.link else { return };
        let turn = link.turn(Instant::now());
        self.next = turn.next;
        self.send(turn.packets);
        if self.deadline.is_some_and(|deadline| deadline <= Instant::now()) {
            self.deadline = None;
            (self.tell)(if self.has_way && !self.is_secured {
                Said::Failed("The other side does not prove who it is".to_owned())
            } else {
                Said::Lost
            });
        }
        for news in turn.news {
            let said = match news {
                News::Ways(ways) => {
                    self.has_way = matches!(ways, Ways::Connected | Ways::Completed);
                    self.deadline = match ways {
                        Ways::Connected | Ways::Completed if self.is_secured => None,
                        Ways::Connected | Ways::Completed => Some(Instant::now() + HANDSHAKE),
                        _ => self.deadline.or_else(|| Some(Instant::now() + PATIENCE)),
                    };
                    // The last answer made the way, until something else is sent.
                    if let (true, Some((own, other))) = (self.has_way, self.last) {
                        let mut traffic = lock(&self.traffic);
                        if traffic.ends.is_none() {
                            self.choose(&mut traffic, own, other);
                        }
                    }
                    Said::Ways(ways)
                }
                News::Secured => {
                    self.is_secured = true;
                    self.sights.iter().for_each(Sight::open);
                    if self.has_way {
                        self.deadline = None;
                    }
                    Said::Secured
                }
                News::Stream { channel, stream } => Said::Stream { channel: self.outer(channel), stream },
                News::Opened { channel, stream, kind } => {
                    Said::Opened { channel: self.outer(channel), stream, kind }
                }
                News::Message { channel, is_binary, bytes } => {
                    self.unread.fetch_add(bytes.len(), Ordering::Relaxed);
                    let unread = Unread { all: self.unread.clone(), bytes: bytes.len() };
                    Said::Message { channel: self.outer(channel), is_binary, bytes, unread }
                }
                News::Left { channel, bytes } => {
                    let outer = self.outer(channel);
                    let given = self.channels.iter().find(|it| it.inner == channel).map_or(0, |it| it.given);
                    Said::Arrived { channel: outer, bytes: given.saturating_sub(bytes as u64) }
                }
                News::Closed { channel } => {
                    let outer = self.outer(channel);
                    self.channels.retain(|it| it.inner != channel);
                    Said::Closed { channel: outer }
                }
                News::Sound { mid, source, number, time, level, bytes } => {
                    let Some(voice) = self.voices.iter_mut().find(|it| it.flow().mid == mid) else {
                        continue;
                    };
                    let now = Instant::now();
                    if !voice.came(now, source, number, time, level, bytes) {
                        continue;
                    }
                    Said::Heard { key: voice.key() }
                }
                News::Picture { mid, source, number, time, kind, is_last, bytes } => {
                    let Some(sight) = self.sights.iter_mut().find(|it| it.flow().mid == mid) else {
                        continue;
                    };
                    let packet = [source.into(), number, time];
                    if !sight.came(Instant::now(), packet, kind, is_last, bytes) {
                        continue;
                    }
                    Said::Heard { key: sight.key() }
                }
                News::WantsKey { mid } => {
                    self.sights.iter().filter(|it| it.flow().mid == mid).for_each(Sight::is_asked);
                    continue;
                }
                News::Room(room) => {
                    self.room = room;
                    self.share();
                    continue;
                }
                News::Ended => Said::Ended,
                News::Failed(why) => Said::Failed(why),
            };
            match said {
                Said::Ended => self.deadline = Some(Instant::now() + GOODBYE),
                Said::Failed(_) => self.deadline = None,
                _ => {}
            }
            (self.tell)(said);
        }
        let now = Instant::now();
        let heard = self.voices.iter_mut().filter_map(|voice| voice.play(now)).min();
        let mut next = [self.next, self.deadline, heard].into_iter().flatten().min();
        if let Some(link) = &mut self.link {
            for sight in &mut self.sights {
                let (due, asks) = sight.play(link, now);
                // What the connection has to send only leaves with the next turn.
                next = next.into_iter().chain(due).chain(asks.then_some(now)).min();
            }
        }
        self.next = next;
    }

    /// Takes in which way is used now.
    fn choose(&self, traffic: &mut Traffic, from: SocketAddr, to: SocketAddr) {
        let is_own = |it: &Own| it.address == from && (it.relay.is_some() || it.server.is_none());
        let own = self.owns.iter().position(is_own);
        let other = self.others.iter().find(|it| it.address == Some(to));
        traffic.ends = Some((from, to));
        traffic.way = own.zip(other.map(|it| it.candidate.clone()));
        if traffic.way.is_some() {
            (self.tell)(Said::Chosen);
        }
    }

    fn send(&self, packets: Vec<Packet>) {
        let Some(ports) = &self.ports else { return };
        for Packet { from, to, bytes } in packets {
            let mut traffic = lock(&self.traffic);
            traffic.sent[0] += 1;
            traffic.sent[1] += bytes.len() as u64;
            // All but the questions of ICE takes the way that was chosen.
            let is_known = traffic.ends == Some((from, to)) && traffic.way.is_some();
            if !is_known && bytes.first().is_some_and(|it| *it >= 20) {
                self.choose(&mut traffic, from, to);
            }
            drop(traffic);
            ports.follow(ports::Order::Send { from, to, bytes });
        }
    }

    /// Says goodbye. Packets that were given to the ports still leave.
    fn end(&mut self) {
        if let Some(link) = &mut self.link {
            link.end();
            let packets = link.turn(Instant::now()).packets;
            self.send(packets);
        }
    }
}

fn add_own(link: &mut Link, own: &Own) {
    let kind = match own.relay {
        Some(_) => Kind::Relay,
        None if own.server.is_some() => Kind::ServerReflexive,
        None => Kind::Host,
    };
    link.add_own(kind, own.address, own.base);
}

#[cfg(test)]
mod tests {
    use super::*;
    use spook_media::{Live, LiveSource};
    use spook_net::policies::Space;
    use spook_net::{Limits, Request, Response, Socket, TellSocket};
    use std::sync::mpsc;
    use std::time::Duration;

    /// Real ports, and nothing else.
    struct OnlyPorts;

    impl Loader for OnlyPorts {
        fn load(&self, _: Request, _: Box<dyn FnOnce(Result<Response, String>) + Send>) {}

        fn open_socket(&self, _: Request, _: String, _: Vec<String>, _: Limits, _: TellSocket) -> Socket {
            Socket::new(|_| {})
        }

        fn open_ports(&self, settings: Settings, tell: ports::Tell) -> Ports {
            Ports::open(settings, tell)
        }

        fn wake(&self) {}
    }

    fn credentials(name: &str) -> Credentials {
        Credentials { fragment: name.to_owned(), password: name.repeat(6) }
    }

    fn until<R>(heard: &Receiver<Said>, mut pick: impl FnMut(Said) -> Option<R>) -> R {
        loop {
            if let Some(found) = pick(heard.recv_timeout(Duration::from_secs(20)).expect("news")) {
                return found;
            }
        }
    }

    #[test]
    fn two_lines_connect_through_real_ports() {
        let certificates = [(); 2].map(|()| Certificate::generate().unwrap());
        let names = [credentials("here"), credentials("there")];
        let sides = [0, 1].map(|side| {
            let (sender, heard) = mpsc::channel();
            let line = Line::new(Arc::new(OnlyPorts), move |said| _ = sender.send(said));
            // Channels and addresses may be there before the connection.
            line.follow(Order::StartData);
            if side == 0 {
                line.follow(Order::Open { channel: 5, kind: ChannelKind::default() });
                line.follow(Order::Send { channel: 5, is_binary: false, bytes: b"first".to_vec() });
            }
            let (space, servers) = (Space::Public, Vec::new());
            let settings = Settings { space, shows_addresses: false, is_relayed: false, servers };
            line.follow(Order::Gather(settings));
            (line, heard)
        });
        for side in [0, 1] {
            let mut owns = Vec::new();
            until(&sides[side].1, |said| {
                match said {
                    Said::Own(own) => owns.push(own),
                    Said::Gathered => return Some(()),
                    _ => {}
                }
                None
            });
            for own in owns {
                let text =
                    format!("candidate:1 1 udp 2113937151 {} {} typ host", own.shown, own.address.port());
                sides[1 - side].0.follow(Order::Other(Candidate::read(&text).unwrap()));
            }
        }
        for side in [0, 1] {
            let connect = Connect {
                certificate: certificates[side].clone(),
                own: names[side].clone(),
                other: names[1 - side].clone(),
                fingerprints: vec![certificates[1 - side].fingerprint().clone()],
                decides: side == 0,
                begins: side == 1,
                max_message: 262_144,
                codecs: Vec::new(),
                extensions: Vec::new(),
            };
            sides[side].0.follow(Order::Connect(Box::new(connect)));
        }
        let [(one, first), (other, second)] = sides;
        let message = |said| {
            if let Said::Message { channel, bytes, .. } = said { Some((channel, bytes)) } else { None }
        };
        let (channel, bytes) = until(&second, message);
        assert!(channel >= THEIRS && bytes == b"first");
        other.follow(Order::Send { channel, is_binary: true, bytes: vec![9; 50_000] });
        assert_eq!(until(&first, message), (5, vec![9; 50_000]));
        let (ear, sound) = mpsc::channel();
        let sources = [LiveSource::new(), LiveSource::new()];
        let taker = sources[1].take(move |live| {
            if let Live::Sound(sound) = live {
                let _ = ear.send(sound.clone());
            }
        });
        for (side, line) in [&one, &other].into_iter().enumerate() {
            let (source, sends) = (7 + side as u32, (side == 0).then_some(111));
            let (mid, is_stereo, sources_of) = ("s".to_owned(), true, Vec::new());
            let receives = side == 1;
            let flow = Flow { mid, source, sends, receives, is_stereo, sources: sources_of, repeats: None };
            let ear = Some(sources[side].feeder());
            let (rate, delay, tally) = (None, Duration::ZERO, Arc::default());
            line.follow(Order::Voices(vec![Wanted {
                key: 3,
                flow,
                ear,
                rate,
                delay,
                tally,
                easel: None,
                mouth: line.mouth(),
            }]));
        }
        let mouth = one.mouth();
        for _ in 0..30 {
            mouth.speak(3, vec![[0.25, 0.0]; 480].into());
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(until(&second, |said| if let Said::Heard { key } = said { Some(key) } else { None }), 3);
        let mut count = 0;
        while count < 10 * 960 {
            count += sound.recv_timeout(Duration::from_secs(20)).expect("sound").len();
        }
        drop(taker);

        one.follow(Order::Close { channel: 5 });
        let closed = |said| if let Said::Closed { channel } = said { Some(channel) } else { None };
        assert_eq!((until(&second, closed), until(&first, closed)), (channel, 5));
    }
}

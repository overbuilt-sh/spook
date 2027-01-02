//! One address at a server that passes packets on, for computers that cannot reach
//! each other: <https://www.rfc-editor.org/rfc/rfc8656>
//!
//! This has no sockets. It says what to send to the server, and is told what comes.

use super::stun::{COOKIE, Transaction, address, attribute, problem, put_address};
use hmac::{Hmac, KeyInit, Mac};
use md5::{Digest, Md5};
use sha1::Sha1;
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

const USERNAME: u16 = 0x06;
const INTEGRITY: u16 = 0x08;
const LIFETIME: u16 = 0x0D;
const PEER: u16 = 0x12;
const DATA: u16 = 0x13;
const REALM: u16 = 0x14;
const NONCE: u16 = 0x15;
const RELAYED: u16 = 0x16;
const TRANSPORT: u16 = 0x19;
const MAPPED: u16 = 0x20;

const ALLOCATE: u16 = 3;
const REFRESH: u16 = 4;
const PERMIT: u16 = 8;
const SEND: u16 = 0x16;
const ARRIVED: u16 = 0x17;
const SUCCESS: u16 = 0x100;
const REFUSAL: u16 = 0x110;

/// How long the server passes on what comes from an address is 5 minutes. This is when
/// to ask again.
const PERMITTED: Duration = Duration::from_secs(240);
/// How long the address stays if the server does not say it.
const USUAL: Duration = Duration::from_secs(600);
/// How many addresses may send something back.
const MAX_PERMITS: usize = 256;
/// How often the server may want the same with other proof.
const MAX_PROOFS: u8 = 4;
/// Longer words than these are not allowed: <https://www.rfc-editor.org/rfc/rfc8489#section-14.9>
const LONGEST_WORD: usize = 763;

/// What comes of something.
#[derive(Debug, PartialEq, Eq)]
pub enum Said<'a> {
    /// There is an address. `seen` is how the server sees this computer.
    Ready {
        relayed: SocketAddr,
        seen: Option<SocketAddr>,
    },
    /// There will be none.
    Refused {
        code: u16,
        text: String,
    },
    Silent,
    Packet {
        from: SocketAddr,
        bytes: &'a [u8],
    },
    /// The address is gone.
    Over,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wish {
    Allocate,
    Refresh,
    Permit(IpAddr),
}

/// Something the server has not answered yet.
struct Request {
    wish: Wish,
    transaction: Transaction,
    bytes: Vec<u8>,
    tries: usize,
    proofs: u8,
    next: Instant,
}

/// What the server wants to have proof with.
struct Proof {
    realm: Vec<u8>,
    nonce: Vec<u8>,
    key: [u8; 16],
}

pub struct Relay {
    username: String,
    password: String,
    /// Whether the way to the server loses nothing, so that nothing is sent twice.
    is_reliable: bool,
    proof: Option<Proof>,
    requests: Vec<Request>,
    permits: HashMap<IpAddr, Instant>,
    relayed: Option<SocketAddr>,
    refresh: Option<Instant>,
    /// What to send to the server.
    out: VecDeque<Vec<u8>>,
}

impl Relay {
    pub fn new(username: String, password: String, is_reliable: bool, now: Instant) -> Self {
        let mut own = Self {
            username,
            password,
            is_reliable,
            proof: None,
            requests: Vec::new(),
            permits: HashMap::new(),
            relayed: None,
            refresh: None,
            out: VecDeque::new(),
        };
        own.ask(now, Wish::Allocate, 0);
        own
    }

    pub fn relayed(&self) -> Option<SocketAddr> {
        self.relayed
    }

    /// What to send to the server next.
    pub fn take(&mut self) -> Option<Vec<u8>> {
        self.out.pop_front()
    }

    /// When to call `tick`.
    pub fn next(&self) -> Option<Instant> {
        self.requests.iter().map(|it| it.next).chain(self.refresh).min()
    }

    /// Passes a packet on. It may be lost.
    pub fn send(&mut self, now: Instant, to: SocketAddr, bytes: &[u8]) {
        if self.relayed.is_none_or(|own| own.is_ipv4() != to.is_ipv4())
            || bytes.len() > usize::from(u16::MAX) / 2
        {
            return;
        }
        if self.permits.get(&to.ip()).is_none_or(|until| *until <= now) {
            self.permits.retain(|_, until| *until > now);
            if self.permits.len() == MAX_PERMITS {
                return;
            }
            // The packet follows at once, as most servers take both in this order.
            self.permits.insert(to.ip(), now + PERMITTED);
            self.ask(now, Wish::Permit(to.ip()), 0);
        }
        let mut message = Message::new(SEND, random());
        message.put_address(PEER, to);
        message.put(DATA, bytes);
        self.out.push_back(message.0);
    }

    /// Gives the address back.
    pub fn end(&mut self) {
        if self.relayed.take().is_some() {
            self.out.push_back(self.write(Wish::Refresh, random(), 0));
        }
    }

    pub fn tick(&mut self, now: Instant) -> Option<Said<'static>> {
        if self.refresh.is_some_and(|at| at <= now) {
            self.refresh = None;
            self.ask(now, Wish::Refresh, 0);
        }
        let pauses = if self.is_reliable { &super::ONCE[..] } else { &super::PAUSES[..] };
        for request in self.requests.iter_mut().filter(|it| it.next <= now && it.tries < pauses.len()) {
            self.out.push_back(request.bytes.clone());
            request.next = now + pauses[request.tries];
            request.tries += 1;
        }
        let over: Vec<Request> = self.requests.extract_if(.., |it| it.next <= now).collect();
        over.into_iter().filter_map(|request| self.fail(request.wish, None)).last()
    }

    /// Takes a whole message of the server.
    pub fn came<'a>(&mut self, now: Instant, bytes: &'a [u8]) -> Option<Said<'a>> {
        let (head, rest) = bytes.split_first_chunk::<20>()?;
        if head[4..8] != COOKIE || usize::from(u16::from_be_bytes([head[2], head[3]])) != rest.len() {
            return None;
        }
        let kind = u16::from_be_bytes([head[0], head[1]]);
        let transaction: Transaction = head[8..].try_into().ok()?;
        if kind == ARRIVED {
            let from = address(attribute(rest, PEER)?, &transaction)?;
            return self
                .relayed
                .map(|_| Said::Packet { from, bytes: attribute(rest, DATA).unwrap_or_default() });
        }
        let place = self.requests.iter().position(|it| it.transaction == transaction)?;
        let method = match self.requests[place].wish {
            Wish::Allocate => ALLOCATE,
            Wish::Refresh => REFRESH,
            Wish::Permit(_) => PERMIT,
        };
        if kind == method | SUCCESS {
            // Somebody else may have said this.
            if self.proof.as_ref().is_some_and(|proof| !is_proven(bytes, &proof.key)) {
                return None;
            }
            let wish = self.requests.swap_remove(place).wish;
            return self.succeed(now, wish, rest, &transaction);
        }
        if kind != method | REFUSAL {
            return None;
        }
        let (code, text) = problem(rest)?;
        let Request { wish, proofs, .. } = self.requests.swap_remove(place);
        // Without proof first, as only the server knows what with. Later its word gets old.
        let wants_proof = (code == 401 && self.proof.is_none()) || code == 438;
        if wants_proof && proofs < MAX_PROOFS && self.learn(rest).is_some() {
            self.ask(now, wish, proofs + 1);
            return None;
        }
        self.fail(wish, Some((code, text)))
    }

    /// Notes what the server wants to have proof with.
    fn learn(&mut self, attributes: &[u8]) -> Option<()> {
        let word =
            |kind| attribute(attributes, kind).filter(|it| it.len() <= LONGEST_WORD).map(<[u8]>::to_vec);
        let nonce = word(NONCE)?;
        let realm = word(REALM).or_else(|| Some(self.proof.as_ref()?.realm.clone()))?;
        let text = [self.username.as_bytes(), &realm, self.password.as_bytes()].join(&b':');
        self.proof = Some(Proof { realm, nonce, key: Md5::digest(text).into() });
        Some(())
    }

    fn succeed(
        &mut self,
        now: Instant,
        wish: Wish,
        attributes: &[u8],
        transaction: &Transaction,
    ) -> Option<Said<'static>> {
        if let Wish::Permit(_) = wish {
            return None;
        }
        let lifetime = attribute(attributes, LIFETIME).and_then(|it| it.try_into().ok());
        let lifetime = lifetime.map_or(USUAL, |it| Duration::from_secs(u32::from_be_bytes(it).into()));
        // Early enough to ask again, but never all the time.
        let early = lifetime.saturating_sub(Duration::from_secs(60)).max(lifetime / 2);
        self.refresh = Some(now + early.max(Duration::from_secs(5)));
        if wish == Wish::Refresh {
            return None;
        }
        let read = |kind| address(attribute(attributes, kind)?, transaction);
        let Some(relayed) = read(RELAYED) else {
            self.refresh = None;
            return Some(Said::Silent);
        };
        self.relayed = Some(relayed);
        Some(Said::Ready { relayed, seen: read(MAPPED) })
    }

    fn fail(&mut self, wish: Wish, why: Option<(u16, String)>) -> Option<Said<'static>> {
        match wish {
            Wish::Allocate => Some(why.map_or(Said::Silent, |(code, text)| Said::Refused { code, text })),
            Wish::Refresh => {
                self.relayed = None;
                self.refresh = None;
                self.requests.clear();
                Some(Said::Over)
            }
            // It is not asked again until the time is over, as the answer stays the same.
            Wish::Permit(_) => None,
        }
    }

    fn ask(&mut self, now: Instant, wish: Wish, proofs: u8) {
        let transaction = random();
        let bytes = self.write(wish, transaction, USUAL.as_secs() as u32);
        let pause = if self.is_reliable { super::ONCE[0] } else { super::PAUSES[0] };
        self.out.push_back(bytes.clone());
        self.requests.push(Request { wish, transaction, bytes, tries: 1, proofs, next: now + pause });
    }

    fn write(&self, wish: Wish, transaction: Transaction, lifetime: u32) -> Vec<u8> {
        let mut message = match wish {
            Wish::Allocate => {
                let mut message = Message::new(ALLOCATE, transaction);
                // That is UDP.
                message.put(TRANSPORT, &[17, 0, 0, 0]);
                message
            }
            Wish::Refresh => {
                let mut message = Message::new(REFRESH, transaction);
                message.put(LIFETIME, &lifetime.to_be_bytes());
                message
            }
            Wish::Permit(ip) => {
                let mut message = Message::new(PERMIT, transaction);
                message.put_address(PEER, SocketAddr::new(ip, 0));
                message
            }
        };
        if let Some(proof) = &self.proof {
            message.put(USERNAME, self.username.as_bytes());
            message.put(REALM, &proof.realm);
            message.put(NONCE, &proof.nonce);
            message.prove(&proof.key);
        }
        message.0
    }
}

fn random() -> Transaction {
    let mut transaction = [0; 12];
    getrandom::fill(&mut transaction).expect("a system without random numbers has no encryption either");
    transaction
}

/// A message that is being written.
struct Message(Vec<u8>);

impl Message {
    fn new(kind: u16, transaction: Transaction) -> Self {
        let mut bytes = kind.to_be_bytes().to_vec();
        bytes.extend([0, 0]);
        bytes.extend(COOKIE);
        bytes.extend(transaction);
        Self(bytes)
    }

    fn put(&mut self, kind: u16, value: &[u8]) {
        let length = u16::try_from(value.len()).expect("values are checked before");
        self.0.extend(kind.to_be_bytes());
        self.0.extend(length.to_be_bytes());
        self.0.extend(value);
        self.0.resize(self.0.len().next_multiple_of(4), 0);
        self.set_length(0);
    }

    fn put_address(&mut self, kind: u16, address: SocketAddr) {
        let transaction = self.0[8..20].try_into().expect("the head is there from the start");
        self.put(kind, &put_address(address, &transaction));
    }

    /// Says how much follows the head, with what is still to come.
    fn set_length(&mut self, more: usize) {
        let length = u16::try_from(self.0.len() - 20 + more).expect("messages are short");
        self.0[2..4].copy_from_slice(&length.to_be_bytes());
    }

    /// Shows that the sender knows the password.
    fn prove(&mut self, key: &[u8]) {
        self.set_length(24);
        let code = authenticate(key, &[&self.0]).finalize().into_bytes();
        self.put(INTEGRITY, &code);
    }
}

fn authenticate(key: &[u8], parts: &[&[u8]]) -> Hmac<Sha1> {
    let mut code = Hmac::<Sha1>::new_from_slice(key).expect("keys may have any length");
    parts.iter().for_each(|part| code.update(part));
    code
}

/// Whether who wrote a message knows the key. It covers everything before itself.
fn is_proven(bytes: &[u8], key: &[u8]) -> bool {
    let mut at = 20;
    while let Some(&[a, b, c, d]) = bytes.get(at..).and_then(|rest| rest.first_chunk::<4>()) {
        let length = usize::from(u16::from_be_bytes([c, d]));
        if u16::from_be_bytes([a, b]) == INTEGRITY {
            let Some(code) = bytes.get(at + 4..at + 4 + length) else { return false };
            let Ok(covered) = u16::try_from(at + 4) else { return false };
            let length = covered.to_be_bytes();
            let parts = [&bytes[..2], &length, &bytes[4..at]];
            return authenticate(key, &parts).verify_slice(code).is_ok();
        }
        at += 4 + length.next_multiple_of(4);
    }
    false
}

/// Where the first message in a stream ends. An error if it is none.
pub fn whole(bytes: &[u8]) -> Result<Option<usize>, ()> {
    let Some(head) = bytes.first_chunk::<8>() else { return Ok(None) };
    if head[0] >= 64 || head[4..] != COOKIE {
        return Err(());
    }
    let length = 20 + usize::from(u16::from_be_bytes([head[2], head[3]]));
    Ok(Some(length).filter(|length| bytes.len() >= *length))
}

/// A server for tests that knows the user "me" with the password "secret".
#[cfg(test)]
pub mod server {
    use super::*;

    pub struct Server {
        pub relayed: SocketAddr,
        pub nonce: &'static str,
        /// Who may send something, and what was sent to whom.
        pub permits: Vec<IpAddr>,
        pub sent: Vec<(SocketAddr, Vec<u8>)>,
        pub is_over: bool,
    }

    impl Server {
        pub fn new(relayed: SocketAddr) -> Self {
            Self { relayed, nonce: "one", permits: Vec::new(), sent: Vec::new(), is_over: false }
        }

        fn key() -> [u8; 16] {
            Md5::digest("me:here:secret").into()
        }

        pub fn answer(&mut self, bytes: &[u8], seen: SocketAddr) -> Option<Vec<u8>> {
            let (kind, transaction) =
                (u16::from_be_bytes([bytes[0], bytes[1]]), bytes[8..20].try_into().unwrap());
            let rest = &bytes[20..];
            let peer = attribute(rest, PEER).and_then(|it| address(it, &transaction));
            if kind == SEND {
                let to = peer.unwrap();
                if self.permits.contains(&to.ip()) {
                    self.sent.push((to, attribute(rest, DATA).unwrap().to_vec()));
                }
                return None;
            }
            let nonce = attribute(rest, NONCE);
            if nonce != Some(self.nonce.as_bytes()) {
                let mut no = Message::new(kind | REFUSAL, transaction);
                no.put(0x09, &[0, 0, 4, if nonce.is_none() { 1 } else { 38 }]);
                no.put(REALM, b"here");
                no.put(NONCE, self.nonce.as_bytes());
                return Some(no.0);
            }
            if !is_proven(bytes, &Self::key()) || attribute(rest, USERNAME) != Some(b"me") {
                let mut no = Message::new(kind | REFUSAL, transaction);
                no.put(0x09, &[0, 0, 4, 1, b'n', b'o']);
                no.put(NONCE, self.nonce.as_bytes());
                return Some(no.0);
            }
            let mut yes = Message::new(kind | SUCCESS, transaction);
            match kind {
                ALLOCATE => {
                    yes.put_address(RELAYED, self.relayed);
                    yes.put_address(MAPPED, seen);
                    yes.put(LIFETIME, &600_u32.to_be_bytes());
                }
                REFRESH => {
                    self.is_over = attribute(rest, LIFETIME) == Some(&[0; 4]);
                    yes.put(LIFETIME, attribute(rest, LIFETIME).unwrap());
                }
                _ => self.permits.push(peer.unwrap().ip()),
            }
            yes.prove(&Self::key());
            Some(yes.0)
        }

        pub fn packet(from: SocketAddr, bytes: &[u8]) -> Vec<u8> {
            let mut message = Message::new(ARRIVED, random());
            message.put_address(PEER, from);
            message.put(DATA, bytes);
            message.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::server::Server;
    use super::*;

    fn at(text: &str) -> SocketAddr {
        text.parse().unwrap()
    }

    /// Passes everything between both, and returns what was said last.
    fn talk(relay: &mut Relay, server: &mut Server, now: Instant) -> Option<String> {
        let mut said = None;
        while let Some(bytes) = relay.take() {
            if let Some(answer) = server.answer(&bytes, at("198.51.100.1:5")) {
                said = relay.came(now, &answer).map(|it| format!("{it:?}")).or(said);
            }
        }
        said
    }

    fn open(password: &str) -> (Relay, Server, Instant, Option<String>) {
        let (now, mut server) = (Instant::now(), Server::new(at("203.0.113.5:4000")));
        let mut relay = Relay::new("me".to_owned(), password.to_owned(), false, now);
        let said = talk(&mut relay, &mut server, now);
        (relay, server, now, said)
    }

    /// From <https://www.rfc-editor.org/rfc/rfc5769#section-2.4>
    #[test]
    fn proof_is_what_others_expect() {
        let mut message =
            Message::new(1, [0x78, 0xad, 0x34, 0x33, 0xc6, 0xad, 0x72, 0xc0, 0x29, 0xda, 0x41, 0x2e]);
        message.put(USERNAME, "\u{30de}\u{30c8}\u{30ea}\u{30c3}\u{30af}\u{30b9}".as_bytes());
        message.put(NONCE, b"f//499k954d6OL34oL9FSTvy64sA");
        message.put(REALM, b"example.org");
        let name = "\u{30de}\u{30c8}\u{30ea}\u{30c3}\u{30af}\u{30b9}:example.org:TheMatrIX";
        let key: [u8; 16] = Md5::digest(name).into();
        message.prove(&key);
        let code = [
            0xf6, 0x70, 0x24, 0x65, 0x6d, 0xd6, 0x4a, 0x3e, 0x02, 0xb8, 0xe0, 0x71, 0x2e, 0x85, 0xc9, 0xa2,
            0x8c, 0xa8, 0x96, 0x66,
        ];
        assert_eq!(message.0[message.0.len() - 20..], code);
        assert!(is_proven(&message.0, &key) && !is_proven(&message.0, b"other"));
        message.0[30] ^= 1;
        assert!(!is_proven(&message.0, &key));
    }

    #[test]
    fn packets_go_both_ways() {
        let (mut relay, mut server, now, said) = open("secret");
        assert_eq!(said.unwrap(), "Ready { relayed: 203.0.113.5:4000, seen: Some(198.51.100.1:5) }");
        let other = at("192.0.2.9:77");
        relay.send(now, other, b"hello");
        relay.send(now, other, b"again");
        talk(&mut relay, &mut server, now);
        assert_eq!(server.permits, [other.ip()]);
        assert_eq!(server.sent, [(other, b"hello".to_vec()), (other, b"again".to_vec())]);
        let packet = Server::packet(other, b"back");
        assert_eq!(relay.came(now, &packet), Some(Said::Packet { from: other, bytes: b"back" }));
        relay.end();
        talk(&mut relay, &mut server, now);
        assert!(server.is_over && relay.came(now, &packet).is_none());
    }

    #[test]
    fn it_is_kept_as_long_as_needed() {
        let (mut relay, mut server, now, _) = open("secret");
        // By then, the server wants other proof.
        server.nonce = "two";
        let later = relay.next().unwrap();
        assert!(later > now + Duration::from_secs(300) && later < now + USUAL);
        assert_eq!(relay.tick(later), None);
        assert_eq!(talk(&mut relay, &mut server, later), None);
        assert!(relay.next().unwrap() > later + Duration::from_secs(300) && relay.relayed().is_some());
        relay.send(later, at("192.0.2.9:77"), b"x");
        relay.send(later + PERMITTED, at("192.0.2.9:77"), b"y");
        talk(&mut relay, &mut server, later);
        assert_eq!((server.permits.len(), server.sent.len()), (2, 2));
    }

    #[test]
    fn refusal_and_silence_are_told() {
        let (relay, _, _, said) = open("wrong");
        assert_eq!(said.unwrap(), "Refused { code: 401, text: \"no\" }");
        assert!(relay.relayed().is_none() && relay.next().is_none());

        let mut relay = Relay::new("me".to_owned(), "secret".to_owned(), false, Instant::now());
        let said = std::iter::from_fn(|| relay.next().map(|at| relay.tick(at))).flatten().next();
        assert_eq!(said, Some(Said::Silent));
        assert_eq!(std::iter::from_fn(|| relay.take()).count(), super::super::PAUSES.len());
    }

    #[test]
    fn nobody_else_speaks_for_the_server() {
        let (now, mut server) = (Instant::now(), Server::new(at("203.0.113.5:4000")));
        let mut relay = Relay::new("me".to_owned(), "secret".to_owned(), true, now);
        let question = server.answer(&relay.take().unwrap(), at("198.51.100.1:5")).unwrap();
        assert_eq!(relay.came(now, &question), None);
        let mut answer = server.answer(&relay.take().unwrap(), at("198.51.100.1:5")).unwrap();
        answer[27] ^= 1;
        assert_eq!(relay.came(now, &answer), None);
        assert!(relay.relayed().is_none());
        answer[27] ^= 1;
        assert!((0..answer.len()).all(|length| relay.came(now, &answer[..length]).is_none()));
        assert!(matches!(relay.came(now, &answer), Some(Said::Ready { .. })));
    }

    #[test]
    fn messages_in_a_stream_are_told_apart() {
        let message = Server::packet(at("192.0.2.9:77"), b"abc");
        let two = [&message[..], &message[..9]].concat();
        assert_eq!(whole(&two), Ok(Some(message.len())));
        assert_eq!(whole(&two[message.len()..]), Ok(None));
        assert_eq!(whole(b"HTTP/1.1 400"), Err(()));
    }
}

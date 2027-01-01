//! Decides which packets of a page may leave.
//!
//! Nobody gets more than a question until they answer one. Otherwise, a page could
//! send anything to anybody: <https://www.rfc-editor.org/rfc/rfc8827#section-5.2>

use crate::policies::Space;
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

/// How long an answer counts: <https://www.rfc-editor.org/rfc/rfc7675#section-5.1>
const CONSENT: Duration = Duration::from_secs(30);
/// How long an answer may take.
const PATIENCE: Duration = Duration::from_secs(30);
/// How many questions may go to those who never answered, in each second.
const QUESTIONS: u32 = 50;
/// How many questions in one direction are remembered for each address.
const MAX_OPEN: usize = 32;
/// How many addresses are remembered.
const MAX_WAYS: usize = 256;

type Transaction = [u8; 12];

/// What a STUN message is, as far as it matters here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Question,
    Answer,
    /// Says no, which is no agreement.
    Refusal,
}

/// Reads the head of a STUN message: <https://www.rfc-editor.org/rfc/rfc8489#section-5>
fn read(bytes: &[u8]) -> Option<(Kind, Transaction)> {
    let (head, rest) = bytes.split_first_chunk::<20>()?;
    let length = usize::from(u16::from_be_bytes([head[2], head[3]]));
    if head[4..8] != [0x21, 0x12, 0xA4, 0x42] || length != rest.len() || !length.is_multiple_of(4) {
        return None;
    }
    let kind = match [head[0], head[1]] {
        [0, 1] => Kind::Question,
        [1, 1] => Kind::Answer,
        [1, 0x11] => Kind::Refusal,
        _ => return None,
    };
    Some((kind, head[8..].try_into().ok()?))
}

/// What is known about the way from an own address to another one.
#[derive(Default)]
struct Way {
    /// Questions that were sent there.
    asked: VecDeque<(Transaction, Instant)>,
    /// Questions that came from there, and may be answered.
    heard: VecDeque<Transaction>,
    was_asked: bool,
    /// How long everything may be sent.
    until: Option<Instant>,
}

impl Way {
    fn is_open(&self, now: Instant) -> bool {
        self.until.is_some_and(|until| now < until)
    }
}

pub struct Guard {
    /// Where the page is from.
    space: Space,
    ways: HashMap<(SocketAddr, SocketAddr), Way>,
    /// The second that is counted, and the questions in it.
    count: (Instant, u32),
}

impl Guard {
    pub fn new(space: Space, now: Instant) -> Self {
        Self { space, ways: HashMap::new(), count: (now, 0) }
    }

    /// Whether the page may try an address that it was told as a number.
    pub fn is_reachable(&self, address: SocketAddr) -> bool {
        let ip = address.ip().to_canonical();
        let is_for_many = match ip {
            IpAddr::V4(v4) => v4.is_multicast() || v4.is_broadcast() || v4.octets()[0] >= 240,
            IpAddr::V6(v6) => v6.is_multicast(),
        };
        address.port() != 0 && !ip.is_unspecified() && !is_for_many && Space::of(ip) <= self.space
    }

    /// Whether somebody at this address asked first, and so is no secret to be found out.
    pub fn was_asked(&self, own: SocketAddr, other: SocketAddr) -> bool {
        self.ways.get(&(own, other)).is_some_and(|way| way.was_asked)
    }

    /// Whether a packet may leave. Whoever asks has to know that the address itself
    /// is allowed.
    pub fn may_send(&mut self, now: Instant, from: SocketAddr, to: SocketAddr, bytes: &[u8]) -> bool {
        let message = read(bytes);
        let is_open = self.ways.get(&(from, to)).is_some_and(|way| way.is_open(now));
        match message {
            Some((Kind::Question, transaction)) => {
                if !is_open && !self.counts(now) {
                    return false;
                }
                let Some(way) = self.way(now, from, to) else { return false };
                way.asked.retain(|(_, since)| now.saturating_duration_since(*since) < PATIENCE);
                if way.asked.iter().all(|(known, _)| *known != transaction) {
                    if way.asked.len() == MAX_OPEN {
                        way.asked.pop_front();
                    }
                    way.asked.push_back((transaction, now));
                }
                true
            }
            // Each question gets one answer, so that nobody is sent more than they asked for.
            Some((Kind::Answer | Kind::Refusal, transaction)) if !is_open => {
                let Some(way) = self.ways.get_mut(&(from, to)) else { return false };
                let place = way.heard.iter().position(|known| *known == transaction);
                place.is_some_and(|place| way.heard.remove(place).is_some())
            }
            _ => is_open,
        }
    }

    /// Looks at a packet that came. Only a right answer opens the way.
    pub fn came(&mut self, now: Instant, from: SocketAddr, to: SocketAddr, bytes: &[u8]) {
        match read(bytes) {
            Some((Kind::Question, transaction)) => {
                let Some(way) = self.way(now, to, from) else { return };
                if way.heard.len() == MAX_OPEN {
                    way.heard.pop_front();
                }
                way.heard.push_back(transaction);
                way.was_asked = true;
            }
            Some((Kind::Answer, transaction)) => {
                let Some(way) = self.ways.get_mut(&(to, from)) else { return };
                let Some(place) = way.asked.iter().position(|(known, _)| *known == transaction) else {
                    return;
                };
                let Some((_, since)) = way.asked.remove(place) else { return };
                if now.saturating_duration_since(since) < PATIENCE {
                    way.until = Some(now + CONSENT);
                }
            }
            _ => {}
        }
    }

    /// Whether one more question to somebody unknown is fine.
    fn counts(&mut self, now: Instant) -> bool {
        if now.saturating_duration_since(self.count.0) >= Duration::from_secs(1) {
            self.count = (now, 0);
        }
        self.count.1 += 1;
        self.count.1 <= QUESTIONS
    }

    /// The way between two addresses. Ways that are open are never given up for new ones.
    fn way(&mut self, now: Instant, own: SocketAddr, other: SocketAddr) -> Option<&mut Way> {
        if self.ways.len() == MAX_WAYS && !self.ways.contains_key(&(own, other)) {
            let last = |way: &Way| way.asked.back().map(|it| it.1);
            let closed = self.ways.iter().filter(|(_, way)| !way.is_open(now));
            let oldest = closed.min_by_key(|(_, way)| last(way)).map(|(key, _)| *key)?;
            self.ways.remove(&oldest);
        }
        Some(self.ways.entry((own, other)).or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DATA: &[u8] = &[23, 254, 253, 0, 0];

    fn message(kind: [u8; 2], number: u8) -> Vec<u8> {
        let mut bytes = vec![kind[0], kind[1], 0, 0, 0x21, 0x12, 0xA4, 0x42];
        bytes.extend([number; 12]);
        bytes
    }

    fn at(text: &str) -> SocketAddr {
        text.parse().unwrap()
    }

    fn setting() -> (Guard, Instant, SocketAddr, SocketAddr) {
        let now = Instant::now();
        (Guard::new(Space::Public, now), now, at("192.0.2.1:1000"), at("203.0.113.9:2000"))
    }

    #[test]
    fn nothing_but_questions_goes_to_those_who_did_not_answer() {
        let (mut guard, now, own, other) = setting();
        assert!(!guard.may_send(now, own, other, DATA));
        assert!(!guard.may_send(now, own, other, &message([1, 1], 1)));
        assert!(!guard.may_send(now, own, other, &message([0, 3], 1)));
        assert!(guard.may_send(now, own, other, &message([0, 1], 1)));
        assert!(!guard.may_send(now, own, other, DATA));

        // Neither wrong answers, nor ones from elsewhere, nor a no.
        guard.came(now, other, own, &message([1, 1], 2));
        guard.came(now, at("203.0.113.9:2001"), own, &message([1, 1], 1));
        guard.came(now, other, own, &message([1, 0x11], 1));
        guard.came(now, other, own, DATA);
        assert!(!guard.may_send(now, own, other, DATA));
        guard.came(now, other, own, &message([1, 1], 1));
        assert!(guard.may_send(now, own, other, DATA));
        assert!(!guard.may_send(now, own, at("203.0.113.9:2001"), DATA));
    }

    #[test]
    fn agreement_ends_without_new_answers() {
        let (mut guard, now, own, other) = setting();
        let after = |seconds| now + Duration::from_secs(seconds);
        guard.may_send(now, own, other, &message([0, 1], 1));
        guard.came(now, other, own, &message([1, 1], 1));
        assert!(guard.may_send(after(29), own, other, DATA));
        // The same answer again is none.
        guard.came(after(29), other, own, &message([1, 1], 1));
        assert!(!guard.may_send(after(30), own, other, DATA));
        guard.may_send(after(31), own, other, &message([0, 1], 2));
        guard.came(after(62), other, own, &message([1, 1], 2));
        assert!(!guard.may_send(after(62), own, other, DATA));
    }

    #[test]
    fn each_question_may_be_answered_once() {
        let (mut guard, now, own, other) = setting();
        guard.came(now, other, own, &message([0, 1], 5));
        assert!(!guard.may_send(now, own, other, DATA));
        assert!(guard.may_send(now, own, other, &message([1, 1], 5)));
        assert!(!guard.may_send(now, own, other, &message([1, 1], 5)));
    }

    #[test]
    fn a_page_cannot_ask_everybody() {
        let (mut guard, now, own, other) = setting();
        let ask = |guard: &mut Guard, now, number| {
            let to = SocketAddr::new(other.ip(), 3000 + u16::from(number));
            guard.may_send(now, own, to, &message([0, 1], number))
        };
        assert_eq!((0..200).filter(|number| ask(&mut guard, now, *number)).count(), 50);
        assert!(ask(&mut guard, now + Duration::from_secs(1), 1));
    }

    #[test]
    fn strangers_cannot_push_out_an_open_way() {
        let (mut guard, now, own, other) = setting();
        guard.may_send(now, own, other, &message([0, 1], 1));
        guard.came(now, other, own, &message([1, 1], 1));
        for port in 1..2000 {
            guard.came(now, SocketAddr::new(other.ip(), port), own, &message([0, 1], 9));
        }
        assert!(guard.ways.len() <= MAX_WAYS && guard.may_send(now, own, other, DATA));
    }

    #[test]
    fn pages_from_the_internet_do_not_reach_what_is_near() {
        let now = Instant::now();
        let near = ["192.168.0.1:80", "127.0.0.1:80", "[::1]:80", "[fe80::1]:80", "[::ffff:10.0.0.1]:80"];
        let nobody = [
            "224.0.0.251:5353",
            "255.255.255.255:9",
            "240.0.0.1:9",
            "0.0.0.0:9",
            "[ff02::fb]:5353",
            "203.0.113.9:0",
        ];
        let (public, own) = (Guard::new(Space::Public, now), Guard::new(Space::Loopback, now));
        assert!(public.is_reachable(at("203.0.113.9:443")) && public.is_reachable(at("[2600::1]:443")));
        assert!(near.iter().all(|it| !public.is_reachable(at(it)) && own.is_reachable(at(it))));
        assert!(nobody.iter().all(|it| !public.is_reachable(at(it)) && !own.is_reachable(at(it))));
    }
}

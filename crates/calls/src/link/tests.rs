use super::*;
use crate::picture::{Frame, Joiner};
use crate::sound::Spoken;
use std::time::Duration;

const ONE: &str = "192.0.2.1:1000";
const OTHER: &str = "192.0.2.2:2000";

/// Two sides and the network between them, with a clock that only tests move.
struct Call {
    sides: [Link; 2],
    news: [Vec<News>; 2],
    now: Instant,
    /// Each packet with this number is lost. 0 loses none.
    loses: usize,
    sent: usize,
    /// How many refusals are lost.
    loses_refusals: usize,
    /// An address that nothing comes from or gets to anymore.
    gone: Option<SocketAddr>,
}

fn credentials(name: &str) -> Credentials {
    Credentials { fragment: name.to_owned(), password: name.repeat(6) }
}

impl Call {
    fn new(change: impl FnOnce(&mut Fingerprint)) -> Self {
        let now = Instant::now();
        let certificates = [Certificate::generate().unwrap(), Certificate::generate().unwrap()];
        let names = [credentials("here"), credentials("there")];
        let mut trusted = [certificates[1].fingerprint().clone(), certificates[0].fingerprint().clone()];
        change(&mut trusted[0]);
        let sides = [0, 1].map(|side| {
            let start = Start {
                certificate: &certificates[side],
                own: &names[side],
                other: &names[1 - side],
                fingerprints: &trusted[side..=side],
                decides: side == 0,
                begins: side == 1,
                max_message: 262_144,
                codecs: &[],
                extensions: &[],
            };
            let mut link = Link::new(&start, now).unwrap();
            let addresses: [SocketAddr; 2] = [ONE, OTHER].map(|it| it.parse().unwrap());
            link.add_own(candidate::Kind::Host, addresses[side], addresses[side]);
            let other = addresses[1 - side];
            let text = format!("candidate:1 1 udp 2113937151 name.local {} typ host", other.port());
            link.add_other(&candidate::Candidate::read(&text).unwrap(), other);
            link.start_data(side == 1);
            link
        });
        Self { sides, news: [Vec::new(), Vec::new()], now, loses: 0, sent: 0, loses_refusals: 0, gone: None }
    }

    /// Lets time pass until `is_done`, or fails after a minute.
    fn until(&mut self, what: &str, is_done: impl Fn(&[Vec<News>; 2]) -> bool) {
        let end = self.now + Duration::from_mins(1);
        while !is_done(&self.news) {
            assert!(
                self.now < end,
                "never: {what}; {:?}",
                self.news.each_ref().map(|it| it.iter().rev().take(4).collect::<Vec<_>>())
            );
            self.step();
        }
    }

    fn step(&mut self) {
        let mut next = self.now + Duration::from_millis(100);
        let mut is_quiet = true;
        for side in [0, 1] {
            let turn = self.sides[side].turn(self.now);
            self.news[side].extend(turn.news);
            next = turn.next.map_or(next, |it| it.min(next));
            for packet in turn.packets {
                self.sent += 1;
                is_quiet = false;
                if self.gone.is_some_and(|gone| [packet.from, packet.to].contains(&gone)) {
                    continue;
                }
                if packet.bytes == REFUSAL && self.loses_refusals > 0 {
                    self.loses_refusals -= 1;
                    continue;
                }
                if self.loses == 0 || !self.sent.is_multiple_of(self.loses) {
                    self.sides[1 - side].receive(self.now, packet.from, packet.to, &packet.bytes);
                }
            }
        }
        self.now = if is_quiet {
            next.max(self.now + Duration::from_millis(1))
        } else {
            self.now + Duration::from_millis(1)
        };
    }

    fn open(&mut self, kind: &ChannelKind) -> [u32; 2] {
        let own = self.sides[0].open(kind).unwrap();
        self.until("a channel opens", |news| news.iter().all(|it| opened(it).is_some()));
        [own, opened(&self.news[1]).unwrap()]
    }
}

fn opened(news: &[News]) -> Option<u32> {
    news.iter().find_map(|it| if let News::Opened { channel, .. } = it { Some(*channel) } else { None })
}

fn messages(news: &[News]) -> Vec<(bool, Vec<u8>)> {
    let message = |it: &News| match it {
        News::Message { is_binary, bytes, .. } => Some((*is_binary, bytes.clone())),
        _ => None,
    };
    news.iter().filter_map(message).collect()
}

#[test]
fn messages_go_both_ways() {
    let mut call = Call::new(|_| {});
    let kind = ChannelKind {
        label: "talk".to_owned(),
        protocol: "words".to_owned(),
        repeats: Some(3),
        ..ChannelKind::default()
    };
    let [own, other] = call.open(&kind);
    assert!(
        call.news.iter().all(|it| it.contains(&News::Secured) && it.contains(&News::Ways(Ways::Checking)))
    );
    let told = call.news[1]
        .iter()
        .find_map(|it| if let News::Opened { kind, .. } = it { kind.clone() } else { None });
    assert_eq!(told, Some(kind));

    call.sides[0].send(own, false, vec![b'a'; MAX_SENT + 1]);
    // These two do not get through, and must not hold up what follows.
    call.sides[0].send(own, false, Vec::new());
    call.sides[0].send(own, false, b"hello".to_vec());
    call.sides[1].send(other, true, vec![1, 2, 3]);
    call.until("both hear", |news| news.iter().all(|it| !messages(it).is_empty()));
    assert_eq!(messages(&call.news[1]), [(false, b"hello".to_vec())]);
    assert_eq!(messages(&call.news[0]), [(true, vec![1, 2, 3])]);
}

#[test]
fn much_arrives_in_order_even_if_packets_are_lost() {
    let mut call = Call::new(|_| {});
    let [own, _] = call.open(&ChannelKind::default());
    call.loses = 20;
    // Together more than the connection takes at once.
    let sent: Vec<_> = (1..12_u8).map(|it| (true, vec![it; usize::from(it) * 5900])).collect();
    for (is_binary, bytes) in sent.clone() {
        call.sides[0].send(own, is_binary, bytes);
    }
    call.sides[0].close(own);
    call.until("the channel closes", |news| {
        news.iter().all(|it| matches!(it.last(), Some(News::Closed { .. })))
    });
    assert_eq!(messages(&call.news[1]), sent);
    assert!(call.news[0].contains(&News::Left { channel: own, bytes: 0 }));
}

#[test]
fn the_other_side_hears_how_a_channel_is() {
    let mut call = Call::new(|_| {});
    let kind = ChannelKind { is_unordered: true, lifetime: Some(500), ..ChannelKind::default() };
    call.open(&kind);
    let opened = |it: &News| matches!(it, News::Opened { kind: Some(told), .. } if *told == kind);
    assert!(call.news[1].iter().any(opened));
}

#[test]
fn a_channel_that_both_made_needs_no_word() {
    let mut call = Call::new(|_| {});
    let kind = ChannelKind { agreed: Some(7), ..ChannelKind::default() };
    let numbers = [0, 1].map(|side| call.sides[side].open(&kind).unwrap());
    call.until("both are open", |news| news.iter().all(|it| opened(it).is_some()));
    for side in [0, 1] {
        let news = News::Opened { channel: numbers[side], stream: Some(7), kind: None };
        assert!(call.news[side].contains(&news));
    }
}

#[test]
fn nobody_can_pretend_to_be_someone_else() {
    let mut call = Call::new(|fingerprint| fingerprint.bytes[0] ^= 1);
    call.sides[0].open(&ChannelKind::default()).unwrap();
    call.until("it fails", |news| news[0].iter().any(|it| matches!(it, News::Failed(_))));
    assert_eq!(opened(&call.news[0]), None);
    assert!(!call.news[0].contains(&News::Secured));
    assert!(call.sides[0].turn(call.now).next.is_none());
}

#[test]
fn weak_fingerprints_are_not_enough() {
    let certificate = Certificate::generate().unwrap();
    let weak = Fingerprint { algorithm: "sha-1".to_owned(), bytes: vec![0; 20] };
    let (own, other) = (credentials("here"), credentials("there"));
    let start = Start {
        certificate: &certificate,
        own: &own,
        other: &other,
        fingerprints: &[weak],
        decides: true,
        begins: true,
        max_message: 1000,
        codecs: &[],
        extensions: &[],
    };
    assert!(Link::new(&start, Instant::now()).is_none());
}

#[test]
fn packets_of_strangers_do_no_harm() {
    let mut call = Call::new(|_| {});
    let [own, _] = call.open(&ChannelKind::default());
    let stranger = "203.0.113.5:9".parse().unwrap();
    for length in 0..200_u8 {
        for first in [0, 1, 20, 22, 23, 128, 200, 255] {
            let mut bytes = vec![length; length.into()];
            if let Some(byte) = bytes.first_mut() {
                *byte = first;
            }
            call.sides[1].receive(call.now, stranger, OTHER.parse().unwrap(), &bytes);
            call.sides[1].receive(call.now, ONE.parse().unwrap(), OTHER.parse().unwrap(), &bytes);
        }
    }
    call.sides[0].send(own, false, b"still here".to_vec());
    call.until("it still works", |news| !messages(&news[1]).is_empty());
}

#[test]
fn the_other_side_hears_the_end() {
    let mut call = Call::new(|_| {});
    call.open(&ChannelKind::default());
    call.sides[0].end();
    call.until("it ends", |news| news[1].contains(&News::Ended));
    assert!(call.sides[1].turn(call.now).next.is_none());
}

fn packets(news: &[News]) -> Vec<(String, u64, u64, usize)> {
    let packet = |it: &News| match it {
        News::Sound { mid, number, time, bytes, .. } => Some((mid.clone(), *number, *time, bytes.len())),
        _ => None,
    };
    news.iter().filter_map(packet).collect()
}

#[test]
fn sound_goes_both_ways() {
    let mut call = Call::new(|_| {});
    // Only the first side says before which source it has.
    for side in [0, 1_u32] {
        let (source, sources) = (500 + side, if side == 1 { vec![500] } else { Vec::new() });
        let flow = Flow {
            mid: "0".to_owned(),
            source,
            sends: Some(111),
            receives: true,
            is_stereo: false,
            sources,
            repeats: None,
        };
        call.sides[side as usize].set_flows(&[flow]);
    }
    call.until("both trust each other", |news| {
        news.iter().all(|it| it.iter().any(|it| matches!(it, News::Secured)))
    });
    let say = |call: &mut Call, side: usize, index: u32| {
        // The time in packets starts again on the way.
        let time = (u32::MAX - 2000).wrapping_add(index * 960);
        let spoken = Spoken { time, bytes: vec![7; 50 + index as usize], level: -20 };
        call.sides[side].say("0", spoken, call.now);
        call.now += Duration::from_millis(20);
        call.step();
    };
    for index in 0..10 {
        say(&mut call, 0, index);
        say(&mut call, 1, index);
    }
    call.until("all is heard", |news| news.iter().all(|it| packets(it).len() == 10));
    for news in &call.news {
        let all = packets(news);
        assert!(all.windows(2).all(|it| it[1].1 == it[0].1 + 1 && it[1].2 == it[0].2 + 960), "{all:?}");
        assert!(all.iter().enumerate().all(|(index, it)| it.0 == "0" && it.3 == 50 + index));
        assert!(news.iter().any(|it| matches!(it, News::Sound { level: Some(-20), .. })));
    }

    // Whoever does not want to hear something does not.
    let quiet = Flow {
        mid: "0".to_owned(),
        source: 501,
        sends: None,
        receives: false,
        is_stereo: false,
        sources: vec![500],
        repeats: None,
    };
    call.sides[1].set_flows(&[quiet]);
    for index in 10..15 {
        say(&mut call, 0, index);
        say(&mut call, 1, index);
    }
    assert!(call.news.iter().all(|it| packets(it).len() == 10));
    // Names and sources that cannot be are no reason to break.
    let odd = |mid: &str, source| Flow {
        mid: mid.to_owned(),
        source,
        sends: Some(111),
        receives: true,
        is_stereo: false,
        sources: vec![0, 500, 501, 9],
        repeats: None,
    };
    call.sides[1].set_flows(&[odd("", 1), odd("a name that is far too long", 2), odd("x", 0), odd("y", 9)]);
    call.sides[1].set_flows(&[]);
    call.step();
    assert!(call.news.iter().flatten().all(|it| !matches!(it, News::Failed(_))));
}

fn vp8(is_key: bool, length: usize, time: u64) -> Frame {
    let mut bytes = vec![5; length];
    bytes[0] = u8::from(!is_key);
    Frame { kind: picture::Kind::Vp8, is_key, time, bytes }
}

#[test]
fn refusals_are_heard_even_if_one_is_lost() {
    let mut call = Call::new(|trusted| trusted.bytes[0] ^= 1);
    call.loses_refusals = 2;
    let has_failed = |news: &Vec<News>| news.iter().any(|it| matches!(it, News::Failed(_)));
    call.until("both fail", |news| news.iter().all(has_failed));
    assert_eq!(call.loses_refusals, 0);
    // Nobody goes on after that.
    (0..50).for_each(|_| call.step());
    let sent = call.sent;
    (0..50).for_each(|_| call.step());
    assert_eq!(call.sent, sent);
}

#[test]
fn pictures_arrive_whole_even_if_packets_are_lost() {
    for says_sources in [true, false] {
        let mut call = Call::new(|_| {});
        let flow = |side: u32| {
            let other = 600 + (1 - side) * 10;
            let (sources, others) =
                if says_sources { (vec![other], vec![(other, other + 1)]) } else { (Vec::new(), Vec::new()) };
            Flow {
                mid: "v".to_owned(),
                source: 600 + side * 10,
                sends: Some(96),
                receives: true,
                is_stereo: false,
                sources,
                repeats: Some(Repeats { own: 601 + side * 10, others, kind: None }),
            }
        };
        for side in [0, 1] {
            call.sides[side as usize].set_flows(&[flow(side)]);
            call.sides[side as usize].set_wish(1_000_000);
        }
        call.until("both trust each other", |news| news.iter().all(|it| it.contains(&News::Secured)));
        call.loses = 15;
        let mut joiner = Joiner::default();
        let (mut frames, mut read) = (Vec::new(), 0);
        for at in 0..90_u64 {
            let wants_key = call.news[0].iter().any(|it| *it == News::WantsKey { mid: "v".to_owned() });
            call.news[0].retain(|it| !matches!(it, News::WantsKey { .. }));
            // As much as a connection carries before it knows better.
            let frame = vp8(at == 0 || wants_key, 1500, at * 3000);
            call.sides[0].show("v", &frame, call.now);
            let end = call.now + Duration::from_millis(33);
            while call.now < end {
                call.step();
                for news in &call.news[1][read..] {
                    if let News::Picture { number, time, kind, is_last, bytes, .. } = news {
                        joiner.came(*kind, *number, *time, *is_last, bytes.clone());
                    }
                }
                read = call.news[1].len();
                frames.extend(joiner.take(call.now));
                if joiner.has_to_ask(call.now) {
                    call.sides[1].ask_for_key("v");
                }
            }
        }
        assert!(frames.len() > 70, "{says_sources}: {} {}", frames.len(), joiner.dropped);
        assert!(frames.iter().all(|it| it.bytes.len() == 1500 && it.bytes[1..].iter().all(|it| *it == 5)));
        assert!(frames.windows(2).all(|it| it[0].time < it[1].time));
        assert!(call.news[0].iter().any(|it| matches!(it, News::Room(rate) if *rate > 50_000)));
    }
}

#[test]
fn the_other_side_can_ask_for_a_picture_that_needs_no_other() {
    let mut call = Call::new(|_| {});
    for side in [0, 1_u32] {
        let flow = Flow {
            mid: "v".to_owned(),
            source: 600 + side * 10,
            sends: Some(120),
            receives: true,
            is_stereo: false,
            sources: Vec::new(),
            repeats: Some(Repeats { own: 601 + side * 10, others: Vec::new(), kind: None }),
        };
        call.sides[side as usize].set_flows(&[flow]);
    }
    // Before anything came, there is nobody to ask.
    call.sides[1].ask_for_key("v");
    call.until("both trust each other", |news| news.iter().all(|it| it.contains(&News::Secured)));
    call.sides[0].show("v", &vp8(false, 10, 0), call.now);
    call.until("something comes", |news| news[1].iter().any(|it| matches!(it, News::Picture { .. })));
    call.sides[1].ask_for_key("v");
    call.until("it is asked", |news| news[0].contains(&News::WantsKey { mid: "v".to_owned() }));
    // Pictures in a codec that was not agreed on do not go out.
    let count = call.news[1].len();
    call.sides[0].show("v", &Frame { kind: picture::Kind::H264, ..vp8(true, 10, 9) }, call.now);
    call.step();
    assert_eq!(call.news[1].len(), count);
}

/// Firefox takes new ports for each restart.
#[test]
fn a_restart_finds_the_other_side_at_a_new_address() {
    for moves in [0, 1] {
        let mut call = Call::new(|_| {});
        let channels = call.open(&ChannelKind::default());
        let mut addresses: [SocketAddr; 2] = [ONE, OTHER].map(|it| it.parse().unwrap());
        call.gone = Some(addresses[moves]);
        addresses[moves].set_port(3000);
        let names = [credentials("anew"), credentials("again")];
        call.news = [Vec::new(), Vec::new()];
        for side in [0, 1] {
            call.sides[side].restart(&names[side], &names[1 - side]);
            call.sides[side].add_own(candidate::Kind::Host, addresses[side], addresses[side]);
        }
        // Nothing is known of the other side yet.
        call.step();
        for side in [0, 1] {
            let other = addresses[1 - side];
            let text = format!("candidate:1 1 udp 2113937151 name.local {} typ host", other.port());
            call.sides[side].add_other(&candidate::Candidate::read(&text).unwrap(), other);
            call.sides[side].send(channels[side], true, vec![7]);
        }
        let start = call.now;
        call.until("both hear", |news| news.iter().all(|it| !messages(it).is_empty()));
        assert!(call.now - start < Duration::from_secs(4), "{:?}", call.now - start);
        assert!(!call.news.iter().any(|it| it.contains(&News::Ways(Ways::Disconnected))));
    }
}

/// Others send as little as they can as long as nobody says what arrived.
#[test]
fn pictures_that_come_after_data_are_answered() {
    let mut call = Call::new(|_| {});
    call.open(&ChannelKind::default());
    for side in [0, 1_u32] {
        let flow = Flow {
            mid: "v".to_owned(),
            source: 600 + side * 10,
            sends: Some(96),
            receives: true,
            is_stereo: false,
            sources: Vec::new(),
            repeats: Some(Repeats { own: 601 + side * 10, others: Vec::new(), kind: None }),
        };
        call.sides[side as usize].set_flows(&[flow]);
        call.sides[side as usize].set_wish(2_000_000);
    }
    for at in 0..150_u64 {
        call.sides[0].show("v", &vp8(at == 0, 1500, at * 3000), call.now);
        let end = call.now + Duration::from_millis(33);
        while call.now < end {
            call.step();
        }
    }
    let rooms: Vec<_> = call.news[0]
        .iter()
        .filter_map(|it| if let News::Room(rate) = it { Some(*rate) } else { None })
        .collect();
    assert!(rooms.iter().any(|it| *it > flow::FIRST_RATE), "{rooms:?}");
}

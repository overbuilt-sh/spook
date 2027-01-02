//! What a process says that a page has taken over.

use super::*;
use crate::rules::Home;
use spook_ipc::{decode, encode};
use spook_net::policies::Space;
use spook_net::{
    Cookies, Done, Ended, Limits, Loads, Place, Response, Tell as TellLoad, TellSocket, TellStream, Url,
    ports,
};
use std::time::Duration;

/// Connects to nothing. Asks service workers, and otherwise never answers.
#[derive(Default)]
struct Nowhere(Mutex<Vec<TellLoad>>);

impl Loads for Nowhere {
    fn load(&self, _: Request, _: Done) -> Loading {
        unreachable!("only the other side has this")
    }

    fn start(&self, request: Request, tell: TellLoad) -> Loading {
        assert_ne!(request.url.scheme(), "file", "it was not allowed to load this");
        lock(&self.0).push(tell);
        match &request.controller {
            Control::By(controller) => spook_net::relay(controller.clone(), request.clone(), |_| ()),
            _ => Loading::new(|| ()),
        }
    }

    fn preconnect(&self, _: &Url, _: Option<&Place>, _: bool, _: Space) {}

    fn prepare_name(&self, _: &Url, _: Option<&Place>) {}

    fn open_socket(&self, _: Request, _: String, _: Vec<String>, limits: Limits, _: TellSocket) -> Socket {
        assert!(limits.max_unread <= MAX_UNREAD);
        Socket::new(|_| ())
    }

    fn open_ports(&self, _: ports::Settings, _: ports::Tell) -> ports::Ports {
        ports::Ports::new(|_| ())
    }

    fn listen(&self, _: Request, _: Ended, _: TellStream) -> EventStream {
        EventStream::new(Loading::new(|| ()))
    }

    fn storage_to_clear(&self, _: &dyn Fn(&str) -> bool) -> Vec<String> {
        Vec::new()
    }
}

fn services() -> Services {
    Services {
        network: Arc::new(Nowhere::default()),
        cookies: Arc::new(Cookies::default()),
        ..Services::default()
    }
}

/// The browser, and what arrives from it.
fn server() -> (Server, spook_ipc::Receiver) {
    let (own, other) = Channel::pair().unwrap();
    let Channel { sender: _keep, receiver } = Channel::from_handle(other).unwrap();
    (Server::start(own.sender, services(), rules()).unwrap(), receiver)
}

fn rules() -> Rules {
    Rules::of(Home::Site("https://example.org".to_owned()))
}

fn settings() -> ports::Settings {
    ports::Settings { space: Space::Loopback, shows_addresses: true, is_relayed: false, servers: Vec::new() }
}

fn url(text: &str) -> Url {
    Url::parse(text).unwrap()
}

fn request(address: &str) -> Box<Request> {
    Box::new(Request::get(url(address), Some(url("https://example.org/"))))
}

fn empty() -> Response {
    Response::found(url("https://example.org/"), "text/plain", Vec::new())
}

fn load(id: Id, address: &str, controller: Controlled) -> Ask {
    Ask::Load { id, request: request(address), has_body: false, controller }
}

fn broken(asks: Vec<Ask>) -> &'static str {
    let (mut server, _receiver) = server();
    let count = asks.len();
    for (index, ask) in asks.into_iter().enumerate() {
        match server.follow(ask) {
            Ok(()) => {}
            Err(Failure::Broken(why)) if index + 1 == count => return why,
            Err(error) => panic!("{index}: {error}"),
        }
    }
    panic!("nothing was wrong")
}

#[test]
fn who_breaks_the_rules_is_found_out() {
    let open = |id, address| Ask::OpenSocket {
        id,
        request: request(address),
        origin: String::new(),
        protocols: Vec::new(),
        limits: Limits { max_unread: usize::MAX, ..Limits::default() },
    };
    let twice = [1, 1].map(|id| load(id, "https://example.org/", Controlled::Unknown));
    assert_eq!(broken(twice.into()), "a number is in use");
    let twice = [1, 1].map(|id| open(id, "wss://example.org/"));
    assert_eq!(broken(twice.into()), "a number is in use");
    assert_eq!(broken(vec![open(1, "https://example.org/")]), "this is no address of a socket");
    let ports = || Ask::OpenPorts(1, Box::new(settings()));
    assert_eq!(broken(vec![ports(), ports()]), "a number is in use");
    let port = "192.0.2.1:9".parse().unwrap();
    let packet = Ask::SendPacket { id: 1, from: port, to: port, bytes: vec![0; MAX_PACKET + 1] };
    assert_eq!(broken(vec![ports(), packet]), "a packet is too long");
    let of_file = || Ask::PartOfFile { number: 1, start: 0, size: 0 };
    assert_eq!(broken(vec![of_file()]), "the user did not give this to a page");
    let (mut server, _receiver) = server();
    let path = std::env::current_exe().unwrap();
    let file = Contents::file(path.clone(), &std::fs::metadata(&path).unwrap());
    assert_eq!(server.rules.lent.lend(file).unwrap().number, 1);
    server.follow(of_file()).unwrap();
    for other in [load(1, "https://example.org/", Controlled::Unknown), Ask::WatchCookies] {
        assert!(matches!(server.follow(other), Err(Failure::Broken("nothing belongs to a body"))));
    }
    let read = FileQuestion::Read { start: 0, size: PIECE as u64 + 1 };
    assert_eq!(broken(vec![Ask::Question(1, Question::File(1, read))]), "this is too much of a file at once");
    let part = |size| Ask::Part(vec![0xff; size]);
    assert_eq!(broken(vec![part(1), Ask::StopLoad(1)]), "nothing belongs to a body");
    assert_eq!(broken(vec![part(PIECE + 1)]), "a body is too long");
    assert_eq!(broken(vec![part(1), Ask::WriteArea("a".into())]), "this is no text");
    let mut parts: Vec<_> = (0..=MAX_AREA / PIECE).map(|_| part(PIECE)).collect();
    parts.push(Ask::WriteArea("a".into()));
    assert_eq!(broken(parts), "a page stores more than it may");
}

#[test]
fn service_workers_answer_in_turn() {
    let (mut server, mut receiver) = server();
    server.follow(load(7, "https://example.org/", Controlled::Here)).unwrap();
    let turn = loop {
        match receiver.receive::<Tell>().unwrap().0 {
            Tell::AskController(7, turn, ..) => break turn,
            tell => assert!(matches!(tell, Tell::Hello { .. })),
        }
    };
    // Nobody asked this one.
    server.follow(Ask::Said(turn + 1, Said::End)).unwrap();
    server.follow(Ask::Said(turn, Said::Answer(Box::new(empty())))).unwrap();
    server.follow(Ask::Said(turn, Said::Data(b"body".as_slice().into()))).unwrap();
    let error = server.follow(Ask::Said(turn, Said::Pass)).unwrap_err();
    assert_eq!(
        error.to_string(),
        "the other process broke the rules: a service worker says something out of turn"
    );
}

/// Otherwise a page could make up another site, which then gets the rights of that.
#[test]
fn nobody_answers_for_another_site() {
    let (own, other) = Channel::pair().unwrap();
    let Channel { sender: _keep, mut receiver } = Channel::from_handle(other).unwrap();
    let network = Arc::new(Nowhere::default());
    let services = Services { network: network.clone(), ..services() };
    let mut server = Server::start(own.sender, services, rules()).unwrap();
    let request = Request { mode: Mode::Navigate, ..Request::get(url("https://example.org/"), None) };
    let ask = Ask::Load { id: 7, request: request.into(), has_body: false, controller: Controlled::Here };
    server.follow(ask).unwrap();
    let mut turn = None;
    while turn.is_none() {
        if let Tell::AskController(7, number, ..) = receiver.receive().unwrap().0 {
            turn = Some(number);
        }
    }
    server.follow(Ask::Said(turn.unwrap(), Said::Answer(Box::new(empty())))).unwrap();
    let mut tell = lock(&network.0).pop().unwrap();
    let made_up = Response::found(url("https://bank.example/"), "text/html", b"made up".to_vec());
    tell(Event::Start(Box::new(made_up)));
    let answer = receiver.receive().unwrap().0;
    assert!(matches!(answer, Tell::End(7, Err(Error::Blocked(_)), None)), "{answer:?}");
}

#[test]
fn local_files_are_refused() {
    let (mut server, mut receiver) = server();
    server.follow(load(1, "file:///etc/passwd", Controlled::Unknown)).unwrap();
    assert!(matches!(receiver.receive().unwrap().0, Tell::Hello { .. }));
    let answer = receiver.receive().unwrap().0;
    assert!(matches!(answer, Tell::End(1, Err(Error::LocalFileBlocked), None)), "{answer:?}");
}

#[test]
fn encoded_size_is_final_before_the_load_ends() {
    let network = Arc::new(Nowhere::default());
    let services = Services { network: network.clone(), ..services() };
    let (own, other) = Channel::pair().unwrap();
    std::thread::spawn(move || serve(own, services, rules()));
    let far = crate::connect(Channel::from_handle(other).unwrap(), |_| ()).unwrap();
    let (send, events) = channel();
    let _loading =
        far.network.start(*request("https://example.org/"), Box::new(move |event| send.send(event).unwrap()));
    // A round trip on the same channel ensures the server has started the load.
    let _ = far.network.storage_to_clear(&|_| true);
    let mut tell = lock(&network.0).pop().unwrap();
    let mut response = empty();
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(1));
    response.times.arrived = Some(count.clone());
    tell(Event::Start(Box::new(response)));
    let next = || events.recv_timeout(Duration::from_secs(5)).unwrap();
    let Event::Start(response) = next() else { panic!("no response") };
    let received = response.times.arrived.unwrap();
    assert_eq!(received.load(Ordering::Relaxed), 1);
    count.store(17, Ordering::Relaxed);
    tell(Event::Data(b"decoded".as_slice().into()));
    tell(Event::End(Ok(())));
    assert!(matches!(next(), Event::Data(_)));
    assert!(matches!(next(), Event::End(Ok(()))));
    assert_eq!(received.load(Ordering::Relaxed), 17);
}

#[test]
fn a_process_that_does_not_read_holds_up_nobody() {
    let (mut server, _receiver) = server();
    let (done, end) = channel();
    std::thread::spawn(move || {
        for id in 0..20_000 {
            server.follow(Ask::Question(id, Question::AreaSizes)).unwrap();
            server
                .follow(Ask::Question(id, Question::CookieText(url("https://a.example/"), Place::default())))
                .unwrap();
        }
        done.send(())
    });
    end.recv_timeout(Duration::from_secs(60)).unwrap();
}

/// Numbers that are different each time, but the same in each run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % limit
    }
}

#[test]
fn anything_can_be_said() {
    let (address, place) = (url("https://example.org/a?b"), Place::default());
    let archive = |question| Ask::Question(9, Question::Archive(1, question));
    let examples = [
        Ask::Part(b"body".to_vec()),
        load(1, "https://example.org/", Controlled::Here),
        load(2, "https://example.org/", Controlled::Nobody),
        Ask::StopLoad(1),
        Ask::KeepLoad(2),
        Ask::TookFile(1, 5),
        Ask::StopFile(1),
        Ask::Said(0, Said::Race),
        Ask::Said(0, Said::Answer(Box::new(empty()))),
        Ask::Said(0, Said::Data(b"data".as_slice().into())),
        Ask::Said(0, Said::End),
        Ask::Preconnect {
            url: address.clone(),
            place: Some(place.clone()),
            with_credentials: true,
            reach: Space::Public,
        },
        Ask::PrepareName { url: address.clone(), place: None },
        Ask::OpenSocket {
            id: 3,
            request: request("wss://example.org/"),
            origin: "https://example.org".into(),
            protocols: vec!["chat".into()],
            limits: Limits::default(),
        },
        Ask::SendToSocket { id: 3, is_text: true },
        Ask::CloseSocket(3, Some((1000, "done".into()))),
        Ask::TookFromSocket(3, 10),
        Ask::DropSocket(3),
        Ask::Listen { id: 4, request: request("https://example.org/") },
        Ask::TookFromStream(4),
        Ask::DropStream(4),
        Ask::OpenPorts(5, Box::new(settings())),
        Ask::FindAddress { id: 5, number: 1, host: "192.0.2.1".into(), port: 9 },
        Ask::SendPacket {
            id: 5,
            from: "192.0.2.1:9".parse().unwrap(),
            to: "192.0.2.2:9".parse().unwrap(),
            bytes: b"packet".to_vec(),
        },
        Ask::TookPackets(5, 6),
        Ask::ClosePorts(5),
        Ask::PartOfFile { number: 1, start: 0, size: 1 },
        Ask::EndFile(1),
        Ask::Question(11, Question::File(1, FileQuestion::Read { start: 0, size: 1 })),
        Ask::Question(12, Question::File(1, FileQuestion::Look(vec!["a".into()]))),
        Ask::Question(13, Question::File(1, FileQuestion::List(Vec::new()))),
        Ask::WatchCookies,
        Ask::WriteArea("https://example.org".into()),
        Ask::ForgetArea("https://example.org".into()),
        Ask::Question(5, Question::CookieText(address.clone(), place.clone())),
        Ask::Question(6, Question::SetCookie(address.clone(), place.clone(), "a=b; Secure".into())),
        Ask::Question(7, Question::CookieChanges(vec![(address, place)], 3)),
        Ask::Question(8, Question::Area("https://example.org".into())),
        archive(ArchiveQuestion::Open("https://example.org".into(), Some("1".into()))),
        archive(ArchiveQuestion::Parts("https://example.org".into())),
    ];
    let examples: Vec<Vec<u8>> = examples.iter().map(|example| encode(example).unwrap()).collect();
    let mut dice = Dice(0x5eed);
    let (mut current, mut understood, mut ends) = (server(), 0, 0);
    for _ in 0..60_000 {
        let mut bytes = examples[dice.below(examples.len())].clone();
        for _ in 0..dice.below(4) {
            let at = dice.below(bytes.len());
            match dice.below(4) {
                0 => bytes[at] = dice.below(256) as u8,
                1 => bytes[at] ^= 1 << dice.below(8),
                2 => bytes.truncate(at + 1),
                _ => bytes.insert(at, dice.below(256) as u8),
            }
        }
        let Ok(ask) = decode::<Ask>(&bytes) else { continue };
        understood += 1;
        if current.0.follow(ask).is_err() {
            let (broken, _receiver) = std::mem::replace(&mut current, server());
            broken.end();
            ends += 1;
        }
    }
    assert!(understood > 10_000 && ends > 100, "{understood} {ends}");
}
